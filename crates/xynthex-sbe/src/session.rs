//! One SBE market data connection, sans IO (`docs/design/gateway.md`
//! 13.4, 13.5.1, 13.7): the logon, the subscriptions, the snapshots and the
//! filtered live stream. The server task feeds it client frames, hub
//! messages and hub views, and writes what it returns.
//!
//! **No mirror.** Each subscription is served from a released view the hub
//! answers for it (`HubRequest::View`, I19), at a release `H` at or after
//! the connection's position. The releases up to `H` still in the
//! connection's queue are already in that view, so the new subscription
//! skips them, and its first message per instrument has
//! `instSeq = snapshot + 1`.
//!
//! **Release boundaries.** Live messages are held until their release
//! ends, then sent with the release's `feedSeq` and `releaseT`, followed by
//! `ReleaseEnd` when the release sent anything.
//!
//! **Edge state only (D6).** Nothing here creates an ingress item.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use ironsbe_core::decoder::SbeDecoder;
use ironsbe_core::error::EncodeError;
use ironsbe_core::header::MessageHeader;
use xynthex_gateway::feeds::{MdMessage, ViewState};
use xynthex_gateway::s1::S1;
use xynthex_types::{AccountId, Decimal, InstrumentId};

use crate::codec;
use crate::encode::{Frames, Release};
use crate::values::Scope;

/// What a token reads (gateway.md 7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// An external account's token: its feed.
    Account {
        /// The account.
        account: AccountId,
        /// Its feed.
        feed: u32,
    },
    /// The operator token: `operator_feed`.
    Operator {
        /// The feed.
        feed: u32,
    },
}

/// The tokens, compared in constant time; never printed. Supports optional
/// Ed25519 signed bearer token verification (ADR 0019).
#[derive(Clone, Default)]
pub struct Tokens {
    tokens: Vec<(Vec<u8>, Role)>,
    signed: Option<(xynthex_gateway::auth::SignedTokenVerifier, u32)>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.signed.is_some() {
            write!(f, "Tokens({}, signed)", self.tokens.len())
        } else {
            write!(f, "Tokens({})", self.tokens.len())
        }
    }
}

/// An empty token is not a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyToken;

impl Tokens {
    /// The tokens and what each reads.
    ///
    /// # Errors
    ///
    /// [`EmptyToken`] for an empty token.
    pub fn new(tokens: impl IntoIterator<Item = (Vec<u8>, Role)>) -> Result<Self, EmptyToken> {
        let tokens: Vec<_> = tokens.into_iter().collect();
        if tokens.iter().any(|(t, _)| t.is_empty()) {
            return Err(EmptyToken);
        }
        Ok(Self {
            tokens,
            signed: None,
        })
    }

    /// Enables Ed25519 signed bearer token authentication (ADR 0019), assigning
    /// `default_feed` to verified tokens.
    #[must_use]
    pub fn with_signed_verifier(
        mut self,
        verifier: xynthex_gateway::auth::SignedTokenVerifier,
        default_feed: u32,
    ) -> Self {
        self.signed = Some((verifier, default_feed));
        self
    }

    /// The grant of `presented` when it is a signed token valid now (issue
    /// #26).
    #[must_use]
    pub fn grant(&self, presented: &[u8]) -> Option<xynthex_gateway::auth::TokenGrant> {
        let (verifier, _) = self.signed.as_ref()?;
        verifier.grant(
            std::str::from_utf8(presented).ok()?,
            xynthex_gateway::auth::now_unix_secs(),
        )
    }

    /// Watches `grant` with the signed verifier (issue #26); `None`
    /// without one.
    #[must_use]
    pub fn watch(
        &self,
        grant: xynthex_gateway::auth::TokenGrant,
        on_revoke: impl Fn() + Send + Sync + 'static,
    ) -> Option<xynthex_gateway::auth::RevocationWatch> {
        let (verifier, _) = self.signed.as_ref()?;
        Some(verifier.watch(grant, on_revoke))
    }

