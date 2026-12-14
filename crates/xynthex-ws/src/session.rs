//! One WS market data connection, sans IO (`docs/design/gateway.md`
//! 13.8.1, 13.8.2, 13.7): the hello, the subscriptions, the snapshots and
//! the filtered live stream. The server task feeds it client frames, hub
//! messages and the hub's snapshot, and writes what it returns; tests drive
//! it directly.
//!
//! **Edge state only (D6).** Nothing here creates an ingress item: a
//! subscription changes what this connection is sent, nothing else.
//!
//! **Release boundaries (I19).** Live messages are buffered until their
//! release ends, then rendered with the release's `feedSeq` and
//! `releaseT`. A subscription is served only at a boundary, from the
//! connection's [`Mirror`], which equals the hub's view at the last release.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use xynthex_gateway::feeds::{MdMessage, ViewState};
use xynthex_types::{AccountId, InstrumentId};

use crate::config::{Role, Tokens};
use crate::view::{Mirror, frame, instrument_of};
use crate::wire::{Client, Digits, PROTOCOL_VERSION, Published, Scope, Server};

/// What the server must do after a call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // short lived, written at once
pub enum Action {
    /// Write this frame.
    Send(Server),
    /// Subscribe the connection's queue to feed `feed` at the hub; answer
    /// with [`Session::on_snapshot`].
    SubscribeHub {
        /// The feed the token reads (13.2).
        feed: u32,
    },
    /// Close the connection.
    Close,
}

/// The run constants the welcome carries (13.4, 13.8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    /// The run id.
    pub run_id: String,
    /// `c_q = 10^-cashDecimals` USDC.
    pub cash_decimals: u32,
    /// The base quantum of `xyz` (the spot lot).
    pub xyz_quantum: Published,
    /// The run's clock and phase (XM8-BE1), when the edge runs under
    /// `serve`: the welcome then carries the run's times and `runStatus`
    /// its phase.
    pub clock: Option<crate::status::RunClock>,
    /// The run's fee schedules and margin parameters (XM8-14), when the
    /// edge runs under `serve`: the welcome and `/api/v1/run` carry them.
    pub economics: Option<crate::economics::Economics>,
}

/// The settings of one connection.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Announced in the welcome; staleness is three of them (13.7).
    pub heartbeat_ms: u32,
    /// Levels per book snapshot part (13.4).
    pub snapshot_part_levels: usize,
    /// Trades kept per instrument in the mirror (13.2).
    pub trades_kept: usize,
    /// The run constants.
    pub run: RunInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    AwaitHello,
    Ready,
    Closed,
}

/// One connection.
#[derive(Debug)]
pub struct Session {
    cfg: SessionConfig,
    tokens: Arc<Tokens>,
    phase: Phase,
    account: Option<AccountId>,
    mirror: Option<Mirror>,
    all: bool,
    definitions: bool,
    reference: bool,
    instruments: BTreeSet<InstrumentId>,
    release: Vec<Arc<MdMessage>>,
    deferred: VecDeque<Client>,
    sent_since_tick: bool,
    /// The snapshot being written, a step at a time.
    job: VecDeque<Step>,
    /// Hub messages that arrived while a snapshot was being written.
    held: VecDeque<Arc<MdMessage>>,
}

/// One step of a snapshot: a bounded number of frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Definition(InstrumentId),
    Book(InstrumentId),
    Reference,
    DefinitionsEnd(u32),
}

/// Frames written per [`Session::pump`] call before the server yields.
pub const PUMP_FRAMES: usize = 64;

impl Session {
    /// A connection before its hello.
    #[must_use]
    pub fn new(cfg: SessionConfig, tokens: Arc<Tokens>) -> Self {
        Self {
            cfg,
            tokens,
            phase: Phase::AwaitHello,
            account: None,
            mirror: None,
            all: false,
            definitions: false,
            reference: false,
            instruments: BTreeSet::new(),
            release: Vec::new(),
            deferred: VecDeque::new(),
            sent_since_tick: false,
            job: VecDeque::new(),
            held: VecDeque::new(),
        }
    }

