//! The order flow of the core (CORE 8.3): admission, the book call on the
//! committed path, and the outputs. Linear books and option leaves go
//! through the same flow ([`Book`]).
//!
//! - **Admission** (in this order): a `ClOrdId` the owner has not used,
//!   then a listed and `Active` instrument, a quantity in
//!   `[min_qty, max_qty]`, a non-zero limit, the collar of a market order,
//!   the price band (ADR 0027), the loss limit (QA N32), a free
//!   `OrderId`, and last the [`Admission`] hook (rate limits and
//!   collateral, XM2-11), which reserves a hold. A refusal is
//!   [`CoreOutput::Rejected`], with no book call. The `ClOrdId` is used from
//!   the duplicate check on, even if the order is then rejected.
//! - **Market orders** become IOC limits at the best opposite price plus
//!   (buy) or minus (sell) the instrument's collar, read when the input is
//!   applied: a buy limit that overflows is rejected, a sell limit is at
//!   least 1 tick, and no opposite price is a reject.
//! - **The price band** (ADR 0027), when [`Admission::price_band`] gives
//!   one: no buy above its `high` and no sell below its `low`, so no
//!   trade prints outside it. A resting (GTC) order or a replace priced
//!   beyond it is rejected `PriceBand`. A market order, an IOC or a FOK
//!   beyond it is clipped to it: it trades only inside the band, an
//!   unfilled remainder is cancelled `PriceBand`, and one whose clipped
//!   limit no longer reaches the opposite side (or a FOK the band leaves
//!   short) is rejected `PriceBand` with nothing traded. An option's band
//!   is 5 % of the index, or 10 % of its mark if that is more.
//! - **The loss limit** (QA N32), when [`Admission::loss_limit`] gives
//!   one: a risk-reducing market order, IOC or FOK whose loss against the
//!   mark the account cannot pay is clipped to the worst price it can. The
//!   remainder is cancelled `IocRemainder`; one that then reaches nothing,
//!   or a FOK left short, is rejected `InsufficientCollateral`.
//! - **The book call** is the committed path (CORE 8.3.1), checked against
//!   the book's listener on every call:
//!   - taken: accepted, the fills, and `Filled` if nothing rests;
//!   - refused with committed trades: accepted, those fills, then the order
//!     cancelled with the reason the error maps to; an error with no cancel
//!     reason is `Fatal` after the fills;
//!   - refused with nothing committed: rejected, and the `OrderId` is not
//!     consumed. A FOK that cannot fill and an IOC with nothing to match
//!     are this case. A duplicate `OrderId` is `Fatal`: the core issues
//!     every id (CORE 8.3.2).
//! - **Reconciliation** after every call, before any terminal output: each
//!   maker of the call's trades, the incoming order and, with self-trade
//!   prevention on, each resting order of the taker's account on the other
//!   side that the taker's limit reaches must match the book. One of those
//!   that left the book without trading was cancelled by self-trade
//!   prevention (CORE 8.3.3), also when the taker itself was rejected; any
//!   other difference is `Fatal`.
//! - **Replaces** (CORE 8.3.2) are measured against the open quantity. At
//!   the same price, a smaller quantity sizes the order down in place and
//!   keeps its queue priority, and the same quantity is a no-op. Otherwise
//!   the order is cancelled and added again with the same `OrderId` on the
//!   committed path, at the back of the queue, and may trade like a new
//!   order. If the book refuses the re-added order before any fill, the
//!   replace is rejected and the order ends `Cancelled(ReplaceRejected)`.
//! - **Cancels** come from the order table, one book cancel per order; only
//!   the owner may cancel, and an instrument that is `Halted` still accepts
//!   cancels.
//!
//! # Admission holds
//!
//! [`Admission::reserve`] (a new order) and [`Admission::resize`] (a
//! replace) are the last checks before the book, and return a hold. From
//! there the exchange settles that hold exactly once on every path: it
//! commits it when the order enters the table (or takes its new shape),
//! before any terminal output or release of that order, and rolls it back
//! otherwise, including on a `Fatal` before that point. Every order that
//! leaves the table (filled, cancelled, or cancelled by a replace the book
//! then refused) is passed to [`Admission::released`] once.

use crate::orders::{
    CancelOrder, MAX_TRANCHES, MassCancel, NewOrder, OrderCommand, OrderEntry, OrderKind,
    OrderTable, ReplaceOrder, Side, Tif,
};
use crate::outputs::{
    AdmissionReject, CancelReason, CancelReject, CoreOutput, FatalReason, Fill, LevelDelta,
    Liquidity, MassCancelReport, RejectReason, ReplaceReject, Terminal, Trade,
};
use crate::router::{Book, BookOrder, Iceberg, InstrumentStatus, Router, Submitted, user_id};
use orderbook_rs::{STPMode, TradeResult};
use pricelevel::Id;
use std::collections::BTreeSet;
use xynthex_types::{
    AccountId, Decimal, ExecId, InstrumentId, Lots, OrderId, Seq, SimTime, Ticks, TradeId,
};

/// Admission checks that live outside the order flow (XM2-11: rate limits,
/// the collateral pre-trade check). A refusal is typed, and a refused order
/// never reaches a book.
///
/// A successful check returns a hold. The exchange settles each hold
/// exactly once, with [`Self::commit`] or [`Self::rollback`] (see the
/// module docs); an implementation may count on that, and on `commit`
/// coming before any [`Self::released`] of the same order.
pub trait Admission {
    /// What a successful check reserved, until it is committed or rolled
    /// back.
    type Hold;

    /// Admits `order` with the limit it will be submitted at.
    ///
    /// # Errors
    ///
    /// The typed refusal.
    fn reserve(
        &mut self,
        order: &NewOrder,
        limit: Ticks,
        t: SimTime,
    ) -> Result<Self::Hold, AdmissionReject>;

    /// Admits the live order `entry` taking the limit `price` and the open
    /// quantity `qty` (a replace).
    ///
    /// # Errors
    ///
    /// The typed refusal; the order keeps its shape.
    fn resize(
        &mut self,
        entry: &OrderEntry,
        price: Ticks,
        qty: Lots,
        t: SimTime,
    ) -> Result<Self::Hold, AdmissionReject>;

    /// The order of `hold` is in the table as `entry`: a new order was
    /// accepted, or a replaced order took its new shape, which supersedes
    /// what was held for the old one.
    fn commit(&mut self, hold: Self::Hold, entry: &OrderEntry);

    /// The order of `hold` did not take the reserved shape: undo it. After
    /// a replace the old shape stays held, unless the order also leaves the
    /// table ([`Self::released`]).
    fn rollback(&mut self, hold: Self::Hold);

    /// `order` left the table (filled or cancelled): release what was held
    /// for it.
    fn released(&mut self, order: &OrderEntry) {
        let _ = order;
    }

    /// Whether `order` closes its account's whole position on the
    /// instrument (its side reduces it and its quantity is the position's
    /// size): such an order may be below the instrument's `min_qty`, the
    /// dust close (CORE 8.3.5). None by default.
    fn closes_position(&self, order: &NewOrder) -> bool {
        let _ = order;
        false
    }

    /// The account's signed position (lots) on the instrument of the
    /// reduce-only order being admitted, a new one or a replace (issue
    /// #21). `None` when it is not known: a reduce-only order is then
    /// refused.
    fn reduce_only_position(&self) -> Option<i64> {
        None
    }

    /// Whether the new order being admitted names a leg it may not, or
    /// names none where it must (ADR 0028). Never by default.
    fn wrong_leg(&self) -> bool {
        false
    }

    /// The price band of the instrument of the order or replace being
    /// admitted (ADR 0027), from its last published mark. `None`: no band
    /// (an instrument with no mark yet, a liquidation order on an option,
    /// or an exchange without marks).
    fn price_band(&self) -> Option<PriceBand> {
        None
    }

    /// The worst price the account can pay for the immediate risk-reducing
    /// order being admitted (QA N32), when its own limit costs more than it
    /// has: the order is clipped to it. It is on the limit's near side and
    /// reaches the opposite side. `None` otherwise.
    fn loss_limit(&self) -> Option<Ticks> {
        None
    }
}