    /// The role of `presented`, every static token compared in constant time,
    /// falling back to Ed25519 signed token verification when configured.
    #[must_use]
    pub fn role(&self, presented: &[u8]) -> Option<Role> {
        let mut found = None;
        for (t, r) in &self.tokens {
            let mut diff = u8::from(t.len() != presented.len());
            for (i, x) in t.iter().enumerate() {
                diff |= x ^ presented.get(i).copied().unwrap_or(0);
            }
            if diff == 0 {
                found = Some(*r);
            }
        }
        if found.is_some() {
            return found;
        }
        let (verifier, default_feed) = self.signed.as_ref()?;
        let token_str = std::str::from_utf8(presented).ok()?;
        let (auth, claims) = verifier
            .verify_token(token_str, xynthex_gateway::auth::now_unix_secs())
            .ok()?;
        Some(match claims.role {
            xynthex_gateway::auth::AccountRole::Admin => Role::Operator {
                feed: *default_feed,
            },
            xynthex_gateway::auth::AccountRole::Retail
            | xynthex_gateway::auth::AccountRole::MarketMaker => Role::Account {
                account: auth.account(),
                feed: *default_feed,
            },
        })
    }
}

/// The run constants of `MdLogonAck` (13.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    /// `c_q = 10^-cashDecimals` USDC.
    pub cash_decimals: u32,
    /// The base quantum of `xyz`.
    pub xyz_quantum: Decimal,
}

/// One connection's settings.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Announced in the ack; staleness is three of them.
    pub heartbeat_ms: u32,
    /// Levels per book snapshot part (13.4).
    pub snapshot_part_levels: usize,
    /// The run constants.
    pub run: RunInfo,
}

/// What the server must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Write this frame.
    Send(Vec<u8>),
    /// Subscribe the connection's queue to `feed`; answer with
    /// [`Session::on_subscribed`].
    SubscribeHub {
        /// The token's feed.
        feed: u32,
    },
    /// Ask the hub for its released view of the feed; answer with
    /// [`Session::on_view`].
    View {
        /// The feed.
        feed: u32,
    },
    /// Close the connection.
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitLogon,
    Ready,
    Closed,
}

/// A client request waiting for a view.
#[derive(Debug, Clone)]
struct Request {
    id: u32,
    scope: Scope,
    instruments: Vec<u32>,
    subscribe: bool,
    /// The orders of each level too (ADR 0032).
    orders: bool,
}

/// One snapshot step.
#[derive(Debug, Clone, Copy)]
enum Step {
    Definition(InstrumentId),
    Book(InstrumentId),
    Reference,
    DefinitionsEnd(u32),
}

/// Frames per [`Session::pump`] before the server yields.
pub const PUMP_FRAMES: usize = 64;

/// One connection.
#[derive(Debug)]
pub struct Session {
    cfg: SessionConfig,
    tokens: Arc<Tokens>,
    frames: Frames,
    phase: Phase,
    feed: u32,
    account: Option<AccountId>,
    /// The logon's signed token, for the server to watch (issue #26).
    grant: Option<xynthex_gateway::auth::TokenGrant>,
    /// The last release this connection has passed, `(feedSeq, releaseT)`.
    position: Release,
    /// Subscriptions, each with the release its snapshot came from: a
    /// release at or below it is skipped for that subscription.
    all: Option<u64>,
    definitions: Option<u64>,
    reference: Option<u64>,
    instruments: BTreeMap<InstrumentId, u64>,
    /// The subscription to all asked for the orders of each level.
    orders_all: bool,
    /// The instruments whose subscription asked for them.
    orders: BTreeSet<InstrumentId>,
    /// The release being received.
    release: Vec<Arc<MdMessage>>,
    /// Requests waiting for a view, one at a time.
    pending: VecDeque<Request>,
    asked: bool,
    /// The first request names instruments and the view it got was from
    /// before the feed's first release of the run: asked again at a release
    /// (QA P49).
    awaits_release: bool,
    /// A release passed on this connection.
    released: bool,
    /// The hub took the connection's subscription.
    subscribed: bool,
    /// The snapshot being written and its view.
    job: VecDeque<Step>,
    view: Option<Arc<ViewState>>,
    /// Hub messages held while a snapshot is written.
    held: VecDeque<Arc<MdMessage>>,
    sent_since_tick: bool,
}

/// The S1 number of a name (12.1).
#[must_use]
pub const fn reason(s: S1) -> u16 {
    s.number()
}

impl Session {
    /// A connection before its logon.
    #[must_use]
    pub fn new(cfg: SessionConfig, tokens: Arc<Tokens>) -> Self {
        Self {
            cfg,
            tokens,
            frames: Frames::default(),
            phase: Phase::AwaitLogon,
            feed: 0,
            account: None,
            grant: None,
            position: (0, 0),
            all: None,
            definitions: None,
            reference: None,
            instruments: BTreeMap::new(),
            orders_all: false,
            orders: BTreeSet::new(),
            release: Vec::new(),
            pending: VecDeque::new(),
            asked: false,
            awaits_release: false,
            released: false,
            subscribed: false,
            job: VecDeque::new(),
            view: None,
            held: VecDeque::new(),
            sent_since_tick: false,
        }
    }

