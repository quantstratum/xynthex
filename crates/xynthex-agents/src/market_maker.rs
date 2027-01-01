//! The X-M2 market maker (XM2-16, plan section 3.6).
//!
//! It quotes one bid and one ask on every instrument it is given, around the
//! instrument's published mark, which for options is the core `b76` mark,
//! read-only (UP-3 fallback). All arithmetic is `Decimal` on integer ticks,
//! with no `f64`, no hashed container and no randomness, so it is
//! `CrossPlatform`.
//!
//! - **Quotes.** `bid = floor(mark * (1 - h - s) / tick)` and
//!   `ask = ceil(mark * (1 + h - s) / tick)`, with `h` the half spread and
//!   `s = skew * q / limit` the inventory skew; at least one tick wide.
//! - **Inventory.** A side that would take the position past `limit` is not
//!   quoted.
//! - **Requotes.** On each mark it sends a new order for a side it does not
//!   quote yet, or a replace for a side whose price or size changed. A side
//!   whose order was filled or cancelled is quoted again at the next mark.
//! - **Depth (XM3-16b).** A [`Ladder`] of `levels` resting orders a side,
//!   each `step` ticks behind the one before (CORE 14 "resting depth").
//!   Level `i` is quoted only while `i + 1` fills of it keep the position
//!   within `limit`, and within `past_limit` lots more for a maker with them,
//!   whose skew stays at that of the limit. The default ladder is one level,
//!   the X-M2 maker.
//! - **Growing sizes.** With [`MarketMaker::with_size_step`] level `i` rests
//!   `size + i * size_step` lots, so a ladder holds more away from the
//!   mark; the inventory rule counts the lots of the levels up to `i`.
//!   Zero by default: every level rests `size`.
//! - **Refresh (XM3-16b).** [`MarketMaker::refresh`] requotes like a mark,
//!   and also replaces a resting order whose shape did not change, so a
//!   requote costs one replace a side whatever the move.

use std::collections::BTreeMap;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::{CancelReject, CoreOutput, ReplaceReject};
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_tape::manifest::Tier;
use xynthex_types::{ClOrdId, Decimal, InstrumentId, Lots, OrderId, SimDuration, Ticks};

/// The quoting parameters of one instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteParams {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its tick, as a price.
    pub tick: Decimal,
    /// Lots per quote.
    pub size: Lots,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the limit, as a fraction of the mark.
    pub skew: Decimal,
    /// Inventory limit in lots, positive.
    pub limit: u64,
    /// Lots it takes past the limit, at the skew of the limit and no more: the
    /// depth of its far levels under a flow that does not stop. Zero stops at
    /// the limit.
    pub past_limit: u64,
}

impl QuoteParams {
    /// The most lots it holds.
    fn most(&self) -> i64 {
        i64::try_from(self.limit.saturating_add(self.past_limit)).unwrap_or(i64::MAX)
    }

    /// The position its skew reads: its own, up to the limit when it goes past
    /// it.
    fn leaning(&self, position: i64) -> i64 {
        if self.past_limit == 0 {
            return position;
        }
        let limit = i64::try_from(self.limit).unwrap_or(i64::MAX);
        position.clamp(-limit, limit)
    }
}

/// The resting depth: `levels` orders a side, `step` ticks apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ladder {
    /// Resting orders a side, at least 1.
    pub levels: u32,
    /// Ticks between two levels of a side, at least 1.
    pub step: u64,
}

impl Ladder {
    /// One level a side: the X-M2 maker.
    pub const ONE: Self = Self { levels: 1, step: 1 };
}

impl Default for Ladder {
    fn default() -> Self {
        Self::ONE
    }
}

/// One half of a requote in two passes ([`MarketMaker::requote_pass`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The side that leads the move: the asks when the quotes rise, the
    /// bids when they fall or stay.
    Lead,
    /// The other side.
    Follow,
}

