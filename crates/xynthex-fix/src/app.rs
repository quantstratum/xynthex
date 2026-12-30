//! The IronFix application of the FIX edge: the Logon checks and the open
//! (`docs/design/gateway.md` 12.3).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ironfix_core::message::RawMessage;
use ironfix_engine::{
    Application, CloseReason as FixClose, OutboundMessage, RejectReason, SessionId,
};
use ironfix_session::heartbeat::MAX_HEARTBEAT_INTERVAL_SECS;
use xynthex_core::orders::OrderCommand;
use xynthex_core::router::InstrumentStatus;
use xynthex_core::sessions::{CloseReason, OpenReject};
use xynthex_core::triggers::TriggerCommand;
use xynthex_driver::scheduler::PushError;
use xynthex_gateway::auth::{Credentials, SignedTokenVerifier, now_unix_secs};
use xynthex_gateway::edge_limits::RateLimiter;
use xynthex_gateway::feeds::{MdMessage, SubscribeRefused, ViewState};
use xynthex_gateway::outbound::Outbound;
use xynthex_gateway::registry::{GatewaySession, LogonOutcome, LogonRefused, Registry};
use xynthex_gateway::reports::SessionCommand;
use xynthex_types::{AccountId, InstrumentId, ValidatedSpec};

use crate::inbound::{EdgeS1, Listed, OwnOrders, SessionCx, command};
use crate::outbound::{Report, business_reject, business_reject_text, render_edge_reject};

use crate::dictionary::{
    ACCOUNT_REPORT_REQ_ID, CANCEL_ON_DISCONNECT, CASH_DECIMALS, FROM_ACCOUNT_SEQ, XYZ_QUANTUM,
};
use crate::edge::FixConfig;
use crate::pace::Pace;

/// FIX tags read from the Logon.
const MSG_SEQ_NUM: u32 = 34;

/// The `U1` requests a session may have accepted and unanswered at once:
/// one served and one pending (12.8).
pub(crate) const RECOVERIES: usize = 2;
const HEART_BT_INT: u32 = 108;
const RESET_SEQ_NUM_FLAG: u32 = 141;
const USERNAME: u32 = 553;
const PASSWORD: u32 = 554;

/// The S1 reason names a refused client reads in `Logout (5)` `Text (58)`
/// (gateway.md 12.1).
pub(crate) mod s1 {
    pub const NOT_AUTHORIZED: &str = "NotAuthorized";
    pub const UNSUPPORTED: &str = "Unsupported";
    pub const SESSION_LIMIT: &str = "SessionLimit";
    pub const INGRESS_FULL: &str = "IngressFull";
    pub const RUN_ENDED: &str = "RunEnded";
    /// Another logon of the account took its session over (5.2 step 2a).
    pub const SESSION_TAKEN_OVER: &str = "SessionTakenOver";
    pub const UNKNOWN_ACCOUNT: &str = "UnknownAccount";
    pub const NOT_EXTERNAL: &str = "NotExternal";
}

/// A live FIX session's shared state: the connection task and the engine's
/// dispatcher task (`from_app`) both use it.
#[derive(Debug)]
pub(crate) struct Live {
    /// The gateway session (commands, the close).
    pub(crate) gateway: GatewaySession,
    /// The session's own orders by `ClOrdId` (S5), from its `Accepted`
    /// records.
    pub(crate) orders: Mutex<OwnOrders>,
    /// Edge rejects for the connection task to write.
    pub(crate) outbox: tokio::sync::mpsc::UnboundedSender<Report>,
    /// Woken by the hub when the session's report queue has records.
    pub(crate) wake: Arc<tokio::sync::Notify>,
    /// The instruments of the account's feed this session has learnt. It
    /// only grows (an instrument never leaves a released view) and is
    /// refreshed from the hub on a miss.
    pub(crate) catalog: Mutex<BTreeMap<InstrumentId, Listed>>,
    /// `U1` requests (12.8) for the connection task, in arrival order:
    /// `AccountReportReqID` and `FromAccountSeq`.
    pub(crate) replays: Mutex<std::collections::VecDeque<(String, u64)>>,
    /// `U1` requests accepted and not yet answered to their end `U2`: at
    /// most [`RECOVERIES`] (one served, one pending).
    pub(crate) recoveries: std::sync::atomic::AtomicUsize,
    /// `x` requests (12.5) for the connection task, in arrival order: a
    /// request, or the `SecurityReqID` and the `Text` of its refusal.
    pub(crate) lists: Mutex<std::collections::VecDeque<crate::definitions::ListRequest>>,
    /// `x` requests accepted and not yet answered: at most [`LIST_ASKS`]
    /// (one served, one pending).
    pub(crate) list_asks: std::sync::atomic::AtomicUsize,
    /// The last `SecurityResponseID (322)` given to a `y` of the session.
    pub(crate) responses: std::sync::atomic::AtomicU64,
    /// The connection's client address for the order entry limits (issue
    /// #27): `None` when it cannot be known.
    pub(crate) client: Option<std::net::IpAddr>,
    /// The logon's signed token, watched: its revocation wakes the
    /// connection task, which logs the session out (issue #26).
    pub(crate) revocation: Option<xynthex_gateway::auth::RevocationWatch>,
    /// The pace of the connection's reads: `from_app` counts its answers.
    pub(crate) pace: Arc<Pace>,
}