    /// The token's account, once logged on.
    #[must_use]
    pub const fn account(&self) -> Option<AccountId> {
        self.account
    }

    /// The logon's token was revoked (issue #26): `MdLogonReject` with
    /// `NotAuthorized` (the one market data message with a reason), then
    /// the close.
    pub fn on_revoked(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        let f = self.frames.logon_reject(reason(S1::NotAuthorized));
        self.send(&mut out, f);
        self.close(&mut out);
        out
    }

    /// The logon's signed token, once logged on with one: the server
    /// watches its revocation (issue #26).
    #[must_use]
    pub const fn grant(&self) -> Option<&xynthex_gateway::auth::TokenGrant> {
        self.grant.as_ref()
    }

    /// The feed, once logged on.
    #[must_use]
    pub const fn feed(&self) -> Option<u32> {
        match self.phase {
            Phase::Ready => Some(self.feed),
            _ => None,
        }
    }

    /// A snapshot is being written, or a view is awaited: hub messages
    /// wait.
    #[must_use]
    pub fn busy(&self) -> bool {
        !self.job.is_empty() || !self.held.is_empty()
    }

    fn send(
        &mut self,
        out: &mut Vec<Action>,
        f: Result<Vec<u8>, ironsbe_core::error::EncodeError>,
    ) {
        match f {
            Ok(f) => {
                self.sent_since_tick = true;
                out.push(Action::Send(f));
            }
            // A frame that does not fit the transport: close, never send
            // a partial view.
            Err(_) => self.close(out),
        }
    }

    fn close(&mut self, out: &mut Vec<Action>) {
        if self.phase != Phase::Closed {
            out.push(Action::Close);
            self.phase = Phase::Closed;
        }
    }

