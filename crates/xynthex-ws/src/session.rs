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

use xynthex_core::reference::MarkEvent;
use xynthex_gateway::feeds::{MdMessage, ViewState};
use xynthex_types::{AccountId, InstrumentId, SimTime};

use crate::config::{Role, Tokens};
use crate::view::{Mirror, frame, instrument_of, level_orders};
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
    /// Close the connection because the run is over.
    CloseRunOver,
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
    /// The run's funding terms, when the edge runs under `serve`: a
    /// perpetual's `mark` then carries its predicted funding (13.8.2).
    pub funding: Option<crate::funding::FundingTerms>,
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
    /// The subscription to `all` asked for Greeks.
    greeks_all: bool,
    /// The instruments whose subscription asked for Greeks.
    greeks: BTreeSet<InstrumentId>,
    /// The subscription to `all` asked for the orders of each level.
    orders_all: bool,
    /// The instruments whose subscription asked for them.
    orders: BTreeSet<InstrumentId>,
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
            greeks_all: false,
            greeks: BTreeSet::new(),
            orders_all: false,
            orders: BTreeSet::new(),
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
        self.send_mark(out, s, None);
    }

    /// Sends `s`; `live` is the mark event a live `mark` frame renders.
    fn send_mark(&mut self, out: &mut Vec<Action>, s: Server, live: Option<&MarkEvent>) {
        self.sent_since_tick = true;
        let s = self.with_greeks(self.with_prediction(s), live);
        out.push(Action::Send(s));
    }

    /// An option's `mark` with its Greeks, when its subscription asked for
    /// them (ADR 0024 section 7): priced here, on the connection's task, at
    /// the frame's own mark event (`live`, or the view's last for a
    /// snapshot). Any other frame is unchanged.
    fn with_greeks(&self, mut s: Server, live: Option<&MarkEvent>) -> Server {
        if let Server::Mark {
            instrument, greeks, ..
        } = &mut s
            && let id = InstrumentId(*instrument)
            && (self.greeks_all || self.greeks.contains(&id))
            && let Some(view) = self
                .mirror
                .as_ref()
                .and_then(|m| m.state().instruments.get(&id))
            && let Some(mark) = live.or(view.mark.as_ref())
        {
            *greeks = crate::greeks::mark(&view.spec, mark);
        }
        s
    }

    fn wants_orders(&self, id: InstrumentId) -> bool {
        self.orders_all || self.orders.contains(&id)
    }

    /// The frame of `m`; a `bookDelta` with the orders of each level when
    /// its subscription asked for them (ADR 0032).
    fn live_frame(&self, m: &MdMessage, feed_seq: Digits, release_t: Digits) -> Server {
        let mut f = frame(m, feed_seq, release_t);
        if let (
            Server::BookDelta { levels, .. },
            MdMessage::BookDelta {
                instrument, queues, ..
            },
        ) = (&mut f, m)
            && self.wants_orders(*instrument)
        {
            for (n, l) in levels.iter_mut().enumerate() {
                l.orders = Some(level_orders(queues.get(n)));
            }
        }
        f
    }

    /// A perpetual's `mark` with its predicted funding (13.8.2; QA item
    /// 10), from the mirror at the release the frame belongs to: a live
    /// mark is written at its release end, a snapshot's at the boundary
    /// it is served from. Any other frame is unchanged.
    fn with_prediction(&self, mut s: Server) -> Server {
        if let Server::Mark {
            instrument,
            release_t,
            predicted_funding,
            ..
        } = &mut s
            && let Some(terms) = &self.cfg.run.funding
            && let Some(mirror) = &self.mirror
        {
            let st = mirror.state();
            if let Some(view) = st.instruments.get(&InstrumentId(*instrument)) {
                *predicted_funding =
                    terms.predict(view, st.index.map(|i| i.value), SimTime(release_t.0));
            }
        }
        s
    }

    fn close_with(&mut self, out: &mut Vec<Action>, reason: &str) {
        self.send(
            out,
            Server::Error {
                reason: reason.to_owned(),
                id: None,
                instrument: None,
                req_id: None,
                cl_ord_id: None,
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
                self.send(&mut out, unreadable(text));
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
                    req_id: None,
                    cl_ord_id: None,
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
                let live = match &**m {
                    MdMessage::Mark { mark, .. } => Some(mark),
                    _ => None,
                };
                let f = self.live_frame(m, feed_seq, release_t);
                self.send_mark(&mut out, f, live);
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
        out.push(Action::CloseRunOver);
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

    /// The next request names instruments and the feed has not released
    /// yet: the empty view does not say which exist, so it waits for the
    /// first release, and the requests after it wait behind it (QA P49).
    fn awaits_first_release(&self) -> bool {
        matches!(
            self.deferred.front(),
            Some(Client::Subscribe {
                scope: Scope::Instruments,
                ..
            })
        ) && self.mirror.as_ref().is_some_and(|m| !m.released())
    }

    /// Serve the deferred requests if the mirror is at a release boundary.
    fn serve(&mut self, out: &mut Vec<Action>) {
        while self.job.is_empty() && self.mirror.as_ref().is_some_and(Mirror::at_boundary) {
            if self.awaits_first_release() {
                return;
            }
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
                // The book, then the last mark and funding rate at the
                // book's `instSeq` (13.8.2).
                Step::Book(i) => {
                    let mut frames = mirror
                        .book(i, parts, self.wants_orders(i))
                        .unwrap_or_default();
                    if !frames.is_empty() {
                        frames.extend(mirror.last_values(i));
                    }
                    frames
                }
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
                scope: Scope::Definitions | Scope::Reference,
                orders: true,
                ..
            } => self.send(
                out,
                Server::Error {
                    reason: "Unsupported:orders".to_owned(),
                    id: Some(id),
                    instrument: None,
                    req_id: None,
                    cl_ord_id: None,
                },
            ),
            Client::Subscribe {
                id,
                scope: Scope::Definitions | Scope::Reference,
                greeks: true,
                ..
            } => self.send(
                out,
                Server::Error {
                    reason: "Unsupported:greeks".to_owned(),
                    id: Some(id),
                    instrument: None,
                    req_id: None,
                    cl_ord_id: None,
                },
            ),
            Client::Subscribe {
                id,
                scope,
                instruments,
                greeks,
                orders,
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
                                req_id: None,
                                cl_ord_id: None,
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
                                req_id: None,
                                cl_ord_id: None,
                            },
                        );
                        return;
                    }
                    let wanted: BTreeSet<InstrumentId> =
                        instruments.iter().map(|i| InstrumentId(*i)).collect();
                    self.send(out, Server::Subscribed { id });
                    for i in wanted {
                        self.instruments.insert(i);
                        // The last subscribe of an instrument decides.
                        if greeks {
                            self.greeks.insert(i);
                        } else {
                            self.greeks.remove(&i);
                        }
                        if orders {
                            self.orders.insert(i);
                        } else {
                            self.orders.remove(&i);
                        }
                        self.job.push_back(Step::Definition(i));
                        self.job.push_back(Step::Book(i));
                    }
                }
                Scope::All | Scope::Definitions => {
                    let ids: Vec<InstrumentId> =
                        mirror.state().instruments.keys().copied().collect();
                    if scope == Scope::All {
                        self.all = true;
                        self.greeks_all = greeks;
                        self.orders_all = orders;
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
                            req_id: None,
                            cl_ord_id: None,
                        },
                    );
                    return;
                }
                match scope {
                    Scope::Instruments => {
                        for i in instruments {
                            self.instruments.remove(&InstrumentId(i));
                            self.greeks.remove(&InstrumentId(i));
                            self.orders.remove(&InstrumentId(i));
                        }
                    }
                    Scope::All => {
                        self.all = false;
                        self.greeks_all = false;
                        self.orders_all = false;
                    }
                    Scope::Definitions => self.definitions = false,
                    Scope::Reference => self.reference = false,
                }
                self.send(out, Server::Subscribed { id });
            }
        }
    }
}

