//! Report routing and the per-account report store (`docs/design/gateway.md`
//! 6.3 and 12.1 S6, S7; XM4-09).
//!
//! **The store (S7).** Per external account, the hub appends one
//! self-contained [`Record`] for every member output (`Accepted`,
//! `Rejected`, `Replaced`, `ReplaceRejected`, `CancelRejected`, `Fill`,
//! `Done`, `AdlClose`, `SessionOpened`, `SessionClosed`, and the
//! liquidation `Started` and `Ended` of the account), numbered `acct_seq`
//! from 1. Each record carries the order's state just after its output
//! (`as_of`), so rendering is a function of the record alone: a replayed
//! report equals the live one. The store keeps the last `report_retention`
//! records; older ones are dropped and counted. Connection tasks read it
//! through their own [`ReplayCursor`], which writes replay reports only
//! while the session's live queue is below half its capacity: a replay
//! never fills the queue, so it never causes a `SessionClose` and cannot
//! change the tape (contract).
//!
//! **Routing (S6).** The hub keeps an order table for the orders of
//! external accounts only, built from committed outputs, and routes each
//! output to: the requesting session, for the response to its command; the
//! owner session, if live; every live session of the account, for outputs
//! on orders whose owner session is closed, on liquidation orders, for
//! `AdlClose` and the account's liquidation records; and the store in
//! every case. A terminal order leaves the table when its last record
//! leaves the store, so the table is bounded by the stores.
//!
//! Nothing here reaches an ingress item, a record or a hash.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use ordstate_core::state::order::project_ord_status;
use ordstate_core::types::enums::{AckState, ClosureState, OrdStatus};
use ordstate_core::types::fixed::RawQty;
use xynthex_core::ledger::PositionSide;
use xynthex_core::liquidation::{LiquidationRecord, PlanOrder};
use xynthex_core::orders::{NewOrder, OrderCommand, Owner, Side};
use xynthex_core::outputs::{CancelReason, CoreOutput, RejectReason, Terminal};
use xynthex_core::triggers::{
    PlaceTrigger, TriggerCancelReason, TriggerCommand, TriggerEvent, TriggerId, TriggerReject,
};
use xynthex_core::venue::VenueOutput;
use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, OrderId, SessionId, SimTime, Ticks};

use crate::outbound::Outbound;
use crate::positions::LegLots;
use crate::s1;

/// The default number of records kept per account (gateway.md 5.6).
pub const REPORT_RETENTION: usize = 100_000;
/// At most this many reports in one replay answer (S7).
pub const REPLAY_MAX: usize = 1_000;

pub use crate::registry::RequestRef;

/// An order's status as of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderStatus {
    /// Resting, nothing filled.
    New,
    /// Resting, partly filled.
    PartiallyFilled,
    /// Filled.
    Filled,
    /// Cancelled, for the reason given.
    Cancelled(CancelReason),
}

impl OrderStatus {
    const fn terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled(_))
    }

    /// Projects this gateway order status to its canonical [`OrdStatus`].
    #[must_use]
    pub const fn ord_status(self) -> OrdStatus {
        match self {
            Self::New => OrdStatus::New,
            Self::PartiallyFilled => OrdStatus::PartiallyFilled,
            Self::Filled => OrdStatus::Filled,
            Self::Cancelled(_) => OrdStatus::Canceled,
        }
    }
}

/// An open order of an account, in its [`AccountSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOrder {
    /// The order.
    pub order: OrderId,
    /// Its instrument.
    pub instrument: InstrumentId,
    /// Its side.
    pub side: Side,
    /// Its client id.
    pub cl_ord_id: ClOrdId,
    /// The owner session; 0 for the venue (a liquidation order).
    pub owner_session: u32,
    /// Its limit, after any replace (an accepted order always has one).
    pub price: Ticks,
    /// Its open (leaves) lots.
    pub open: Lots,
    /// Its filled lots.
    pub filled: Lots,
    /// `New` or `PartiallyFilled`.
    pub status: OrderStatus,
    /// The leg it trades, for a hedged account's (ADR 0028).
    pub leg: Option<PositionSide>,
    /// The lots it shows at a time, for an iceberg order (ADR 0031).
    pub display: Option<Lots>,
}

/// Settlements an account snapshot keeps, the latest (XM8-18).
pub const MAX_SETTLED: usize = 64;

/// One position closed by its instrument's expiry (XM8-18), or one leg of
/// it for a hedged account (ADR 0028): the account's row of a settlement
/// record, with the record's input; or a carried
/// position settled at the run change (ADR 0026), told at `t_0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    /// Its position in the account's store.
    pub acct_seq: u64,
    /// The input that settled it.
    pub seq: u64,
    /// That input's time.
    pub t: SimTime,
    /// The instrument; `InstrumentId(0)` for a position settled at the
    /// run change, which this run does not list.
    pub instrument: InstrumentId,
    /// The leg closed, for a hedged account's.
    pub leg: Option<PositionSide>,
    /// The position closed, in lots, signed.
    pub lots: i64,
    /// The settlement price `A_T`; at the run change, the index the
    /// previous run ended at.
    pub price: xynthex_types::Decimal,
    /// The cash moved to the account, in quanta (negative when paid); for a
    /// leg what it settled for on its own.
    pub cash: i128,
    /// The symbol of a carried position settled at the run change (ADR
    /// 0026); `None` for an expiry in this run.
    pub at_run_start: Option<String>,
}

/// The last liquidation record of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiquidationStatus {
    /// Its position in the account's store.
    pub acct_seq: u64,
    /// The input that produced it.
    pub seq: u64,
    /// That input's time.
    pub t: SimTime,
    /// `Started`, `Working` after a pass that left work, or `Ended`.
    pub phase: LiquidationPhase,
}

/// The phase of an account's liquidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiquidationPhase {
    /// A pass started.
    Started,
    /// A pass ended with work left (`Outcome::ends` is false): the
    /// liquidation goes on at the next view, so the edges say started, with
    /// this outcome (QA N35).
    Working(xynthex_core::liquidation::Outcome),
    /// The liquidation ended.
    Ended(xynthex_core::liquidation::Outcome),
}

/// An account's state as of one record (gateway.md 13.8.4; XM4-09e): what
/// an account view connection starts from, with the records after it on
/// its queue, so nothing is lost or doubled between the two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSnapshot {
    /// The last record applied: the queue gets `acct_seq + 1` onward.
    pub acct_seq: u64,
    /// The input of that record (0 for an empty store).
    pub seq: u64,
    /// That input's time (0 for an empty store).
    pub t: SimTime,
    /// The account's open orders, by `OrderId`.
    pub orders: Vec<OpenOrder>,
    /// The account's open triggers of its sessions, by id (XM8-15b).
    pub triggers: Vec<OpenTrigger>,
    /// The account is in hedge mode (ADR 0028).
    pub hedged: bool,
    /// Signed lots per instrument, net; zero positions are left out.
    pub positions: BTreeMap<InstrumentId, i64>,
    /// The open legs of a hedged account, per derivative (ADR 0028), a
    /// matched pair included; empty for a one way account.
    pub legs: BTreeMap<InstrumentId, LegLots>,
    /// The last liquidation record, if any.
    pub liquidation: Option<LiquidationStatus>,
    /// The account's last [`MAX_SETTLED`] settlements, oldest first
    /// (XM8-18): a reload shows what expired.
    pub settled: Vec<Settled>,
    /// The last collateral view released to the account (I29); `None`
    /// with no feed or none released yet.
    pub collateral: Option<Arc<crate::feeds::HeldCollateral>>,
    /// The account's equity curve released so far, oldest first (XM8-16).
    pub equity: Vec<crate::feeds::EquityPoint>,
}

/// Why an account snapshot was refused; its queues are closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotRefused {
    /// No store: not a declared external account (S1 `NotExternal`).
    NoStore,
    /// The account has [`crate::feeds::MAX_ACCOUNT_VIEWS`] connections.
    Full,
    /// The run is sealed (S1 `RunEnded`).
    Sealed,
}

/// The order's state just after a record's output (S7 `as_of`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsOf {
    /// The order.
    pub order: OrderId,
    /// Its owner session; 0 for the venue (a liquidation order).
    pub owner_session: u32,
    /// Its instrument.
    pub instrument: InstrumentId,
    /// Its side.
    pub side: Side,
    /// Its client order id (the venue's own counter for a liquidation
    /// order).
    pub cl_ord_id: ClOrdId,
    /// Lots filled so far.
    pub cum_qty: u64,
    /// Sum of fill price times lots, in ticks times lots.
    pub cum_cash: u128,
    /// Open lots.
    pub leaves: Lots,
    /// Status.
    pub status: OrderStatus,
    /// The leg it trades, for a hedged account's (ADR 0028); `None` for a
    /// liquidation order, which names none.
    pub leg: Option<PositionSide>,
    /// The lots it shows at a time, for an iceberg order (ADR 0031).
    pub display: Option<Lots>,
}

/// One stored report (S7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Position in the account's store, from 1.
    pub acct_seq: u64,
    /// The core input that produced it.
    pub seq: u64,
    /// Its index among that input's outputs: `ExecId = (seq, index)`.
    pub index: u32,
    /// The input's time.
    pub t: SimTime,
    /// The output.
    pub output: VenueOutput,
    /// The owner session; 0 for the venue.
    pub owner_session: u32,
    /// The session whose command produced it, if any.
    pub requesting_session: Option<SessionId>,
    /// That command's reference.
    pub request_ref: Option<RequestRef>,
    /// The order as of this output, when the output concerns one.
    pub as_of: Option<AsOf>,
    /// For an `AdlClose`: the side of the position before the close.
    pub position_side: Option<Side>,
    /// For a `Fill`, an `AdlClose` or a `CarriedLegs` of a hedged account's
    /// derivative (ADR 0028): its legs after the output. For a `Carried`
    /// whose legs follow in the same input, those.
    pub legs: Option<LegLots>,
    /// For a trigger report of a known trigger (`Accepted`, `Fired`,
    /// `Cancelled`, `Deferred`): the trigger, so an edge renders its
    /// instrument, side and levels without state of its own (XM8-15b). Also
    /// on a trigger child's `Rejected` (the child's instrument and side) and
    /// on a refused cancel of a trigger that is still open.
    pub trigger: Option<OpenTrigger>,
    /// A `Done` cancelled by the settlement of its instrument's expiry
    /// (ADR 0025): the core records it as a mass cancel of the expiry
    /// input (sub-step 2.6), the only mass cancel such an input holds, and
    /// the edges name its reason `expired` ([`Record::cancel_reason`]).
    pub expired: bool,
}

impl Record {
    /// The reason of an order's cancel as the edges name it: the core's,
    /// or `None` for a cancel of an expiry's settlement (`expired` on the
    /// wire, ADR 0025). `None` too for any other output.
    #[must_use]
    pub const fn cancel_reason(&self) -> Option<CancelReason> {
        match &self.output {
            VenueOutput::Core(CoreOutput::Done {
                terminal: Terminal::Cancelled(r),
                ..
            }) if !self.expired => Some(*r),
            _ => None,
        }
    }

    /// The leg a refused order or trigger named (ADR 0028): its request's,
    /// or that of the trigger whose child it is.
    #[must_use]
    pub fn requested_leg(&self) -> Option<PositionSide> {
        self.request_ref
            .as_ref()
            .and_then(|r| r.leg)
            .or_else(|| self.trigger.and_then(|t| t.trigger.leg))
    }

    /// The reason of this record's `Rejected` as FIX and SBE name it (ADR
    /// 0028): an order the position mode refuses is `PositionSide` when it
    /// named a leg, and `Unsupported` when it named none, as a client that
    /// knows no legs has always read it. WS and REST say `PositionSide` for
    /// both.
    #[must_use]
    pub fn reject_reason(&self, reason: &RejectReason) -> s1::Reason {
        match reason {
            RejectReason::PositionSide if self.requested_leg().is_none() => {
                s1::S1::Unsupported.into()
            }
            _ => reason.into(),
        }
    }
}

/// The answer to a recovery request (S7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayAnswer {
    /// The oldest position kept, when the request named an older one.
    pub gap: Option<u64>,
    /// The records, in order, each a replay.
    pub records: Vec<Arc<Record>>,
    /// The last position sent (the one before the request when none).
    pub through: u64,
    /// The store's latest position when the answer was built.
    pub latest: u64,
}