/// What the market maker receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MmEvent {
    /// A published mark.
    Mark {
        /// The instrument.
        instrument: InstrumentId,
        /// The mark.
        value: Decimal,
    },
    /// One of its execution reports.
    Report(CoreOutput),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quote {
    /// Sent, not acknowledged yet.
    Pending(ClOrdId),
    /// Resting at its confirmed shape; `change` is a replace or a cancel
    /// sent and not answered yet.
    Live {
        order: OrderId,
        price: Ticks,
        qty: Lots,
        change: Option<Change>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Replace(Ticks, Lots),
    Cancel,
}

#[derive(Debug, Clone)]
struct Book {
    position: i64,
    /// One slot a level, nearest first.
    bid: Vec<Option<Quote>>,
    ask: Vec<Option<Quote>>,
}

impl Book {
    fn new(ladder: Ladder) -> Self {
        let n = usize::try_from(ladder.levels.max(1)).unwrap_or(1);
        Self {
            position: 0,
            bid: vec![None; n],
            ask: vec![None; n],
        }
    }

    fn slot(&mut self, side: Side, level: usize) -> Option<&mut Option<Quote>> {
        match side {
            Side::Buy => self.bid.get_mut(level),
            Side::Sell => self.ask.get_mut(level),
        }
    }
}

/// What a lot of an instrument does to the delta of a desk
/// ([`crate::desk_mm`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Exposure {
    /// XYZ of delta of one lot held long, signed.
    pub(crate) per_lot: Decimal,
    /// Delta of one unit of the underlying, in `[-1, 1]`: one on a linear
    /// book. The desk's delta skews the book in this proportion, so a put
    /// moves the other way.
    pub(crate) delta: Decimal,
    /// Whether the skew reads the position of the instrument too.
    pub(crate) own: bool,
}

/// What the maker of one book of a desk reads of the whole desk.
#[derive(Debug, Clone, Default)]
struct Shared {
    /// The desk's net delta and its limit, in XYZ.
    net: Decimal,
    limit: Decimal,
    /// `net / limit` in `[-1, 1]`, in steps of [`LEAN_STEPS`].
    lean: Decimal,
    exposures: BTreeMap<InstrumentId, Exposure>,
    /// A side not to quote while the desk trades against it.
    held: Option<(InstrumentId, Side)>,
    /// How much further from the mark than its half spread each side is
    /// quoted, as a fraction of the mark: the bid and the ask.
    away: (Decimal, Decimal),
}

/// The steps between no delta and the limit the skew of a desk moves by. A
/// finer skew would replace every level of every book after each small fill
/// of any of them.
const LEAN_STEPS: Decimal = Decimal::from_parts(50, 0, 0, false, 0);

const HALF: Decimal = Decimal::from_parts(5, 0, 0, false, 1);

/// [`Shared`] for one instrument.
#[derive(Debug, Clone, Copy)]
struct View {
    net: Decimal,
    limit: Decimal,
    lean: Decimal,
    of: Exposure,
}

impl View {
    /// How far its quotes move down, as a fraction of the mark, at most the
    /// whole skew.
    fn shift(&self, p: &QuoteParams, position: i64) -> Decimal {
        let shared = p.skew * self.lean * self.of.delta;
        if !self.of.own {
            return shared;
        }
        // Every series reads the same delta, so all of them would cross the
        // mark at once and trade with a desk that leans the other way, turn
        // the delta over and start again. Half of the half spread leaves the
        // delta alone unable to do it, for any two desks.
        let most = p.half_spread * HALF;
        let own = p.skew * Decimal::from(position) / Decimal::from(p.limit);
        (own + shared.clamp(-most, most)).clamp(-p.skew, p.skew)
    }

    /// Whether `lots` more, signed, keep the net delta within its limit, or
    /// at least do not raise it.
    fn allows(&self, lots: i64) -> bool {
        let after = (self.net + self.of.per_lot * Decimal::from(lots)).abs();
        after <= self.limit || after <= self.net.abs()
    }
}

/// The bids and the asks a maker wants, nearest first, each `None` when not
/// quoted.
type LadderTargets = (Vec<Option<Ticks>>, Vec<Option<Ticks>>);