/// The `x` requests a session may have accepted and unanswered at once.
pub(crate) const LIST_ASKS: usize = 2;

impl Live {
    /// The next `SecurityResponseID` of the session.
    pub(crate) fn next_response(&self) -> u64 {
        self.responses
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1
    }
}

/// The connection task's context (12.3): `from_admin` stores the accepted
/// session here, and only the task that owns the context reads it.
#[derive(Debug, Default)]
pub(crate) struct Context {
    /// The connection's TCP peer, when the accept loop knows it.
    pub(crate) peer: Option<std::net::IpAddr>,
    /// The pace of the connection's reads.
    pub(crate) pace: Arc<Pace>,
    pub(crate) opened: Option<GatewaySession>,
    pub(crate) live: Option<(Arc<Live>, tokio::sync::mpsc::UnboundedReceiver<Report>)>,
}

/// The released view of a feed (gateway.md 6.2): the FIX edge reads it to
/// identify instruments (S2) and to render their names and ticks.
pub trait ViewSource: Send + Sync {
    /// The instruments of feed `feed`'s released view. Called off the async
    /// workers; it may block briefly.
    fn listed(&self, feed: u32) -> Listing;

    /// Every instrument of feed `feed`'s released view with its status
    /// (12.5, a snapshot `y`). The default gives no answer.
    fn definitions(&self, feed: u32) -> Definitions {
        let _ = feed;
        Definitions::NoAnswer
    }

    /// Subscribes `queue` to feed `feed` and returns the released view the
    /// subscription starts from (12.5, `263 = 1`). The default gives no
    /// answer and subscribes nothing.
    fn subscribe(&self, feed: u32, queue: Outbound<Arc<MdMessage>>) -> Definitions {
        let _ = (feed, queue);
        Definitions::NoAnswer
    }
}

/// The catalog entry of an instrument.
pub(crate) fn listed_of(spec: &xynthex_types::InstrumentSpec) -> Listed {
    Listed {
        id: spec.id,
        symbol: spec.symbol.clone(),
        tick: spec.tick,
    }
}

/// A [`ViewSource`]'s answer for definitions, as [`Listing`].
#[derive(Debug, Clone)]
pub enum Definitions {
    /// The feed's released instruments and their statuses, in id order.
    Released(Vec<(ValidatedSpec, InstrumentStatus)>),
    /// The hub answered: no such feed.
    UnknownFeed,
    /// No answer within the bound.
    NoAnswer,
    /// The feed has its most subscribers (`SubscribeRefused::Full`): a
    /// definitions subscription is a full feed subscriber (12.5).
    Full,
}

impl Definitions {
    /// The definitions of a released view.
    #[must_use]
    pub fn of(view: &ViewState) -> Self {
        Self::Released(
            view.instruments
                .values()
                .map(|i| (i.spec.clone(), i.status))
                .collect(),
        )
    }
}

/// A [`ViewSource`]'s answer: a view, an answer that
/// the feed is unknown, or no answer at all (the hub slow or gone), which
/// must never be read as "no such instrument".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    /// The feed's released instruments.
    Released(BTreeMap<InstrumentId, Listed>),
    /// The hub answered: no such feed.
    UnknownFeed,
    /// No answer within the bound, or nothing released yet in the run.
    NoAnswer,
}

/// The production source: the hub's released view of the feed, asked with
/// `HubRequest::View` and answered within one wall second (none if the hub
/// is gone or slow: the instrument is then unknown, as for an unknown
/// feed).
impl<O: Send + Sync> ViewSource for xynthex_gateway::hub::RequestSender<O> {
    fn listed(&self, feed: u32) -> Listing {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        if self
            .try_send(xynthex_gateway::hub::HubRequest::View { feed, reply })
            .is_err()
        {
            return Listing::NoAnswer;
        }
        let view = match answer.recv_timeout(std::time::Duration::from_secs(1)) {
            // Before the feed's first release of the run the view is empty
            // and says nothing about which instruments exist (QA P49).
            Ok(Some(view)) if view.release_t.is_none() => return Listing::NoAnswer,
            Ok(Some(view)) => view,
            Ok(None) => return Listing::UnknownFeed,
            Err(_) => return Listing::NoAnswer,
        };
        Listing::Released(
            view.instruments
                .iter()
                .map(|(id, i)| {
                    let spec = i.spec.spec();
                    (
                        *id,
                        Listed {
                            id: *id,
                            symbol: spec.symbol.clone(),
                            tick: spec.tick,
                        },
                    )
                })
                .collect(),
        )
    }