#[derive(Debug, Default)]
struct StoreInner {
    records: VecDeque<Arc<Record>>,
    last: u64,
    dropped: u64,
}

/// One account's store. The hub appends; connection tasks read.
#[derive(Debug)]
pub struct AccountStore {
    inner: Mutex<StoreInner>,
    retention: usize,
}

impl AccountStore {
    /// An empty store keeping `retention` records.
    #[must_use]
    pub fn new(retention: usize) -> Self {
        Self {
            inner: Mutex::new(StoreInner::default()),
            retention: retention.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The latest position, 0 when empty.
    #[must_use]
    pub fn latest(&self) -> u64 {
        self.lock().last
    }

    /// The oldest position kept, if any.
    #[must_use]
    pub fn oldest(&self) -> Option<u64> {
        self.lock().records.front().map(|r| r.acct_seq)
    }

    /// Records dropped by the retention bound (for `diag/`).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Appends `record`, numbering it; returns it and the records the
    /// bound evicted.
    fn append(&self, mut record: Record) -> (Arc<Record>, Vec<Arc<Record>>) {
        let mut inner = self.lock();
        inner.last += 1;
        record.acct_seq = inner.last;
        let record = Arc::new(record);
        inner.records.push_back(Arc::clone(&record));
        let mut evicted = Vec::new();
        while inner.records.len() > self.retention {
            if let Some(old) = inner.records.pop_front() {
                evicted.push(old);
                inner.dropped += 1;
            }
        }
        (record, evicted)
    }

    /// Appends a placeholder record of input `seq`: for tests of the
    /// store's numbering, bound and replay.
    #[doc(hidden)]
    pub fn append_for_test(&self, seq: u64) -> u64 {
        let (r, _) = self.append(Record {
            acct_seq: 0,
            seq,
            index: 0,
            t: SimTime(seq),
            output: VenueOutput::Fundamental(xynthex_types::Decimal::ZERO),
            owner_session: 0,
            requesting_session: None,
            request_ref: None,
            as_of: None,
            position_side: None,
            legs: None,
            trigger: None,
            expired: false,
        });
        r.acct_seq
    }

    /// The records from position `from` on, at most `max` (S7).
    #[must_use]
    pub fn replay(&self, from: u64, max: usize) -> ReplayAnswer {
        let inner = self.lock();
        let latest = inner.last;
        let oldest = inner.records.front().map(|r| r.acct_seq);
        let gap = oldest.filter(|o| from < *o);
        let start = gap.unwrap_or(from).max(1);
        // The kept records have consecutive `acct_seq`s from `oldest`: the
        // first one asked for is at an offset, no scan under the lock.
        let skip = oldest.map_or(0, |o| {
            usize::try_from(start.saturating_sub(o)).unwrap_or(usize::MAX)
        });
        let records: Vec<Arc<Record>> = inner
            .records
            .range(skip.min(inner.records.len())..)
            .take(max.min(REPLAY_MAX))
            .cloned()
            .collect();
        debug_assert!(records.first().is_none_or(|r| r.acct_seq == start));
        let through = records
            .last()
            .map_or(start.saturating_sub(1), |r| r.acct_seq);
        ReplayAnswer {
            gap,
            records,
            through,
            latest,
        }
    }

    /// The records from position `from` on for which `keep` holds, at most
    /// `max` of them, in order (REST `GET /api/v1/fills`, one order's
    /// reports). `through` is the last position read: the next page starts
    /// after it; `gap` as in [`Self::replay`].
    #[must_use]
    pub fn select(&self, from: u64, max: usize, keep: impl Fn(&Record) -> bool) -> ReplayAnswer {
        let inner = self.lock();
        let latest = inner.last;
        let oldest = inner.records.front().map(|r| r.acct_seq);
        let gap = oldest.filter(|o| from < *o);
        let start = gap.unwrap_or(from).max(1);
        let skip = oldest.map_or(0, |o| {
            usize::try_from(start.saturating_sub(o)).unwrap_or(usize::MAX)
        });
        let mut records = Vec::new();
        let mut through = start.saturating_sub(1);
        for r in inner.records.range(skip.min(inner.records.len())..) {
            if records.len() >= max {
                break;
            }
            through = r.acct_seq;
            if keep(r) {
                records.push(Arc::clone(r));
            }
        }
        ReplayAnswer {
            gap,
            records,
            through,
            latest,
        }
    }
}

/// A connection task's replay cursor (S7 back pressure).
#[derive(Debug)]
pub struct ReplayCursor {
    store: Arc<AccountStore>,
    next: u64,
}

impl ReplayCursor {
    /// A replay of `store` from position `from`.
    #[must_use]
    pub const fn new(store: Arc<AccountStore>, from: u64) -> Self {
        Self { store, next: from }
    }

    /// The next answer, only while `live` holds less than half its
    /// capacity; `None` means wait (live reports go first).
    pub fn step<M>(&mut self, live: &Outbound<M>, max: usize) -> Option<ReplayAnswer> {
        if live.len() * 2 >= live.capacity() {
            return None;
        }
        let answer = self.store.replay(self.next, max);
        self.next = answer.through + 1;
        Some(answer)
    }

    /// True once the cursor has passed the latest position.
    #[must_use]
    pub fn done(&self) -> bool {
        self.next > self.store.latest()
    }
}

/// A session command as the edge pushed it: who, what, and the dialect's
/// reference.
#[derive(Debug, Clone)]
pub struct Request {
    /// The requesting session.
    pub session: SessionId,
    /// The command.
    pub command: SessionCommand,
    /// Its reference.
    pub request_ref: RequestRef,
}

/// A session's command, as its request keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCommand {
    /// An order command.
    Order(OrderCommand),
    /// A trigger command (XM8-15b).
    Trigger(TriggerCommand),
    /// A change of the account's position mode (ADR 0028).
    PositionMode {
        /// Hedge mode, or one way.
        hedge: bool,
    },
}

/// An open trigger of an account, in its [`AccountSnapshot`] (XM8-15b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenTrigger {
    /// The venue's id.
    pub id: TriggerId,
    /// The owner session.
    pub owner_session: u32,
    /// The trigger as placed.
    pub trigger: PlaceTrigger,
}

/// What the hub needs from the sessions: kept by the registry, which the
/// edges share.
pub trait SessionDirectory {
    /// The account of session `id`, open or closed.
    fn account_of(&self, id: SessionId) -> Option<AccountId>;
    /// The live sessions of `account`, with their live queues.
    fn live(&self, account: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)>;
    /// The store of `account`, if it is a declared external account.
    fn store(&self, account: AccountId) -> Option<Arc<AccountStore>>;
    /// Session `id`'s own queue, closing or not: for its `SessionClosed`
    /// only (S6 item 3).
    fn own_queue(&self, _id: SessionId) -> Option<Outbound<Arc<Record>>> {
        None
    }
    /// The request of `trace`, taken once.
    fn take_request(&self, trace: u64) -> Option<Request>;
}

fn lots_to_raw_qty(qty: u64) -> RawQty {
    RawQty(i64::try_from(qty).unwrap_or(i64::MAX))
}

#[derive(Debug, Clone)]
struct OrderRow {
    account: AccountId,
    as_of: AsOf,
    last_acct_seq: u64,
    /// The order's side and quantity are known (its `New` request was
    /// there). When not, its records carry no order fields.
    known: bool,
    /// Its limit, after any replace.
    price: Ticks,
    /// Venue acknowledgement axis for `ordstate-core` status projection.
    ack: AckState,
    /// Non-fill closure axis for `ordstate-core` status projection.
    closure: ClosureState,
    /// Cancellation reason recorded when `closure` transitions to `Canceled`.
    cancel_reason: Option<CancelReason>,
}

impl OrderRow {
    fn refresh_status(&mut self) {
        let projected = project_ord_status(
            self.ack,
            self.closure,
            false,
            false,
            lots_to_raw_qty(self.as_of.cum_qty),
            lots_to_raw_qty(self.as_of.leaves.0),
        );
        self.as_of.status = match projected {
            OrdStatus::New | OrdStatus::PendingNew => OrderStatus::New,
            OrdStatus::PartiallyFilled => OrderStatus::PartiallyFilled,
            OrdStatus::Filled => OrderStatus::Filled,
            OrdStatus::Canceled
            | OrdStatus::Expired
            | OrdStatus::Rejected
            | OrdStatus::PendingCancel
            | OrdStatus::PendingReplace => {
                OrderStatus::Cancelled(self.cancel_reason.unwrap_or(CancelReason::Requested))
            }
        };
    }
}

/// The hub's routing state.
#[derive(Debug, Default)]
pub struct Reports {
    orders: BTreeMap<OrderId, OrderRow>,
    /// Positions of external accounts, for an `AdlClose`'s side.
    positions: BTreeMap<(AccountId, InstrumentId), i64>,
    /// The external accounts in hedge mode (ADR 0028).
    hedged: BTreeSet<AccountId>,
    /// Their legs, per derivative traded since the mode was set.
    legs: BTreeMap<(AccountId, InstrumentId), LegLots>,
    /// The legs after the output being routed, set by `classify` and taken
    /// by `append_and_route` into the record.
    routed_legs: Option<LegLots>,
    /// Requests of dispatched inputs, until their `Committed`.
    requests: BTreeMap<u64, Request>,
    /// The account of the 2.9 input being read, and its plan.
    liquidating: Option<(AccountId, VecDeque<PlanOrder>)>,
    /// Records routed to no live session (for `diag/`), per account.
    undelivered: BTreeMap<AccountId, u64>,
    /// Session orders accepted with no `New` request to take their side
    /// and quantity from: their records carry no order fields.
    unknown_orders: u64,
    /// Liquidation accepts whose instrument is not the next plan order's.
    plan_mismatches: u64,
    /// The run is sealed: account view connections are refused.
    sealed: bool,
    /// Per account, the input and time of its last record.
    last_input: BTreeMap<AccountId, (u64, SimTime)>,
    /// Per account, its last liquidation record.
    liquidation: BTreeMap<AccountId, LiquidationStatus>,
    /// Per account, its last [`MAX_SETTLED`] settlements (XM8-18).
    settled: BTreeMap<AccountId, VecDeque<Settled>>,
    /// Open triggers of external sessions, from their `Accepted` to their
    /// `Fired` or `Cancelled` (XM8-15b).
    triggers: BTreeMap<TriggerId, OpenTrigger>,
    /// Children of triggers that fired, by owner and client id, until the
    /// child's `Accepted` or `Rejected` (the next outputs of the same input,
    /// CORE 8.3.5): the child takes its side and quantity from here, never
    /// from the request of the input it fired in. A refused child's record
    /// carries the trigger (`Record.trigger`), so an edge can name its
    /// instrument and side.
    children: BTreeMap<(Owner, ClOrdId), (OpenTrigger, Lots)>,
    /// The trigger of the output being routed, set by `classify_trigger`
    /// just before it routes, taken by `append_and_route` into the record.
    routed_trigger: Option<OpenTrigger>,
    /// The input being routed settles an expiry (ADR 0025): its mass
    /// cancels are the expired instruments' resting orders.
    expiry_input: bool,
    /// Account view connections (13.8.4): every record appended to the
    /// account's store, in commit order, with no session.
    watchers: BTreeMap<AccountId, Vec<Outbound<Arc<Record>>>>,
}

/// What one output means for routing.
struct Routed {
    account: AccountId,
    owner_session: u32,
    response: bool,
    to_all: bool,
    as_of: Option<AsOf>,
    position_side: Option<Side>,
}

/// The order a member output concerns, if any.
const fn order_of(out: &VenueOutput) -> Option<OrderId> {
    match out {
        VenueOutput::Core(
            CoreOutput::Accepted { order, .. }
            | CoreOutput::Replaced { order, .. }
            | CoreOutput::ReplaceRejected { order, .. }
            | CoreOutput::CancelRejected { order, .. }
            | CoreOutput::Done { order, .. },
        ) => Some(*order),
        VenueOutput::Core(CoreOutput::Fill(f)) => Some(f.order),
        _ => None,
    }
}

/// The request's `New` if it is the order of `owner` and `cl_ord_id`; an
/// output of another order in the same input never takes its fields.
fn new_of(request: Option<&Request>, owner: Owner, cl_ord_id: ClOrdId) -> Option<NewOrder> {
    match request.map(|r| r.command) {
        Some(SessionCommand::Order(OrderCommand::New(n)))
            if n.owner == owner && n.cl_ord_id == cl_ord_id =>
        {
            Some(n)
        }
        _ => None,
    }
}