/// The market maker.
#[derive(Debug, Clone)]
pub struct MarketMaker {
    params: BTreeMap<InstrumentId, QuoteParams>,
    books: BTreeMap<InstrumentId, Book>,
    /// The instrument, side and level of each of its live orders.
    orders: BTreeMap<OrderId, (InstrumentId, Side, usize)>,
    ladder: Ladder,
    /// Lots each level adds to the one before; zero rests `size` at every
    /// level.
    size_step: u64,
    /// Reports and rejections seen, by kind, for the plan's checks.
    rejected: u64,
    /// Withdrawn (XM5-11, DES-SCEN 4 `withdraw`): no level is targeted, so
    /// every requote cancels what rests and places nothing.
    withdrawn: bool,
    /// The desk it is a part of, if any.
    shared: Option<Shared>,
}

pub(crate) fn floor_ticks(price: Decimal, tick: Decimal) -> Option<Ticks> {
    let n = price.checked_div(tick)?.floor();
    u128::try_from(n.mantissa())
        .ok()
        .filter(|_| n.scale() == 0)
        .map(Ticks)
}

pub(crate) fn ceil_ticks(price: Decimal, tick: Decimal) -> Option<Ticks> {
    let n = price.checked_div(tick)?.ceil();
    u128::try_from(n.mantissa())
        .ok()
        .filter(|_| n.scale() == 0)
        .map(Ticks)
}

impl MarketMaker {
    /// A market maker quoting `params`.
    #[must_use]
    pub fn new(params: impl IntoIterator<Item = QuoteParams>) -> Self {
        let params: BTreeMap<InstrumentId, QuoteParams> =
            params.into_iter().map(|p| (p.instrument, p)).collect();
        let books = params
            .keys()
            .map(|id| (*id, Book::new(Ladder::ONE)))
            .collect();
        Self {
            params,
            books,
            orders: BTreeMap::new(),
            ladder: Ladder::ONE,
            size_step: 0,
            rejected: 0,
            withdrawn: false,
            shared: None,
        }
    }

    /// Makes it a part of a desk with this limit of its net delta, in XYZ.
    pub(crate) fn share(&mut self, limit: Decimal) {
        self.shared = Some(Shared {
            limit,
            ..Shared::default()
        });
    }

    /// The desk's net delta now, in XYZ.
    pub(crate) fn set_net(&mut self, net: Decimal) {
        if let Some(s) = &mut self.shared
            && s.net != net
        {
            s.net = net;
            let lean = net.checked_div(s.limit).unwrap_or_default();
            let lean = lean.clamp(Decimal::NEGATIVE_ONE, Decimal::ONE);
            s.lean = (lean * LEAN_STEPS).round() / LEAN_STEPS;
        }
    }

    /// What a lot of `instrument` does to the desk's delta; `None` once it
    /// is gone.
    pub(crate) fn set_exposure(&mut self, instrument: InstrumentId, of: Option<Exposure>) {
        if let Some(s) = &mut self.shared {
            match of {
                Some(e) => s.exposures.insert(instrument, e),
                None => s.exposures.remove(&instrument),
            };
        }
    }

    /// Stops quoting one side of an instrument from its next requote, or no
    /// side any more.
    pub(crate) const fn hold(&mut self, held: Option<(InstrumentId, Side)>) {
        if let Some(s) = &mut self.shared {
            s.held = held;
        }
    }

    /// Quotes the bids and the asks of every instrument this fraction of the
    /// mark further from it, from the next requote of each.
    pub(crate) const fn stay_away(&mut self, bid: Decimal, ask: Decimal) {
        if let Some(s) = &mut self.shared {
            s.away = (bid, ask);
        }
    }