/// Whether a reduce-only order of `side` and open quantity `qty` only
/// reduces the signed position `q`, with `others` the open quantity of the
/// account's other reduce-only orders on that side (issue #21).
#[must_use]
pub const fn reduce_only_fits(q: i64, side: Side, qty: u64, others: u64) -> bool {
    let reduces = match side {
        Side::Buy => q < 0,
        Side::Sell => q > 0,
    };
    match qty.checked_add(others) {
        Some(total) => reduces && total <= q.unsigned_abs(),
        None => false,
    }
}

/// Admits every order (until XM2-11).
#[derive(Debug, Clone, Copy, Default)]
pub struct AdmitAll;

impl Admission for AdmitAll {
    type Hold = ();

    fn reserve(
        &mut self,
        _order: &NewOrder,
        _limit: Ticks,
        _t: SimTime,
    ) -> Result<(), AdmissionReject> {
        Ok(())
    }

    fn resize(
        &mut self,
        _entry: &OrderEntry,
        _price: Ticks,
        _qty: Lots,
        _t: SimTime,
    ) -> Result<(), AdmissionReject> {
        Ok(())
    }

    fn commit(&mut self, _hold: (), _entry: &OrderEntry) {}

    fn rollback(&mut self, _hold: ()) {}
}

/// A core input of this slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CoreInput {
    /// A class 3 order command.
    Order(OrderCommand),
}

/// The outputs of one input, with their execution ids.
struct Outputs {
    seq: Seq,
    /// The execution index of the first output: 0, unless the input's
    /// outputs follow others of the same `seq` (sub-step 2.9).
    base: u32,
    list: Vec<CoreOutput>,
}

impl Outputs {
    fn push(&mut self, output: CoreOutput) {
        self.list.push(output);
    }

    /// The execution id the next output will have, if its index fits.
    fn next_exec(&self) -> Option<ExecId> {
        u32::try_from(self.list.len())
            .ok()
            .and_then(|i| self.base.checked_add(i))
            .map(|index| ExecId {
                seq: self.seq,
                index,
            })
    }

    fn fatal(&mut self, reason: FatalReason) {
        self.list.push(CoreOutput::Fatal(reason));
    }
}

/// A price an input touched: `(side rank, price)`, bids (0) before asks (1).
type Touched = BTreeSet<(u8, u128)>;

/// What the matches of one call produced, for the outputs after the fills.
#[derive(Default)]
struct Matched {
    /// Prices touched, for the L2 deltas.
    touched: Touched,
    /// Makers that filled out, in match order.
    done: Vec<OrderId>,
    /// Every maker of the call's trades, for the reconciliation.
    makers: BTreeSet<OrderId>,
    /// Trades whose two fill legs were emitted, in match order.
    trades: Vec<Trade>,
}

/// How the incoming order of a book call came about.
#[derive(Clone, Copy)]
enum Incoming {
    /// A new order, and what clipped its limit.
    New(NewOrder, Option<Clip>),
    /// A replace of `old`, already cancelled in the book.
    Replace(OrderEntry),
}

/// What clipped the limit of an immediate order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clip {
    /// The price band (ADR 0027).
    Band,
    /// The loss the account can pay ([`Admission::loss_limit`]).
    Loss,
}