    fn definitions(&self, feed: u32) -> Definitions {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        if self
            .try_send(xynthex_gateway::hub::HubRequest::View { feed, reply })
            .is_err()
        {
            return Definitions::NoAnswer;
        }
        match answer.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(Some(view)) if view.release_t.is_none() => Definitions::NoAnswer,
            Ok(Some(view)) => Definitions::of(&view),
            Ok(None) => Definitions::UnknownFeed,
            Err(_) => Definitions::NoAnswer,
        }
    }

    fn subscribe(&self, feed: u32, queue: Outbound<Arc<MdMessage>>) -> Definitions {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        if self
            .try_send(xynthex_gateway::hub::HubRequest::Subscribe { feed, queue, reply })
            .is_err()
        {
            return Definitions::NoAnswer;
        }
        match answer.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(Ok(view)) => Definitions::of(&view),
            Ok(Err(SubscribeRefused::UnknownFeed)) => Definitions::UnknownFeed,
            Ok(Err(SubscribeRefused::Full)) => Definitions::Full,
            Err(_) => Definitions::NoAnswer,
        }
    }
}

impl ViewSource for BTreeMap<InstrumentId, Listed> {
    fn listed(&self, _feed: u32) -> Listing {
        Listing::Released(self.clone())
    }
}

tokio::task_local! {
    pub(crate) static CONNECTION: RefCell<Context>;
}

/// The FIX edge's IronFix application.
pub struct FixApp {
    registry: Arc<Registry>,
    credentials: Arc<Credentials>,
    signed_verifier: Option<SignedTokenVerifier>,
    config: Arc<FixConfig>,
    views: Arc<dyn ViewSource>,
    /// Live sessions by the client's CompID (unique per live session: the
    /// engine admits one connection per CompID pair).
    live: Mutex<BTreeMap<String, Arc<Live>>>,
    /// `AdlClose` records not rendered for a missing position side (a hub
    /// defect), for `diag/`.
    pub(crate) adl_without_side: std::sync::atomic::AtomicU64,
    /// The run's rate limiter (issue #27), once set: order entry (`D`,
    /// `F`, `G`) takes a token per message.
    pub(crate) limiter: std::sync::OnceLock<RateLimiter>,
}

impl std::fmt::Debug for FixApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixApp").finish_non_exhaustive()
    }
}

impl FixApp {
    /// True once the run has ended for the gateway.
    pub(crate) fn run_ended(&self) -> bool {
        self.registry.is_ended()
    }

    /// The run's cash decimals (`CashDecimals (20017)`).
    pub(crate) fn cash_decimals(&self) -> u32 {
        self.config.cash_decimals
    }

    /// The application over the registry, the configured secrets and the
    /// edge's configuration.
    #[must_use]
    pub fn new(
        registry: Arc<Registry>,
        credentials: Arc<Credentials>,
        config: Arc<FixConfig>,
        views: Arc<dyn ViewSource>,
    ) -> Self {
        Self {
            registry,
            credentials,
            signed_verifier: None,
            config,
            views,
            live: Mutex::new(BTreeMap::new()),
            adl_without_side: std::sync::atomic::AtomicU64::new(0),
            limiter: std::sync::OnceLock::new(),
        }
    }

    /// Enables Ed25519 signed bearer token authentication and dynamic
    /// `SenderCompID` acceptance (ADR 0019).
    #[must_use]
    pub fn with_signed_verifier(mut self, verifier: SignedTokenVerifier) -> Self {
        self.signed_verifier = Some(verifier);
        self
    }

    /// True when dynamic `SenderCompID`s are permitted via signed token logon.
    #[must_use]
    pub(crate) fn allows_dynamic_comp_ids(&self) -> bool {
        self.signed_verifier.is_some()
    }