/// The mode `request` asks for, if it asks for one (ADR 0028).
fn mode_of(request: Option<&Request>) -> Option<bool> {
    match request?.command {
        SessionCommand::PositionMode { hedge } => Some(hedge),
        _ => None,
    }
}

const fn session_of(owner: Owner) -> u32 {
    match owner {
        Owner::Session(s) => s.0,
        _ => 0,
    }
}

impl Reports {
    /// Fresh routing state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `accounts` start the run in hedge mode (ADR 0028): the hub hears of
    /// a later change from the outputs.
    pub fn set_hedged(&mut self, accounts: impl IntoIterator<Item = AccountId>) {
        self.hedged.extend(accounts);
    }

    /// Whether `account` is in hedge mode (ADR 0028).
    #[must_use]
    pub fn is_hedged(&self, account: AccountId) -> bool {
        self.hedged.contains(&account)
    }

    /// Orders in the table now.
    #[must_use]
    pub fn orders(&self) -> usize {
        self.orders.len()
    }

    /// Records no live session received, per account.
    #[must_use]
    pub fn undelivered(&self, account: AccountId) -> u64 {
        self.undelivered.get(&account).copied().unwrap_or(0)
    }

    /// Session orders accepted with no `New` request.
    #[must_use]
    pub const fn unknown_orders(&self) -> u64 {
        self.unknown_orders
    }

    /// Liquidation accepts whose instrument was not the next plan order's
    /// (0 unless the hub lost a plan order).
    #[must_use]
    pub const fn plan_mismatches(&self) -> u64 {
        self.plan_mismatches
    }

    /// At the seal: every account view connection is closed, and later ones
    /// are refused.
    pub fn seal(&mut self) {
        for q in self.watchers.values().flatten() {
            q.close();
        }
        self.watchers.clear();
        self.sealed = true;
    }

    /// The ingress item `trace` was dispatched as input `seq`.
    pub fn on_dispatched(&mut self, dir: &impl SessionDirectory, trace: u64, seq: u64) {
        if let Some(request) = dir.take_request(trace) {
            self.requests.insert(seq, request);
        }
    }

    fn account_of_owner(dir: &impl SessionDirectory, owner: Owner) -> Option<AccountId> {
        match owner {
            Owner::Session(s) => dir.account_of(s),
            _ => None,
        }
    }