    /// The same maker with `ladder` on every instrument (levels and step
    /// at least 1). Set it before the first quote.
    #[must_use]
    pub fn with_ladder(mut self, ladder: Ladder) -> Self {
        debug_assert!(self.books.is_empty(), "with_ladder after the first listing");
        self.ladder = Ladder {
            levels: ladder.levels.max(1),
            step: ladder.step.max(1),
        };
        for book in self.books.values_mut() {
            *book = Book::new(self.ladder);
        }
        self
    }

    /// Its ladder.
    #[must_use]
    pub const fn ladder(&self) -> Ladder {
        self.ladder
    }

    /// The same maker with level `i` resting `size + i * size_step` lots:
    /// more size away from the mark. Zero, the default, rests `size` at
    /// every level.
    #[must_use]
    pub const fn with_size_step(mut self, size_step: u64) -> Self {
        self.size_step = size_step;
        self
    }

    /// The lots each level adds to the one before.
    #[must_use]
    pub const fn size_step(&self) -> u64 {
        self.size_step
    }

    /// The lots of level `level` of a quote of `size`.
    fn level_size(size: Lots, size_step: u64, level: usize) -> Lots {
        let k = u64::try_from(level).unwrap_or(u64::MAX);
        Lots(size.0.saturating_add(size_step.saturating_mul(k)))
    }

    /// The lots of its level `level` (0 is the nearest) for a quote of
    /// `size`.
    #[must_use]
    pub fn lots_at(&self, size: Lots, level: usize) -> Lots {
        Self::level_size(size, self.size_step, level)
    }

    /// Whether it is withdrawn.
    #[must_use]
    pub const fn withdrawn(&self) -> bool {
        self.withdrawn
    }