    fn client_comp_id<'a>(&self, session_id: &'a SessionId) -> &'a str {
        if session_id.sender_comp_id == self.config.target_comp_id {
            &session_id.target_comp_id
        } else {
            &session_id.sender_comp_id
        }
    }

    fn live_of(&self, session_id: &SessionId) -> Option<Arc<Live>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(self.client_comp_id(session_id))
            .cloned()
    }

    /// The connection ended: forget its live state.
    pub(crate) fn forget(&self, session_id: &SessionId, live: &Live) {
        let key = self.client_comp_id(session_id).to_owned();
        let mut map = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(&key)
            .is_some_and(|l| std::ptr::eq(Arc::as_ptr(l), live))
        {
            map.remove(&key);
        }
    }

    /// Refreshes the session's catalog from the account's feed. `true`
    /// when the hub answered (a view, or no such feed), `false` when it did
    /// not: only an answer makes an instrument unknown.
    pub(crate) async fn refresh(&self, live: &Live) -> bool {
        let Some(feed) = self
            .registry
            .account(live.gateway.account())
            .map(|a| a.feed.0)
        else {
            return true;
        };
        let views = Arc::clone(&self.views);
        let listing = tokio::task::spawn_blocking(move || views.listed(feed))
            .await
            .unwrap_or(Listing::NoAnswer);
        match listing {
            Listing::Released(view) => {
                live.catalog
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(view);
                true
            }
            Listing::UnknownFeed => true,
            Listing::NoAnswer => false,
        }
    }

    /// The definitions of the account's feed (12.5); an account with no feed
    /// has none.
    pub(crate) async fn definitions(&self, live: &Live) -> Definitions {
        let Some(feed) = self
            .registry
            .account(live.gateway.account())
            .map(|a| a.feed.0)
        else {
            return Definitions::UnknownFeed;
        };
        let views = Arc::clone(&self.views);
        let answer = tokio::task::spawn_blocking(move || views.definitions(feed))
            .await
            .unwrap_or(Definitions::NoAnswer);
        self.learn(live, &answer);
        answer
    }

    /// Subscribes `queue` to the account's feed (12.5, `263 = 1`).
    pub(crate) async fn subscribe(
        &self,
        live: &Live,
        queue: Outbound<Arc<MdMessage>>,
    ) -> Definitions {
        let Some(feed) = self
            .registry
            .account(live.gateway.account())
            .map(|a| a.feed.0)
        else {
            return Definitions::UnknownFeed;
        };
        let views = Arc::clone(&self.views);
        let answer = tokio::task::spawn_blocking(move || views.subscribe(feed, queue))
            .await
            .unwrap_or(Definitions::NoAnswer);
        self.learn(live, &answer);
        answer
    }

    /// Definitions the session saw enter its catalog (it only grows).
    fn learn(&self, live: &Live, answer: &Definitions) {
        if let Definitions::Released(defs) = answer {
            let mut catalog = live
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (spec, _) in defs {
                let s = spec.spec();
                catalog.insert(s.id, listed_of(s));
            }
        }
    }

    /// A copy of the session's catalog.
    pub(crate) fn catalog_of(live: &Live) -> BTreeMap<InstrumentId, Listed> {
        live.catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// One inbound application message: D, F or G to one command, or an
    /// edge reject written back; any other type is answered by `j`.
    async fn on_app(&self, message: &RawMessage<'_>, session_id: &SessionId) {
        let Some(live) = self.live_of(session_id) else {
            return;
        };
        let msg_type = message.msg_type().as_str().to_owned();
        let seq: u64 = message
            .get_field_str(MSG_SEQ_NUM)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let owner = live.gateway.id().0;
        if msg_type == "x" {
            let ask = crate::definitions::list_request(
                message.get_field_str(320),
                message.get_field_str(559),
                message.get_field_str(263),
            );
            // Read first; then, as for `U1`, one served and one pending;
            // the rest is refused at once.
            let room = || {
                live.list_asks
                    .try_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |n| (n < LIST_ASKS).then_some(n + 1),
                    )
                    .is_ok()
            };
            match ask {
                Ok(req) if room() => {
                    live.lists
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back(req);
                    live.wake.notify_one();
                }
                Ok(req) => {
                    let text = xynthex_gateway::s1::Reason {
                        name: xynthex_gateway::s1::S1::SessionLimit,
                        suffix: Some("definitions".into()),
                    }
                    .text();
                    let _ = live.outbox.send(crate::definitions::security_list_refused(
                        &req.req_id,
                        live.next_response(),
                        &text,
                    ));
                }
                Err((req, text)) => {
                    let _ = live.outbox.send(crate::definitions::security_list_refused(
                        &req,
                        live.next_response(),
                        text,
                    ));
                }
            }
            return;
        }
        if msg_type == "U1" {
            // 12.8: the engine's validation has checked that both fields
            // are present and that `FromAccountSeq` is a sequence number.
            let req = message.get_field_str(ACCOUNT_REPORT_REQ_ID);
            let from = message
                .get_field_str(FROM_ACCOUNT_SEQ)
                .and_then(|v| v.parse::<u64>().ok());
            let room = || {
                live.recoveries
                    .try_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |n| (n < RECOVERIES).then_some(n + 1),
                    )
                    .is_ok()
            };
            // Validated first, then the slot: an
            // unreadable request takes no slot.
            match (req, from) {
                (Some(req), Some(_)) if !req.is_empty() && !room() => {
                    // 12.8: a third request while one is served and one
                    // waits is refused, never queued (`U1` does not pass
                    // ingress, so its queue is bounded here).
                    let text = xynthex_gateway::s1::Reason {
                        name: xynthex_gateway::s1::S1::SessionLimit,
                        suffix: Some("recovery".into()),
                    }
                    .text();
                    let _ = live
                        .outbox
                        .send(business_reject_text(seq, &msg_type, &text));
                }
                (Some(req), Some(from)) if !req.is_empty() => {
                    live.replays
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back((req.to_owned(), from.max(1)));
                    live.wake.notify_one();
                }
                _ => {
                    let _ = live
                        .outbox
                        .send(business_reject(seq, &msg_type, EdgeS1::Unsupported));
                }
            }
            return;
        }
        if !matches!(msg_type.as_str(), "D" | "F" | "G" | "q") {
            let _ = live
                .outbox
                .send(business_reject(seq, &msg_type, EdgeS1::Unsupported));
            return;
        }
        // The order entry limits (issue #27), before anything else is
        // decided: every D, F and G counts, valid or not. Over a limit the
        // message is answered as an edge reject: `8` or `9` with
        // `Text (58)` `RateLimited` (OrdRejReason / CxlRejReason 99).
        if let Some(limiter) = self.limiter.get()
            && limiter
                .order_entry(live.gateway.account(), live.client)
                .is_err()
        {
            let rejected = crate::inbound::Rejected {
                s1: EdgeS1::RateLimited,
                msg_type: msg_type.as_str().into(),
                cl_ord_id: message.get_field_str(11).map(str::to_owned),
                orig_cl_ord_id: message.get_field_str(41).map(str::to_owned),
                order_id: message.get_field_str(37).map(str::to_owned),
                echo: crate::inbound::echo(message),
            };
            let _ = live.outbox.send(render_edge_reject(&rejected, owner, seq));
            return;
        }
        let decide = |catalog: &BTreeMap<InstrumentId, Listed>| {
            let orders = live
                .orders
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cx = SessionCx {
                session: live.gateway.id(),
                account: live.gateway.account(),
                orders: &orders,
            };
            command(&msg_type, message, &cx, catalog)
        };
        let mut decided = decide(&Self::catalog_of(&live));
        // A miss refreshes the catalog once; the instrument is unknown only
        // if the hub answered. Without an answer the message is refused as
        // `IngressFull` (the venue could not be asked; the client may send
        // it again), never as `UnknownInstrument`.
        if matches!(&decided, Err(r) if r.s1 == EdgeS1::UnknownInstrument) {
            let answered = self.refresh(&live).await;
            decided = decide(&Self::catalog_of(&live));
            if let Err(r) = &mut decided
                && r.s1 == EdgeS1::UnknownInstrument
                && !answered
            {
                r.s1 = EdgeS1::IngressFull;
            }
        }
        match decided {
            Ok((cmd, request_ref)) => {
                // A `D`'s or `G`'s `ClOrdID` is reserved until the core
                // answers; one session's messages are
                // decided in order, so nothing comes between.
                let reserved = match &cmd {
                    SessionCommand::Order(OrderCommand::New(_) | OrderCommand::Replace(_))
                    | SessionCommand::Trigger(TriggerCommand::Place(_)) => {
                        crate::inbound::ids_of(&request_ref)
                            .0
                            .and_then(|c| crate::numbers::cl_ord_id(&c))
                    }
                    _ => None,
                };
                if let Some(name) = reserved {
                    let mut orders = live
                        .orders
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    orders.reserve(name);
                    match &cmd {
                        SessionCommand::Order(OrderCommand::New(n)) => orders.ask(name, n.flags),
                        SessionCommand::Trigger(TriggerCommand::Place(p)) => orders.ask(
                            name,
                            xynthex_core::orders::OrderFlags {
                                post_only: false,
                                reduce_only: p.reduce_only,
                                leg: p.leg,
                                display: None,
                            },
                        ),
                        _ => {}
                    }
                }
                let pushed = match cmd {
                    SessionCommand::Order(cmd) => live.gateway.command(cmd, request_ref),
                    SessionCommand::Trigger(cmd) => live.gateway.trigger(cmd, request_ref),
                    // No FIX message sets the mode (ADR 0028); `command`
                    // never decides one.
                    SessionCommand::PositionMode { hedge } => {
                        live.gateway.position_mode(hedge, request_ref)
                    }
                };
                if let Err(e) = pushed {
                    if let Some(name) = reserved {
                        live.orders
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .release(&name);
                    }
                    let s1 = match e {
                        PushError::Closed => EdgeS1::RunEnded,
                        // Its close is taken: sending again cannot help.
                        PushError::Producer => EdgeS1::SessionNotOpen,
                        _ => EdgeS1::IngressFull,
                    };
                    let rejected = crate::inbound::Rejected {
                        s1,
                        msg_type: msg_type.as_str().into(),
                        cl_ord_id: message.get_field_str(11).map(str::to_owned),
                        orig_cl_ord_id: message.get_field_str(41).map(str::to_owned),
                        order_id: message.get_field_str(37).map(str::to_owned),
                        echo: crate::inbound::echo(message),
                    };
                    let _ = live.outbox.send(render_edge_reject(&rejected, owner, seq));
                }
            }
            Err(rejected) => {
                let _ = live.outbox.send(render_edge_reject(&rejected, owner, seq));
            }
        }
    }

    /// The account a session's counterparty CompID is declared for.
    fn account_of(&self, session_id: &SessionId) -> Option<AccountId> {
        let theirs = if session_id.sender_comp_id == self.config.target_comp_id {
            &session_id.target_comp_id
        } else {
            &session_id.sender_comp_id
        };
        self.config.account_of(theirs)
    }

    /// True when `sender` is a CompID an account opened during the run may
    /// log on with (issue #28): `ACC<account>`, or `ACC<account>-<n>` for
    /// its session `n` (2 up to its interactive sessions: the REST slot of
    /// ADR 0022 is no FIX session).
    fn dynamic_comp_id_of(&self, sender: &str, account: AccountId) -> bool {
        let base = format!("ACC{}", account.0);
        let Some(rest) = sender.strip_prefix(&base) else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        let max = self.registry.interactive_sessions(account);
        rest.strip_prefix('-')
            .filter(|n| !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (2..=max).contains(&n))
    }

    /// The CompIDs `account` may log on with, for a refused Logon's text:
    /// with signed tokens `ACC<account>` (and the further sessions'
    /// suffixes) first, then its declared ones.
    fn expected_comp_ids(&self, account: AccountId) -> String {
        let declared: Vec<&str> = self
            .config
            .comp_ids
            .iter()
            .filter(|(_, a)| **a == account)
            .map(|(c, _)| c.as_str())
            .collect();
        if self.signed_verifier.is_none() {
            return declared.join(" or ");
        }
        let base = format!("ACC{}", account.0);
        let dynamic = match self.registry.interactive_sessions(account) {
            0 | 1 => base.clone(),
            2 => format!("{base} (or {base}-2)"),
            max => format!("{base} (or {base}-2 to {base}-{max})"),
        };
        std::iter::once(dynamic.as_str())
            .chain(declared.into_iter().filter(|c| *c != base))
            .collect::<Vec<_>>()
            .join(" or ")
    }

    /// The Logon checks and the open. `Ok(session)` once the core opened
    /// it; `Err(text)` with the S1 name otherwise.
    async fn logon(
        &self,
        raw: &RawMessage<'_>,
        session_id: &SessionId,
    ) -> Result<GatewaySession, Cow<'static, str>> {
        // Before any push (12.3): a reset Logon numbered 1 with a bounded
        // heartbeat interval.
        if raw.get_field_str(RESET_SEQ_NUM_FLAG) != Some("Y")
            || raw.get_field_str(MSG_SEQ_NUM) != Some("1")
        {
            return Err(s1::UNSUPPORTED.into());
        }
        let heartbeat = raw
            .get_field_str(HEART_BT_INT)
            .and_then(|v| v.parse::<u64>().ok());
        // 0 means "do not heartbeat": such a session would have no
        // dead-peer detection and keep its slot and resting orders on a
        // half-open connection (review M1).
        let max = self
            .config
            .max_heartbeat_secs
            .min(MAX_HEARTBEAT_INTERVAL_SECS);
        if heartbeat.is_none_or(|h| h == 0 || h > max) {
            return Err(s1::UNSUPPORTED.into());
        }
        // Authentication (issue #28): the named account proves itself with
        // its signed token or its configured secret, then the SenderCompID
        // must be one of that account's: a declared CompID of the account,
        // or, with signed tokens (accounts opened during the run), ACC and
        // the account id (ACC<account>-<n> for session n of an account with
        // several). Any other is refused with a Logout naming the expected
        // value; a failed authentication names nothing.
        let named = raw
            .get_field_str(USERNAME)
            .and_then(|u| u.parse::<u32>().ok())
            .map(AccountId)
            .ok_or(s1::NOT_AUTHORIZED)?;
        let password = raw.get_field_str(PASSWORD).ok_or(s1::NOT_AUTHORIZED)?;
        // A signed token's grant is kept for the session's revocation watch
        // (issue #26).
        let signed = self
            .signed_verifier
            .as_ref()
            .and_then(|v| v.authenticate_grant(named, password, now_unix_secs()));
        let by_token = signed.is_some();
        let (auth, grant) = match signed {
            Some((auth, grant)) => (auth, Some(grant)),
            None => (
                self.credentials
                    .authenticate(named, password.as_bytes())
                    .ok_or(s1::NOT_AUTHORIZED)?,
                None,
            ),
        };
        let sender = self.client_comp_id(session_id);
        let allowed = match self.account_of(session_id) {
            Some(declared) => declared == named,
            None => by_token && self.dynamic_comp_id_of(sender, named),
        };
        if !allowed {
            return Err(format!(
                "{}:SenderCompID must be {}",
                s1::NOT_AUTHORIZED,
                self.expected_comp_ids(named)
            )
            .into());
        }
        let cancel_on_disconnect = match raw.get_field_str(CANCEL_ON_DISCONNECT) {
            Some("Y") => Some(true),
            Some("N") => Some(false),
            Some(_) => return Err(s1::UNSUPPORTED.into()),
            None => None,
        };
        // The client address for the order entry limits: the connection's
        // peer, when it is a client and not a proxy (issue #27).
        let client = CONNECTION
            .try_with(|c| c.borrow().peer)
            .ok()
            .flatten()
            .zip(self.limiter.get())
            .and_then(|(peer, limiter)| limiter.client_ip(peer, None));
        // The registry counts the session and pushes the open.
        let wake = Arc::new(tokio::sync::Notify::new());
        let waker = Arc::clone(&wake);
        let pending = self
            .registry
            .logon_with(auth, cancel_on_disconnect, move || waker.notify_one())
            .map_err(|r| match r {
                LogonRefused::SessionLimit => s1::SESSION_LIMIT,
                LogonRefused::IngressFull => s1::INGRESS_FULL,
                LogonRefused::Closed => s1::RUN_ENDED,
            })?;
        // The pairing, bounded by open_wait, waited for off the async
        // workers. On expiry the pending open is dropped: a dead pending
        // open, which the registry closes if the core opens it (gateway.md
        // 5.2 step 8).
        let open_wait = self.config.open_wait;
        let waited = tokio::task::spawn_blocking(move || pending.wait_timeout(open_wait))
            .await
            .map_err(|_| s1::RUN_ENDED)?;
        let outcome = match waited {
            Ok(outcome) => outcome,
            Err(pending) => {
                drop(pending);
                return Err(if self.registry.is_ended() {
                    s1::RUN_ENDED
                } else {
                    s1::SESSION_LIMIT
                }
                .into());
            }
        };
        match outcome {
            LogonOutcome::Opened(session) => {
                let (outbox, inbox) = tokio::sync::mpsc::unbounded_channel();
                let revocation = self.signed_verifier.as_ref().zip(grant).map(|(v, g)| {
                    let wake = Arc::clone(&wake);
                    v.watch(g, move || wake.notify_one())
                });
                let live = Arc::new(Live {
                    gateway: session.clone(),
                    orders: Mutex::new(OwnOrders::default()),
                    outbox,
                    wake,
                    catalog: Mutex::new(BTreeMap::new()),
                    replays: Mutex::new(std::collections::VecDeque::new()),
                    recoveries: std::sync::atomic::AtomicUsize::new(0),
                    lists: Mutex::new(std::collections::VecDeque::new()),
                    list_asks: std::sync::atomic::AtomicUsize::new(0),
                    responses: std::sync::atomic::AtomicU64::new(0),
                    client,
                    revocation,
                    pace: CONNECTION
                        .try_with(|c| Arc::clone(&c.borrow().pace))
                        .unwrap_or_default(),
                });
                self.live
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        self.client_comp_id(session_id).to_owned(),
                        Arc::clone(&live),
                    );
                let _ = CONNECTION.try_with(|c| c.borrow_mut().live = Some((live, inbox)));
                Ok(session)
            }
            LogonOutcome::Rejected(reject) => Err(match reject {
                OpenReject::UnknownAccount => s1::UNKNOWN_ACCOUNT,
                OpenReject::NotExternal => s1::NOT_EXTERNAL,
                OpenReject::SessionLimit => s1::SESSION_LIMIT,
            }
            .into()),
            LogonOutcome::RunEnded => Err(s1::RUN_ENDED.into()),
        }
    }
}