const fn side_rank(side: Side) -> u8 {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

const fn opposite(side: Side) -> Side {
    match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

/// The collar limit of a market order.
fn collar_limit(book: &Book, side: Side, collar: Ticks) -> Result<Ticks, RejectReason> {
    match side {
        Side::Buy => {
            let ask = book.best_ask().ok_or(RejectReason::NoOppositePrice)?;
            ask.0
                .checked_add(collar.0)
                .map(Ticks)
                .ok_or(RejectReason::CollarOverflow)
        }
        Side::Sell => {
            let bid = book.best_bid().ok_or(RejectReason::NoOppositePrice)?;
            Ok(Ticks(bid.0.saturating_sub(collar.0).max(1)))
        }
    }
}

/// The share of the mark on either side of it that the price band allows
/// (ADR 0027): 5 %.
pub const PRICE_BAND: Decimal = Decimal::from_parts(5, 0, 0, false, 2);

/// An instrument's price band in ticks (ADR 0027): a buy may not be priced
/// above `high`, a sell not below `low`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceBand {
    /// The lowest price a sell may take.
    pub low: Ticks,
    /// The highest price a buy may take.
    pub high: Ticks,
}

impl PriceBand {
    /// [`PRICE_BAND`] around `mark`, on the grid of `tick`: `low` is
    /// `mark * (1 - 5 %)` rounded up to a tick (at least 1), `high` is
    /// `mark * (1 + 5 %)` rounded down. `None` for a mark or a tick that
    /// is not positive, or a band that does not fit in ticks.
    #[must_use]
    pub fn around(mark: Decimal, tick: Decimal) -> Option<Self> {
        if mark <= Decimal::ZERO || tick <= Decimal::ZERO {
            return None;
        }
        let low = mark
            .checked_mul(Decimal::ONE - PRICE_BAND)?
            .checked_div(tick)?
            .ceil();
        let high = mark
            .checked_mul(Decimal::ONE + PRICE_BAND)?
            .checked_div(tick)?
            .floor();
        let low = u128::try_from(low).ok()?.max(1);
        let high = u128::try_from(high).ok()?;
        (low <= high).then_some(Self {
            low: Ticks(low),
            high: Ticks(high),
        })
    }

    /// True if a `side` order at `limit` is beyond the band: a buy above
    /// `high` or a sell below `low`.
    #[must_use]
    pub fn beyond(&self, side: Side, limit: Ticks) -> bool {
        match side {
            Side::Buy => limit > self.high,
            Side::Sell => limit < self.low,
        }
    }

    /// An option's band: [`PRICE_BAND`] of `index` on either side of
    /// `mark`, since a deep out of the money option's mark is a few ticks
    /// or 0 and a share of it would refuse every order; or twice
    /// [`PRICE_BAND`] of `mark` if that is more. The options makers quote a
    /// share of the mark on each side (5 % in the library's profile), which
    /// passes 5 % of the index once the option is worth more than the
    /// index, as a put struck at twice it is. `low` is that much
    /// under the mark, rounded up to a tick (at least 1); `high` is that
    /// much over it, rounded down. `None` for a negative mark, an index or
    /// a tick that is not positive, or a band that does not fit in ticks.
    #[must_use]
    pub fn around_option(mark: Decimal, index: Decimal, tick: Decimal) -> Option<Self> {
        if mark < Decimal::ZERO || index <= Decimal::ZERO || tick <= Decimal::ZERO {
            return None;
        }
        let width = index
            .checked_mul(PRICE_BAND)?
            .max(mark.checked_mul(PRICE_BAND)?.checked_mul(Decimal::TWO)?);
        let low = mark
            .checked_sub(width)?
            .max(Decimal::ZERO)
            .checked_div(tick)?
            .ceil();
        let high = mark.checked_add(width)?.checked_div(tick)?.floor();
        let low = u128::try_from(low).ok()?.max(1);
        let high = u128::try_from(high).ok()?;
        (low <= high).then_some(Self {
            low: Ticks(low),
            high: Ticks(high),
        })
    }

    /// `limit` clipped to the band on `side`'s aggressive edge.
    #[must_use]
    pub fn clip(&self, side: Side, limit: Ticks) -> Ticks {
        match side {
            Side::Buy => limit.min(self.high),
            Side::Sell => limit.max(self.low),
        }
    }
}

/// True if a `side` order at `limit` would take liquidity from `book`:
/// its limit reaches the best opposite price (a post-only order, issue
/// #20).
pub(crate) fn would_cross(book: &Book, side: Side, limit: Ticks) -> bool {
    match side {
        Side::Buy => book.best_ask().is_some_and(|ask| limit >= ask),
        Side::Sell => book.best_bid().is_some_and(|bid| limit <= bid),
    }
}

/// The core's order flow over the router and the order table.
pub struct Exchange<A> {
    router: Router,
    table: OrderTable,
    last_trade_id: u64,
    admission: A,
    /// True while a trigger's child that closes a leg is submitted
    /// ([`Self::set_closing_child`]); false between inputs.
    closing_child: bool,
}

impl<A: Admission> Exchange<A> {
    /// An exchange over `router`, with no orders yet.
    #[must_use]
    pub fn new(router: Router, admission: A) -> Self {
        Self {
            router,
            table: OrderTable::new(),
            last_trade_id: 0,
            admission,
            closing_child: false,
        }
    }

    /// The next orders are, or no longer are, the child of a trigger that
    /// closes a leg (ADR 0028): one that rests is bounded by its leg alone,
    /// and the venue then cancels the older closes it leaves uncovered.
    pub(crate) const fn set_closing_child(&mut self, on: bool) {
        self.closing_child = on;
    }

    /// The router.
    #[must_use]
    pub const fn router(&self) -> &Router {
        &self.router
    }

    /// The router, to list instruments and change their status.
    pub fn router_mut(&mut self) -> &mut Router {
        &mut self.router
    }

    /// The order table.
    #[must_use]
    pub const fn table(&self) -> &OrderTable {
        &self.table
    }

    /// Reserves `owner`'s `cl_ord_id` for a trigger (XM8-15a): no order may
    /// take it, and the trigger's child frees it with
    /// [`Self::release_cl_ord_id`] as it is submitted.
    pub fn reserve_cl_ord_id(
        &mut self,
        owner: crate::orders::Owner,
        cl_ord_id: xynthex_types::ClOrdId,
    ) {
        self.table.use_cl_ord_id(owner, cl_ord_id);
    }

    /// The last trade id taken.
    #[must_use]
    pub const fn last_trade_id(&self) -> u64 {
        self.last_trade_id
    }

    /// Installs a checkpoint's order table and counters (the books are
    /// rebuilt separately, in priority order).
    pub(crate) fn restore_table(
        &mut self,
        live: std::collections::BTreeMap<xynthex_types::OrderId, OrderEntry>,
        cl_ord_ids: std::collections::BTreeMap<crate::orders::Owner, crate::orders::UsedIds>,
        last_order_id: u64,
        last_trade_id: u64,
    ) {
        self.table = OrderTable::restored(live, cl_ord_ids, last_order_id);
        self.last_trade_id = last_trade_id;
    }

    /// Drops a closed session's client ids (`OrderTable::forget_session`).
    pub fn forget_session(&mut self, session: xynthex_types::SessionId) {
        self.table.forget_session(session);
    }

    /// Frees a reserved client id for the trigger's child.
    pub fn release_cl_ord_id(
        &mut self,
        owner: crate::orders::Owner,
        cl_ord_id: xynthex_types::ClOrdId,
    ) {
        self.table.release_cl_ord_id(owner, cl_ord_id);
    }

    /// The admission hook.
    #[must_use]
    pub const fn admission(&self) -> &A {
        &self.admission
    }

    /// The admission hook, mutably.
    pub fn admission_mut(&mut self) -> &mut A {
        &mut self.admission
    }

    /// Applies input `seq` at `t`. The driver has set the book clock to
    /// `t` already.
    pub fn apply(&mut self, seq: Seq, t: SimTime, input: &CoreInput) -> Vec<CoreOutput> {
        self.apply_from(seq, t, input, 0)
    }

    /// [`Exchange::apply`] with execution indices from `base`: for an
    /// input whose outputs follow `base` others of the same `seq` (the
    /// orders of sub-step 2.9).
    pub fn apply_from(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &CoreInput,
        base: u32,
    ) -> Vec<CoreOutput> {
        let mut out = Outputs {
            seq,
            base,
            list: Vec::new(),
        };
        match input {
            CoreInput::Order(OrderCommand::New(order)) => self.new_order(&mut out, t, order),
            CoreInput::Order(OrderCommand::Cancel(cancel)) => self.cancel(&mut out, cancel),
            CoreInput::Order(OrderCommand::Replace(replace)) => {
                self.replace(&mut out, t, replace);
            }
            // The orders only: the venue cancels the triggers too
            // (`Venue::apply`), this is the exchange alone.
            CoreInput::Order(OrderCommand::MassCancel(m)) if !self.mass_cancel_listed(m) => {
                out.push(CoreOutput::MassCancelRejected {
                    command: *m,
                    reason: CancelReject::UnknownInstrument,
                });
            }
            CoreInput::Order(OrderCommand::MassCancel(m)) => {
                let ids = self.mass_cancel_ids(m);
                out.list
                    .extend(self.cancel_orders(seq, &ids, CancelReason::MassCancel));
                if !out.list.iter().any(CoreOutput::is_fatal) {
                    out.push(CoreOutput::MassCancelled(MassCancelReport {
                        command: *m,
                        orders: u32::try_from(ids.len()).unwrap_or(u32::MAX),
                        triggers: 0,
                    }));
                }
            }
        }
        out.list
    }

    /// Whether a mass cancel names no instrument or one the router lists
    /// (QA N27): one on an instrument it does not list is rejected
    /// `UnknownInstrument`, as a new order on it is.
    #[must_use]
    pub fn mass_cancel_listed(&self, m: &MassCancel) -> bool {
        m.instrument.is_none_or(|i| self.router.slot(i).is_some())
    }

    /// The live orders a mass cancel reaches, in `OrderId` order (issue
    /// #22): the sender's own on its account, under its filters.
    #[must_use]
    pub fn mass_cancel_ids(&self, m: &MassCancel) -> Vec<OrderId> {
        self.table
            .iter()
            .filter(|e| m.matches(e.owner, e.account, e.instrument, e.side))
            .map(|e| e.id)
            .collect()
    }

    /// Cancels every live order of `instrument`, in `OrderId` order, one
    /// book cancel each, then emits the L2 deltas. For halts, expiry and
    /// session close (XM2-13).
    pub fn cancel_all(
        &mut self,
        seq: Seq,
        instrument: InstrumentId,
        reason: CancelReason,
    ) -> Vec<CoreOutput> {
        let mut out = Outputs {
            seq,
            base: 0,
            list: Vec::new(),
        };
        let mut touched = Touched::new();
        for id in self.table.of_instrument(instrument) {
            let Some(entry) = self.table.get(id).copied() else {
                out.fatal(FatalReason::TableMismatch(id));
                return out.list;
            };
            if !self.cancel_entry(&mut out, &entry, reason, &mut touched) {
                return out.list;
            }
        }
        self.levels(&mut out, instrument, &touched);
        out.list
    }

    /// Cancels the live orders `ids`, in the order given, with `reason`,
    /// then emits the L2 deltas of each instrument touched, in instrument
    /// order (sub-step 2.9 phase 1, ADR 0014).
    pub fn cancel_orders(
        &mut self,
        seq: Seq,
        ids: &[OrderId],
        reason: CancelReason,
    ) -> Vec<CoreOutput> {
        let mut out = Outputs {
            seq,
            base: 0,
            list: Vec::new(),
        };
        let mut touched: std::collections::BTreeMap<InstrumentId, Touched> =
            std::collections::BTreeMap::new();
        for id in ids {
            let Some(entry) = self.table.get(*id).copied() else {
                out.fatal(FatalReason::TableMismatch(*id));
                return out.list;
            };
            let t = touched.entry(entry.instrument).or_default();
            if !self.cancel_entry(&mut out, &entry, reason, t) {
                return out.list;
            }
        }
        for (instrument, t) in &touched {
            self.levels(&mut out, *instrument, t);
        }
        out.list
    }

    fn new_order(&mut self, out: &mut Outputs, t: SimTime, order: &NewOrder) {
        let reject = |reason| CoreOutput::Rejected {
            owner: order.owner,
            cl_ord_id: order.cl_ord_id,
            reason,
        };
        if self.table.cl_ord_id_used(order.owner, order.cl_ord_id) {
            out.push(reject(RejectReason::DuplicateClOrdId));
            return;
        }
        self.table.use_cl_ord_id(order.owner, order.cl_ord_id);
        let (order_id, limit, tif, clipped) = match self.admit(order) {
            Ok(admitted) => admitted,
            Err(reason) => {
                out.push(reject(reason));
                return;
            }
        };
        let hold = match self.admission.reserve(order, limit, t) {
            Ok(hold) => hold,
            Err(refusal) => {
                out.push(reject(RejectReason::Admission(refusal)));
                return;
            }
        };
        let taker = OrderEntry {
            id: order_id,
            instrument: order.instrument,
            owner: order.owner,
            account: order.account,
            cl_ord_id: order.cl_ord_id,
            side: order.side,
            limit,
            qty: order.qty,
            leaves: order.qty,
            tif,
            t_submit: t,
            flags: order.flags,
        };
        let mut hold = Some(hold);
        self.execute(out, taker, &mut hold, Incoming::New(*order, clipped));
        if let Some(hold) = hold.take() {
            self.admission.rollback(hold);
        }
    }

    /// Every check before the admission hook, so nothing after the hook can
    /// refuse the order before the book does. Returns the id the order will
    /// take, the limit and time in force to submit with, and whether the
    /// price band or the account's collateral clipped that limit.
    fn admit(&self, order: &NewOrder) -> Result<(OrderId, Ticks, Tif, Option<Clip>), RejectReason> {
        let slot = self
            .router
            .slot(order.instrument)
            .ok_or(RejectReason::UnknownInstrument)?;
        if slot.status != InstrumentStatus::Active {
            return Err(RejectReason::NotActive);
        }
        if self.admission.wrong_leg() {
            return Err(RejectReason::PositionSide);
        }
        let spec = slot.spec.spec();
        // Below `min_qty` only for the dust close: the order that closes the
        // account's whole position (CORE 8.3.5).
        let below = order.qty < spec.min_qty && !self.admission.closes_position(order);
        if order.qty.0 == 0 || below || order.qty > spec.max_qty {
            return Err(RejectReason::QuantityOutOfRange);
        }
        let (limit, tif) = match order.kind {
            OrderKind::Limit { price, tif } => {
                if price.0 == 0 {
                    return Err(RejectReason::ZeroPrice);
                }
                (price, tif)
            }
            OrderKind::Market => (
                collar_limit(&slot.book, order.side, slot.collar_ticks)?,
                Tif::Ioc,
            ),
        };
        // The price band (ADR 0027): a resting order beyond it is refused,
        // an immediate one (market, IOC, FOK) is clipped to it and must
        // still reach the opposite side.
        let band = self
            .admission
            .price_band()
            .filter(|b| b.beyond(order.side, limit));
        let (limit, clipped) = match band {
            None => (limit, None),
            Some(_) if tif == Tif::Gtc => return Err(RejectReason::PriceBand),
            Some(b) => {
                let clipped = b.clip(order.side, limit);
                if !would_cross(&slot.book, order.side, clipped) {
                    return Err(RejectReason::PriceBand);
                }
                (clipped, Some(Clip::Band))
            }
        };
        // The loss the account can pay (QA N32) bounds an immediate
        // risk-reducing order tighter still.
        let (limit, clipped) = match self.admission.loss_limit() {
            Some(payable) if tif != Tif::Gtc => (payable, Some(Clip::Loss)),
            _ => (limit, clipped),
        };
        // Iceberg (ADR 0031): only an order that can rest hides a part, and
        // it shows at least a hundredth of itself.
        if let Some(display) = order.flags.display
            && (tif != Tif::Gtc
                || display.0 == 0
                || display < spec.min_qty
                || display > order.qty
                || order.qty.0 > display.0.saturating_mul(MAX_TRANCHES))
        {
            return Err(RejectReason::DisplayQuantity);
        }
        // Post only: nothing may trade on entry. A market order always
        // reaches the opposite side, so it is refused here too.
        if order.flags.post_only && would_cross(&slot.book, order.side, limit) {
            return Err(RejectReason::PostOnlyWouldCross);
        }
        if order.flags.only_reduces(order.side) {
            // An immediate close of a leg never rests, so only the leg
            // bounds it: the resting closes it leaves uncovered are
            // cancelled after the input (ADR 0028). A stop would otherwise
            // be refused because a take profit rests. The same holds for a
            // stop's child that rests.
            let immediate = tif != Tif::Gtc || self.closing_child;
            let others = if order.flags.leg.is_some() && immediate {
                0
            } else {
                self.reduce_only_leaves(order.account, order.instrument, order.side, None)
            };
            let fits = self
                .admission
                .reduce_only_position()
                .is_some_and(|q| reduce_only_fits(q, order.side, order.qty.0, others));
            if !fits {
                return Err(RejectReason::ReduceOnlyWouldIncrease);
            }
        }
        let order_id = self
            .table
            .peek_order_id()
            .ok_or(RejectReason::OrderIdExhausted)?;
        Ok((order_id, limit, tif, clipped))
    }

    /// The open quantity of `account`'s live reduce-only orders on
    /// `instrument` and `side`, but `except` (issue #21).
    fn reduce_only_leaves(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        side: Side,
        except: Option<OrderId>,
    ) -> u64 {
        self.table
            .reduce_only()
            .iter()
            .filter(|id| Some(**id) != except)
            .filter_map(|id| self.table.get(*id))
            .filter(|e| e.account == account && e.instrument == instrument && e.side == side)
            .fold(0_u64, |sum, e| sum.saturating_add(e.leaves.0))
    }

    /// Commits a pending hold, once: the order is in the table as `entry`.
    fn commit(&mut self, hold: &mut Option<A::Hold>, entry: &OrderEntry) {
        if let Some(hold) = hold.take() {
            self.admission.commit(hold, entry);
        }
    }

    /// Resting orders of the taker's account on the other side that its
    /// limit reaches, in `OrderId` order: the orders self-trade prevention
    /// may cancel. Empty with STP off.
    fn stp_candidates(&self, taker: &OrderEntry, stp: STPMode) -> Vec<OrderEntry> {
        if stp == STPMode::None {
            return Vec::new();
        }
        let maker_side = opposite(taker.side);
        self.table
            .of_side(taker.account, taker.instrument, maker_side)
            .filter(|entry| {
                entry.id != taker.id
                    && match taker.side {
                        Side::Buy => entry.limit <= taker.limit,
                        Side::Sell => entry.limit >= taker.limit,
                    }
            })
            .copied()
            .collect()
    }

    /// Submits `taker` to its book on the committed path and emits the
    /// outputs. The hold is committed when the order enters the table;
    /// the caller rolls it back if it is still pending afterwards.
    fn execute(
        &mut self,
        out: &mut Outputs,
        taker: OrderEntry,
        hold: &mut Option<A::Hold>,
        incoming: Incoming,
    ) {
        let timestamp = self.router.clock().millis();
        let Some(stp) = self.router.slot(taker.instrument).map(|slot| slot.stp) else {
            out.fatal(FatalReason::TableMismatch(taker.id));
            return;
        };
        let candidates = self.stp_candidates(&taker, stp);
        let Some(slot) = self.router.slot_mut(taker.instrument) else {
            out.fatal(FatalReason::TableMismatch(taker.id));
            return;
        };
        let call = BookOrder {
            id: taker.id,
            side: taker.side,
            price: taker.limit,
            qty: taker.leaves,
            tif: taker.tif,
            user: user_id(taker.account),
            iceberg: Iceberg::of(taker.leaves, taker.flags.display),
        };
        let submitted = match slot.book.add(timestamp, &call) {
            Ok(submitted) => submitted,
            Err(fatal) => {
                out.fatal(fatal);
                return;
            }
        };
        let mut matched = Matched::default();
        if let Incoming::Replace(old) = incoming {
            matched.touched.insert((side_rank(old.side), old.limit.0));
        }
        let (trades, ending) = match submitted {
            Submitted::Taken(trades) => (trades, None),
            Submitted::Refused {
                committed: None,
                error,
            } => {
                let reason = match error.reject_reason(taker.id) {
                    Ok(reason) => reason,
                    Err(fatal) => {
                        out.fatal(fatal);
                        return;
                    }
                };
                self.refused(out, &taker, &candidates, reason, incoming, matched);
                return;
            }
            Submitted::Refused {
                committed: Some(committed),
                error,
            } => (Some(committed), Some(error)),
        };

        // Accepted: the order enters the table (a new one takes its id) and
        // its hold is committed before any fill or release.
        match incoming {
            Incoming::New(order, _) => {
                self.table.take_order_id(taker.id);
                out.push(CoreOutput::Accepted {
                    order: taker.id,
                    owner: taker.owner,
                    cl_ord_id: order.cl_ord_id,
                    instrument: taker.instrument,
                    limit: taker.limit,
                    side: taker.side,
                    qty: taker.qty,
                    display: taker.flags.display,
                });
            }
            Incoming::Replace(_) => out.push(CoreOutput::Replaced {
                order: taker.id,
                owner: taker.owner,
                price: taker.limit,
                qty: taker.leaves,
            }),
        }
        self.table.insert(taker);
        self.commit(hold, &taker);

        if let Some(trade_result) = trades.as_ref()
            && !self.fills(out, &taker, trade_result, &mut matched)
        {
            return;
        }
        let Some(after) = self.table.get(taker.id).copied() else {
            out.fatal(FatalReason::TableMismatch(taker.id));
            return;
        };
        let clipped = matches!(incoming, Incoming::New(_, Some(Clip::Band)));
        let terminal = match ending {
            Some(error) => match error.cancel_reason() {
                // The remainder of an order the band clipped: the band, not
                // the depth, stopped it (ADR 0027).
                Ok(CancelReason::IocRemainder) if clipped => {
                    Some(Terminal::Cancelled(CancelReason::PriceBand))
                }
                Ok(reason) => Some(Terminal::Cancelled(reason)),
                Err(fatal) => {
                    out.fatal(fatal);
                    return;
                }
            },
            None if after.leaves.0 == 0 => Some(Terminal::Filled),
            None if taker.tif == Tif::Gtc => None,
            // An IOC or FOK that the book took with an open remainder.
            None => {
                out.fatal(FatalReason::TableMismatch(taker.id));
                return;
            }
        };
        let resting = terminal.is_none().then_some(after.leaves);
        let stp_cancelled = match self.reconcile(&after, resting, &matched, &candidates) {
            Ok(cancelled) => cancelled,
            Err(fatal) => {
                out.fatal(fatal);
                return;
            }
        };
        for &maker in &matched.done {
            out.push(CoreOutput::Done {
                order: maker,
                terminal: Terminal::Filled,
            });
        }
        self.stp_cancel(out, &stp_cancelled, &mut matched.touched);
        match terminal {
            Some(terminal) => {
                if let Some(entry) = self.table.remove(taker.id) {
                    self.admission.released(&entry);
                }
                out.push(CoreOutput::Done {
                    order: taker.id,
                    terminal,
                });
            }
            None => {
                matched
                    .touched
                    .insert((side_rank(taker.side), taker.limit.0));
            }
        }
        self.levels(out, taker.instrument, &matched.touched);
    }

    /// The book refused `taker` before any fill: a reject, or for a replace
    /// a rejected replace of an order that is already cancelled. Self-trade
    /// prevention may still have cancelled resting orders of the account.
    fn refused(
        &mut self,
        out: &mut Outputs,
        taker: &OrderEntry,
        candidates: &[OrderEntry],
        reason: RejectReason,
        incoming: Incoming,
        mut matched: Matched,
    ) {
        let stp_cancelled = match self.reconcile(taker, None, &matched, candidates) {
            Ok(cancelled) => cancelled,
            Err(fatal) => {
                out.fatal(fatal);
                return;
            }
        };
        match incoming {
            Incoming::New(order, clipped) => out.push(CoreOutput::Rejected {
                owner: order.owner,
                cl_ord_id: order.cl_ord_id,
                // A FOK the band (ADR 0027) or the account's collateral
                // (QA N32) left short.
                reason: match (reason, clipped) {
                    (RejectReason::Book(_), Some(Clip::Band)) => RejectReason::PriceBand,
                    (RejectReason::Book(_), Some(Clip::Loss)) => {
                        RejectReason::Admission(AdmissionReject::InsufficientCollateral)
                    }
                    (reason, _) => reason,
                },
            }),
            Incoming::Replace(old) => {
                out.push(CoreOutput::ReplaceRejected {
                    owner: old.owner,
                    order: old.id,
                    reason: ReplaceReject::Book(reason),
                });
                if let Some(entry) = self.table.remove(old.id) {
                    self.admission.released(&entry);
                }
                out.push(CoreOutput::Done {
                    order: old.id,
                    terminal: Terminal::Cancelled(CancelReason::ReplaceRejected),
                });
            }
        }
        self.stp_cancel(out, &stp_cancelled, &mut matched.touched);
        self.levels(out, taker.instrument, &matched.touched);
    }

    /// Checks the book against the table after a call, before any terminal
    /// output, and returns the orders self-trade prevention cancelled.
    ///
    /// - Every maker of the call's trades rests with its table `leaves`, or
    ///   is gone if it filled out.
    /// - The incoming order rests with `resting` open, or is gone.
    /// - Each STP candidate rests untouched, or is gone: cancelled by
    ///   self-trade prevention. A candidate that shrank or grew is `Fatal`.
    fn reconcile(
        &self,
        taker: &OrderEntry,
        resting: Option<Lots>,
        matched: &Matched,
        candidates: &[OrderEntry],
    ) -> Result<Vec<OrderEntry>, FatalReason> {
        let Some(slot) = self.router.slot(taker.instrument) else {
            return Err(FatalReason::TableMismatch(taker.id));
        };
        let book = &slot.book;
        let open = |id: OrderId| book.order(id).map(|(_, qty)| qty);
        for &maker in &matched.makers {
            let expected = self.table.get(maker).map(|entry| entry.leaves);
            if open(maker) != expected {
                return Err(FatalReason::TableMismatch(maker));
            }
        }
        if open(taker.id) != resting {
            return Err(FatalReason::TableMismatch(taker.id));
        }
        let mut cancelled = Vec::new();
        for candidate in candidates {
            match open(candidate.id) {
                None => cancelled.push(*candidate),
                Some(qty) if Some(qty) == self.table.get(candidate.id).map(|e| e.leaves) => {}
                Some(_) => return Err(FatalReason::TableMismatch(candidate.id)),
            }
        }
        Ok(cancelled)
    }

    /// Removes the orders self-trade prevention cancelled, in `OrderId`
    /// order, and emits their terminal states.
    fn stp_cancel(&mut self, out: &mut Outputs, cancelled: &[OrderEntry], touched: &mut Touched) {
        for entry in cancelled {
            if let Some(removed) = self.table.remove(entry.id) {
                self.admission.released(&removed);
            }
            out.push(CoreOutput::Done {
                order: entry.id,
                terminal: Terminal::Cancelled(CancelReason::SelfTradePrevention),
            });
            touched.insert((side_rank(entry.side), entry.limit.0));
        }
    }

    /// Emits the fill legs and trades of one `TradeResult`, updating the
    /// table. Returns false after a `Fatal`. Makers that filled out are
    /// removed from the table and listed in `matched.done`.
    fn fills(
        &mut self,
        out: &mut Outputs,
        taker: &OrderEntry,
        trade_result: &TradeResult,
        matched: &mut Matched,
    ) -> bool {
        for trade in trade_result.match_result.trades().as_vec() {
            if let Err(reason) = self.fill(out, taker, trade, matched) {
                // The prefix stays whole: every match whose two legs were
                // emitted keeps its trade, then the run stops.
                for trade in matched.trades.drain(..) {
                    out.push(CoreOutput::Trade(trade));
                }
                out.fatal(reason);
                return false;
            }
        }
        for trade in matched.trades.drain(..) {
            out.push(CoreOutput::Trade(trade));
        }
        true
    }

    /// One match: both fill legs, the table update, and its trade for
    /// later. Nothing is emitted or changed when it fails.
    fn fill(
        &mut self,
        out: &mut Outputs,
        taker: &OrderEntry,
        trade: &pricelevel::Trade,
        matched: &mut Matched,
    ) -> Result<(), FatalReason> {
        let maker_side = opposite(taker.side);
        let (Id::Sequential(maker_raw), Id::Sequential(taker_raw)) =
            (trade.maker_order_id(), trade.taker_order_id())
        else {
            return Err(FatalReason::ForeignBookId);
        };
        if taker_raw != taker.id.get() {
            return Err(FatalReason::ForeignBookId);
        }
        let maker_id = OrderId(maker_raw);
        let trade_id = self
            .last_trade_id
            .checked_add(1)
            .map(TradeId)
            .ok_or(FatalReason::Exhausted("trade id"))?;
        let price = Ticks(trade.price().as_u128());
        let qty = Lots(trade.quantity().as_u64());
        let maker = self
            .table
            .get(maker_id)
            .copied()
            .ok_or(FatalReason::TableMismatch(maker_id))?;
        let taker_now = self
            .table
            .get(taker.id)
            .copied()
            .ok_or(FatalReason::TableMismatch(taker.id))?;
        let maker_leaves = maker
            .leaves
            .0
            .checked_sub(qty.0)
            .ok_or(FatalReason::TableMismatch(maker_id))?;
        let taker_leaves = taker_now
            .leaves
            .0
            .checked_sub(qty.0)
            .ok_or(FatalReason::TableMismatch(taker.id))?;
        // Both legs' execution ids, before either leg is emitted.
        let maker_exec = out
            .next_exec()
            .ok_or(FatalReason::Exhausted("output index"))?;
        let taker_exec = maker_exec
            .index
            .checked_add(1)
            .map(|index| ExecId {
                seq: maker_exec.seq,
                index,
            })
            .ok_or(FatalReason::Exhausted("output index"))?;
        for (entry, liquidity, leaves, exec) in [
            (maker, Liquidity::Maker, maker_leaves, maker_exec),
            (taker_now, Liquidity::Taker, taker_leaves, taker_exec),
        ] {
            out.push(CoreOutput::Fill(Fill {
                exec,
                trade: trade_id,
                order: entry.id,
                account: entry.account,
                instrument: entry.instrument,
                side: entry.side,
                liquidity,
                price,
                qty,
                leaves: Lots(leaves),
                fee: 0,
                leg: entry.flags.leg,
            }));
        }
        self.last_trade_id = trade_id.get();
        self.table.set_leaves(maker_id, Lots(maker_leaves));
        self.table.set_leaves(taker.id, Lots(taker_leaves));
        if maker_leaves == 0
            && let Some(entry) = self.table.remove(maker_id)
        {
            self.admission.released(&entry);
            matched.done.push(maker_id);
        }
        matched.makers.insert(maker_id);
        matched.touched.insert((side_rank(maker_side), price.0));
        matched.trades.push(Trade {
            id: trade_id,
            instrument: taker.instrument,
            price,
            qty,
            taker_side: taker.side,
            maker: maker_id,
            taker: taker.id,
        });
        Ok(())
    }

    fn replace(&mut self, out: &mut Outputs, t: SimTime, replace: &ReplaceOrder) {
        let reject = |reason| CoreOutput::ReplaceRejected {
            owner: replace.owner,
            order: replace.order,
            reason,
        };
        let Some(entry) = self.table.get(replace.order).copied() else {
            out.push(reject(ReplaceReject::UnknownOrder));
            return;
        };
        if entry.owner != replace.owner {
            out.push(reject(ReplaceReject::NotOwner));
            return;
        }
        let Some(slot) = self.router.slot(entry.instrument) else {
            out.fatal(FatalReason::TableMismatch(entry.id));
            return;
        };
        let spec = slot.spec.spec();
        let refusal = if slot.status != InstrumentStatus::Active {
            Some(ReplaceReject::NotActive)
        } else if replace.qty.0 == 0 {
            Some(ReplaceReject::ZeroQuantity)
        } else if replace.qty < spec.min_qty || replace.qty > spec.max_qty {
            Some(ReplaceReject::QuantityOutOfRange)
        } else if replace.price.0 == 0 {
            Some(ReplaceReject::ZeroPrice)
        } else if entry
            .flags
            .display
            .is_some_and(|d| replace.qty.0 > d.0.saturating_mul(MAX_TRANCHES))
        {
            // An iceberg order keeps its display quantity (ADR 0031).
            Some(ReplaceReject::DisplayQuantity)
        } else if entry.flags.post_only
            && replace.price != entry.limit
            && would_cross(&slot.book, entry.side, replace.price)
        {
            // A post-only order keeps its flag: a new price that would
            // take liquidity is refused before the book, and the order
            // stays as it was.
            Some(ReplaceReject::PostOnlyWouldCross)
        } else if entry.flags.only_reduces(entry.side)
            && replace.qty > entry.leaves
            && !self.admission.reduce_only_position().is_some_and(|q| {
                let others = self.reduce_only_leaves(
                    entry.account,
                    entry.instrument,
                    entry.side,
                    Some(entry.id),
                );
                reduce_only_fits(q, entry.side, replace.qty.0, others)
            })
        {
            // A reduce-only order may shrink freely; a larger open
            // quantity must still fit in the position.
            Some(ReplaceReject::ReduceOnlyWouldIncrease)
        } else if replace.price != entry.limit
            && self
                .admission
                .price_band()
                .is_some_and(|b| b.beyond(entry.side, replace.price))
        {
            // A resting order may not move beyond the band (ADR 0027); at
            // its own price it may still be sized.
            Some(ReplaceReject::PriceBand)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            out.push(reject(refusal));
            return;
        }
        let same_price = replace.price == entry.limit;
        if same_price && replace.qty == entry.leaves {
            out.push(CoreOutput::Replaced {
                order: entry.id,
                owner: entry.owner,
                price: entry.limit,
                qty: entry.leaves,
            });
            return;
        }
        // Filled so far plus the new open quantity.
        let Some(total) = entry
            .qty
            .0
            .checked_sub(entry.leaves.0)
            .and_then(|filled| filled.checked_add(replace.qty.0))
        else {
            out.push(reject(ReplaceReject::QuantityOutOfRange));
            return;
        };
        let hold = match self.admission.resize(&entry, replace.price, replace.qty, t) {
            Ok(hold) => hold,
            Err(refusal) => {
                out.push(reject(ReplaceReject::Admission(refusal)));
                return;
            }
        };
        let updated = OrderEntry {
            limit: replace.price,
            qty: Lots(total),
            leaves: replace.qty,
            ..entry
        };
        let mut hold = Some(hold);
        // An iceberg order is always added again: the book sizes only what
        // shows of it in place (ADR 0031).
        if same_price && replace.qty < entry.leaves && entry.flags.display.is_none() {
            self.size_down(out, &entry, updated, &mut hold);
        } else {
            self.move_order(out, &entry, updated, &mut hold);
        }
        if let Some(hold) = hold.take() {
            self.admission.rollback(hold);
        }
    }

    /// A replace at the same price to a smaller open quantity: in place, so
    /// the order keeps its queue priority. It cannot trade.
    fn size_down(
        &mut self,
        out: &mut Outputs,
        entry: &OrderEntry,
        updated: OrderEntry,
        hold: &mut Option<A::Hold>,
    ) {
        let timestamp = self.router.clock().millis();
        let Some(slot) = self.router.slot_mut(entry.instrument) else {
            out.fatal(FatalReason::TableMismatch(entry.id));
            return;
        };
        if let Err(fatal) = slot.book.size_down(timestamp, entry.id, updated.leaves) {
            out.fatal(fatal);
            return;
        }
        if slot.book.order(entry.id) != Some((updated.limit, updated.leaves)) {
            out.fatal(FatalReason::TableMismatch(entry.id));
            return;
        }
        self.table.insert(updated);
        self.commit(hold, &updated);
        out.push(CoreOutput::Replaced {
            order: updated.id,
            owner: updated.owner,
            price: updated.limit,
            qty: updated.leaves,
        });
        let mut touched = Touched::new();
        touched.insert((side_rank(updated.side), updated.limit.0));
        self.levels(out, updated.instrument, &touched);
    }

    /// A replace to a new price or a larger open quantity: cancel, then add
    /// again with the same `OrderId` on the committed path.
    fn move_order(
        &mut self,
        out: &mut Outputs,
        entry: &OrderEntry,
        updated: OrderEntry,
        hold: &mut Option<A::Hold>,
    ) {
        let timestamp = self.router.clock().millis();
        let Some(slot) = self.router.slot_mut(entry.instrument) else {
            out.fatal(FatalReason::TableMismatch(entry.id));
            return;
        };
        if let Err(fatal) = slot.book.cancel(timestamp, entry.id) {
            out.fatal(fatal);
            return;
        }
        self.execute(out, updated, hold, Incoming::Replace(*entry));
    }

    fn cancel(&mut self, out: &mut Outputs, cancel: &CancelOrder) {
        let reject = |reason| CoreOutput::CancelRejected {
            owner: cancel.owner,
            order: cancel.order,
            reason,
        };
        let Some(entry) = self.table.get(cancel.order).copied() else {
            out.push(reject(CancelReject::UnknownOrder));
            return;
        };
        if entry.owner != cancel.owner {
            out.push(reject(CancelReject::NotOwner));
            return;
        }
        let mut touched = Touched::new();
        if self.cancel_entry(out, &entry, CancelReason::Requested, &mut touched) {
            self.levels(out, entry.instrument, &touched);
        }
    }

    /// Cancels one live order in its book and removes it from the table.
    /// Returns false after a `Fatal`.
    fn cancel_entry(
        &mut self,
        out: &mut Outputs,
        entry: &OrderEntry,
        reason: CancelReason,
        touched: &mut Touched,
    ) -> bool {
        let timestamp = self.router.clock().millis();
        let Some(slot) = self.router.slot_mut(entry.instrument) else {
            out.fatal(FatalReason::TableMismatch(entry.id));
            return false;
        };
        if let Err(fatal) = slot.book.cancel(timestamp, entry.id) {
            out.fatal(fatal);
            return false;
        }
        if let Some(removed) = self.table.remove(entry.id) {
            self.admission.released(&removed);
        }
        out.push(CoreOutput::Done {
            order: entry.id,
            terminal: Terminal::Cancelled(reason),
        });
        touched.insert((side_rank(entry.side), entry.limit.0));
        true
    }

    /// Emits the L2 delta of every touched price: bids then asks, each by
    /// ascending price, with the quantity showing there now.
    fn levels(&self, out: &mut Outputs, instrument: InstrumentId, touched: &Touched) {
        let Some(slot) = self.router.slot(instrument) else {
            return;
        };
        for &(rank, price) in touched {
            let side = if rank == 0 { Side::Buy } else { Side::Sell };
            out.push(CoreOutput::Level(LevelDelta {
                instrument,
                side,
                price: Ticks(price),
                qty: slot.book.level(side, Ticks(price)),
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SimBookClock;
    use crate::orders::Owner;
    use crate::router::engine_cancel_reason;
    use orderbook_rs::OrderBookError;
    use xynthex_types::{
        AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, Decimal, FeeScheduleId,
        InstrumentKind, InstrumentSpec,
    };

    fn exchange(last_order_id: u64) -> Exchange<AdmitAll> {
        let (clock, _setter) = SimBookClock::pair();
        let mut router = Router::new(clock, uuid::Uuid::from_u128(1), true);
        let spec = InstrumentSpec {
            id: InstrumentId(0),
            symbol: "XYZ-USDC".to_owned(),
            kind: InstrumentKind::Spot,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::new(1, 3),
            min_qty: Lots(1),
            max_qty: Lots(100),
            fee_schedule: FeeScheduleId(0),
            dated: None,
        }
        .validate(CashQuantum::MICRO)
        .unwrap();
        router.list(spec, Ticks(1), STPMode::None).unwrap();
        let mut exchange = Exchange::new(router, AdmitAll);
        exchange.table = OrderTable::with_last_order_id(last_order_id);
        exchange
    }

    fn buy(cl: u64) -> CoreInput {
        CoreInput::Order(OrderCommand::New(NewOrder {
            flags: crate::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: AccountId(1),
            cl_ord_id: ClOrdId(cl),
            instrument: InstrumentId(0),
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(10),
                tif: Tif::Gtc,
            },
        }))
    }

    #[test]
    fn the_last_order_id_is_used_and_then_orders_are_rejected_before_any_book_call() {
        let mut ex = exchange(u64::MAX - 1);
        let out = ex.apply(Seq(1), SimTime(0), &buy(1));
        assert!(matches!(
            out[0],
            CoreOutput::Accepted {
                order: OrderId(u64::MAX),
                ..
            }
        ));
        let calls = |ex: &Exchange<AdmitAll>| {
            ex.router()
                .slot(InstrumentId(0))
                .unwrap()
                .book
                .journal()
                .unwrap()
                .events()
                .len()
        };
        let before = calls(&ex);
        let out = ex.apply(Seq(2), SimTime(0), &buy(2));
        assert_eq!(
            out,
            [CoreOutput::Rejected {
                owner: Owner::Agent(AgentId(1)),
                cl_ord_id: ClOrdId(2),
                reason: RejectReason::OrderIdExhausted
            }]
        );
        assert_eq!(calls(&ex), before);
        assert_eq!(ex.table().len(), 1);
    }

    fn limit(cl: u64, side: Side, price: u128, qty: u64) -> CoreInput {
        CoreInput::Order(OrderCommand::New(NewOrder {
            flags: crate::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(u32::try_from(cl).unwrap())),
            account: AccountId(u32::try_from(cl).unwrap()),
            cl_ord_id: ClOrdId(cl),
            instrument: InstrumentId(0),
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        }))
    }

    #[test]
    fn a_fatal_in_the_middle_of_the_fills_keeps_the_whole_prefix() {
        // Two asks, 1 at 10 and 1 at 11; one trade id left. A buy of 2 at 11
        // matches both: the first match gets the last id, the second cannot.
        let mut ex = exchange(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 1));
        ex.apply(Seq(2), SimTime(0), &limit(2, Side::Sell, 11, 1));
        ex.last_trade_id = u64::MAX - 1;
        let out = ex.apply(Seq(3), SimTime(0), &limit(3, Side::Buy, 11, 2));
        let kinds: Vec<&str> = out
            .iter()
            .map(|o| match o {
                CoreOutput::Accepted { .. } => "accepted",
                CoreOutput::Fill(_) => "fill",
                CoreOutput::Trade(_) => "trade",
                CoreOutput::Fatal(_) => "fatal",
                _ => "other",
            })
            .collect();
        // Both legs and the trade of the first match, then Fatal.
        assert_eq!(kinds, ["accepted", "fill", "fill", "trade", "fatal"]);
        assert!(matches!(&out[3], CoreOutput::Trade(t) if t.id == TradeId(u64::MAX)));
        assert_eq!(
            out[4],
            CoreOutput::Fatal(FatalReason::Exhausted("trade id"))
        );
    }

    #[test]
    fn a_prefix_posts_its_committed_trade_once_and_keeps_the_fatal_last() {
        use crate::ledger::Ledger;
        use crate::ledger::fees::{FeeBasis, FeeSchedule};
        use crate::posting::{FillPrices, post_fills};
        let mut ex = exchange(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 1));
        ex.apply(Seq(2), SimTime(0), &limit(2, Side::Sell, 11, 1));
        ex.last_trade_id = u64::MAX - 1;
        let out = ex.apply(Seq(3), SimTime(0), &limit(3, Side::Buy, 11, 2));
        let accounts: Vec<AccountId> = out
            .iter()
            .filter_map(|o| match o {
                CoreOutput::Fill(fill) => Some(fill.account),
                _ => None,
            })
            .collect();
        let spec = ex.router().slot(InstrumentId(0)).unwrap().spec.clone();
        let fees = FeeSchedule {
            maker_bps: Decimal::ZERO,
            taker_bps: Decimal::ZERO,
            basis: FeeBasis::Notional,
        };
        let mut ledger = Ledger::new(CashQuantum::MICRO, &accounts, vec![(spec, fees)]).unwrap();
        let prices = |_| FillPrices {
            index: Decimal::ONE,
            mark: None,
        };
        let posted = post_fills(&mut ledger, Seq(3), SimTime(0), out, prices);
        assert!(matches!(
            posted.last(),
            Some(CoreOutput::Fatal(FatalReason::Exhausted("trade id")))
        ));
        let trade = posted
            .iter()
            .position(|o| matches!(o, CoreOutput::Trade(_)))
            .unwrap();
        assert!(matches!(posted[trade + 1], CoreOutput::Posting(_)));
        assert_eq!(
            ledger
                .position(accounts[0], InstrumentId(0))
                .q
                .unsigned_abs(),
            1
        );
        ledger.check_zero_sum().unwrap();
    }

    /// XM8-14: each `Fill` output carries the fee the ledger charged its
    /// side, truncated toward zero, a maker rebate negative.
    #[test]
    fn each_fill_carries_the_fee_the_ledger_charged() {
        use crate::ledger::Ledger;
        use crate::ledger::fees::{FeeBasis, FeeSchedule};
        use crate::posting::{FillPrices, post_fills};
        let mut ex = exchange(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 1_000, 100));
        let out = ex.apply(Seq(2), SimTime(0), &limit(2, Side::Buy, 1_000, 100));
        let accounts: Vec<AccountId> = out
            .iter()
            .filter_map(|o| match o {
                CoreOutput::Fill(fill) => Some(fill.account),
                _ => None,
            })
            .collect();
        let spec = ex.router().slot(InstrumentId(0)).unwrap().spec.clone();
        let fees = FeeSchedule {
            maker_bps: Decimal::NEGATIVE_ONE,
            taker_bps: Decimal::new(5, 0),
            basis: FeeBasis::Notional,
        };
        let mut ledger = Ledger::new(CashQuantum::MICRO, &accounts, vec![(spec, fees)]).unwrap();
        let prices = |_| FillPrices {
            index: Decimal::ONE,
            mark: None,
        };
        let posted = post_fills(&mut ledger, Seq(2), SimTime(0), out, prices);
        // 100 lots of 0.001 at 10.00: 1 USDC; taker 5 bps, maker -1 bps.
        let fees: Vec<(Liquidity, i128)> = posted
            .iter()
            .filter_map(|o| match o {
                CoreOutput::Fill(f) => Some((f.liquidity, f.fee)),
                _ => None,
            })
            .collect();
        assert_eq!(fees, [(Liquidity::Maker, -100), (Liquidity::Taker, 500)]);
        let charged: i128 = accounts
            .iter()
            .map(|a| ledger.position(*a, InstrumentId(0)).fees)
            .sum();
        assert_eq!(charged, 400, "the fills' fees are the ledger's");
        ledger.check_zero_sum().unwrap();
    }

    #[test]
    fn a_trade_the_ledger_refuses_ends_the_outputs_without_levels() {
        use crate::ledger::Ledger;
        use crate::posting::{FillPrices, post_fills};
        let mut ex = exchange(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 1));
        let out = ex.apply(Seq(2), SimTime(0), &limit(2, Side::Buy, 10, 1));
        assert!(out.iter().any(|o| matches!(o, CoreOutput::Level(_))));
        // No account and no instrument: the ledger refuses the trade.
        let mut ledger = Ledger::new(CashQuantum::MICRO, &[], Vec::new()).unwrap();
        let prices = |_| FillPrices {
            index: Decimal::ONE,
            mark: None,
        };
        let posted = post_fills(&mut ledger, Seq(2), SimTime(0), out, prices);
        assert!(matches!(
            posted.last(),
            Some(CoreOutput::Fatal(FatalReason::LedgerRefused(_)))
        ));
        assert!(
            !posted
                .iter()
                .any(|o| matches!(o, CoreOutput::Level(_) | CoreOutput::Posting(_)))
        );
        ledger.check_zero_sum().unwrap();
    }

    /// Counts holds: every reserved or resized hold is settled once.
    #[derive(Debug, Default)]
    struct Holds {
        taken: u64,
        committed: u64,
        rolled_back: u64,
    }

    impl Admission for Holds {
        type Hold = ();

        fn reserve(&mut self, _: &NewOrder, _: Ticks, _: SimTime) -> Result<(), AdmissionReject> {
            self.taken += 1;
            Ok(())
        }

        fn resize(
            &mut self,
            _: &OrderEntry,
            _: Ticks,
            _: Lots,
            _: SimTime,
        ) -> Result<(), AdmissionReject> {
            self.taken += 1;
            Ok(())
        }

        fn commit(&mut self, (): (), _: &OrderEntry) {
            self.committed += 1;
        }

        fn rollback(&mut self, (): ()) {
            self.rolled_back += 1;
        }
    }

    fn counted(last_order_id: u64) -> Exchange<Holds> {
        let ex = exchange(last_order_id);
        Exchange {
            router: ex.router,
            table: ex.table,
            last_trade_id: ex.last_trade_id,
            closing_child: false,
            admission: Holds::default(),
        }
    }

    #[test]
    fn a_second_trade_result_in_one_call_is_fatal_and_rolls_the_hold_back() {
        // The book's own listener is called again after the add, through the
        // same counter the production check reads.
        let mut ex = counted(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 1));
        if let Some(slot) = ex.router.slot_mut(InstrumentId(0))
            && let crate::router::Book::Linear(book) = &mut slot.book
        {
            book.double_listener = true;
        }
        let out = ex.apply(Seq(2), SimTime(0), &limit(2, Side::Buy, 10, 1));
        assert_eq!(
            out,
            [CoreOutput::Fatal(FatalReason::TradeResultCount { seen: 2 })]
        );
        assert_eq!(ex.admission.taken, 2);
        assert_eq!((ex.admission.committed, ex.admission.rolled_back), (1, 1));
    }

    #[test]
    fn a_fatal_after_acceptance_keeps_the_committed_hold() {
        let mut ex = counted(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 1));
        ex.apply(Seq(2), SimTime(0), &limit(2, Side::Sell, 11, 1));
        ex.last_trade_id = u64::MAX - 1;
        let out = ex.apply(Seq(3), SimTime(0), &limit(3, Side::Buy, 11, 2));
        assert!(out.last().is_some_and(CoreOutput::is_fatal));
        assert_eq!(ex.admission.taken, 3);
        assert_eq!((ex.admission.committed, ex.admission.rolled_back), (3, 0));
    }

    #[test]
    fn a_fatal_cancel_in_a_replace_rolls_the_hold_back() {
        let mut ex = counted(0);
        ex.apply(Seq(1), SimTime(0), &limit(1, Side::Sell, 10, 2));
        // The book loses the order behind the core's back.
        if let Some(slot) = ex.router.slot_mut(InstrumentId(0)) {
            slot.book.cancel(0, OrderId(1)).unwrap();
        }
        let out = ex.apply(
            Seq(2),
            SimTime(0),
            &CoreInput::Order(OrderCommand::Replace(ReplaceOrder {
                owner: Owner::Agent(AgentId(1)),
                order: OrderId(1),
                price: Ticks(12),
                qty: Lots(2),
            })),
        );
        assert_eq!(
            out,
            [CoreOutput::Fatal(FatalReason::TableMismatch(OrderId(1)))]
        );
        assert_eq!((ex.admission.committed, ex.admission.rolled_back), (1, 1));
    }

    #[test]
    fn every_known_error_after_fills_has_a_reason_or_is_fatal() {
        let liquidity = OrderBookError::InsufficientLiquidity {
            side: pricelevel::Side::Buy,
            requested: 2,
            available: 1,
        };
        assert_eq!(
            engine_cancel_reason(&liquidity),
            Some(CancelReason::IocRemainder)
        );
        assert_eq!(
            engine_cancel_reason(&OrderBookError::KillSwitchActive),
            None
        );
    }
}