    /// One client frame (already framed by the transport).
    pub fn on_frame(&mut self, frame: &[u8]) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase == Phase::Closed {
            return out;
        }
        if frame.len() < MessageHeader::ENCODED_LENGTH {
            self.close(&mut out);
            return out;
        }
        let header = MessageHeader::wrap(frame, 0);
        match (self.phase, header.template_id) {
            (Phase::AwaitLogon, codec::MdLogonDecoder::TEMPLATE_ID) => self.logon(frame, &mut out),
            (Phase::Ready, codec::SubscribeDecoder::TEMPLATE_ID) => {
                match decode_request(frame, true) {
                    Some(r) => self.request(r, &mut out),
                    None => self.close(&mut out),
                }
            }
            (Phase::Ready, codec::UnsubscribeDecoder::TEMPLATE_ID) => {
                match decode_request(frame, false) {
                    Some(r) => self.request(r, &mut out),
                    None => self.close(&mut out),
                }
            }
            // Anything else before the logon, or a frame that is not a
            // client template: a closed connection (13.5).
            (Phase::AwaitLogon, _) => {
                let f = self.frames.logon_reject(reason(S1::NotAuthorized));
                self.send(&mut out, f);
                self.close(&mut out);
            }
            _ => self.close(&mut out),
        }
        out
    }

    fn logon(&mut self, frame: &[u8], out: &mut Vec<Action>) {
        let token = codec::MdLogonDecoder::decode(frame)
            .ok()
            .and_then(|d| d.token().ok().map(<[u8]>::to_vec));
        let Some(role) = token.as_deref().and_then(|t| self.tokens.role(t)) else {
            let f = self.frames.logon_reject(reason(S1::NotAuthorized));
            self.send(out, f);
            self.close(out);
            return;
        };
        let (feed, account) = match role {
            Role::Account { account, feed } => (feed, Some(account)),
            Role::Operator { feed } => (feed, None),
        };
        self.phase = Phase::Ready;
        self.feed = feed;
        self.account = account;
        self.grant = token.as_deref().and_then(|t| self.tokens.grant(t));
        // The hub subscription first: the ack goes once it is taken, and a
        // refusal is an `MdLogonReject` ([`Self::on_refused`]).
        out.push(Action::SubscribeHub { feed });
    }

    /// The hub's answer to the connection's subscription: the view its
    /// queue starts after. Sends `MdLogonAck`.
    pub fn on_subscribed(&mut self, view: &ViewState) -> Vec<Action> {
        self.position = (view.feed_seq, view.release_t.map_or(0, |t| t.0));
        self.subscribed = true;
        let mut out = Vec::new();
        let run = self.cfg.run.clone();
        let f = self.frames.logon_ack(
            self.feed,
            self.cfg.heartbeat_ms,
            u32::try_from(self.cfg.snapshot_part_levels).unwrap_or(u32::MAX),
            run.cash_decimals,
            run.xyz_quantum,
        );
        self.send(&mut out, f);
        self.next_request(&mut out);
        out
    }

    /// The hub refused the subscription, or did not answer: `MdLogonReject`
    /// with `reason` (an S1 number), then close.
    pub fn on_refused(&mut self, reason: u16) -> Vec<Action> {
        let mut out = Vec::new();
        let f = self.frames.logon_reject(reason);
        self.send(&mut out, f);
        self.close(&mut out);
        out
    }

    /// Requests are applied and acked in their order:
    /// an unsubscribe waits behind a subscribe that waits for its view or
    /// whose snapshot is being written.
    fn request(&mut self, r: Request, out: &mut Vec<Action>) {
        self.pending.push_back(r);
        self.next_request(out);
    }

    /// An unsubscribe needs no view: applied and acked at once.
    fn unsubscribe(&mut self, r: &Request, out: &mut Vec<Action>) {
        match r.scope {
            Scope::Instruments => {
                for i in &r.instruments {
                    self.instruments.remove(&InstrumentId(*i));
                    self.orders.remove(&InstrumentId(*i));
                }
            }
            Scope::All => {
                self.all = None;
                self.orders_all = false;
            }
            Scope::Definitions => self.definitions = None,
            Scope::Reference => self.reference = None,
        }
        let f = self.frames.subscribe_ack(r.id);
        self.send(out, f);
    }

    fn next_request(&mut self, out: &mut Vec<Action>) {
        if !self.subscribed || self.asked || self.awaits_release || !self.job.is_empty() {
            return;
        }
        while let Some(r) = self.pending.front() {
            if r.subscribe {
                self.asked = true;
                out.push(Action::View { feed: self.feed });
                return;
            }
            if let Some(r) = self.pending.pop_front() {
                self.unsubscribe(&r, out);
            }
        }
    }

    /// The hub did not answer the first waiting subscribe's view, or its
    /// request queue was full: that request is
    /// refused `IngressFull`, and the session goes on.
    pub fn on_view_failed(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        self.asked = false;
        if let Some(r) = self.pending.pop_front() {
            let f = self
                .frames
                .subscribe_reject(r.id, reason(S1::IngressFull), 0);
            self.send(&mut out, f);
        }
        self.next_request(&mut out);
        out
    }

    /// The hub's released view for the first waiting subscribe.
    pub fn on_view(&mut self, view: Arc<ViewState>) -> Vec<Action> {
        let mut out = Vec::new();
        self.asked = false;
        // The empty view from before the first release does not say which
        // instruments exist: the request waits, and those after it behind
        // it. A release that passed while the view was on its way is asked
        // for at once.
        if view.release_t.is_none()
            && self
                .pending
                .front()
                .is_some_and(|r| r.scope == Scope::Instruments)
        {
            self.awaits_release = !self.released;
            self.next_request(&mut out);
            return out;
        }
        let Some(r) = self.pending.pop_front() else {
            return out;
        };
        let at = view.feed_seq;
        let known = view.instruments.len();
        if r.orders && matches!(r.scope, Scope::Definitions | Scope::Reference) {
            let f = self
                .frames
                .subscribe_reject(r.id, reason(S1::Unsupported), 0);
            self.send(&mut out, f);
            self.next_request(&mut out);
            return out;
        }
        match r.scope {
            Scope::Instruments => {
                // Bounded by the view (as WS): at most `known + 1`
                // ids read; an unknown one is named; a longer list refused.
                if let Some(bad) = r
                    .instruments
                    .iter()
                    .take(known.saturating_add(1))
                    .find(|i| !view.instruments.contains_key(&InstrumentId(**i)))
                {
                    let f = self
                        .frames
                        .subscribe_reject(r.id, reason(S1::UnknownInstrument), *bad);
                    self.send(&mut out, f);
                    self.next_request(&mut out);
                    return out;
                }
                if r.instruments.len() > known {
                    let f = self
                        .frames
                        .subscribe_reject(r.id, reason(S1::Unsupported), 0);
                    self.send(&mut out, f);
                    self.next_request(&mut out);
                    return out;
                }
                let f = self.frames.subscribe_ack(r.id);
                self.send(&mut out, f);
                let ids: std::collections::BTreeSet<InstrumentId> =
                    r.instruments.iter().map(|i| InstrumentId(*i)).collect();
                for i in ids {
                    self.instruments.insert(i, at);
                    // The last subscribe of an instrument decides.
                    if r.orders {
                        self.orders.insert(i);
                    } else {
                        self.orders.remove(&i);
                    }
                    self.job.push_back(Step::Definition(i));
                    self.job.push_back(Step::Book(i));
                }
            }
            Scope::All | Scope::Definitions => {
                let f = self.frames.subscribe_ack(r.id);
                self.send(&mut out, f);
                let ids: Vec<InstrumentId> = view.instruments.keys().copied().collect();
                if r.scope == Scope::All {
                    self.all = Some(at);
                    self.orders_all = r.orders;
                } else {
                    self.definitions = Some(at);
                }
                for i in &ids {
                    self.job.push_back(Step::Definition(*i));
                }
                if r.scope == Scope::All {
                    for i in ids {
                        self.job.push_back(Step::Book(i));
                    }
                }
                self.job.push_back(Step::DefinitionsEnd(r.id));
            }
            Scope::Reference => {
                let f = self.frames.subscribe_ack(r.id);
                self.send(&mut out, f);
                self.reference = Some(at);
                self.job.push_back(Step::Reference);
            }
        }
        if self.job.is_empty() {
            // Nothing to write: the next request now.
            self.next_request(&mut out);
        } else {
            self.view = Some(view);
        }
        out
    }

    /// Writes the next snapshot frames, about `max` (one book at a time);
    /// then the hub messages held meanwhile and the next request.
    pub fn pump(&mut self, max: usize) -> Vec<Action> {
        let mut out = Vec::new();
        while out.len() < max {
            let Some(step) = self.job.pop_front() else {
                break;
            };
            let Some(view) = self.view.clone() else {
                self.job.clear();
                break;
            };
            let r = (view.feed_seq, view.release_t.map_or(0, |t| t.0));
            match step {
                Step::Definition(i) => {
                    if let Some(v) = view.instruments.get(&i) {
                        let f = self.frames.definition(v, view.def_seq, r.1, r);
                        self.send(&mut out, f);
                    }
                }
                Step::Book(i) => {
                    if let Some(v) = view.instruments.get(&i) {
                        match self.frames.book(i, v, self.cfg.snapshot_part_levels, r) {
                            Ok(parts) => {
                                for p in parts {
                                    self.send(&mut out, Ok(p));
                                }
                            }
                            Err(e) => self.send(&mut out, Err(e)),
                        }
                        if self.wants_orders(i) {
                            let parts = self.frames.book_orders(
                                i,
                                v.inst_seq,
                                v.queues.iter().map(|((s, p), q)| (*s, *p, q)),
                                self.cfg.snapshot_part_levels,
                                r,
                            );
                            self.send_all(&mut out, parts);
                        }
                    }
                }
                Step::Reference => {
                    let f = self.frames.reference(&view, r);
                    self.send(&mut out, f);
                }
                Step::DefinitionsEnd(id) => {
                    let f = self.frames.definitions_end(id, view.def_seq);
                    self.send(&mut out, f);
                }
            }
        }
        if self.job.is_empty() {
            self.view = None;
            while out.len() < max && self.job.is_empty() {
                let Some(m) = self.held.pop_front() else {
                    break;
                };
                out.extend(self.apply_hub(m));
            }
            if self.held.is_empty() {
                self.next_request(&mut out);
            }
        }
        out
    }

    /// Every pending frame at once (tests).
    pub fn pump_all(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        while self.busy() {
            out.extend(self.pump(usize::MAX));
        }
        out
    }

    fn wants_orders(&self, id: InstrumentId) -> bool {
        self.orders_all || self.orders.contains(&id)
    }

    fn send_all(&mut self, out: &mut Vec<Action>, frames: Result<Vec<Vec<u8>>, EncodeError>) {
        match frames {
            Ok(frames) => {
                for f in frames {
                    self.send(out, Ok(f));
                }
            }
            Err(e) => self.send(out, Err(e)),
        }
    }

    /// One message of the hub's stream.
    ///
    /// While the session is busy (a snapshot being written, or messages
    /// still held from one), a new message is held behind the others, so
    /// releases go out in `feedSeq` order (I17).
    pub fn on_hub(&mut self, m: Arc<MdMessage>) -> Vec<Action> {
        if self.phase != Phase::Ready {
            return Vec::new();
        }
        if self.busy() {
            self.held.push_back(m);
            return Vec::new();
        }
        self.apply_hub(m)
    }

    /// One hub message applied now (not busy, or the next held one).
    fn apply_hub(&mut self, m: Arc<MdMessage>) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase != Phase::Ready {
            return out;
        }
        match &*m {
            MdMessage::Sealed { feed_seq, .. } => {
                let f = self.frames.run_ended(*feed_seq);
                self.send(&mut out, f);
                self.close(&mut out);
                return out;
            }
            MdMessage::ReleaseEnd {
                feed_seq,
                release_t,
            } => {
                let r = (*feed_seq, release_t.0);
                let release = std::mem::take(&mut self.release);
                let mut any = false;
                let parts = self.cfg.snapshot_part_levels;
                for m in &release {
                    if self.wants(m, r.0) {
                        any = true;
                        match self.frames.released(m, r, parts) {
                            Ok(fs) => {
                                for f in fs {
                                    self.send(&mut out, Ok(f));
                                }
                            }
                            Err(e) => self.send(&mut out, Err(e)),
                        }
                        if let MdMessage::BookDelta {
                            inst_seq,
                            instrument,
                            levels,
                            queues,
                        } = &**m
                            && self.wants_orders(*instrument)
                        {
                            let levels =
                                levels.iter().zip(queues).map(|((s, p, _), q)| (*s, *p, q));
                            let fs =
                                self.frames
                                    .book_orders(*instrument, *inst_seq, levels, parts, r);
                            self.send_all(&mut out, fs);
                        }
                    }
                }
                if any {
                    match self.frames.released(&m, r, parts) {
                        Ok(fs) => {
                            for f in fs {
                                self.send(&mut out, Ok(f));
                            }
                        }
                        Err(e) => self.send(&mut out, Err(e)),
                    }
                }
                self.position = r;
                self.released = true;
                if std::mem::take(&mut self.awaits_release) {
                    self.next_request(&mut out);
                }
            }
            _ => self.release.push(m),
        }
        out
    }

    /// The heartbeat timer: a `Heartbeat` when nothing was sent since the
    /// last tick (13.4).
    pub fn on_tick(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase == Phase::Ready && !self.sent_since_tick {
            let f = self.frames.heartbeat(self.position);
            self.send(&mut out, f);
        }
        self.sent_since_tick = false;
        out
    }

    fn wants(&self, m: &MdMessage, release: u64) -> bool {
        let after = |from: Option<u64>| from.is_some_and(|f| release > f);
        let instrument = |i: InstrumentId| {
            after(self.all) || self.instruments.get(&i).is_some_and(|f| release > *f)
        };
        match m {
            MdMessage::Definition { spec, .. } => {
                after(self.definitions) || instrument(spec.spec().id)
            }
            MdMessage::Status { instrument: i, .. } => after(self.definitions) || instrument(*i),
            MdMessage::BookDelta { instrument: i, .. } => instrument(*i),
            MdMessage::Trade { trade, .. } => instrument(trade.instrument),
            MdMessage::Mark { mark, .. } => instrument(mark.instrument),
            MdMessage::Funding { funding, .. } => instrument(funding.instrument),
            MdMessage::Index { .. }
            | MdMessage::Forward { .. }
            | MdMessage::Fixing { .. }
            | MdMessage::Settlement { .. } => after(self.reference),
            MdMessage::ReleaseEnd { .. } | MdMessage::Sealed { .. } => false,
        }
    }
}