/// The `CloseReason` of the record for an IronFix close (12.3).
#[must_use]
pub fn close_reason_of(reason: Option<&FixClose>) -> CloseReason {
    match reason {
        Some(FixClose::PeerLogout { .. } | FixClose::LocalLogout { .. }) => CloseReason::Logout,
        Some(FixClose::HeartbeatTimeout { .. }) => CloseReason::HeartbeatTimeout,
        _ => CloseReason::Disconnect,
    }
}

const SENDING_TIME: u32 = 52;
const POSS_DUP_FLAG: u32 = 43;
const TEST_REQ_ID: u32 = 112;
const ORIG_SENDING_TIME: u32 = 122;

/// `SessionRejectReason (373)`: a required tag is missing.
const REQUIRED_TAG_MISSING: u32 = 1;
/// `SessionRejectReason (373)`: a tag has no value.
const TAG_WITHOUT_VALUE: u32 = 4;
/// `SessionRejectReason (373)`: a `SendingTime` accuracy problem.
const SENDING_TIME_ACCURACY: u32 = 10;

/// Refuses a `TestRequest (1)` with no `TestReqID (112)`: the engine would
/// answer a Heartbeat that names no request (QA P27).
fn test_request_id(message: &RawMessage<'_>) -> Result<(), RejectReason> {
    if message.msg_type().as_str() != "1" {
        return Ok(());
    }
    let (code, text) = match message.get_field_str(TEST_REQ_ID) {
        None => (REQUIRED_TAG_MISSING, "required tag missing"),
        Some("") => (TAG_WITHOUT_VALUE, "tag specified without a value"),
        Some(_) => return Ok(()),
    };
    Err(RejectReason::new(code, text).with_ref_tag(TEST_REQ_ID))
}