/// The refusal of a frame that is not of this protocol: with the `id`, the
/// `reqId` and the `clOrdId` it carries, each only when it is one, so a
/// client with several requests in flight knows which failed (QA P5).
fn unreadable(text: &str) -> Server {
    let frame = serde_json::from_str::<serde_json::Value>(text).unwrap_or_default();
    let digits = |key: &str| serde_json::from_value::<Digits>(frame.get(key)?.clone()).ok();
    Server::Error {
        reason: "Unsupported".to_owned(),
        id: frame
            .get("id")
            .and_then(serde_json::Value::as_u64)
            .and_then(|id| u32::try_from(id).ok()),
        instrument: None,
        req_id: digits("reqId"),
        cl_ord_id: digits("clOrdId"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};
    use xynthex_core::funding::FundingRecord;
    use xynthex_core::ledger::{Cause, LedgerInput, Refs};
    use xynthex_core::orders::Side;
    use xynthex_core::reference::MarkBranch;
    use xynthex_core::router::InstrumentStatus;
    use xynthex_gateway::feeds::InstrumentView;
    use xynthex_types::{
        AssetCode, CashQuantum, Decimal, FeeScheduleId, InstrumentKind, InstrumentSpec, Lots, Seq,
        SimTime, Ticks,
    };

    const PERP: InstrumentId = InstrumentId(1);

    fn queue(orders: &[(u64, u64)]) -> xynthex_gateway::queues::Queue {
        orders
            .iter()
            .map(|(order, qty)| xynthex_gateway::queues::QueuedOrder {
                order: xynthex_types::OrderId(*order),
                qty: Lots(*qty),
            })
            .collect()
    }

    /// A feed view at a release with the perpetual's book, its last mark
    /// and its last funding rate, at `instSeq` 7.
    fn state() -> ViewState {
        let mut spec = InstrumentSpec {
            id: PERP,
            symbol: String::new(),
            kind: InstrumentKind::Perpetual,
            underlying: AssetCode::new("XYZ").expect("code"),
            quote: AssetCode::new("USDC").expect("code"),
            settlement: AssetCode::new("USDC").expect("code"),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            min_qty: Lots(1),
            max_qty: Lots(1_000),
            fee_schedule: FeeScheduleId(0),
            dated: None,
        };
        spec.symbol = spec.canonical_symbol().expect("symbol");
        let t = SimTime(5);
        let view = InstrumentView {
            spec: spec.validate(CashQuantum::MICRO).expect("spec"),
            status: InstrumentStatus::Active,
            levels: BTreeMap::from([((Side::Buy, Ticks(100)), Lots(2))]),
            queues: BTreeMap::from([((Side::Buy, Ticks(100)), queue(&[(7, 2)]))]),
            mark: Some(MarkEvent {
                instrument: PERP,
                t,
                value: Decimal::from(101),
                branch: MarkBranch::Model,
                forward: None,
            }),
            open_interest: Some(4),
            funding: Some(FundingRecord {
                instrument: PERP,
                t,
                premium: Decimal::ZERO,
                valid_samples: 1,
                interest: Decimal::ZERO,
                rate: Decimal::new(1, 4),
                mark: Decimal::from(101),
                input: LedgerInput::CcpFlows {
                    seq: Seq(1),
                    t,
                    cause: Cause::Funding,
                    refs: Refs::FundingInstant(t),
                    flows: Vec::new(),
                },
            }),
            trades: VecDeque::new(),
            inst_seq: 7,
        };
        ViewState {
            feed_seq: 3,
            release_t: Some(SimTime(9)),
            instruments: BTreeMap::from([(PERP, view)]),
            ..ViewState::default()
        }
    }

    /// QA P49: at the start of a run the view is empty until the feed's
    /// first release. A subscribe that names instruments waits for it, and
    /// the requests after it behind it, instead of being refused
    /// `UnknownInstrument`; after it, an unknown one is refused.
    #[test]
    fn a_subscribe_before_the_first_release_waits_for_it() {
        let tokens = Tokens::new([("op".to_owned(), Role::Operator { feed: 1 })]).expect("tokens");
        let mut session = Session::new(
            SessionConfig {
                heartbeat_ms: 1_000,
                snapshot_part_levels: 16,
                trades_kept: 10,
                run: RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock: None,
                    economics: None,
                    funding: None,
                },
            },
            Arc::new(tokens),
        );
        let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
        let _ = session.on_snapshot(ViewState::default());
        for ask in [
            r#"{"type":"subscribe","id":1,"scope":"instruments","instruments":[1]}"#,
            r#"{"type":"subscribe","id":2,"scope":"instruments","instruments":[77]}"#,
        ] {
            assert!(session.on_client(ask).is_empty());
        }
        let spec = state().instruments[&PERP].spec.clone();
        assert!(
            session
                .on_hub(Arc::new(MdMessage::Definition {
                    def_seq: 1,
                    event_t: SimTime(1),
                    spec,
                }))
                .is_empty()
        );
        let mut actions = session.on_hub(Arc::new(MdMessage::ReleaseEnd {
            feed_seq: 1,
            release_t: SimTime(2),
        }));
        actions.extend(session.pump_all());
        let answers: Vec<(String, u64)> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(f) => {
                    let v: serde_json::Value = serde_json::from_str(&f.to_json()).ok()?;
                    let name = v["reason"].as_str().or(v["type"].as_str())?.to_owned();
                    Some((name, v["id"].as_u64()?))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            answers,
            vec![
                ("subscribed".to_owned(), 1),
                ("UnknownInstrument".to_owned(), 2)
            ]
        );
    }

    /// QA batch 2, bug C: a subscribe between two funding events showed
    /// no funding rate (and no mark) until the next one. After the book
    /// snapshot, the view's last mark and funding rate follow at the
    /// snapshot's `instSeq`, so a client applies them at once (13.7).
    #[test]
    fn a_book_snapshot_is_followed_by_the_last_mark_and_funding_rate() {
        let tokens = Tokens::new([("op".to_owned(), Role::Operator { feed: 1 })]).expect("tokens");
        let mut session = Session::new(
            SessionConfig {
                heartbeat_ms: 1_000,
                snapshot_part_levels: 16,
                trades_kept: 10,
                run: RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock: None,
                    economics: None,
                    funding: None,
                },
            },
            Arc::new(tokens),
        );
        let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
        let _ = session.on_snapshot(state());
        let mut actions = session
            .on_client(r#"{"type":"subscribe","id":1,"scope":"instruments","instruments":[1]}"#);
        actions.extend(session.pump_all());
        let frames: Vec<serde_json::Value> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Send(f) => serde_json::from_str(&f.to_json()).ok(),
                _ => None,
            })
            .filter(|v: &serde_json::Value| {
                matches!(
                    v["type"].as_str(),
                    Some("bookSnapshot" | "mark" | "fundingRate")
                )
            })
            .collect();
        let kinds: Vec<&str> = frames.iter().filter_map(|v| v["type"].as_str()).collect();
        assert_eq!(kinds, ["bookSnapshot", "mark", "fundingRate"], "{frames:?}");
        for v in &frames {
            assert_eq!(v["instSeq"], "7", "the snapshot's instSeq: {v}");
            assert_eq!(v["feedSeq"], "3", "{v}");
        }
        assert_eq!(frames[1]["value"], "101");
        assert_eq!(frames[1]["openInterest"], "4");
        assert_eq!(frames[2]["rate"], "0.0001");
        assert_eq!(frames[2]["eventT"], "5");
        assert!(
            frames[1].get("predictedFunding").is_none(),
            "no funding terms, no prediction: {}",
            frames[1]
        );
    }

    /// ADR 0032: every level carries its orders for the subscription that
    /// asked, in the snapshot and live; without `orders` the frame is as
    /// before, and the last subscribe of an instrument decides.
    #[test]
    fn a_level_carries_its_orders_when_asked() {
        let tokens = Tokens::new([("op".to_owned(), Role::Operator { feed: 1 })]).expect("tokens");
        let mut session = Session::new(
            SessionConfig {
                heartbeat_ms: 1_000,
                snapshot_part_levels: 16,
                trades_kept: 10,
                run: RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock: None,
                    economics: None,
                    funding: None,
                },
            },
            Arc::new(tokens),
        );
        let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
        let _ = session.on_snapshot(state());
        let books = |actions: &[Action]| -> Vec<serde_json::Value> {
            actions
                .iter()
                .filter_map(|a| match a {
                    Action::Send(f) => serde_json::from_str::<serde_json::Value>(&f.to_json()).ok(),
                    _ => None,
                })
                .filter(|v| matches!(v["type"].as_str(), Some("bookSnapshot" | "bookDelta")))
                .map(|v| v["levels"].clone())
                .collect()
        };
        let mut inst_seq = 7;
        let mut live = |session: &mut Session| {
            inst_seq += 1;
            let mut out = session.on_hub(Arc::new(MdMessage::BookDelta {
                inst_seq,
                instrument: PERP,
                levels: vec![
                    (Side::Buy, Ticks(100), Lots(5)),
                    (Side::Sell, Ticks(102), Lots(0)),
                ],
                queues: vec![queue(&[(7, 2), (9, 3)]), queue(&[])],
            }));
            out.extend(session.on_hub(Arc::new(MdMessage::ReleaseEnd {
                feed_seq: inst_seq,
                release_t: SimTime(inst_seq),
            })));
            out
        };
        let ask = |session: &mut Session, text: &str| {
            let mut out = session.on_client(text);
            out.extend(session.pump_all());
            out
        };
        let asked =
            r#"{"type":"subscribe","id":1,"scope":"instruments","instruments":[1],"orders":true}"#;
        assert_eq!(
            books(&ask(&mut session, asked)),
            [serde_json::json!([
                {"side": "bid", "price": "100", "qty": "2", "orders": [{"orderId": "7", "qty": "2"}]}
            ])]
        );
        assert_eq!(
            books(&live(&mut session)),
            [serde_json::json!([
                {"side": "bid", "price": "100", "qty": "5",
                 "orders": [{"orderId": "7", "qty": "2"}, {"orderId": "9", "qty": "3"}]},
                {"side": "ask", "price": "102", "qty": "0", "orders": []}
            ])]
        );
        let plain = r#"{"type":"subscribe","id":2,"scope":"instruments","instruments":[1]}"#;
        assert_eq!(
            books(&ask(&mut session, plain)),
            [serde_json::json!([{"side": "bid", "price": "100", "qty": "5"}])]
        );
        assert_eq!(books(&live(&mut session))[0][0].get("orders"), None);
        // A later snapshot comes from the connection's own view.
        assert_eq!(
            books(&ask(&mut session, asked))[0][0]["orders"][1]["orderId"],
            "9"
        );
        let refused = ask(
            &mut session,
            r#"{"type":"subscribe","id":3,"scope":"reference","orders":true}"#,
        );
        assert!(
            matches!(&refused[..], [Action::Send(Server::Error { reason, .. })]
                if reason == "Unsupported:orders"),
            "{refused:?}"
        );
    }

    /// ADR 0024 section 7: an option's `mark` carries its Greeks for the
    /// subscription that asked, in the snapshot and live, each at its own
    /// mark; without `greeks` the frame is as before.
    #[test]
    fn an_option_mark_carries_its_greeks_when_asked() {
        use xynthex_core::reference::{ForwardRule, MarkForward};
        use xynthex_types::{DatedTerms, OptionRight, SimDuration};
        const CALL: InstrumentId = InstrumentId(2);
        const DAY: u64 = 86_400_000_000_000;
        let event = |t: u64, value: i64, forward: i64| MarkEvent {
            instrument: CALL,
            t: SimTime(t),
            value: Decimal::from(value),
            branch: MarkBranch::Model,
            forward: Some(MarkForward {
                value: Decimal::from(forward),
                rule: ForwardRule::SameExpiry,
            }),
        };
        let mut st = state();
        let mut option = st.instruments[&PERP].clone();
        let mut spec = option.spec.spec().clone();
        spec.id = CALL;
        spec.kind = InstrumentKind::Option {
            strike: 100,
            right: OptionRight::Call,
        };
        spec.dated = Some(DatedTerms {
            expiry: SimTime(90 * DAY),
            listing_time: SimTime(0),
            settlement_window: SimDuration(DAY),
            date_key: None,
        });
        spec.symbol = spec.canonical_symbol().expect("symbol");
        option.spec = spec.validate(CashQuantum::MICRO).expect("spec");
        option.mark = Some(event(5, 15, 100));
        option.funding = None;
        let spec = option.spec.clone();
        st.instruments.insert(CALL, option);
        let greeks = |e: &MarkEvent| {
            let g = crate::greeks::mark(&spec, e).expect("an option's Greeks");
            assert!(g.iv.is_some(), "{g:?}");
            serde_json::to_value(g).expect("json")
        };

        let tokens = Tokens::new([("op".to_owned(), Role::Operator { feed: 1 })]).expect("tokens");
        let mut session = Session::new(
            SessionConfig {
                heartbeat_ms: 1_000,
                snapshot_part_levels: 16,
                trades_kept: 10,
                run: RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock: None,
                    economics: None,
                    funding: None,
                },
            },
            Arc::new(tokens),
        );
        let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
        let _ = session.on_snapshot(st);
        let sent = |actions: Vec<Action>, kind: &str| -> Vec<serde_json::Value> {
            actions
                .iter()
                .filter_map(|a| match a {
                    Action::Send(f) => serde_json::from_str(&f.to_json()).ok(),
                    _ => None,
                })
                .filter(|v: &serde_json::Value| v["type"] == kind)
                .collect()
        };
        let ask = |session: &mut Session, frame: &str| {
            let mut actions = session.on_client(frame);
            actions.extend(session.pump_all());
            sent(actions, "mark")
        };
        let mut feed_seq = 3;
        let mut live = |session: &mut Session, events: &[MarkEvent]| {
            feed_seq += 1;
            let mut actions = Vec::new();
            for e in events {
                actions.extend(session.on_hub(Arc::new(MdMessage::Mark {
                    inst_seq: 7 + feed_seq,
                    event_t: e.t,
                    mark: *e,
                    open_interest: Some(4),
                })));
            }
            actions.extend(session.on_hub(Arc::new(MdMessage::ReleaseEnd {
                feed_seq,
                release_t: SimTime(1_000 * feed_seq),
            })));
            sent(actions, "mark")
        };

        let plain = ask(
            &mut session,
            r#"{"type":"subscribe","id":1,"scope":"instruments","instruments":[1,2]}"#,
        );
        assert_eq!(plain.len(), 2);
        assert!(plain.iter().all(|m| m.get("greeks").is_none()), "{plain:?}");
        let asked = ask(
            &mut session,
            r#"{"type":"subscribe","id":2,"scope":"instruments","instruments":[1,2],"greeks":true}"#,
        );
        assert!(asked[0].get("greeks").is_none(), "a perpetual: {asked:?}");
        assert_eq!(asked[1]["greeks"], greeks(&event(5, 15, 100)));
        // Two marks in one release: each frame has its own.
        let (a, b) = (event(60, 16, 101), event(70, 12, 97));
        let frames = live(&mut session, &[a, b]);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["greeks"], greeks(&a));
        assert_eq!(frames[1]["greeks"], greeks(&b));
        assert_ne!(frames[0]["greeks"], frames[1]["greeks"]);
        // The last subscribe of an instrument decides; `all` adds to it.
        let again = ask(
            &mut session,
            r#"{"type":"subscribe","id":3,"scope":"instruments","instruments":[2]}"#,
        );
        assert!(again[0].get("greeks").is_none(), "{again:?}");
        let all = ask(
            &mut session,
            r#"{"type":"subscribe","id":4,"scope":"all","greeks":true}"#,
        );
        assert_eq!(all[1]["greeks"], greeks(&b));
        let _ = ask(
            &mut session,
            r#"{"type":"unsubscribe","id":5,"scope":"all"}"#,
        );
        assert!(live(&mut session, &[a])[0].get("greeks").is_none());
        // A scope with no marks refuses the flag.
        let refused =
            session.on_client(r#"{"type":"subscribe","id":6,"scope":"reference","greeks":true}"#);
        let refused = sent(refused, "error");
        assert_eq!(refused[0]["reason"], "Unsupported:greeks");
        assert_eq!(refused[0]["id"], 6);
    }

    /// QA item 10: a run shorter than the funding interval never publishes
    /// a funding record, so a perpetual had no rate to show. With the run's
    /// funding terms, its mark carries the predicted rate and the next
    /// funding instant, in the snapshot and live, at the release's view.
    #[test]
    fn a_perpetual_mark_carries_its_predicted_funding() {
        use xynthex_core::funding::FundingParams;
        use xynthex_core::reference::IndexEvent;
        use xynthex_types::SimDuration;
        const HOUR: u64 = 3_600_000_000_000;
        let tokens = Tokens::new([("op".to_owned(), Role::Operator { feed: 1 })]).expect("tokens");
        let terms = crate::funding::FundingTerms {
            params: FundingParams {
                interval: SimDuration(8 * HOUR),
                premium_interval: SimDuration(60_000_000_000),
                impact_qty: Lots(1),
                r: Decimal::new(5, 2),
                q: Decimal::ZERO,
                c1: Decimal::new(5, 4),
                cap: Decimal::new(75, 4),
            },
            first: SimTime(8 * HOUR),
            grid: false,
        };
        let mut session = Session::new(
            SessionConfig {
                heartbeat_ms: 1_000,
                snapshot_part_levels: 16,
                trades_kept: 10,
                run: RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock: None,
                    economics: None,
                    funding: Some(terms),
                },
            },
            Arc::new(tokens),
        );
        let mut st = state();
        // No funding record yet: the run has not reached its first instant.
        if let Some(v) = st.instruments.get_mut(&PERP) {
            v.funding = None;
        }
        st.index = Some(IndexEvent {
            t: SimTime(5),
            value: Decimal::ONE,
            stale: false,
            stale_count: 0,
        });
        let marks = |actions: &[Action]| -> Vec<serde_json::Value> {
            actions
                .iter()
                .filter_map(|a| match a {
                    Action::Send(f) => serde_json::from_str(&f.to_json()).ok(),
                    _ => None,
                })
                .filter(|v: &serde_json::Value| v["type"] == "mark")
                .collect()
        };
        let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
        let _ = session.on_snapshot(st);
        let mut actions = session
            .on_client(r#"{"type":"subscribe","id":1,"scope":"instruments","instruments":[1]}"#);
        actions.extend(session.pump_all());
        let snap = marks(&actions);
        assert_eq!(snap.len(), 1, "{snap:?}");
        // The book has bids only: no valid sample, the interest's rate.
        assert_eq!(
            snap[0]["predictedFunding"],
            serde_json::json!({
                "rate": "0.0000456621",
                "premium": "0",
                "interest": "0.0000456621004566210045662100",
                "nextFundingT": (8 * HOUR).to_string(),
            }),
            "{}",
            snap[0]
        );
        // A live release just past the first funding instant: a bid at
        // 1.01 and an ask at 1.02 over an index of 1, then a new mark.
        let ask = Arc::new(MdMessage::BookDelta {
            inst_seq: 8,
            instrument: PERP,
            levels: vec![
                (Side::Buy, Ticks(101), Lots(1)),
                (Side::Sell, Ticks(102), Lots(1)),
            ],
            queues: vec![queue(&[(8, 1)]), queue(&[(9, 1)])],
        });
        let t = SimTime(8 * HOUR + 1);
        let mark = Arc::new(MdMessage::Mark {
            inst_seq: 9,
            event_t: t,
            mark: MarkEvent {
                instrument: PERP,
                t,
                value: Decimal::from(101),
                branch: MarkBranch::Model,
                forward: None,
            },
            open_interest: Some(4),
        });
        let end = Arc::new(MdMessage::ReleaseEnd {
            feed_seq: 4,
            release_t: t,
        });
        let mut live = Vec::new();
        for m in [ask, mark, end] {
            live.extend(session.on_hub(m));
        }
        let live = marks(&live);
        assert_eq!(live.len(), 1, "{live:?}");
        let p = &live[0]["predictedFunding"];
        // P = (1.01 - 1) / 1; the clamp at c_1 gives 0.0095, capped at
        // 0.0075. The next instant is the one after the first.
        assert_eq!(p["premium"], "0.01", "{p}");
        assert_eq!(p["rate"], "0.0075", "{p}");
        assert_eq!(p["nextFundingT"], (16 * HOUR).to_string(), "{p}");
        assert_eq!(live[0]["instSeq"], "9");
    }
}