/// A `Subscribe` or `Unsubscribe`, `None` when it does not decode or names
/// a scope not listed (13.5: closed on market data).
fn decode_request(frame: &[u8], subscribe: bool) -> Option<Request> {
    let (id, scope, ids, orders) = if subscribe {
        let d = codec::SubscribeDecoder::decode(frame).ok()?;
        let ids: Vec<u32> = d
            .instruments()
            .ok()?
            .map(|e| e.map(|e| e.instrument()))
            .collect::<Result<_, _>>()
            .ok()?;
        (d.request_id(), d.scope(), ids, d.orders().unwrap_or(0))
    } else {
        let d = codec::UnsubscribeDecoder::decode(frame).ok()?;
        let ids: Vec<u32> = d
            .instruments()
            .ok()?
            .map(|e| e.map(|e| e.instrument()))
            .collect::<Result<_, _>>()
            .ok()?;
        (d.request_id(), d.scope(), ids, 0)
    };
    Some(Request {
        id,
        scope: Scope::from_wire(scope)?,
        instruments: ids,
        subscribe,
        orders: match orders {
            0 => false,
            1 => true,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logon() -> Vec<u8> {
        let mut b = vec![0u8; 256];
        let mut e = codec::MdLogonEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_token(b"op");
        let n = e.finish().expect("finish");
        b.truncate(n);
        b
    }

    fn request(subscribe: bool, id: u32, scope: Scope) -> Vec<u8> {
        let mut b = vec![0u8; 256];
        let n = if subscribe {
            let mut e = codec::SubscribeEncoder::wrap(&mut b, 0).expect("wrap");
            e.set_request_id(id).set_scope(scope.wire());
            drop(e.instruments_count(0).expect("group"));
            e.finish().expect("finish")
        } else {
            let mut e = codec::UnsubscribeEncoder::wrap(&mut b, 0).expect("wrap");
            e.set_request_id(id).set_scope(scope.wire());
            drop(e.instruments_count(0).expect("group"));
            e.finish().expect("finish")
        };
        b.truncate(n);
        b
    }

    /// ADR 0032: the orders of each level are asked for with `orders`, 0 or
    /// 1; a frame of version 5 or older has no such field and asks for none.
    #[test]
    fn a_subscribe_before_version_6_asks_for_no_orders() {
        let mut f = request(true, 1, Scope::All);
        assert_eq!(decode_request(&f, true).map(|r| r.orders), Some(false));
        f[8 + 5] = 1;
        assert_eq!(decode_request(&f, true).map(|r| r.orders), Some(true));
        f[8 + 5] = 2;
        assert!(decode_request(&f, true).is_none());
        // Its block is one byte shorter: blockLength 5, version 5.
        f.remove(8 + 5);
        f[..2].copy_from_slice(&5_u16.to_le_bytes());
        f[6..8].copy_from_slice(&5_u16.to_le_bytes());
        let r = decode_request(&f, true).expect("an old frame");
        assert_eq!((r.id, r.orders), (1, false));
    }

    fn session() -> Session {
        let tokens = Tokens::new([(b"op".to_vec(), Role::Operator { feed: 1 })]).expect("tokens");
        let mut s = Session::new(
            SessionConfig {
                heartbeat_ms: 1000,
                snapshot_part_levels: 16,
                run: RunInfo {
                    cash_decimals: 6,
                    xyz_quantum: Decimal::new(1, 3),
                },
            },
            Arc::new(tokens),
        );
        let _ = s.on_frame(&logon());
        let _ = s.on_subscribed(&ViewState::default());
        s
    }

    /// `(template, requestId)` of the acks and rejects in `actions`.
    fn answers(actions: &[Action]) -> Vec<(u16, u32)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(f) => {
                    let t = MessageHeader::wrap(f, 0).template_id;
                    match t {
                        6 => Some((t, codec::SubscribeAckDecoder::decode(f).ok()?.request_id())),
                        7 => Some((
                            t,
                            codec::SubscribeRejectDecoder::decode(f).ok()?.request_id(),
                        )),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// The view of a feed that has released, with no instruments.
    fn released_view() -> ViewState {
        ViewState {
            feed_seq: 1,
            release_t: Some(xynthex_types::SimTime(1)),
            ..ViewState::default()
        }
    }

    /// QA P49: at the start of a run the view is empty until the feed's
    /// first release. A subscribe that names instruments waits for it, and
    /// the requests after it behind it, instead of being refused
    /// `UnknownInstrument`; after it, an unknown one is refused.
    #[test]
    fn a_subscribe_before_the_first_release_waits_for_it() {
        let end = |k: u64| {
            Arc::new(MdMessage::ReleaseEnd {
                feed_seq: k,
                release_t: xynthex_types::SimTime(k),
            })
        };
        let named = |id: u32| {
            let mut b = vec![0u8; 256];
            let mut e = codec::SubscribeEncoder::wrap(&mut b, 0).expect("wrap");
            e.set_request_id(id).set_scope(Scope::Instruments.wire());
            {
                let mut g = e.instruments_count(1).expect("group");
                let mut x = g.next_entry().expect("encode").expect("an entry");
                x.set_instrument(77);
            }
            let n = e.finish().expect("finish");
            b.truncate(n);
            b
        };
        let ask = vec![Action::View { feed: 1 }];
        let mut s = session();
        assert_eq!(s.on_frame(&named(1)), ask);
        assert!(s.on_view(Arc::new(ViewState::default())).is_empty());
        assert!(s.on_frame(&request(true, 2, Scope::Reference)).is_empty());
        assert_eq!(s.on_hub(end(1)), ask, "asked again at the release");
        let a = s.on_view(Arc::new(released_view()));
        assert_eq!(answers(&a), vec![(7, 1)], "unknown once released");
        assert_eq!(a.last(), ask.last(), "then the next request");
        // The release passed while the empty view was on its way.
        let mut s = session();
        let _ = s.on_frame(&named(1));
        assert!(s.on_hub(end(1)).is_empty());
        assert_eq!(s.on_view(Arc::new(ViewState::default())), ask);
    }

    /// An unsubscribe sent while its scope's subscribe
    /// waits for its view is applied after it, and acked after it.
    #[test]
    fn requests_are_applied_and_acked_in_order() {
        for scope in [
            Scope::All,
            Scope::Definitions,
            Scope::Reference,
            Scope::Instruments,
        ] {
            let mut s = session();
            let a = s.on_frame(&request(true, 1, scope));
            assert_eq!(a, vec![Action::View { feed: 1 }]);
            // The unsubscribe waits: nothing yet.
            assert!(answers(&s.on_frame(&request(false, 2, scope))).is_empty());
            let mut a = s.on_view(Arc::new(released_view()));
            a.extend(s.pump_all());
            assert_eq!(answers(&a), vec![(6, 1), (6, 2)], "{scope:?}");
            assert_eq!(
                (s.all, s.definitions, s.reference),
                (None, None, None),
                "{scope:?} is unsubscribed"
            );
        }
    }

    /// A view the hub did not give refuses that
    /// subscribe `IngressFull` and the session goes on.
    #[test]
    fn a_failed_view_refuses_the_request_and_keeps_the_session() {
        let mut s = session();
        let _ = s.on_frame(&request(true, 1, Scope::All));
        let a = s.on_view_failed();
        assert_eq!(answers(&a), vec![(7, 1)]);
        let Action::Send(f) = &a[0] else {
            panic!("a frame")
        };
        assert_eq!(
            codec::SubscribeRejectDecoder::decode(f)
                .expect("decode")
                .reason(),
            S1::IngressFull.number()
        );
        assert!(!a.contains(&Action::Close));
        assert_eq!(
            s.on_frame(&request(true, 2, Scope::Reference)),
            vec![Action::View { feed: 1 }]
        );
    }

    /// With the snapshot written but
    /// messages still held, a new release arrives; releases keep their
    /// `feedSeq` order.
    #[test]
    fn probe_held_then_wake_keeps_release_order() {
        use xynthex_types::SimTime;
        let mut s = session();
        let _ = s.on_frame(&request(true, 1, Scope::Reference));
        let _ = s.on_view(Arc::new(ViewState::default()));
        assert!(s.busy());
        let rel = |k: u64| -> Vec<Arc<MdMessage>> {
            vec![
                Arc::new(MdMessage::Index {
                    ref_seq: k,
                    event_t: SimTime(k),
                    index: xynthex_core::reference::IndexEvent {
                        t: SimTime(k),
                        value: Decimal::new(i64::try_from(k).unwrap(), 0),
                        stale: false,
                        stale_count: 0,
                    },
                }),
                Arc::new(MdMessage::ReleaseEnd {
                    feed_seq: k,
                    release_t: SimTime(k),
                }),
            ]
        };
        let mut out = Vec::new();
        for k in 1..=3 {
            for m in rel(k) {
                out.extend(s.on_hub(m));
            }
        }
        // One pump step as the server's busy branch does (small max).
        out.extend(s.pump(2));
        // Then the wake branch, as the biased select ranks it above pump.
        for m in rel(4) {
            out.extend(s.on_hub(m));
        }
        out.extend(s.pump_all());
        let seqs: Vec<u64> = out
            .iter()
            .filter_map(|a| match a {
                Action::Send(f) if MessageHeader::wrap(f, 0).template_id == 20 => {
                    Some(u64::from_le_bytes(f[8..16].try_into().unwrap()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(seqs, vec![1, 2, 3, 4], "ReleaseEnd feedSeq order");
    }
}