    /// The token's account, once the hello is accepted (`None` for the
    /// operator, or before).
    #[must_use]
    pub const fn account(&self) -> Option<AccountId> {
        self.account
    }

    /// The hello was accepted.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    /// The mirror, once the hub's snapshot arrived.
    #[must_use]
    pub const fn mirror(&self) -> Option<&Mirror> {
        self.mirror.as_ref()
    }

    fn send(&mut self, out: &mut Vec<Action>, s: Server) {
        self.sent_since_tick = true;
        out.push(Action::Send(s));
    }

    fn close_with(&mut self, out: &mut Vec<Action>, reason: &str) {
        self.send(
            out,
            Server::Error {
                reason: reason.to_owned(),
                id: None,
                instrument: None,
            },
        );
        out.push(Action::Close);
        self.phase = Phase::Closed;
    }

    /// One client text frame.
    pub fn on_client(&mut self, text: &str) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase == Phase::Closed {
            return out;
        }
        let Ok(msg) = serde_json::from_str::<Client>(text) else {
            // Not a frame of this protocol: order entry (XM4-15) or garbage.
            if self.phase == Phase::AwaitHello {
                self.close_with(&mut out, "NotAuthorized");
            } else {
                self.send(
                    &mut out,
                    Server::Error {
                        reason: "Unsupported".to_owned(),
                        id: None,
                        instrument: None,
                    },
                );
            }
            return out;
        };
        match (self.phase, msg) {
            (Phase::AwaitHello, Client::Hello { protocol, token }) => {
                if protocol != PROTOCOL_VERSION {
                    self.close_with(&mut out, "Unsupported");
                    return out;
                }
                let Some(role) = self.tokens.role(&token) else {
                    self.close_with(&mut out, "NotAuthorized");
                    return out;
                };
                let (feed, account) = match role {
                    Role::Account { account, feed } => (feed, Some(account)),
                    Role::Operator { feed } => (feed, None),
                };
                self.phase = Phase::Ready;
                self.account = account;
                let run = self.cfg.run.clone();
                self.send(
                    &mut out,
                    Server::Welcome {
                        protocol: PROTOCOL_VERSION,
                        feed,
                        heartbeat_ms: self.cfg.heartbeat_ms,
                        account: account.map(|a| a.0),
                        run_id: run.run_id,
                        cash_decimals: run.cash_decimals,
                        xyz_quantum: run.xyz_quantum,
                        start_t: run.clock.as_ref().map(|c| Digits(c.start_t.0)),
                        end_t: run.clock.as_ref().map(|c| Digits(c.end_t.0)),
                        economics: run.economics,
                    },
                );
                out.push(Action::SubscribeHub { feed });
            }
            (Phase::AwaitHello, _) => self.close_with(&mut out, "NotAuthorized"),
            (Phase::Ready, Client::Hello { .. }) => self.send(
                &mut out,
                Server::Error {
                    reason: "Unsupported".to_owned(),
                    id: None,
                    instrument: None,
                },
            ),
            (Phase::Ready, request) => {
                self.deferred.push_back(request);
                self.serve(&mut out);
            }
            (Phase::Closed, _) => {}
        }
        out
    }

    /// The hub's snapshot of the feed (the view at its last release).
    pub fn on_snapshot(&mut self, state: ViewState) -> Vec<Action> {
        self.mirror = Some(Mirror::new(state, self.cfg.trades_kept));
        let mut out = Vec::new();
        self.serve(&mut out);
        out
    }

    /// One message of the hub's stream for the feed.
    ///
    /// While the session is busy (a snapshot being written, or messages
    /// still held from one) a new message is held behind the others, so
    /// releases go out in `feedSeq` order (I17; as on SBE).
    pub fn on_hub(&mut self, m: Arc<MdMessage>) -> Vec<Action> {
        if self.busy() {
            // The mirror stays at the boundary the snapshot is written from.
            self.held.push_back(m);
            return Vec::new();
        }
        self.apply_hub(m)
    }

    /// One hub message applied now (not busy, or the next held one).
    fn apply_hub(&mut self, m: Arc<MdMessage>) -> Vec<Action> {
        let mut out = Vec::new();
        let Some(mirror) = self.mirror.as_mut() else {
            return out;
        };
        if matches!(*m, MdMessage::Sealed { .. }) {
            // The hub's seal (after its last release): runEnded, then close.
            return self.on_sealed();
        }
        mirror.apply(&m);
        let end = matches!(*m, MdMessage::ReleaseEnd { .. });
        self.release.push(m);
        if !end {
            return out;
        }
        let (feed_seq, release_t) = mirror.release();
        let release = std::mem::take(&mut self.release);
        let mut any = false;
        for m in &release {
            if matches!(**m, MdMessage::ReleaseEnd { .. }) {
                if any {
                    self.send(&mut out, frame(m, feed_seq, release_t));
                }
            } else if self.wants(m) {
                any = true;
                self.send(&mut out, frame(m, feed_seq, release_t));
            }
        }
        self.serve(&mut out);
        out
    }

    /// The heartbeat timer fired: a heartbeat when nothing was sent since
    /// the last tick (13.4).
    pub fn on_tick(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase == Phase::Ready
            && !self.sent_since_tick
            && let Some(m) = &self.mirror
        {
            let (feed_seq, release_t) = m.release();
            out.push(Action::Send(Server::Heartbeat {
                feed_seq,
                release_t,
            }));
        }
        self.sent_since_tick = false;
        out
    }

    /// The run was sealed: `runEnded`, then close (13.4).
    pub fn on_sealed(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        if self.phase == Phase::Ready {
            let feed_seq = self.mirror.as_ref().map_or(Digits(0), |m| m.release().0);
            self.send(&mut out, Server::RunEnded { feed_seq });
        }
        out.push(Action::Close);
        self.phase = Phase::Closed;
        out
    }

    fn wants(&self, m: &MdMessage) -> bool {
        match m {
            MdMessage::Definition { .. } | MdMessage::Status { .. } => {
                self.all
                    || self.definitions
                    || instrument_of(m).is_some_and(|i| self.instruments.contains(&i))
            }
            MdMessage::BookDelta { .. }
            | MdMessage::Trade { .. }
            | MdMessage::Mark { .. }
            | MdMessage::Funding { .. } => {
                self.all || instrument_of(m).is_some_and(|i| self.instruments.contains(&i))
            }
            MdMessage::Index { .. }
            | MdMessage::Forward { .. }
            | MdMessage::Fixing { .. }
            | MdMessage::Settlement { .. } => self.reference,
            MdMessage::ReleaseEnd { .. } | MdMessage::Sealed { .. } => true,
        }
    }

    /// Serve the deferred requests if the mirror is at a release boundary.
    fn serve(&mut self, out: &mut Vec<Action>) {
        while self.job.is_empty() && self.mirror.as_ref().is_some_and(Mirror::at_boundary) {
            let Some(req) = self.deferred.pop_front() else {
                return;
            };
            self.request(out, req);
        }
    }

    /// A snapshot is being written: call [`Session::pump`] before reading
    /// more hub messages.
    #[must_use]
    pub fn busy(&self) -> bool {
        !self.job.is_empty() || !self.held.is_empty()
    }

    /// Writes the next frames of the snapshot in progress, at most about
    /// `max` (one instrument's book at a time); then the hub messages held
    /// meanwhile, and the next deferred request.
    pub fn pump(&mut self, max: usize) -> Vec<Action> {
        let mut out = Vec::new();
        let parts = self.cfg.snapshot_part_levels;
        while out.len() < max {
            let Some(step) = self.job.pop_front() else {
                break;
            };
            let Some(mirror) = self.mirror.as_ref() else {
                self.job.clear();
                break;
            };
            let frames: Vec<Server> = match step {
                Step::Definition(i) => mirror.definition(i).into_iter().collect(),
                Step::Book(i) => mirror.book(i, parts).unwrap_or_default(),
                Step::Reference => vec![mirror.reference()],
                Step::DefinitionsEnd(id) => vec![Server::DefinitionsEnd {
                    id,
                    def_seq: Digits(mirror.state().def_seq),
                }],
            };
            for f in frames {
                self.send(&mut out, f);
            }
        }
        if self.job.is_empty() {
            while out.len() < max && self.job.is_empty() {
                let Some(m) = self.held.pop_front() else {
                    break;
                };
                out.extend(self.apply_hub(m));
            }
            if self.held.is_empty() {
                self.serve(&mut out);
            }
        }
        out
    }

    /// Every pending frame at once: for a sans-IO caller with no socket
    /// (tests); the server pumps a bounded amount at a time.
    pub fn pump_all(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        while self.busy() {
            out.extend(self.pump(usize::MAX));
        }
        out
    }

    fn request(&mut self, out: &mut Vec<Action>, req: Client) {
        let Some(mirror) = self.mirror.as_ref() else {
            return;
        };
        let known = mirror.state().instruments.len();
        match req {
            Client::Hello { .. } => {}
            Client::Subscribe {
                id,
                scope,
                instruments,
            } => match scope {
                Scope::Instruments => {
                    // Bounded by the view: at most `known + 1`
                    // entries are read; an unknown one among them is named,
                    // else a list longer than the feed's instruments is
                    // refused; the rest is deduplicated.
                    let view = &mirror.state().instruments;
                    if let Some(bad) = instruments
                        .iter()
                        .take(known.saturating_add(1))
                        .find(|i| !view.contains_key(&InstrumentId(**i)))
                    {
                        let bad = *bad;
                        self.send(
                            out,
                            Server::Error {
                                reason: "UnknownInstrument".to_owned(),
                                id: Some(id),
                                instrument: Some(bad),
                            },
                        );
                        return;
                    }
                    if instruments.len() > known {
                        self.send(
                            out,
                            Server::Error {
                                reason: "Unsupported:instruments".to_owned(),
                                id: Some(id),
                                instrument: None,
                            },
                        );
                        return;
                    }
                    let wanted: BTreeSet<InstrumentId> =
                        instruments.iter().map(|i| InstrumentId(*i)).collect();
                    self.send(out, Server::Subscribed { id });
                    for i in wanted {
                        self.instruments.insert(i);
                        self.job.push_back(Step::Definition(i));
                        self.job.push_back(Step::Book(i));
                    }
                }
                Scope::All | Scope::Definitions => {
                    let ids: Vec<InstrumentId> =
                        mirror.state().instruments.keys().copied().collect();
                    if scope == Scope::All {
                        self.all = true;
                    } else {
                        self.definitions = true;
                    }
                    self.send(out, Server::Subscribed { id });
                    for i in &ids {
                        self.job.push_back(Step::Definition(*i));
                    }
                    if scope == Scope::All {
                        for i in ids {
                            self.job.push_back(Step::Book(i));
                        }
                    }
                    self.job.push_back(Step::DefinitionsEnd(id));
                }
                Scope::Reference => {
                    self.reference = true;
                    self.send(out, Server::Subscribed { id });
                    self.job.push_back(Step::Reference);
                }
            },
            Client::Unsubscribe {
                id,
                scope,
                instruments,
            } => {
                if instruments.len() > known {
                    self.send(
                        out,
                        Server::Error {
                            reason: "Unsupported:instruments".to_owned(),
                            id: Some(id),
                            instrument: None,
                        },
                    );
                    return;
                }
                match scope {
                    Scope::Instruments => {
                        for i in instruments {
                            self.instruments.remove(&InstrumentId(i));
                        }
                    }
                    Scope::All => self.all = false,
                    Scope::Definitions => self.definitions = false,
                    Scope::Reference => self.reference = false,
                }
                self.send(out, Server::Subscribed { id });
            }
        }
    }
}