/// Refuses an application message that says it may be a duplicate
/// (`PossDupFlag (43)` `Y`) without the time it was first sent
/// (`OrigSendingTime (122)`), or with one after its `SendingTime (52)` (QA
/// P27). One below the expected number never comes here: the engine drops it.
fn possible_duplicate(message: &RawMessage<'_>) -> Result<(), RejectReason> {
    if message.get_field_str(POSS_DUP_FLAG) != Some("Y") {
        return Ok(());
    }
    // `YYYYMMDD-HH:MM:SS[.fraction]` sorts as text without the fraction's
    // trailing zeros.
    let time = |tag| {
        message.get_field_str(tag).map(|v| {
            if v.contains('.') {
                v.trim_end_matches('0').trim_end_matches('.')
            } else {
                v
            }
        })
    };
    let (code, text) = match (time(ORIG_SENDING_TIME), time(SENDING_TIME)) {
        (None, _) => (REQUIRED_TAG_MISSING, "required tag missing"),
        (Some(first), Some(now)) if first > now => (
            SENDING_TIME_ACCURACY,
            "OrigSendingTime is after SendingTime",
        ),
        _ => return Ok(()),
    };
    Err(RejectReason::new(code, text).with_ref_tag(ORIG_SENDING_TIME))
}

#[async_trait]
impl Application for FixApp {
    async fn on_create(&self, _session_id: &SessionId) {}