    #[expect(clippy::too_many_lines, reason = "one match over the member outputs")]
    fn classify(
        &mut self,
        dir: &impl SessionDirectory,
        out: &VenueOutput,
        request: Option<&Request>,
    ) -> Option<Routed> {
        match out {
            VenueOutput::Core(CoreOutput::Accepted {
                order,
                owner,
                cl_ord_id,
                instrument,
                limit,
                ..
            }) => {
                let mut response = true;
                let (account, side, qty, leg, display, known) = match owner {
                    Owner::Session(_) => {
                        let account = Self::account_of_owner(dir, *owner)?;
                        if let Some((t, qty)) = self.children.remove(&(*owner, *cl_ord_id)) {
                            // A trigger's child: no request of its own.
                            response = false;
                            (account, t.trigger.side, qty, t.trigger.leg, None, true)
                        } else if let Some(n) = new_of(request, *owner, *cl_ord_id) {
                            (account, n.side, n.qty, n.flags.leg, n.flags.display, true)
                        } else {
                            // No `New` to take the side and quantity from:
                            // no order fields, counted, and no request to
                            // answer.
                            self.unknown_orders += 1;
                            response = false;
                            (account, Side::Buy, Lots(0), None, None, false)
                        }
                    }
                    Owner::Liquidation => {
                        // The plan's orders execute in plan order; each one
                        // ends in an `Accepted` or a `Rejected`.
                        let (account, plan) = self.liquidating.as_mut()?;
                        let p = plan.pop_front()?;
                        // A plan order on another instrument than the one
                        // accepted means the hub lost the plan's order: counted,
                        // never a panic of the hub thread.
                        if p.instrument != *instrument {
                            self.plan_mismatches += 1;
                        }
                        (*account, p.side, p.qty, None, None, true)
                    }
                    Owner::Agent(_) => return None,
                };
                dir.store(account)?;
                let as_of = AsOf {
                    order: *order,
                    owner_session: session_of(*owner),
                    instrument: *instrument,
                    side,
                    cl_ord_id: *cl_ord_id,
                    cum_qty: 0,
                    cum_cash: 0,
                    leaves: qty,
                    status: OrderStatus::New,
                    leg,
                    display,
                };
                let mut row = OrderRow {
                    account,
                    as_of,
                    last_acct_seq: 0,
                    known,
                    price: *limit,
                    ack: AckState::Acknowledged,
                    closure: ClosureState::Open,
                    cancel_reason: None,
                };
                row.refresh_status();
                let as_of = row.as_of;
                self.orders.insert(*order, row);
                Some(Routed {
                    account,
                    owner_session: as_of.owner_session,
                    response,
                    to_all: matches!(owner, Owner::Liquidation),
                    as_of: known.then_some(as_of),
                    position_side: None,
                })
            }
            VenueOutput::Core(CoreOutput::Rejected {
                owner: Owner::Liquidation,
                ..
            }) => {
                // A plan order the core refused: its plan entry is used up,
                // and the account hears it.
                let (account, plan) = self.liquidating.as_mut()?;
                plan.pop_front()?;
                let account = *account;
                dir.store(account)?;
                Some(Routed {
                    account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Core(CoreOutput::Rejected {
                owner, cl_ord_id, ..
            }) => {
                let account = Self::account_of_owner(dir, *owner)?;
                dir.store(account)?;
                // A refused trigger child answers no request; a refused
                // order answers its own `New` only.
                let child = self.children.remove(&(*owner, *cl_ord_id));
                let response = child.is_none() && new_of(request, *owner, *cl_ord_id).is_some();
                self.routed_trigger = child.map(|(t, _)| t);
                Some(Routed {
                    account,
                    owner_session: session_of(*owner),
                    response,
                    to_all: false,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Core(
                CoreOutput::Replaced { order, owner, .. }
                | CoreOutput::ReplaceRejected { order, owner, .. }
                | CoreOutput::CancelRejected { order, owner, .. },
            ) => {
                // The account is the sender's: a reject of a
                // cancel or replace naming another account's order belongs
                // to the requester, with no order fields; the order's row
                // is used only when it is the sender's account's.
                let account = Self::account_of_owner(dir, *owner)?;
                dir.store(account)?;
                let mine = self.orders.get_mut(order).filter(|r| r.account == account);
                let as_of = match mine {
                    Some(r) => {
                        if let VenueOutput::Core(CoreOutput::Replaced { qty, price, .. }) = out {
                            r.as_of.leaves = *qty;
                            r.price = *price;
                            r.refresh_status();
                        }
                        r.known.then_some(r.as_of)
                    }
                    None => None,
                };
                let owner_session = match self.orders.get(order) {
                    Some(r) if r.account == account => r.as_of.owner_session,
                    _ => session_of(*owner),
                };
                Some(Routed {
                    account,
                    owner_session,
                    response: true,
                    to_all: false,
                    as_of,
                    position_side: None,
                })
            }
            VenueOutput::Core(CoreOutput::Fill(f)) => {
                dir.store(f.account)?;
                let r = self.orders.get_mut(&f.order)?;
                r.as_of.cum_qty = r.as_of.cum_qty.saturating_add(f.qty.0);
                r.as_of.cum_cash = r
                    .as_of
                    .cum_cash
                    .saturating_add(f.price.0.saturating_mul(u128::from(f.qty.0)));
                r.as_of.leaves = f.leaves;
                r.refresh_status();
                let signed = i64::try_from(f.qty.0).unwrap_or(i64::MAX);
                let p = self.positions.entry((f.account, f.instrument)).or_default();
                *p = match f.side {
                    Side::Buy => p.saturating_add(signed),
                    Side::Sell => p.saturating_sub(signed),
                };
                let (as_of, known) = (r.as_of, r.known);
                // A hedged account's fill moves a leg, except on the spot
                // book: no order of it names a leg, and none has one.
                if self.hedged.contains(&f.account) {
                    let key = (f.account, f.instrument);
                    if f.leg.is_some() || self.legs.contains_key(&key) {
                        let legs = self.legs.entry(key).or_default();
                        legs.apply_fill(f.leg, f.side == Side::Buy, f.qty.0);
                        self.routed_legs = Some(*legs);
                    }
                }
                Some(Routed {
                    account: f.account,
                    owner_session: as_of.owner_session,
                    response: false,
                    to_all: as_of.owner_session == 0,
                    as_of: known.then_some(as_of),
                    position_side: None,
                })
            }
            VenueOutput::Core(CoreOutput::Done { order, terminal }) => {
                let r = self.orders.get_mut(order)?;
                match terminal {
                    Terminal::Filled => {
                        r.as_of.leaves = Lots(0);
                        if r.as_of.cum_qty > 0 {
                            r.refresh_status();
                        } else {
                            r.as_of.status = OrderStatus::Filled;
                        }
                    }
                    Terminal::Cancelled(reason) => {
                        r.closure = ClosureState::Canceled;
                        r.cancel_reason = Some(*reason);
                        r.as_of.leaves = Lots(0);
                        r.refresh_status();
                    }
                }
                let (as_of, known, account) = (r.as_of, r.known, r.account);
                Some(Routed {
                    account,
                    owner_session: as_of.owner_session,
                    response: matches!(terminal, Terminal::Cancelled(CancelReason::Requested)),
                    to_all: as_of.owner_session == 0,
                    as_of: known.then_some(as_of),
                    position_side: None,
                })
            }
            // Issue #22: the answer to the sender's mass cancel, after the
            // cancels it made (each routed as an order's `Done`).
            VenueOutput::Core(
                CoreOutput::MassCancelled(xynthex_core::outputs::MassCancelReport {
                    command, ..
                })
                | CoreOutput::MassCancelRejected { command, .. },
            ) => {
                let account = Self::account_of_owner(dir, command.owner)?;
                dir.store(account)?;
                let response = matches!(
                    request.map(|r| r.command),
                    Some(SessionCommand::Order(OrderCommand::MassCancel(m))) if m == *command
                );
                Some(Routed {
                    account,
                    owner_session: session_of(command.owner),
                    response,
                    to_all: false,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Core(CoreOutput::AdlClose(a)) => {
                dir.store(a.account)?;
                let key = (a.account, a.instrument);
                let before = self.positions.get(&key).copied().unwrap_or(0);
                self.positions.insert(key, a.position);
                if let Some(legs) = self.legs.get_mut(&key) {
                    legs.apply_adl(a.position);
                    self.routed_legs = Some(*legs);
                }
                let side = match before {
                    b if b > 0 => Some(Side::Buy),
                    b if b < 0 => Some(Side::Sell),
                    _ => None,
                };
                Some(Routed {
                    account: a.account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: side,
                })
            }
            // A carried position settled at the run change (ADR 0026):
            // stored for the account, its settlements keep it.
            VenueOutput::CarrySettled(c) => {
                dir.store(c.account)?;
                Some(Routed {
                    account: c.account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            // A position carried from the previous run (ADR 0026), set at
            // the run's start: stored for the account like an ADL close.
            VenueOutput::Carried(c) => {
                dir.store(c.account)?;
                self.positions.insert((c.account, c.instrument), c.q);
                Some(Routed {
                    account: c.account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            // The legs of a hedged account carried from the previous run
            // (ADR 0028), after its net positions.
            VenueOutput::CarriedLegs(c) => {
                dir.store(c.account)?;
                let legs = LegLots {
                    long: c.long.0,
                    short: c.short.0,
                };
                self.legs.insert((c.account, c.instrument), legs);
                self.routed_legs = Some(legs);
                Some(Routed {
                    account: c.account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            // The account's position mode (ADR 0028): the answer to the
            // request that set it, and news to every other session.
            VenueOutput::PositionModeChanged(change) => {
                dir.store(change.account)?;
                if change.hedge {
                    self.hedged.insert(change.account);
                } else {
                    self.hedged.remove(&change.account);
                    self.legs.retain(|(a, _), _| *a != change.account);
                }
                Some(Routed {
                    account: change.account,
                    owner_session: 0,
                    response: mode_of(request) == Some(change.hedge),
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::PositionModeRejected { change, .. } => {
                dir.store(change.account)?;
                let request = request.filter(|r| mode_of(Some(r)) == Some(change.hedge));
                Some(Routed {
                    account: change.account,
                    owner_session: request.map_or(0, |r| r.session.0),
                    response: request.is_some(),
                    to_all: false,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::SessionOpened { session, account } => {
                dir.store(*account)?;
                Some(Routed {
                    account: *account,
                    owner_session: session.0,
                    response: false,
                    to_all: false,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::SessionClosed { session, .. } => {
                let account = dir.account_of(*session)?;
                dir.store(account)?;
                Some(Routed {
                    account,
                    owner_session: session.0,
                    response: false,
                    to_all: false,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Liquidation(LiquidationRecord::Started(view)) => {
                self.liquidating = Some((view.account, VecDeque::new()));
                dir.store(view.account)?;
                Some(Routed {
                    account: view.account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Liquidation(LiquidationRecord::Plan {
                account, orders, ..
            }) => {
                self.liquidating = Some((*account, orders.iter().copied().collect()));
                None
            }
            VenueOutput::Liquidation(LiquidationRecord::Ended { account, .. }) => {
                self.liquidating = None;
                dir.store(*account)?;
                Some(Routed {
                    account: *account,
                    owner_session: 0,
                    response: false,
                    to_all: true,
                    as_of: None,
                    position_side: None,
                })
            }
            VenueOutput::Trigger(e) => self.classify_trigger(dir, e, request),
            _ => None,
        }
    }

    /// A trigger event of an external session's trigger (XM8-15b): to the
    /// requester for the answer to its command, and to the owner session
    /// (every live session of the account when it is closed) otherwise.
    fn classify_trigger(
        &mut self,
        dir: &impl SessionDirectory,
        e: &TriggerEvent,
        request: Option<&Request>,
    ) -> Option<Routed> {
        let routed = |account, owner_session, response| Routed {
            account,
            owner_session,
            response,
            to_all: false,
            as_of: None,
            position_side: None,
        };
        match e {
            TriggerEvent::Accepted { id, trigger } => {
                let Owner::Session(s) = trigger.owner else {
                    return None;
                };
                dir.store(trigger.account)?;
                self.triggers.insert(
                    *id,
                    OpenTrigger {
                        id: *id,
                        owner_session: s.0,
                        trigger: *trigger,
                    },
                );
                self.routed_trigger = self.triggers.get(id).copied();
                Some(routed(trigger.account, s.0, true))
            }
            TriggerEvent::Rejected {
                account,
                cl_ord_id,
                reason,
            } => {
                let r = request?;
                dir.store(*account)?;
                // A refused cancel of a trigger that is still open: the
                // record names it, so an edge can give its id and state.
                if matches!(reason, TriggerReject::NotOwner | TriggerReject::Session)
                    && matches!(
                        r.command,
                        SessionCommand::Trigger(TriggerCommand::Cancel(_))
                    )
                {
                    self.routed_trigger = self
                        .triggers
                        .values()
                        .find(|t| {
                            t.trigger.account == *account && t.trigger.cl_ord_id == *cl_ord_id
                        })
                        .copied();
                }
                Some(routed(*account, r.session.0, true))
            }
            TriggerEvent::Fired { id, child, qty, .. } => {
                let t = self.triggers.remove(id)?;
                self.children.insert((t.trigger.owner, *child), (t, *qty));
                self.routed_trigger = Some(t);
                Some(routed(t.trigger.account, t.owner_session, false))
            }
            TriggerEvent::Cancelled { id, reason, .. } => {
                let t = self.triggers.remove(id)?;
                let response = *reason == TriggerCancelReason::Requested;
                self.routed_trigger = Some(t);
                Some(routed(t.trigger.account, t.owner_session, response))
            }
            TriggerEvent::Deferred { id } => {
                let t = self.triggers.get(id)?;
                self.routed_trigger = Some(*t);
                Some(routed(t.trigger.account, t.owner_session, false))
            }
        }
    }

    /// `account`'s state as of its store's latest record, without its
    /// collateral (the hub adds it from the held views); `None` with no
    /// store. The open orders are the order table's live orders of the
    /// account with their fields known (an order accepted with no `New`
    /// has none, and is left out).
    #[must_use]
    pub fn snapshot_of(
        &self,
        dir: &impl SessionDirectory,
        account: AccountId,
    ) -> Option<AccountSnapshot> {
        let store = dir.store(account)?;
        let (seq, t) = self
            .last_input
            .get(&account)
            .copied()
            .unwrap_or((0, SimTime(0)));
        let orders = self.open_orders(account);
        let positions = self
            .positions
            .range((account, InstrumentId(0))..)
            .take_while(|((a, _), _)| *a == account)
            .filter(|(_, lots)| **lots != 0)
            .map(|((_, i), lots)| (*i, *lots))
            .collect();
        Some(AccountSnapshot {
            acct_seq: store.latest(),
            seq,
            t,
            orders,
            triggers: self
                .triggers
                .values()
                .filter(|t| t.trigger.account == account)
                .copied()
                .collect(),
            hedged: self.is_hedged(account),
            positions,
            legs: self
                .legs
                .range((account, InstrumentId(0))..)
                .take_while(|((a, _), _)| *a == account)
                .filter(|(_, legs)| !legs.is_flat())
                .map(|((_, i), legs)| (*i, *legs))
                .collect(),
            liquidation: self.liquidation.get(&account).copied(),
            settled: self
                .settled
                .get(&account)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default(),
            collateral: None,
            equity: Vec::new(),
        })
    }

    /// The open orders of `account`, by `OrderId`.
    fn open_orders(&self, account: AccountId) -> Vec<OpenOrder> {
        self.orders
            .iter()
            .filter(|(_, r)| r.account == account && r.known && !r.as_of.status.terminal())
            .map(|(order, r)| OpenOrder {
                order: *order,
                instrument: r.as_of.instrument,
                side: r.as_of.side,
                cl_ord_id: r.as_of.cl_ord_id,
                owner_session: r.as_of.owner_session,
                price: r.price,
                open: r.as_of.leaves,
                filled: Lots(r.as_of.cum_qty),
                status: r.as_of.status,
                leg: r.as_of.leg,
                display: r.as_of.display,
            })
            .collect()
    }

    /// The open orders of `account`, by `OrderId`, as in its snapshot;
    /// `None` with no store (REST `GET /api/v1/orders`).
    #[must_use]
    pub fn orders_of(
        &self,
        dir: &impl SessionDirectory,
        account: AccountId,
    ) -> Option<Vec<OpenOrder>> {
        dir.store(account)?;
        Some(self.open_orders(account))
    }

    /// The open triggers of `account`'s sessions, by id; `None` with no
    /// store (XM8-15b: REST `GET /api/v1/triggers`).
    #[must_use]
    pub fn triggers_of(
        &self,
        dir: &impl SessionDirectory,
        account: AccountId,
    ) -> Option<Vec<OpenTrigger>> {
        dir.store(account)?;
        Some(
            self.triggers
                .values()
                .filter(|t| t.trigger.account == account)
                .copied()
                .collect(),
        )
    }

    /// An account view connection: from now on, every record appended to
    /// `account`'s store is pushed to `queue`, in commit order. A queue that
    /// refuses a record (closed, or dropped as a slow subscriber) is
    /// forgotten; the connection recovers from the store (S7). Refused
    /// (its queue closed) for an account with no store, after the seal, or
    /// beyond [`crate::feeds::MAX_ACCOUNT_VIEWS`] open connections; closed
    /// ones are pruned first.
    ///
    /// # Errors
    ///
    /// [`SnapshotRefused`]; the queue is closed.
    pub fn watch(
        &mut self,
        dir: &impl SessionDirectory,
        account: AccountId,
        queue: Outbound<Arc<Record>>,
    ) -> Result<(), SnapshotRefused> {
        let refused = if self.sealed {
            Some(SnapshotRefused::Sealed)
        } else if dir.store(account).is_none() {
            Some(SnapshotRefused::NoStore)
        } else {
            None
        };
        if let Some(why) = refused {
            queue.close();
            return Err(why);
        }
        let w = self.watchers.entry(account).or_default();
        w.retain(|q| q.state() == crate::outbound::OutboundState::Open);
        if w.len() >= crate::feeds::MAX_ACCOUNT_VIEWS {
            queue.close();
            return Err(SnapshotRefused::Full);
        }
        w.push(queue);
        Ok(())
    }

    /// Whether `account` can take one more record watcher now.
    ///
    /// # Errors
    ///
    /// [`SnapshotRefused`] as [`Self::watch`] would answer.
    pub fn can_watch(
        &self,
        dir: &impl SessionDirectory,
        account: AccountId,
    ) -> Result<(), SnapshotRefused> {
        if self.sealed {
            return Err(SnapshotRefused::Sealed);
        }
        if dir.store(account).is_none() {
            return Err(SnapshotRefused::NoStore);
        }
        let open = self.watchers.get(&account).map_or(0, |w| {
            w.iter()
                .filter(|q| q.state() == crate::outbound::OutboundState::Open)
                .count()
        });
        if open >= crate::feeds::MAX_ACCOUNT_VIEWS {
            return Err(SnapshotRefused::Full);
        }
        Ok(())
    }

    /// Drops `account`'s closed account view connections now.
    pub fn prune(&mut self, account: AccountId) {
        if let Some(w) = self.watchers.get_mut(&account) {
            w.retain(|q| q.state() == crate::outbound::OutboundState::Open);
        }
    }

    /// The routes of one output: one per external account it concerns. An
    /// expiry concerns each account with a settlement row, and each hedged
    /// one whose matched pair it closed (ADR 0028), which has none but its
    /// legs; its record holds that account's rows and legs only.
    fn routes(
        &mut self,
        dir: &impl SessionDirectory,
        out: &VenueOutput,
        request: Option<&Request>,
    ) -> Vec<(Routed, VenueOutput)> {
        if let VenueOutput::Expiry(expiry) = out {
            let mut accounts: BTreeSet<AccountId> = BTreeSet::new();
            for s in &expiry.settlements {
                accounts.extend(s.rows.iter().map(|r| r.account));
            }
            accounts.extend(expiry.legs.iter().map(|l| l.account));
            return accounts
                .into_iter()
                .filter(|a| dir.store(*a).is_some())
                .map(|account| {
                    let mut own = expiry.clone();
                    own.legs.retain(|l| l.account == account);
                    let legs = &own.legs;
                    own.settlements.retain_mut(|s| {
                        s.rows.retain(|r| r.account == account);
                        // Settled: the position on the expired instrument is closed.
                        self.positions.remove(&(account, s.instrument));
                        self.legs.remove(&(account, s.instrument));
                        !s.rows.is_empty() || legs.iter().any(|l| l.instrument == s.instrument)
                    });
                    let routed = Routed {
                        account,
                        owner_session: 0,
                        response: false,
                        to_all: true,
                        as_of: None,
                        position_side: None,
                    };
                    (routed, VenueOutput::Expiry(own))
                })
                .collect();
        }
        self.classify(dir, out, request)
            .map(|r| (r, out.clone()))
            .into_iter()
            .collect()
    }

    /// Input `seq` at `t` produced `outputs`: appends the member outputs
    /// of external accounts to their stores and routes them (S6),
    /// and pushes them to the account view connections (13.8.4).
    pub fn on_committed<'a>(
        &mut self,
        dir: &impl SessionDirectory,
        seq: u64,
        t: SimTime,
        outputs: impl IntoIterator<Item = &'a VenueOutput>,
    ) {
        let request = self.requests.remove(&seq);
        let outputs: Vec<&VenueOutput> = outputs.into_iter().collect();
        self.expiry_input = outputs.iter().any(|o| matches!(o, VenueOutput::Expiry(_)));
        for (index, out) in outputs.iter().copied().enumerate() {
            // A carried net position that a hedged account holds as legs:
            // its `CarriedLegs` comes later in this input, and a view shows
            // those. Its spot position has none and is shown as it is.
            if let VenueOutput::Carried(c) = out
                && self.hedged.contains(&c.account)
            {
                self.routed_legs = outputs.iter().find_map(|o| match o {
                    VenueOutput::CarriedLegs(l)
                        if (l.account, l.instrument) == (c.account, c.instrument) =>
                    {
                        Some(LegLots {
                            long: l.long.0,
                            short: l.short.0,
                        })
                    }
                    _ => None,
                });
            }
            for (routed, own) in self.routes(dir, out, request.as_ref()) {
                self.append_and_route(dir, seq, t, index, &own, routed, request.as_ref());
            }
        }
        self.expiry_input = false;
    }

    #[expect(clippy::too_many_arguments, reason = "one record's coordinates")]
    fn append_and_route(
        &mut self,
        dir: &impl SessionDirectory,
        seq: u64,
        t: SimTime,
        index: usize,
        out: &VenueOutput,
        routed: Routed,
        request: Option<&Request>,
    ) {
        // Taken first: a record never carries another output's trigger.
        let trigger = self.routed_trigger.take();
        let legs = self.routed_legs.take();
        {
            let Some(store) = dir.store(routed.account) else {
                return;
            };
            let requesting = request.filter(|_| routed.response);
            let (record, evicted) = store.append(Record {
                acct_seq: 0,
                seq,
                index: u32::try_from(index).unwrap_or(u32::MAX),
                t,
                output: out.clone(),
                owner_session: routed.owner_session,
                requesting_session: requesting.map(|r| r.session),
                request_ref: requesting.map(|r| r.request_ref.clone()),
                as_of: routed.as_of,
                position_side: routed.position_side,
                legs,
                trigger,
                expired: self.expiry_input
                    && matches!(
                        out,
                        VenueOutput::Core(CoreOutput::Done {
                            terminal: Terminal::Cancelled(CancelReason::MassCancel),
                            ..
                        })
                    ),
            });
            self.last_input.insert(routed.account, (seq, t));
            let phase = match &record.output {
                VenueOutput::Liquidation(LiquidationRecord::Started(_)) => {
                    Some(LiquidationPhase::Started)
                }
                VenueOutput::Liquidation(LiquidationRecord::Ended { outcome, .. }) => {
                    Some(if outcome.ends() {
                        LiquidationPhase::Ended(*outcome)
                    } else {
                        LiquidationPhase::Working(*outcome)
                    })
                }
                _ => None,
            };
            if let Some(phase) = phase {
                self.liquidation.insert(
                    routed.account,
                    LiquidationStatus {
                        acct_seq: record.acct_seq,
                        seq,
                        t,
                        phase,
                    },
                );
            }
            // An expiry's rows of this account (routes kept only its own):
            // its settlement history, for the snapshot (XM8-18).
            if let VenueOutput::Expiry(e) = &record.output {
                let kept = self.settled.entry(routed.account).or_default();
                for st in &e.settlements {
                    for row in e.closed(st) {
                        if kept.len() == MAX_SETTLED {
                            kept.pop_front();
                        }
                        kept.push_back(Settled {
                            acct_seq: record.acct_seq,
                            seq,
                            t,
                            instrument: st.instrument,
                            leg: row.leg,
                            lots: row.q,
                            price: st.price,
                            cash: row.amount,
                            at_run_start: None,
                        });
                    }
                }
            }
            // A carried position settled at the run change (ADR 0026).
            if let VenueOutput::CarrySettled(c) = &record.output {
                let kept = self.settled.entry(routed.account).or_default();
                if kept.len() == MAX_SETTLED {
                    kept.pop_front();
                }
                kept.push_back(Settled {
                    acct_seq: record.acct_seq,
                    seq,
                    t,
                    instrument: InstrumentId(0),
                    leg: None,
                    lots: c.q,
                    price: c.price,
                    cash: c.cash,
                    at_run_start: Some(c.symbol.clone()),
                });
            }
            // The order's row follows the records of its own account only,
            // with or without order fields (L4, H1).
            if let Some(order) = order_of(&record.output)
                && let Some(row) = self.orders.get_mut(&order)
                && row.account == routed.account
            {
                row.last_acct_seq = record.acct_seq;
            }
            for old in evicted {
                if let Some(order) = order_of(&old.output)
                    && let Some(row) = self.orders.get(&order)
                    && row.account == routed.account
                    && row.last_acct_seq == old.acct_seq
                    && row.as_of.status.terminal()
                {
                    self.orders.remove(&order);
                }
            }
            // Recipients: the requester, the owner if live, or every live
            // session of the account.
            let live = dir.live(routed.account);
            let live_ids: BTreeSet<SessionId> = live.iter().map(|(s, _)| *s).collect();
            let owner_live =
                routed.owner_session != 0 && live_ids.contains(&SessionId(routed.owner_session));
            let mut to: BTreeSet<SessionId> = BTreeSet::new();
            if let Some(r) = requesting {
                to.insert(r.session);
            }
            if owner_live {
                to.insert(SessionId(routed.owner_session));
            } else if routed.to_all || routed.owner_session != 0 {
                to.extend(live_ids.iter().copied());
            }
            if matches!(
                out,
                VenueOutput::SessionOpened { .. } | VenueOutput::SessionClosed { .. }
            ) {
                to.retain(|s| s.0 == routed.owner_session);
            }
            let mut delivered = false;
            for (session, queue) in live {
                if to.contains(&session) {
                    delivered |= queue.try_push(Arc::clone(&record)).is_ok();
                }
            }
            // A closing session is not live, but it hears its own close
            // (the edge answers a Logout from it).
            if let VenueOutput::SessionClosed { session, .. } = out
                && !live_ids.contains(session)
                && let Some(queue) = dir.own_queue(*session)
            {
                delivered |= queue.try_push(Arc::clone(&record)).is_ok();
            }
            // A `SessionOpened` reaches the store before its session has a
            // queue, and a `SessionClosed` after its session left the live
            // set: neither means "no live session".
            if !delivered
                && !matches!(
                    out,
                    VenueOutput::SessionOpened { .. } | VenueOutput::SessionClosed { .. }
                )
            {
                *self.undelivered.entry(routed.account).or_default() += 1;
            }
            if let Some(watchers) = self.watchers.get_mut(&routed.account) {
                watchers.retain(|q| q.try_push(Arc::clone(&record)).is_ok());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::ConnectionKind;
    use xynthex_core::ledger::{SettlementRecord, SettlementRow};
    use xynthex_core::lifecycle::ExpiryRecord;
    use xynthex_types::{Decimal, Seq};

    /// Two declared external accounts, no session.
    struct Dir {
        stores: BTreeMap<AccountId, Arc<AccountStore>>,
    }

    impl SessionDirectory for Dir {
        fn account_of(&self, _: SessionId) -> Option<AccountId> {
            None
        }
        fn live(&self, _: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)> {
            Vec::new()
        }
        fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
            self.stores.get(&account).cloned()
        }
        fn take_request(&self, _: u64) -> Option<Request> {
            None
        }
    }

    fn row(account: u32, q: i64) -> SettlementRow {
        SettlementRow {
            account: AccountId(account),
            q,
            basis: 0,
            transfer: 0,
            realised: 0,
        }
    }

    /// An expiry reaches the store of each external account with a
    /// settlement row, holding that account's rows only, and an account
    /// view connection hears it with no session (13.8.4); an agent's rows
    /// (account 9, no store) are kept by no store.
    #[test]
    fn an_expiry_reaches_each_settled_account_and_its_watchers() {
        let (a, b) = (AccountId(1), AccountId(2));
        let dir = Dir {
            stores: [a, b]
                .into_iter()
                .map(|x| (x, Arc::new(AccountStore::new(16))))
                .collect(),
        };
        let mut reports = Reports::new();
        let watcher = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        let _ = reports.watch(&dir, a, watcher.clone());
        let settlement = |instrument: u32, rows| SettlementRecord {
            seq: Seq(7),
            t: SimTime(5),
            instrument: InstrumentId(instrument),
            expiry: SimTime(5),
            price: Decimal::ZERO,
            rows,
        };
        let expiry = VenueOutput::Expiry(ExpiryRecord {
            expiry: SimTime(5),
            price: Decimal::ZERO,
            samples: 1,
            fixings: Vec::new(),
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![
                settlement(3, vec![row(1, 2), row(9, -2)]),
                settlement(4, vec![row(2, -1), row(9, 1)]),
            ],
        });
        reports.on_committed(&dir, 7, SimTime(5), [&expiry]);

        let only = |account: AccountId| {
            let answer = dir.stores[&account].replay(1, 10);
            assert_eq!(answer.records.len(), 1, "{account:?}");
            let VenueOutput::Expiry(e) = &answer.records[0].output else {
                panic!("not an expiry");
            };
            e.settlements
                .iter()
                .flat_map(|s| s.rows.iter().map(move |r| (s.instrument, r.account, r.q)))
                .collect::<Vec<_>>()
        };
        assert_eq!(only(a), [(InstrumentId(3), a, 2)]);
        assert_eq!(only(b), [(InstrumentId(4), b, -1)]);
        let heard = watcher.drain();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].acct_seq, 1);
    }

    /// XM8-18: each account's snapshot keeps its own settlements, with the
    /// input, the signed position, the price and the cash, so a reload
    /// shows what expired; the history is bounded to the last
    /// [`MAX_SETTLED`].
    #[test]
    fn the_snapshot_keeps_the_accounts_own_settlements() {
        let (a, b) = (AccountId(1), AccountId(2));
        let dir = Dir {
            stores: [a, b]
                .into_iter()
                .map(|x| (x, Arc::new(AccountStore::new(256))))
                .collect(),
        };
        let mut reports = Reports::new();
        let price = Decimal::new(101_000, 2);
        let expiry = |seq: u64, rows: Vec<SettlementRow>| {
            VenueOutput::Expiry(ExpiryRecord {
                expiry: SimTime(seq),
                price,
                samples: 1,
                fixings: Vec::new(),
                carried: None,
                stale_count: 0,
                legs: Vec::new(),
                settlements: vec![SettlementRecord {
                    seq: Seq(seq),
                    t: SimTime(seq),
                    instrument: InstrumentId(3),
                    expiry: SimTime(seq),
                    price,
                    rows,
                }],
            })
        };
        let paid = |account: u32, q: i64, transfer: i128| SettlementRow {
            transfer,
            ..row(account, q)
        };
        let first = expiry(
            7,
            vec![paid(1, 10, 100_000_000), paid(2, -10, -100_000_000)],
        );
        reports.on_committed(&dir, 7, SimTime(7), [&first]);
        let snap = reports.snapshot_of(&dir, a).expect("a store");
        assert_eq!(
            snap.settled,
            [Settled {
                acct_seq: 1,
                seq: 7,
                t: SimTime(7),
                instrument: InstrumentId(3),
                leg: None,
                lots: 10,
                price,
                cash: 100_000_000,
                at_run_start: None,
            }]
        );
        let snap = reports.snapshot_of(&dir, b).expect("b store");
        assert_eq!(
            snap.settled
                .iter()
                .map(|s| (s.lots, s.cash))
                .collect::<Vec<_>>(),
            [(-10, -100_000_000)]
        );
        for seq in 8..8 + MAX_SETTLED as u64 {
            reports.on_committed(&dir, seq, SimTime(seq), [&expiry(seq, vec![paid(1, 1, 0)])]);
        }
        let snap = reports.snapshot_of(&dir, a).expect("a store");
        assert_eq!(snap.settled.len(), MAX_SETTLED);
        assert_eq!(snap.settled[0].seq, 8, "the oldest left");
    }

    /// QA N35: a pass that leaves work keeps the account's liquidation in
    /// progress in its snapshot, and a view that finds the account healthy
    /// (`Recovered` with no `Started`) ends it.
    #[test]
    fn a_pass_that_leaves_work_is_a_liquidation_in_progress() {
        use xynthex_core::liquidation::{LiquidationRecord, Outcome};
        let a = AccountId(1);
        let dir = Dir {
            stores: [(a, Arc::new(AccountStore::new(16)))].into_iter().collect(),
        };
        let mut reports = Reports::new();
        let ended = |outcome| {
            VenueOutput::Liquidation(LiquidationRecord::Ended {
                account: a,
                outcome,
            })
        };
        for (seq, outcome, phase) in [
            (1, Outcome::Open, LiquidationPhase::Working(Outcome::Open)),
            (
                2,
                Outcome::PlanUnavailable,
                LiquidationPhase::Working(Outcome::PlanUnavailable),
            ),
            (
                3,
                Outcome::Recovered,
                LiquidationPhase::Ended(Outcome::Recovered),
            ),
        ] {
            reports.on_committed(&dir, seq, SimTime(seq), [&ended(outcome)]);
            let snap = reports.snapshot_of(&dir, a).expect("a store");
            assert_eq!(snap.liquidation.map(|l| l.phase), Some(phase));
        }
    }

    /// ADR 0026: a carried position settled at the run change reaches its
    /// account's store only, and the account's snapshot keeps it among its
    /// settlements, marked with its symbol, at instrument 0.
    #[test]
    fn a_position_settled_at_the_run_change_is_kept_with_the_settlements() {
        use xynthex_core::venue::CarrySettled;
        let (a, b) = (AccountId(1), AccountId(2));
        let dir = Dir {
            stores: [a, b]
                .into_iter()
                .map(|x| (x, Arc::new(AccountStore::new(16))))
                .collect(),
        };
        let mut reports = Reports::new();
        let price = Decimal::new(10_103, 1);
        let settled = VenueOutput::CarrySettled(CarrySettled {
            account: a,
            symbol: "XYZ-20270107-1000-C".to_owned(),
            q: 3,
            price,
            cash: 1_030_000,
        });
        reports.on_committed(&dir, 1, SimTime(5), [&settled]);
        assert_eq!(dir.stores[&a].replay(1, 10).records.len(), 1);
        assert!(dir.stores[&b].replay(1, 10).records.is_empty());
        let snap = reports.snapshot_of(&dir, a).expect("a store");
        assert_eq!(
            snap.settled,
            [Settled {
                acct_seq: 1,
                seq: 1,
                t: SimTime(5),
                instrument: InstrumentId(0),
                leg: None,
                lots: 3,
                price,
                cash: 1_030_000,
                at_run_start: Some("XYZ-20270107-1000-C".to_owned()),
            }]
        );
        assert!(
            reports
                .snapshot_of(&dir, b)
                .expect("b store")
                .settled
                .is_empty()
        );
    }

    /// The order table forgets a terminal order when
    /// its last record leaves the store, and keeps a live one.
    #[test]
    fn the_order_table_forgets_an_order_its_store_evicted() {
        use xynthex_core::liquidation::{LiquidationRecord, PlanOrder};
        use xynthex_core::orders::Owner;
        use xynthex_core::outputs::{RejectReason, Terminal};
        use xynthex_types::{ClOrdId, InstrumentId, Lots, OrderId, Ticks};
        let acct = AccountId(1);
        let dir = Dir {
            stores: [(acct, Arc::new(AccountStore::new(2)))]
                .into_iter()
                .collect(),
        };
        let mut reports = Reports::new();
        let x = InstrumentId(3);
        let p = |qty| PlanOrder {
            instrument: x,
            side: Side::Sell,
            qty: Lots(qty),
            limit: Ticks(1),
        };
        let plan = VenueOutput::Liquidation(LiquidationRecord::Plan {
            account: acct,
            rule: String::new(),
            orders: vec![p(1), p(2), p(3), p(4)],
        });
        let accepted = |order| {
            VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(order),
                owner: Owner::Liquidation,
                cl_ord_id: ClOrdId(order),
                instrument: x,
                limit: Ticks(1),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            })
        };
        let rejected = VenueOutput::Core(CoreOutput::Rejected {
            owner: Owner::Liquidation,
            cl_ord_id: ClOrdId(9),
            reason: RejectReason::NotActive,
        });
        let done = VenueOutput::Core(CoreOutput::Done {
            order: OrderId(1),
            terminal: Terminal::Filled,
        });
        reports.on_committed(&dir, 1, SimTime(1), [&plan, &accepted(1), &done]);
        reports.on_committed(&dir, 2, SimTime(2), [&accepted(2)]);
        assert_eq!(reports.orders(), 2, "order 1's Done is still kept");
        // Two more records evict order 1's Accepted and Done: it goes;
        // order 2 is live and stays even when its record goes.
        reports.on_committed(&dir, 3, SimTime(3), [&rejected, &rejected]);
        assert_eq!(dir.stores[&acct].oldest(), Some(4));
        assert_eq!(reports.orders(), 1);
    }

    /// A directory with one account and one session of it, no live queue.
    struct OneSession {
        account: AccountId,
        store: Arc<AccountStore>,
    }

    impl SessionDirectory for OneSession {
        fn account_of(&self, id: SessionId) -> Option<AccountId> {
            (id == SessionId(1)).then_some(self.account)
        }
        fn live(&self, _: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)> {
            Vec::new()
        }
        fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
            (account == self.account).then(|| Arc::clone(&self.store))
        }
        fn take_request(&self, _: u64) -> Option<Request> {
            None
        }
    }

    /// Watchers, session records and orders the table does not know.
    #[test]
    fn watchers_session_records_and_unknown_orders() {
        use crate::feeds::MAX_ACCOUNT_VIEWS;
        use crate::outbound::OutboundState;
        use xynthex_core::orders::Owner;
        use xynthex_types::{ClOrdId, InstrumentId, OrderId, Ticks};
        let account = AccountId(1);
        let dir = OneSession {
            account,
            store: Arc::new(AccountStore::new(64)),
        };
        let mut reports = Reports::new();
        let q = || Outbound::new(ConnectionKind::Subscriber, 8, || {});
        // L1: no store, refused; a cap per account; closed ones pruned;
        // the seal closes them and refuses later ones.
        let other = q();
        let _ = reports.watch(&dir, AccountId(2), other.clone());
        assert_eq!(other.state(), OutboundState::Closed);
        let kept: Vec<_> = (0..MAX_ACCOUNT_VIEWS).map(|_| q()).collect();
        for w in &kept {
            let _ = reports.watch(&dir, account, w.clone());
        }
        let extra = q();
        let _ = reports.watch(&dir, account, extra.clone());
        assert_eq!(extra.state(), OutboundState::Closed);
        kept[0].close();
        let again = q();
        let _ = reports.watch(&dir, account, again.clone());
        assert_eq!(again.state(), OutboundState::Open);
        // L2: a session's open and close reach the store and are not
        // counted as undelivered.
        let opened = VenueOutput::SessionOpened {
            session: SessionId(1),
            account,
        };
        reports.on_committed(&dir, 1, SimTime(1), [&opened]);
        assert_eq!(reports.undelivered(account), 0);
        // L4: an accept with no `New` request: counted, no order fields.
        let accepted = VenueOutput::Core(CoreOutput::Accepted {
            order: OrderId(5),
            owner: Owner::Session(SessionId(1)),
            cl_ord_id: ClOrdId(1),
            instrument: InstrumentId(3),
            limit: Ticks(1),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        });
        reports.on_committed(&dir, 2, SimTime(2), [&accepted]);
        assert_eq!(reports.unknown_orders(), 1);
        let last = dir.store.replay(2, 10).records;
        assert!(last[0].as_of.is_none());
        assert_eq!(reports.undelivered(account), 1, "no live session for it");
        reports.seal();
        assert_eq!(again.state(), OutboundState::Closed);
        let late = q();
        let _ = reports.watch(&dir, account, late.clone());
        assert_eq!(late.state(), OutboundState::Closed);
    }

    /// A directory with one account, its session 1, and that session's
    /// `New` request for every trace (the test feeds them by hand).
    struct WithRequests {
        account: AccountId,
        store: Arc<AccountStore>,
        news: std::cell::RefCell<BTreeMap<u64, Request>>,
    }

    impl SessionDirectory for WithRequests {
        fn account_of(&self, id: SessionId) -> Option<AccountId> {
            (id == SessionId(1)).then_some(self.account)
        }
        fn live(&self, _: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)> {
            Vec::new()
        }
        fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
            (account == self.account).then(|| Arc::clone(&self.store))
        }
        fn take_request(&self, trace: u64) -> Option<Request> {
            self.news.borrow_mut().remove(&trace)
        }
    }

    /// Applies records to a snapshot, as a client does (13.8.4).
    fn fold(mut snap: AccountSnapshot, records: &[Arc<Record>]) -> AccountSnapshot {
        for r in records {
            assert_eq!(r.acct_seq, snap.acct_seq + 1, "no record lost or doubled");
            snap.acct_seq = r.acct_seq;
            (snap.seq, snap.t) = (r.seq, r.t);
            let set = |snap: &mut AccountSnapshot, a: &AsOf, price: Option<Ticks>| {
                snap.orders.retain(|o| o.order != a.order);
                if !a.status.terminal() {
                    let price = price.unwrap_or_else(|| {
                        unreachable!("an open order's price comes with its accept")
                    });
                    snap.orders.push(OpenOrder {
                        order: a.order,
                        instrument: a.instrument,
                        side: a.side,
                        leg: a.leg,
                        display: a.display,
                        cl_ord_id: a.cl_ord_id,
                        owner_session: a.owner_session,
                        price,
                        open: a.leaves,
                        filled: Lots(a.cum_qty),
                        status: a.status,
                    });
                    snap.orders.sort_by_key(|o| o.order);
                }
            };
            match (&r.output, r.as_of) {
                (VenueOutput::Core(CoreOutput::Accepted { limit, .. }), Some(a)) => {
                    set(&mut snap, &a, Some(*limit));
                }
                (VenueOutput::Core(CoreOutput::Replaced { price, .. }), Some(a)) => {
                    set(&mut snap, &a, Some(*price));
                }
                (VenueOutput::Core(CoreOutput::Fill(f)), Some(a)) => {
                    let price = snap
                        .orders
                        .iter()
                        .find(|o| o.order == a.order)
                        .map(|o| o.price);
                    set(&mut snap, &a, price.or(Some(Ticks(0))));
                    let p = snap.positions.entry(f.instrument).or_default();
                    *p += match f.side {
                        Side::Buy => i64::try_from(f.qty.0).unwrap(),
                        Side::Sell => -i64::try_from(f.qty.0).unwrap(),
                    };
                    snap.positions.retain(|_, v| *v != 0);
                }
                (VenueOutput::Core(CoreOutput::Done { .. }), Some(a)) => set(&mut snap, &a, None),
                _ => {}
            }
        }
        snap
    }

    /// XM4-09e (13.8.4): an order accepted before the store's retention
    /// horizon and still open is in the snapshot; a snapshot taken mid
    /// stream plus the records that follow on its queue equals the final
    /// snapshot, with no record lost or doubled.
    #[test]
    fn a_snapshot_and_its_records_are_the_whole_stream() {
        use crate::registry::RequestRef;
        use xynthex_core::orders::{NewOrder, OrderKind, Owner, Tif};
        use xynthex_core::outputs::{Fill, Liquidity};
        let account = AccountId(1);
        let dir = WithRequests {
            account,
            store: Arc::new(AccountStore::new(3)),
            news: std::cell::RefCell::default(),
        };
        let x = InstrumentId(3);
        let mut reports = Reports::new();
        let mut seq = 0_u64;
        let mut new = |reports: &mut Reports, order: u64, qty: u64| {
            seq += 1;
            let command = OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Session(SessionId(1)),
                account,
                cl_ord_id: ClOrdId(order),
                instrument: x,
                side: Side::Buy,
                qty: Lots(qty),
                kind: OrderKind::Limit {
                    price: Ticks(100 + u128::from(order)),
                    tif: Tif::Gtc,
                },
            });
            dir.news.borrow_mut().insert(
                seq,
                Request {
                    session: SessionId(1),
                    command: SessionCommand::Order(command),
                    request_ref: RequestRef::default(),
                },
            );
            reports.on_dispatched(&dir, seq, seq);
            let accepted = VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(order),
                owner: Owner::Session(SessionId(1)),
                cl_ord_id: ClOrdId(order),
                instrument: x,
                limit: Ticks(100 + u128::from(order)),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            });
            reports.on_committed(&dir, seq, SimTime(seq), [&accepted]);
            seq
        };
        let fill = |order: u64, qty: u64, leaves: u64| {
            VenueOutput::Core(CoreOutput::Fill(Fill {
                exec: xynthex_types::ExecId {
                    seq: xynthex_types::Seq(0),
                    index: 0,
                },
                trade: xynthex_types::TradeId(order),
                order: OrderId(order),
                account,
                instrument: x,
                side: Side::Buy,
                price: Ticks(100 + u128::from(order)),
                qty: Lots(qty),
                leaves: Lots(leaves),
                liquidity: Liquidity::Maker,
                fee: 0,
                leg: None,
            }))
        };
        // Order 1 rests; four more records push its accept out of a store
        // of three.
        new(&mut reports, 1, 10);
        for k in 2..=5 {
            new(&mut reports, k, 1);
        }
        assert!(
            dir.store.oldest().unwrap() > 1,
            "order 1's accept is evicted"
        );
        let snap = reports.snapshot_of(&dir, account).unwrap();
        assert!(
            snap.orders
                .iter()
                .any(|o| o.order == OrderId(1) && o.open == Lots(10))
        );
        // Mid stream: subscribe, then more traffic.
        let q = Outbound::new(ConnectionKind::Subscriber, 64, || {});
        reports.watch(&dir, account, q.clone()).unwrap();
        let s = new(&mut reports, 6, 2) + 1;
        reports.on_committed(&dir, s, SimTime(s), [&fill(1, 4, 6), &fill(6, 2, 0)]);
        let done = VenueOutput::Core(CoreOutput::Done {
            order: OrderId(6),
            terminal: Terminal::Filled,
        });
        reports.on_committed(&dir, s, SimTime(s), [&done]);
        let folded = fold(snap, &q.drain());
        let last = reports.snapshot_of(&dir, account).unwrap();
        assert_eq!(folded.acct_seq, last.acct_seq);
        assert_eq!((folded.seq, folded.t), (last.seq, last.t));
        assert_eq!(folded.orders, last.orders);
        assert_eq!(folded.positions, last.positions);
        assert_eq!(last.positions.get(&x), Some(&6));
    }

    /// A snapshot's positions follow an ADL close (the
    /// position the output names) and an expiry settlement (the position
    /// on the settled instrument is closed).
    #[test]
    fn snapshot_positions_follow_adl_and_expiry() {
        use xynthex_core::ledger::{SettlementRecord, SettlementRow};
        use xynthex_core::lifecycle::ExpiryRecord;
        use xynthex_types::{Decimal, Seq};
        let account = AccountId(1);
        let dir = OneSession {
            account,
            store: Arc::new(AccountStore::new(64)),
        };
        let mut reports = Reports::new();
        let (perp, future) = (InstrumentId(6), InstrumentId(7));
        reports.positions.insert((account, perp), -10);
        reports.positions.insert((account, future), 4);
        let adl = VenueOutput::Core(CoreOutput::AdlClose(xynthex_core::outputs::AdlFill {
            exec: xynthex_types::ExecId {
                seq: Seq(1),
                index: 0,
            },
            account,
            instrument: perp,
            lots: Lots(7),
            position: -3,
            cash: 0,
            at_mark: true,
        }));
        reports.on_committed(&dir, 1, SimTime(1), [&adl]);
        let snap = reports.snapshot_of(&dir, account).unwrap();
        assert_eq!(snap.positions.get(&perp), Some(&-3));
        assert_eq!(snap.positions.get(&future), Some(&4));
        let expiry = VenueOutput::Expiry(ExpiryRecord {
            expiry: SimTime(2),
            price: Decimal::ZERO,
            samples: 1,
            fixings: Vec::new(),
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![SettlementRecord {
                seq: Seq(2),
                t: SimTime(2),
                instrument: future,
                expiry: SimTime(2),
                price: Decimal::ZERO,
                rows: vec![SettlementRow {
                    account,
                    q: 4,
                    basis: 0,
                    transfer: 0,
                    realised: 0,
                }],
            }],
        });
        reports.on_committed(&dir, 2, SimTime(2), [&expiry]);
        let snap = reports.snapshot_of(&dir, account).unwrap();
        assert_eq!(snap.positions.get(&future), None, "settled: closed");
        assert_eq!(snap.positions.get(&perp), Some(&-3));
        assert_eq!((snap.seq, snap.acct_seq), (2, 2));
    }

    /// ADR 0028: a hedged account's carried derivative says its legs follow
    /// in the input, so a view shows those, and its carried spot position
    /// has none; the expiry of a matched pair is a settled row a leg.
    #[test]
    fn a_hedged_accounts_carry_and_expiry_go_by_leg() {
        use xynthex_core::ledger::{CarriedLegs, CarriedPosition, LegSettlement, SettlementRecord};
        use xynthex_core::lifecycle::ExpiryRecord;
        use xynthex_types::{Decimal, Seq};
        let account = AccountId(1);
        let dir = OneSession {
            account,
            store: Arc::new(AccountStore::new(64)),
        };
        let mut reports = Reports::new();
        reports.set_hedged([account]);
        let (spot, future, pair) = (InstrumentId(0), InstrumentId(7), InstrumentId(8));
        let net = |instrument, q| {
            VenueOutput::Carried(CarriedPosition {
                account,
                instrument,
                q,
                basis: 0,
            })
        };
        let legs = |instrument, long, short| {
            VenueOutput::CarriedLegs(CarriedLegs {
                account,
                instrument,
                long: (long, 0),
                short: (short, 0),
            })
        };
        let carried = [
            net(spot, 5),
            net(future, 2),
            legs(future, 3, -1),
            legs(pair, 1, -1),
        ];
        reports.on_committed(&dir, 1, SimTime(1), &carried);
        let told: Vec<_> = dir
            .store
            .replay(1, 10)
            .records
            .iter()
            .map(|r| r.legs.map(|l| (l.long, l.short)))
            .collect();
        assert_eq!(told, [None, Some((3, -1)), Some((3, -1)), Some((1, -1))]);

        let leg = |leg, q, transfer| LegSettlement {
            account,
            instrument: pair,
            leg,
            q,
            basis: 0,
            transfer,
            realised: transfer,
        };
        let expiry = VenueOutput::Expiry(ExpiryRecord {
            expiry: SimTime(2),
            price: Decimal::ONE,
            samples: 1,
            fixings: Vec::new(),
            carried: None,
            stale_count: 0,
            settlements: vec![SettlementRecord {
                seq: Seq(2),
                t: SimTime(2),
                instrument: pair,
                expiry: SimTime(2),
                price: Decimal::ONE,
                rows: Vec::new(),
            }],
            legs: vec![
                leg(PositionSide::Long, 1, 20),
                leg(PositionSide::Short, -1, -10),
            ],
        });
        reports.on_committed(&dir, 2, SimTime(2), [&expiry]);
        let snap = reports.snapshot_of(&dir, account).unwrap();
        assert_eq!(
            snap.settled
                .iter()
                .map(|s| (s.instrument, s.leg, s.lots, s.cash))
                .collect::<Vec<_>>(),
            [
                (pair, Some(PositionSide::Long), 1, 20),
                (pair, Some(PositionSide::Short), -1, -10),
            ]
        );
        assert!(!snap.legs.contains_key(&pair));
        assert!(snap.legs.contains_key(&future));
    }

    /// Two sessions of one account (XM8-15b): which are live is set by
    /// the test; each live one has a queue.
    struct TwoSessions {
        account: AccountId,
        store: Arc<AccountStore>,
        live: std::cell::RefCell<Vec<SessionId>>,
        queues: BTreeMap<SessionId, Outbound<Arc<Record>>>,
        news: std::cell::RefCell<BTreeMap<u64, Request>>,
    }

    impl TwoSessions {
        fn new() -> Self {
            let q = || Outbound::new(ConnectionKind::Session, 256, || {});
            Self {
                account: AccountId(1),
                store: Arc::new(AccountStore::new(256)),
                live: std::cell::RefCell::new(vec![SessionId(1), SessionId(2)]),
                queues: [(SessionId(1), q()), (SessionId(2), q())].into(),
                news: std::cell::RefCell::default(),
            }
        }

        fn drain(&self, s: u32) -> Vec<Arc<Record>> {
            self.queues[&SessionId(s)].drain()
        }
    }

    impl SessionDirectory for TwoSessions {
        fn account_of(&self, id: SessionId) -> Option<AccountId> {
            (id.0 == 1 || id.0 == 2).then_some(self.account)
        }
        fn live(&self, account: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)> {
            if account != self.account {
                return Vec::new();
            }
            self.live
                .borrow()
                .iter()
                .map(|s| (*s, self.queues[s].clone()))
                .collect()
        }
        fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
            (account == self.account).then(|| Arc::clone(&self.store))
        }
        fn take_request(&self, trace: u64) -> Option<Request> {
            self.news.borrow_mut().remove(&trace)
        }
    }

    mod triggers {
        use super::*;
        use xynthex_core::orders::{NewOrder, OrderKind, Tif};
        use xynthex_core::triggers::{TriggerChild, TriggerOp, TriggerReject, TriggerSource};

        const X: InstrumentId = InstrumentId(3);

        fn stop(session: u32, cl: u64, side: Side, qty: u64) -> PlaceTrigger {
            PlaceTrigger {
                owner: Owner::Session(SessionId(session)),
                account: AccountId(1),
                cl_ord_id: ClOrdId(cl),
                instrument: X,
                side,
                qty: Lots(qty),
                source: TriggerSource::Mark,
                op: TriggerOp::AtOrAbove,
                level: Ticks(200),
                child: TriggerChild::Limit {
                    price: Ticks(150),
                    tif: Tif::Gtc,
                },
                reduce_only: false,
                oco: None,
                leg: None,
            }
        }

        fn request(
            dir: &TwoSessions,
            r: &mut Reports,
            seq: u64,
            session: u32,
            cmd: SessionCommand,
        ) {
            dir.news.borrow_mut().insert(
                seq,
                Request {
                    session: SessionId(session),
                    command: cmd,
                    request_ref: RequestRef {
                        opaque: format!("req-{seq}").into_bytes(),
                        ..RequestRef::default()
                    },
                },
            );
            r.on_dispatched(dir, seq, seq);
        }

        /// Session 1's trigger 1 (client id 30, buy 3) rests, placed at
        /// input 1; the queues are drained.
        fn resting(dir: &TwoSessions, r: &mut Reports) {
            let p = stop(1, 30, Side::Buy, 3);
            request(
                dir,
                r,
                1,
                1,
                SessionCommand::Trigger(TriggerCommand::Place(p)),
            );
            let accepted = VenueOutput::Trigger(TriggerEvent::Accepted {
                id: TriggerId(1),
                trigger: p,
            });
            r.on_committed(dir, 1, SimTime(1), [&accepted]);
            let rec = dir.drain(1);
            assert_eq!(rec.len(), 1);
            assert_eq!(rec[0].request_ref.as_ref().unwrap().opaque, b"req-1");
            assert!(dir.drain(2).is_empty());
            assert_eq!(r.triggers_of(dir, AccountId(1)).unwrap().len(), 1);
        }

        fn fired(qty: u64) -> VenueOutput {
            VenueOutput::Trigger(TriggerEvent::Fired {
                id: TriggerId(1),
                account: AccountId(1),
                child: ClOrdId(30),
                qty: Lots(qty),
            })
        }

        fn child_accepted(order: u64) -> VenueOutput {
            VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(order),
                owner: Owner::Session(SessionId(1)),
                cl_ord_id: ClOrdId(30),
                instrument: X,
                limit: Ticks(150),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            })
        }

        /// The child's record: its trigger's side and quantity, no request.
        fn assert_child(rec: &Record, order: u64, qty: u64) {
            let a = rec.as_of.expect("order fields");
            assert_eq!(
                (a.order, a.side, a.leaves, a.cl_ord_id, a.owner_session),
                (OrderId(order), Side::Buy, Lots(qty), ClOrdId(30), 1)
            );
            assert_eq!(
                (rec.requesting_session, rec.request_ref.as_ref()),
                (None, None)
            );
        }

        fn in_snapshot(r: &Reports, dir: &TwoSessions, order: u64) -> Option<(Side, Lots)> {
            r.snapshot_of(dir, AccountId(1))
                .unwrap()
                .orders
                .iter()
                .find(|o| o.order == OrderId(order))
                .map(|o| (o.side, o.open))
        }

        #[test]
        fn a_child_fired_at_a_step_takes_its_triggers_fields() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            // A marks step: no request.
            r.on_committed(&dir, 2, SimTime(2), [&fired(3), &child_accepted(12)]);
            let rec = dir.drain(1);
            assert_eq!(rec.len(), 2);
            assert_child(&rec[1], 12, 3);
            assert!(dir.drain(2).is_empty());
            assert_eq!(in_snapshot(&r, &dir, 12), Some((Side::Buy, Lots(3))));
            assert_eq!(r.unknown_orders(), 0);
            assert!(r.triggers_of(&dir, AccountId(1)).unwrap().is_empty());
        }

        #[test]
        fn a_child_fired_in_another_sessions_request_is_not_that_requests() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            let sell = NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Session(SessionId(2)),
                account: AccountId(1),
                cl_ord_id: ClOrdId(5),
                instrument: X,
                side: Side::Sell,
                qty: Lots(7),
                kind: OrderKind::Market,
            };
            request(
                &dir,
                &mut r,
                2,
                2,
                SessionCommand::Order(OrderCommand::New(sell)),
            );
            let own = VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(11),
                owner: Owner::Session(SessionId(2)),
                cl_ord_id: ClOrdId(5),
                instrument: X,
                limit: Ticks(1),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            });
            r.on_committed(&dir, 2, SimTime(2), [&own, &fired(3), &child_accepted(12)]);
            let two = dir.drain(2);
            assert_eq!(two.len(), 1, "session 2 hears its own order only");
            assert_eq!(two[0].as_of.unwrap().leaves, Lots(7));
            assert_eq!(two[0].request_ref.as_ref().unwrap().opaque, b"req-2");
            let one = dir.drain(1);
            assert_eq!(one.len(), 2);
            assert_child(&one[1], 12, 3);
            assert_eq!(in_snapshot(&r, &dir, 12), Some((Side::Buy, Lots(3))));
            assert_eq!(in_snapshot(&r, &dir, 11), Some((Side::Sell, Lots(7))));
        }

        #[test]
        fn a_deferred_trigger_fires_its_child_at_a_later_input() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            let deferred = VenueOutput::Trigger(TriggerEvent::Deferred { id: TriggerId(1) });
            r.on_committed(&dir, 2, SimTime(2), [&deferred]);
            assert_eq!(dir.drain(1).len(), 1);
            assert_eq!(r.triggers_of(&dir, AccountId(1)).unwrap().len(), 1);
            // The next input is session 2's cancel of something else.
            request(
                &dir,
                &mut r,
                3,
                2,
                SessionCommand::Order(OrderCommand::Cancel(xynthex_core::orders::CancelOrder {
                    owner: Owner::Session(SessionId(2)),
                    order: OrderId(99),
                })),
            );
            r.on_committed(&dir, 3, SimTime(3), [&fired(2), &child_accepted(13)]);
            let one = dir.drain(1);
            assert_child(&one[1], 13, 2);
            assert!(dir.drain(2).is_empty());
            assert_eq!(in_snapshot(&r, &dir, 13), Some((Side::Buy, Lots(2))));
        }

        #[test]
        fn a_refused_child_answers_no_request() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            let sell = NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Session(SessionId(2)),
                account: AccountId(1),
                cl_ord_id: ClOrdId(5),
                instrument: X,
                side: Side::Sell,
                qty: Lots(7),
                kind: OrderKind::Market,
            };
            request(
                &dir,
                &mut r,
                2,
                2,
                SessionCommand::Order(OrderCommand::New(sell)),
            );
            let refused = VenueOutput::Core(CoreOutput::Rejected {
                owner: Owner::Session(SessionId(1)),
                cl_ord_id: ClOrdId(30),
                reason: xynthex_core::outputs::RejectReason::NoOppositePrice,
            });
            r.on_committed(&dir, 2, SimTime(2), [&fired(3), &refused]);
            assert!(dir.drain(2).is_empty(), "not an answer to session 2");
            let one = dir.drain(1);
            assert_eq!(one.len(), 2);
            assert_eq!(
                (one[1].requesting_session, one[1].request_ref.as_ref()),
                (None, None)
            );
            assert!(r.snapshot_of(&dir, AccountId(1)).unwrap().orders.is_empty());
        }

        #[test]
        fn with_the_owner_gone_the_accounts_live_sessions_hear_the_child() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            dir.live.borrow_mut().retain(|s| s.0 == 2);
            r.on_committed(&dir, 2, SimTime(2), [&fired(3), &child_accepted(12)]);
            let two = dir.drain(2);
            assert_eq!(two.len(), 2);
            assert_child(&two[1], 12, 3);
        }

        #[test]
        fn trigger_events_route_and_end_the_map() {
            let dir = TwoSessions::new();
            let mut r = Reports::new();
            resting(&dir, &mut r);
            // A refused placement answers its requester.
            let p = stop(2, 40, Side::Sell, 1);
            request(
                &dir,
                &mut r,
                2,
                2,
                SessionCommand::Trigger(TriggerCommand::Place(p)),
            );
            let rejected = VenueOutput::Trigger(TriggerEvent::Rejected {
                account: AccountId(1),
                cl_ord_id: ClOrdId(40),
                reason: TriggerReject::UnknownInstrument,
            });
            r.on_committed(&dir, 2, SimTime(2), [&rejected]);
            let two = dir.drain(2);
            assert_eq!(two[0].request_ref.as_ref().unwrap().opaque, b"req-2");
            assert!(dir.drain(1).is_empty());
            // Session 2 sees session 1's trigger, but its cancel of it is
            // the core's `NotOwner`, answered to session 2 only; the row
            // stays.
            request(
                &dir,
                &mut r,
                3,
                2,
                SessionCommand::Trigger(TriggerCommand::Cancel(
                    xynthex_core::triggers::CancelTrigger {
                        owner: Owner::Session(SessionId(2)),
                        account: AccountId(1),
                        cl_ord_id: ClOrdId(30),
                    },
                )),
            );
            let not_owner = VenueOutput::Trigger(TriggerEvent::Rejected {
                account: AccountId(1),
                cl_ord_id: ClOrdId(30),
                reason: TriggerReject::NotOwner,
            });
            r.on_committed(&dir, 3, SimTime(3), [&not_owner]);
            assert_eq!(
                dir.drain(2)[0].request_ref.as_ref().unwrap().opaque,
                b"req-3"
            );
            assert!(dir.drain(1).is_empty());
            let rows = r.triggers_of(&dir, AccountId(1)).unwrap();
            assert_eq!((rows.len(), rows[0].owner_session), (1, 1));
            // Every cancel reason ends the row; only a requested one is an
            // answer.
            for (k, reason) in [
                TriggerCancelReason::Requested,
                TriggerCancelReason::Liquidation,
                TriggerCancelReason::ReduceOnly,
                TriggerCancelReason::Oco,
                TriggerCancelReason::Expired,
                TriggerCancelReason::SessionClosed,
            ]
            .into_iter()
            .enumerate()
            {
                let seq = 10 + k as u64;
                let id = TriggerId(100 + k as u64);
                let p = stop(1, 50 + k as u64, Side::Buy, 1);
                let accepted = VenueOutput::Trigger(TriggerEvent::Accepted { id, trigger: p });
                r.on_committed(&dir, seq, SimTime(seq), [&accepted]);
                dir.drain(1);
                let requested = reason == TriggerCancelReason::Requested;
                if requested {
                    request(
                        &dir,
                        &mut r,
                        seq + 100,
                        1,
                        SessionCommand::Trigger(TriggerCommand::Cancel(
                            xynthex_core::triggers::CancelTrigger {
                                owner: Owner::Session(SessionId(1)),
                                account: AccountId(1),
                                cl_ord_id: p.cl_ord_id,
                            },
                        )),
                    );
                }
                let cancelled = VenueOutput::Trigger(TriggerEvent::Cancelled {
                    id,
                    account: AccountId(1),
                    reason,
                });
                let at = if requested { seq + 100 } else { seq };
                r.on_committed(&dir, at, SimTime(at), [&cancelled]);
                let rec = dir.drain(1);
                assert_eq!(rec.len(), 1, "{reason:?}");
                assert_eq!(rec[0].request_ref.is_some(), requested, "{reason:?}");
                assert!(dir.drain(2).is_empty(), "{reason:?}: the owner is live");
                assert!(
                    r.triggers_of(&dir, AccountId(1))
                        .unwrap()
                        .iter()
                        .all(|t| t.id != id),
                    "{reason:?}"
                );
            }
            // Trigger 1 is still open; another account sees no row.
            assert_eq!(r.triggers_of(&dir, AccountId(1)).unwrap().len(), 1);
            assert!(r.triggers_of(&dir, AccountId(2)).is_none());
            // With the owner gone, a cancel goes to the account's sessions.
            dir.live.borrow_mut().retain(|s| s.0 == 2);
            let cancelled = VenueOutput::Trigger(TriggerEvent::Cancelled {
                id: TriggerId(1),
                account: AccountId(1),
                reason: TriggerCancelReason::SessionClosed,
            });
            r.on_committed(&dir, 50, SimTime(50), [&cancelled]);
            assert_eq!(dir.drain(2).len(), 1);
            assert!(r.triggers_of(&dir, AccountId(1)).unwrap().is_empty());
        }

        #[test]
        fn ordstate_status_projection_and_lifecycle_transitions() {
            assert_eq!(OrderStatus::New.ord_status(), OrdStatus::New);
            assert_eq!(
                OrderStatus::PartiallyFilled.ord_status(),
                OrdStatus::PartiallyFilled
            );
            assert_eq!(OrderStatus::Filled.ord_status(), OrdStatus::Filled);
            assert_eq!(
                OrderStatus::Cancelled(CancelReason::Requested).ord_status(),
                OrdStatus::Canceled
            );

            let mut row = OrderRow {
                account: AccountId(1),
                as_of: AsOf {
                    order: OrderId(1),
                    owner_session: 1,
                    instrument: InstrumentId(1),
                    side: Side::Buy,
                    leg: None,
                    display: None,
                    cl_ord_id: ClOrdId(1),
                    cum_qty: 0,
                    cum_cash: 0,
                    leaves: Lots(10),
                    status: OrderStatus::New,
                },
                last_acct_seq: 0,
                known: true,
                price: Ticks(100),
                ack: AckState::Acknowledged,
                closure: ClosureState::Open,
                cancel_reason: None,
            };
            row.refresh_status();
            assert_eq!(row.as_of.status, OrderStatus::New);

            // Replace keeps New when nothing has filled yet.
            row.as_of.leaves = Lots(8);
            row.refresh_status();
            assert_eq!(row.as_of.status, OrderStatus::New);

            // Partial fill projects PartiallyFilled.
            row.as_of.cum_qty = 3;
            row.as_of.leaves = Lots(5);
            row.refresh_status();
            assert_eq!(row.as_of.status, OrderStatus::PartiallyFilled);

            // Full fill projects Filled.
            row.as_of.cum_qty = 8;
            row.as_of.leaves = Lots(0);
            row.refresh_status();
            assert_eq!(row.as_of.status, OrderStatus::Filled);

            // Cancellation after partial fill projects Cancelled with reason.
            let mut partial_cancel = OrderRow {
                as_of: AsOf {
                    cum_qty: 2,
                    leaves: Lots(0),
                    status: OrderStatus::PartiallyFilled,
                    ..row.as_of
                },
                closure: ClosureState::Canceled,
                cancel_reason: Some(CancelReason::SessionClose),
                ..row
            };
            partial_cancel.refresh_status();
            assert_eq!(
                partial_cancel.as_of.status,
                OrderStatus::Cancelled(CancelReason::SessionClose)
            );
        }
    }
}

#[cfg(test)]
mod select_tests {
    use super::*;

    /// REST pages: `select` keeps the matching records up to `max` and
    /// says how far it read, so the next page starts after `through`; a
    /// position before the oldest kept is a gap, as in `replay`.
    #[test]
    fn select_pages_the_matching_records() {
        let store = AccountStore::new(8);
        for seq in 1..=10 {
            store.append_for_test(seq);
        }
        // Positions 3 to 10 are kept (retention 8).
        let even = |r: &Record| r.seq.is_multiple_of(2);
        let page = store.select(1, 2, even);
        assert_eq!(page.gap, Some(3));
        assert_eq!(
            page.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [4, 6]
        );
        assert_eq!((page.through, page.latest), (6, 10));
        let next = store.select(page.through + 1, 10, even);
        assert_eq!(next.gap, None);
        assert_eq!(
            next.records.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [8, 10]
        );
        assert_eq!(next.through, 10);
        let past = store.select(11, 10, even);
        assert!(past.records.is_empty());
        assert_eq!(past.through, 10);
    }
}