    /// Withdraws (`on`) or returns (XM5-11, DES-SCEN 4 `withdraw`). On, it
    /// cancels every resting order it can cancel now, instrument by
    /// instrument in id order, and places nothing until it returns; an
    /// order still pending or with a change in flight is cancelled at its
    /// answer (accepted, replaced, or a replace or cancel refused). Off, it
    /// quotes again at its next requote. It draws nothing.
    pub fn withdraw<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>, on: bool) {
        self.withdrawn = on;
        if on {
            let ids: Vec<InstrumentId> = self.books.keys().copied().collect();
            for id in ids {
                self.requote(api, id, Decimal::ZERO, false, None);
            }
        }
    }

    /// Its position in `instrument`, from its fills.
    #[must_use]
    pub fn position(&self, instrument: InstrumentId) -> i64 {
        self.books.get(&instrument).map_or(0, |b| b.position)
    }

    /// Rejections received.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.rejected
    }

    /// Starts quoting `p.instrument` (an instrument listed during the run,
    /// XM3-15); a no-op if it is quoted already.
    pub fn add(&mut self, p: QuoteParams) {
        if self.params.contains_key(&p.instrument) {
            return;
        }
        self.params.insert(p.instrument, p);
        self.books.insert(p.instrument, Book::new(self.ladder));
    }

    /// Stops quoting `instrument` (it expired): forgets its book and its
    /// orders there without sending anything, since the venue mass cancels
    /// them at expiry and rejects any order still in flight.
    pub fn forget_instrument(&mut self, instrument: InstrumentId) {
        self.params.remove(&instrument);
        self.books.remove(&instrument);
        self.orders.retain(|_, (i, _, _)| *i != instrument);
    }

    /// Sets its position in `instrument` to `position`, for a change the
    /// venue made without one of its fills (an `AdlClose` of ADR 0014, or a
    /// host resync). The next mark quotes from it. A no-op for an
    /// instrument it does not quote, which has no book.
    pub fn set_position(&mut self, instrument: InstrumentId, position: i64) {
        if let Some(book) = self.books.get_mut(&instrument) {
            book.position = position;
        }
    }

    /// Whether it has a bid and an ask at the nearest level of
    /// `instrument`, sent or resting.
    #[must_use]
    pub fn sides(&self, instrument: InstrumentId) -> (bool, bool) {
        self.books.get(&instrument).map_or((false, false), |b| {
            (
                b.bid.first().is_some_and(Option::is_some),
                b.ask.first().is_some_and(Option::is_some),
            )
        })
    }

    /// Its bids and asks in `instrument`, sent or resting, by level.
    #[must_use]
    pub fn depth(&self, instrument: InstrumentId) -> (usize, usize) {
        self.books.get(&instrument).map_or((0, 0), |b| {
            (
                b.bid.iter().filter(|q| q.is_some()).count(),
                b.ask.iter().filter(|q| q.is_some()).count(),
            )
        })
    }

    /// The instruments it quotes, in id order.
    pub fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.params.keys().copied()
    }

    /// The desired bids and asks at `mark`, one a level, each `None` when
    /// not quoted.
    fn ladder_targets(
        p: &QuoteParams,
        ladder: Ladder,
        size_step: u64,
        position: i64,
        mark: Decimal,
        desk: Option<View>,
    ) -> LadderTargets {
        let (bid, ask) = Self::targets(p, position, mark, desk);
        let limit = p.most();
        let mut bids = Vec::new();
        let mut asks = Vec::new();
        // The lots of the levels up to this one: `size * (i + 1)` with no
        // size step.
        let mut reach: i64 = 0;
        for i in 0..ladder.levels.max(1) {
            let k = u128::from(i);
            let lots =
                Self::level_size(p.size, size_step, usize::try_from(i).unwrap_or(usize::MAX));
            reach = reach.saturating_add(i64::try_from(lots.0).unwrap_or(i64::MAX));
            let offset = k.saturating_mul(u128::from(ladder.step));
            let can_buy =
                position.saturating_add(reach) <= limit && desk.is_none_or(|d| d.allows(reach));
            let can_sell =
                position.saturating_sub(reach) >= -limit && desk.is_none_or(|d| d.allows(-reach));
            bids.push(
                bid.and_then(|b| b.0.checked_sub(offset))
                    .filter(|t| *t > 0 && can_buy)
                    .map(Ticks),
            );
            asks.push(
                ask.map(|a| Ticks(a.0.saturating_add(offset)))
                    .filter(|_| can_sell),
            );
        }
        (bids, asks)
    }

    /// The desired `(bid, ask)` at `mark`, each `None` when not quoted.
    fn targets(
        p: &QuoteParams,
        position: i64,
        mark: Decimal,
        desk: Option<View>,
    ) -> (Option<Ticks>, Option<Ticks>) {
        if mark <= Decimal::ZERO || p.limit == 0 {
            return (None, None);
        }
        let skew = match desk {
            Some(d) => d.shift(p, position),
            None => p.skew * Decimal::from(p.leaning(position)) / Decimal::from(p.limit),
        };
        let bid =
            floor_ticks(mark * (Decimal::ONE - p.half_spread - skew), p.tick).filter(|t| t.0 > 0);
        let ask = ceil_ticks(mark * (Decimal::ONE + p.half_spread - skew), p.tick);
        let (bid, ask) = match (bid, ask) {
            (Some(b), Some(a)) if a.0 <= b.0 => (Some(b), Some(Ticks(b.0 + 1))),
            other => other,
        };
        let size = i64::try_from(p.size.0).unwrap_or(i64::MAX);
        let limit = p.most();
        let can_buy = position.saturating_add(size) <= limit;
        let can_sell = position.saturating_sub(size) >= -limit;
        (bid.filter(|_| can_buy), ask.filter(|_| can_sell))
    }

    /// Requotes `instrument` at `mark` as a mark does, and replaces a
    /// resting order whose shape did not change too (XM3-16b): a requote
    /// that costs one replace an order whatever the move. A no-op for an
    /// instrument it does not quote.
    pub fn refresh<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        mark: Decimal,
    ) {
        self.requote(api, instrument, mark, true, None);
    }

    /// One pass of a requote of `instrument` at `mark` as a mark's: the
    /// side that leads the move, or the other one. A host with several
    /// makers on a book runs [`Pass::Lead`] on every one of them and then
    /// [`Pass::Follow`], both at the same mark, so every quote the mark
    /// left behind steps away before any quote moves toward it and no
    /// maker trades with another's stale order. The two passes together
    /// send what one mark sends. A no-op for an instrument it does not
    /// quote.
    pub fn requote_pass<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        mark: Decimal,
        pass: Pass,
    ) {
        self.requote(api, instrument, mark, false, Some(pass));
    }

    /// The bids and asks it wants in the book of `p` at `mark`, one a level;
    /// `None` without that book.
    fn desired(&self, p: &QuoteParams, mark: Decimal) -> Option<LadderTargets> {
        let instrument = p.instrument;
        let book = self.books.get(&instrument)?;
        if self.withdrawn {
            let n = book.bid.len();
            return Some((vec![None; n], vec![None; n]));
        }
        let shared = self.shared.as_ref();
        let desk = shared.and_then(|s| {
            s.exposures.get(&instrument).map(|e| View {
                net: s.net,
                limit: s.limit,
                lean: s.lean,
                of: *e,
            })
        });
        let (ladder, size_step) = (self.ladder, self.size_step);
        let at = |mark| Self::ladder_targets(p, ladder, size_step, book.position, mark, desk);
        let away = shared.map(|s| s.away).unwrap_or_default();
        let (mut bids, mut asks) = if away == (Decimal::ZERO, Decimal::ZERO) {
            at(mark)
        } else {
            let (bids, _) = at(mark * (Decimal::ONE - away.0));
            let (_, asks) = at(mark * (Decimal::ONE + away.1));
            (bids, asks)
        };
        match shared.and_then(|s| s.held) {
            Some((i, Side::Buy)) if i == instrument => bids.fill(None),
            Some((i, Side::Sell)) if i == instrument => asks.fill(None),
            _ => {}
        }
        Some((bids, asks))
    }

    /// Whether a requote of `instrument` at `mark` mends its nearest quotes:
    /// it rests a side that has none, or it puts the mark back between quotes
    /// that the mark has left. Not when what it holds keeps a side away or
    /// the mark outside on purpose: a requote would then move the quotes at
    /// every mark and gain nothing.
    pub(crate) fn mends(&self, instrument: InstrumentId, mark: Decimal) -> bool {
        let (Some(p), Some(book)) = (self.params.get(&instrument), self.books.get(&instrument))
        else {
            return false;
        };
        let (bid, ask) = (
            book.bid.first().copied().flatten(),
            book.ask.first().copied().flatten(),
        );
        let price = |q: Option<Quote>| match q {
            Some(Quote::Live { price, .. }) => Some(price),
            _ => None,
        };
        let holds = |bid: Option<Ticks>, ask: Option<Ticks>| {
            bid.is_none_or(|b| floor_ticks(mark, p.tick).is_none_or(|m| b <= m))
                && ask.is_none_or(|a| ceil_ticks(mark, p.tick).is_none_or(|m| a >= m))
        };
        let left = !holds(price(bid), price(ask));
        if !left && bid.is_some() && ask.is_some() {
            return false;
        }
        let Some((bids, asks)) = self.desired(p, mark) else {
            return false;
        };
        let (to_bid, to_ask) = (
            bids.first().copied().flatten(),
            asks.first().copied().flatten(),
        );
        (bid.is_none() && to_bid.is_some())
            || (ask.is_none() && to_ask.is_some())
            || (left && holds(to_bid, to_ask))
    }

    pub(crate) fn requote<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        mark: Decimal,
        force: bool,
        pass: Option<Pass>,
    ) {
        let Some(p) = self.params.get(&instrument).copied() else {
            return;
        };
        let size_step = self.size_step;
        let Some((bids, asks)) = self.desired(&p, mark) else {
            return;
        };
        let Some(book) = self.books.get_mut(&instrument) else {
            return;
        };
        // Move the side that leads first: up, the ask before the bid; down,
        // the bid before the ask; so a quote never crosses its other side.
        // With no live bid (after a fill or a forget), the ask decides.
        let top = |v: &Vec<Option<Quote>>| v.first().copied().flatten();
        let rising = match (top(&book.bid), bids[0], top(&book.ask), asks[0]) {
            (Some(Quote::Live { price, .. }), Some(target), _, _)
            | (_, _, Some(Quote::Live { price, .. }), Some(target)) => target > price,
            _ => false,
        };
        let mut sides = [(Side::Buy, bids), (Side::Sell, asks)];
        if rising {
            sides.reverse();
        }
        // In passes, the leading side or the other one. The live prices
        // the order reads are the confirmed ones, which no report changes
        // between the two passes of one mark, so both see the same order.
        let passes = match pass {
            None => [true, true],
            Some(Pass::Lead) => [true, false],
            Some(Pass::Follow) => [false, true],
        };
        for ((side, targets), _) in sides.into_iter().zip(passes).filter(|(_, on)| *on) {
            for (level, target) in targets.into_iter().enumerate() {
                let Some(slot) = book.slot(side, level) else {
                    continue;
                };
                let size = Self::level_size(p.size, size_step, level);
                Self::requote_slot(api, instrument, side, size, slot, target, force);
            }
        }
    }

    fn requote_slot<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        side: Side,
        size: Lots,
        slot: &mut Option<Quote>,
        target: Option<Ticks>,
        force: bool,
    ) {
        match (*slot, target) {
            (None, Some(price)) => {
                let command = AgentCommand::New {
                    instrument,
                    side,
                    qty: size,
                    kind: OrderKind::Limit {
                        price,
                        tif: Tif::Gtc,
                    },
                    cl_ord_id: None,
                };
                if let Ok(Some(id)) = api.submit(command) {
                    *slot = Some(Quote::Pending(id));
                }
            }
            // One change in flight at a time: the next mark after its
            // answer decides again from the confirmed shape.
            (
                Some(Quote::Live {
                    order,
                    price: old,
                    qty,
                    change: None,
                }),
                Some(price),
            ) if force || old != price || qty != size => {
                let command = AgentCommand::Replace {
                    order,
                    price,
                    qty: size,
                };
                if api.submit(command).is_ok() {
                    *slot = Some(Quote::Live {
                        order,
                        price: old,
                        qty,
                        change: Some(Change::Replace(price, size)),
                    });
                }
            }
            (
                Some(Quote::Live {
                    order,
                    price,
                    qty,
                    change: None,
                }),
                None,
            ) if api.submit(AgentCommand::Cancel { order }).is_ok() => {
                *slot = Some(Quote::Live {
                    order,
                    price,
                    qty,
                    change: Some(Change::Cancel),
                });
            }
            _ => {}
        }
    }

    /// Drops the quote of `order`, which the venue no longer has.
    fn forget(&mut self, order: OrderId) {
        let Some((instrument, side, level)) = self.orders.remove(&order) else {
            return;
        };
        if let Some(slot) = self
            .books
            .get_mut(&instrument)
            .and_then(|b| b.slot(side, level))
            && matches!(slot, Some(Quote::Live { order: o, .. }) if *o == order)
        {
            *slot = None;
        }
    }

    /// Applies `f` to the quote of `order`, if it is one of its live orders.
    fn update(&mut self, order: OrderId, f: impl FnOnce(&mut Quote)) {
        let Some((instrument, side, level)) = self.orders.get(&order).copied() else {
            return;
        };
        if let Some(quote) = self
            .books
            .get_mut(&instrument)
            .and_then(|b| b.slot(side, level))
            .and_then(Option::as_mut)
            && matches!(quote, Quote::Live { order: o, .. } if *o == order)
        {
            f(quote);
        }
    }

    fn on_report(&mut self, report: &CoreOutput) {
        match report {
            CoreOutput::Accepted {
                order,
                cl_ord_id,
                instrument,
                limit,
                ..
            } => {
                let size = self.params.get(instrument).map_or(Lots(0), |p| p.size);
                let size_step = self.size_step;
                if let Some(book) = self.books.get_mut(instrument) {
                    for (side, slots) in [(Side::Buy, &mut book.bid), (Side::Sell, &mut book.ask)] {
                        for (level, slot) in slots.iter_mut().enumerate() {
                            let qty = Self::level_size(size, size_step, level);
                            if *slot == Some(Quote::Pending(*cl_ord_id)) {
                                *slot = Some(Quote::Live {
                                    order: *order,
                                    price: *limit,
                                    qty,
                                    change: None,
                                });
                                self.orders.insert(*order, (*instrument, side, level));
                            }
                        }
                    }
                }
            }
            CoreOutput::Rejected { cl_ord_id, .. } => {
                self.rejected = self.rejected.saturating_add(1);
                for book in self.books.values_mut() {
                    for slot in book.bid.iter_mut().chain(book.ask.iter_mut()) {
                        if *slot == Some(Quote::Pending(*cl_ord_id)) {
                            *slot = None;
                        }
                    }
                }
            }
            CoreOutput::Replaced {
                order, price, qty, ..
            } => {
                let (price, qty) = (*price, *qty);
                self.update(*order, |q| {
                    if let Quote::Live {
                        price: p,
                        qty: n,
                        change,
                        ..
                    } = q
                    {
                        (*p, *n, *change) = (price, qty, None);
                    }
                });
            }
            CoreOutput::ReplaceRejected { order, reason, .. } => {
                self.rejected = self.rejected.saturating_add(1);
                if *reason == ReplaceReject::UnknownOrder {
                    // The order is gone (filled or cancelled before the
                    // replace arrived): quote the side again.
                    self.forget(*order);
                } else {
                    // The order keeps its confirmed shape; the next mark
                    // retries.
                    self.update(*order, |q| {
                        if let Quote::Live { change, .. } = q {
                            *change = None;
                        }
                    });
                }
            }
            CoreOutput::CancelRejected { order, reason, .. } => {
                self.rejected = self.rejected.saturating_add(1);
                if *reason == CancelReject::UnknownOrder {
                    self.forget(*order);
                } else {
                    self.update(*order, |q| {
                        if let Quote::Live { change, .. } = q {
                            *change = None;
                        }
                    });
                }
            }
            CoreOutput::Fill(fill) => {
                if let Some(book) = self.books.get_mut(&fill.instrument) {
                    let q = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                    book.position = match fill.side {
                        Side::Buy => book.position.saturating_add(q),
                        Side::Sell => book.position.saturating_sub(q),
                    };
                }
            }
            // An ADL close (ADR 0014 section 5) sets the position with no
            // fill of its own.
            CoreOutput::AdlClose(a) => self.set_position(a.instrument, a.position),
            CoreOutput::Done { order, .. } => {
                if let Some((instrument, side, level)) = self.orders.remove(order)
                    && let Some(slot) = self
                        .books
                        .get_mut(&instrument)
                        .and_then(|b| b.slot(side, level))
                    && matches!(slot, Some(Quote::Live { order: o, .. }) if o == order)
                {
                    *slot = None;
                }
            }
            _ => {}
        }
    }
}

impl Agent<MmEvent> for MarketMaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "market-maker".to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, _api: &mut AgentApi<'_, S>) {}

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &MmEvent,
    ) {
        match event {
            MmEvent::Mark { instrument, value } => {
                self.requote(api, *instrument, *value, false, None);
            }
            MmEvent::Report(report) => {
                self.on_report(report);
                // Withdrawn: an order pending or with a change in flight at
                // the withdrawal is cancelled at its answer, not left to a
                // requote that may not come within the window.
                if self.withdrawn
                    && matches!(
                        report,
                        CoreOutput::Accepted { .. }
                            | CoreOutput::Replaced { .. }
                            | CoreOutput::ReplaceRejected { .. }
                            | CoreOutput::CancelRejected { .. }
                    )
                {
                    let ids: Vec<InstrumentId> = self.books.keys().copied().collect();
                    for id in ids {
                        self.requote(api, id, Decimal::ZERO, false, None);
                    }
                }
            }
        }
    }
}