    async fn on_logon(&self, _session_id: &SessionId) {}

    async fn on_logout(&self, _session_id: &SessionId) {}

    /// Never pushes a close (12.3, H2): the engine may report an event
    /// against a live session it did not come from.
    async fn on_session_closed(&self, _session_id: &SessionId, _reason: &FixClose) {}

    async fn to_admin(&self, message: &mut OutboundMessage, _session_id: &SessionId) {
        if message.msg_type().as_str() == "A" {
            message.push_uint(CASH_DECIMALS, u64::from(self.config.cash_decimals));
            message.push_str(XYZ_QUANTUM, &self.config.xyz_quantum);
        }
    }

    async fn from_admin(
        &self,
        message: &RawMessage<'_>,
        session_id: &SessionId,
    ) -> Result<(), RejectReason> {
        // Only a Logon acts, and only in the connection task that owns a
        // context: admin messages inside an established session come from
        // the engine's reactor task, where the context is not set.
        if message.msg_type().as_str() != "A" {
            return test_request_id(message);
        }
        // A Logon outside a connection task (no context) is refused: fail
        // closed (review L1).
        let in_task = CONNECTION.try_with(|_| ()).is_ok();
        if !in_task {
            return Err(RejectReason::new(0, s1::UNSUPPORTED));
        }
        match self.logon(message, session_id).await {
            Ok(session) => {
                let _ = CONNECTION.try_with(|c| c.borrow_mut().opened = Some(session));
                Ok(())
            }
            Err(text) => Err(RejectReason::new(0, text)),
        }
    }

    async fn to_app(&self, _message: &mut OutboundMessage, _session_id: &SessionId) {}

    async fn from_app(
        &self,
        message: &RawMessage<'_>,
        session_id: &SessionId,
    ) -> Result<(), RejectReason> {
        let live = self.live_of(session_id);
        let answer = match possible_duplicate(message) {
            Ok(()) => {
                self.on_app(message, session_id).await;
                Ok(())
            }
            Err(reason) => Err(reason),
        };
        if let Some(live) = live {
            live.pace.answered();
        }
        answer
    }
}
