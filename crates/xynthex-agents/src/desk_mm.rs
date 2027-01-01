//! The market maker of several books (ADR 0034): one agent and one account
//! that quotes any of the linear books and the options, reads one inventory
//! and hedges it.
//!
//! It is made of the makers of one book: a [`LinearMarketMaker`] for each
//! linear book and an [`OptionsMarketMaker`]. They quote; the desk sends
//! each its events, keeps the delta of the account and trades it away. All
//! arithmetic is `Decimal`, with no `f64`, no hashed container and no
//! randomness, so the tier is `CrossPlatform`.
//!
//! - **Net delta.** In XYZ: the lots it holds of each instrument times the
//!   XYZ of a lot times its delta, which is one on a linear book. The host
//!   computes the deltas of the options with their marks and sends them
//!   ([`DeskEvent::Deltas`]), so every target reads the same ones. The XYZ
//!   the account starts with are not inventory. Positions come from its
//!   fills and from the ADL closes of its account.
//! - **Shared skew.** Every book leans by the net delta as a fraction of its
//!   limit, and not by the position of the book: a long spot position hedged
//!   with a short future is no reason to quote either lower. A series leans
//!   by the desk's delta times its own, so a put leans the other way, on top
//!   of its own position over its limit, for what a hedge does not remove.
//!   The desk's delta moves a series by half of its half spread at most: two
//!   desks with opposite deltas would trade every series with each other,
//!   and back, otherwise.
//! - **Delta limit.** A level that would leave the absolute net delta past
//!   the limit, and further than it is, is not quoted. Each book counts its
//!   own levels: several books filled at once can pass the limit, and the
//!   hedge and the levels no longer quoted bring it back.
//! - **Hedge.** When the absolute net delta is past the band, it sends one
//!   immediate or cancel order in its hedge book for the whole lots nearest
//!   to it, never more than would leave it as large on the other side. One
//!   order at a time, and at least `gap` between two.
//! - **No trade with itself.** The venue cancels an order that reaches a
//!   quote of its own account. If the desk quotes the hedge book, it first
//!   takes away the side the hedge would reach, waits until none of it
//!   rests, sends the order, and quotes the side again at its answer.
//! - **What a hedge paid.** For a minute after a hedge its linear books
//!   quote the side that would give the position back further from the mark,
//!   by as much as the hedge traded past it. A desk that hedges against this
//!   one then pays more at each turn, until a maker that does not hedge is
//!   cheaper and the position leaves them.
//! - **Futures.** The hedge goes to the nearest future whose settlement
//!   window is not open. At an expiry the position is gone from the net
//!   delta and a hedge there is over.

use crate::linear_mm::{LinearMarketMaker, LmmEvent};
use crate::market_maker::{Exposure, MarketMaker, Pass, ceil_ticks, floor_ticks};
use crate::options_mm::{OmmEvent, OptionsMarketMaker};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::{CoreOutput, Fill};
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    ClOrdId, Decimal, InstrumentId, InstrumentKind, Lots, OrderId, SimDuration, SimTime, Ticks,
    ValidatedSpec,
};

/// How far from the mark a hedge may trade, as a fraction of it: 0.5 %.
const REACH: Decimal = Decimal::from_parts(5, 0, 0, false, 3);

/// How long its quotes ask for what a hedge paid. Long against the gap of
/// eight desks that hedge once a second in turn, and against the time the
/// makers that do not hedge need to come back to the mark.
const RECOUP: SimDuration = SimDuration(60_000_000_000);

const fn opposite(side: Side) -> Side {
    match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

/// The book a desk hedges in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HedgeBook {
    /// The spot book.
    Spot,
    /// The perpetual.
    Perpetual,
    /// The nearest future.
    Future,
}

/// When and where a desk hedges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HedgeConfig {
    /// The book.
    pub book: HedgeBook,
    /// The absolute net delta it lets stand, in XYZ.
    pub band: Decimal,
    /// The least time between two hedges.
    pub gap: SimDuration,
}

/// What a desk receives.
#[derive(Debug, Clone, PartialEq)]
pub enum DeskEvent {
    /// An instrument listed (`VenueOutput::Listed`).
    Listed(ValidatedSpec),
    /// An instrument settled at its expiry: its position is gone.
    Expired(InstrumentId),
    /// An instrument about to settle: it is quoted no more, and its position
    /// counts until it settles.
    Retired(InstrumentId),
    /// The delta of one unit of each option marked at this instant, before
    /// the marks.
    Deltas(Arc<[(InstrumentId, Decimal)]>),
    /// One pass of a published mark, as [`LmmEvent::MarkPass`]. The options
    /// take it at the first pass.
    MarkPass {
        /// The instrument.
        instrument: InstrumentId,
        /// The mark.
        value: Decimal,
        /// The pass.
        pass: Pass,
    },
    /// The fundamental, after the marks of its step.
    Fundamental(Decimal),
    /// The marks of a step are over: the options send their second pass,
    /// and the desk looks at its hedge.
    Marked,
    /// One of its execution reports, or an ADL close of its account.
    Report(CoreOutput),
    /// The host's answer to [`DeskMarketMaker::refill_due`].
    Refill,
    /// A withdraw window opens (`true`) or closes: no quote and no hedge.
    Withdraw(bool),
}

/// An instrument it may hold.
#[derive(Debug, Clone, Copy)]
struct Known {
    kind: InstrumentKind,
    tick: Decimal,
    max: Lots,
    /// XYZ of one lot.
    unit: Decimal,
    /// `None` for an option before its first delta.
    delta: Option<Decimal>,
    /// The latest mark, of a linear book only.
    mark: Option<Decimal>,
    /// A future's expiry and the opening of its settlement window.
    dates: Option<(SimTime, SimTime)>,
}

/// Where its hedge is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    /// It waits until no quote of its own is on the side the hedge reaches.
    Clearing(InstrumentId, Side),
    /// The order is sent.
    Working(InstrumentId, ClOrdId, Option<OrderId>),
}

/// A maker of a desk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Linear(usize),
    Options,
}

/// A market maker of several books.
#[derive(Debug, Clone)]
pub struct DeskMarketMaker {
    linear: Vec<LinearMarketMaker>,
    options: Option<OptionsMarketMaker>,
    hedge: Option<HedgeConfig>,
    known: BTreeMap<InstrumentId, Known>,
    positions: BTreeMap<InstrumentId, i64>,
    net: Decimal,
    /// The part of each resting order.
    orders: BTreeMap<OrderId, Part>,
    /// The linear makers that ask for a refill.
    refills: BTreeSet<usize>,
    state: State,
    /// When its last hedge was sent.
    last: Option<SimTime>,
    /// The side of the hedge at work and the furthest past the mark it
    /// traded, as a fraction of it.
    paid: Option<(Side, Decimal)>,
    /// What its last sale and its last purchase paid, and until when its
    /// bids and its asks ask for it.
    owed: [Option<(Decimal, SimTime)>; 2],
    hedges: u64,
    rejected: u64,
    withdrawn: bool,
}

impl DeskMarketMaker {
    /// A desk of these makers with nothing listed yet. `limit` is the
    /// largest absolute net delta its quotes may lead to, in XYZ.
    #[must_use]
    pub fn new(
        linear: Vec<LinearMarketMaker>,
        options: Option<OptionsMarketMaker>,
        limit: Decimal,
        hedge: Option<HedgeConfig>,
    ) -> Self {
        let mut desk = Self {
            linear,
            options,
            hedge,
            known: BTreeMap::new(),
            positions: BTreeMap::new(),
            net: Decimal::ZERO,
            orders: BTreeMap::new(),
            refills: BTreeSet::new(),
            state: State::Idle,
            last: None,
            paid: None,
            owed: [None; 2],
            hedges: 0,
            rejected: 0,
            withdrawn: false,
        };
        desk.each(|m| m.share(limit));
        desk
    }

    /// Its net delta in XYZ.
    #[must_use]
    pub const fn net(&self) -> Decimal {
        self.net
    }

    /// Its position in `instrument`, in lots.
    #[must_use]
    pub fn position(&self, instrument: InstrumentId) -> i64 {
        self.positions.get(&instrument).copied().unwrap_or(0)
    }

    /// The hedges it sent.
    #[must_use]
    pub const fn hedges(&self) -> u64 {
        self.hedges
    }

    /// Its orders refused.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.rejected
    }

    /// Its linear makers.
    #[must_use]
    pub fn linear(&self) -> &[LinearMarketMaker] {
        &self.linear
    }

    /// Its options maker.
    #[must_use]
    pub const fn options(&self) -> Option<&OptionsMarketMaker> {
        self.options.as_ref()
    }

    /// Whether a fill asks for one [`DeskEvent::Refill`] since the last
    /// one: see [`LinearMarketMaker::take_refill`].
    #[must_use]
    pub fn refill_due(&self) -> bool {
        !self.refills.is_empty()
    }

    fn each(&mut self, mut f: impl FnMut(&mut MarketMaker)) {
        for m in &mut self.linear {
            f(m.quoting());
        }
        if let Some(o) = &mut self.options {
            f(o.quoting());
        }
    }

    /// The maker that quotes `instrument`.
    fn part(&self, instrument: InstrumentId) -> Option<Part> {
        if matches!(
            self.known.get(&instrument)?.kind,
            InstrumentKind::Option { .. }
        ) {
            return self.options.as_ref().map(|_| Part::Options);
        }
        self.linear
            .iter()
            .position(|m| m.target() == Some(instrument))
            .map(Part::Linear)
    }

    fn set_net(&mut self, net: Decimal) {
        if net != self.net {
            self.net = net;
            self.each(|m| m.set_net(net));
        }
    }

    /// XYZ of delta of one lot of an instrument, zero while unknown.
    fn per_lot(&self, instrument: InstrumentId) -> Decimal {
        self.known
            .get(&instrument)
            .map_or(Decimal::ZERO, |k| k.unit * k.delta.unwrap_or_default())
    }

    fn set_position(&mut self, instrument: InstrumentId, position: i64) {
        // A report of a fill can come after the expiry of its instrument:
        // the position is settled.
        if !self.known.contains_key(&instrument) {
            return;
        }
        let was = if position == 0 {
            self.positions.remove(&instrument)
        } else {
            self.positions.insert(instrument, position)
        };
        let change = Decimal::from(position) - Decimal::from(was.unwrap_or(0));
        self.set_net(self.net + change * self.per_lot(instrument));
    }

    fn on_listed(&mut self, spec: &ValidatedSpec) {
        let s = spec.spec();
        let option = matches!(s.kind, InstrumentKind::Option { .. });
        let unit = s.lot * s.contract_size;
        let known = Known {
            kind: s.kind,
            tick: s.tick,
            max: s.max_qty,
            unit,
            delta: (!option).then_some(Decimal::ONE),
            mark: None,
            dates: s.dated.map(|d| {
                let open = d.expiry.0.saturating_sub(d.settlement_window.0);
                (d.expiry, SimTime(open))
            }),
        };
        if self.known.contains_key(&s.id) {
            return;
        }
        self.known.insert(s.id, known);
        if !option {
            for m in &mut self.linear {
                m.quoting().set_exposure(
                    s.id,
                    Some(Exposure {
                        per_lot: unit,
                        delta: Decimal::ONE,
                        own: false,
                    }),
                );
            }
        }
    }

    fn on_expired(&mut self, instrument: InstrumentId) {
        self.set_position(instrument, 0);
        self.known.remove(&instrument);
        self.each(|m| m.set_exposure(instrument, None));
        let over = match self.state {
            State::Idle => false,
            State::Clearing(i, _) | State::Working(i, ..) => i == instrument,
        };
        if over {
            // The venue cancels what rests and refuses what comes.
            self.state = State::Idle;
            self.paid = None;
            self.each(|m| m.hold(None));
        }
    }

    fn on_deltas(&mut self, deltas: &[(InstrumentId, Decimal)]) {
        for (id, delta) in deltas {
            let Some(k) = self.known.get_mut(id) else {
                continue;
            };
            k.delta = Some(*delta);
            let of = Exposure {
                per_lot: k.unit * *delta,
                delta: *delta,
                own: true,
            };
            if let Some(o) = &mut self.options {
                o.quoting().set_exposure(*id, Some(of));
            }
        }
        let net = self
            .positions
            .iter()
            .map(|(id, q)| Decimal::from(*q) * self.per_lot(*id))
            .sum();
        self.set_net(net);
    }

    fn pass_on<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        part: Part,
        report: &CoreOutput,
    ) {
        match part {
            Part::Linear(n) => {
                if let Some(m) = self.linear.get_mut(n) {
                    m.on_event(api, &LmmEvent::Report(report.clone()));
                    if m.take_refill() {
                        self.refills.insert(n);
                    }
                }
            }
            Part::Options => {
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Report(report.clone()));
                }
            }
        }
    }

    fn on_report<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        report: &CoreOutput,
    ) {
        let part = match report {
            CoreOutput::Accepted {
                order,
                cl_ord_id,
                instrument,
                ..
            } => {
                if let State::Working(_, id, of) = &mut self.state
                    && id == cl_ord_id
                {
                    *of = Some(*order);
                    return;
                }
                let part = self.part(*instrument);
                if let Some(p) = part {
                    self.orders.insert(*order, p);
                }
                part
            }
            CoreOutput::Rejected { cl_ord_id, .. } => {
                self.rejected = self.rejected.saturating_add(1);
                if matches!(self.state, State::Working(_, id, _) if id == *cl_ord_id) {
                    self.over(api);
                    return;
                }
                // It names no book: each maker knows its own.
                for n in 0..self.linear.len() {
                    self.pass_on(api, Part::Linear(n), report);
                }
                self.pass_on(api, Part::Options, report);
                return;
            }
            CoreOutput::Fill(fill) => {
                let q = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                let was = self.position(fill.instrument);
                let now = match fill.side {
                    Side::Buy => was.saturating_add(q),
                    Side::Sell => was.saturating_sub(q),
                };
                self.set_position(fill.instrument, now);
                if matches!(self.state, State::Working(_, _, Some(o)) if o == fill.order) {
                    self.on_paid(fill);
                }
                // A fill of the hedge too: the maker of its book counts it
                // against the limit of the book.
                self.part(fill.instrument)
            }
            CoreOutput::AdlClose(a) => {
                self.set_position(a.instrument, a.position);
                self.part(a.instrument)
            }
            CoreOutput::Done { order, .. } => {
                if matches!(self.state, State::Working(_, _, Some(o)) if o == *order) {
                    self.over(api);
                    return;
                }
                self.orders.remove(order)
            }
            CoreOutput::Replaced { order, .. }
            | CoreOutput::ReplaceRejected { order, .. }
            | CoreOutput::CancelRejected { order, .. } => self.orders.get(order).copied(),
            _ => None,
        };
        if let Some(p) = part {
            self.pass_on(api, p, report);
        }
    }

    /// The hedge ended, filled or not: its quotes come back.
    fn over<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let of = match self.state {
            State::Idle => return,
            State::Clearing(i, _) | State::Working(i, ..) => i,
        };
        self.state = State::Idle;
        self.each(|m| m.hold(None));
        if let Some((side, paid)) = self.paid.take() {
            let until = SimTime(api.now().0.saturating_add(RECOUP.0));
            let n = usize::from(side == Side::Buy);
            self.owed[n] = Some((paid, until));
            self.stay_away();
            for m in &mut self.linear {
                m.on_event(api, &LmmEvent::Refill);
            }
        } else {
            self.requote(api, of);
        }
    }

    /// A fill of the hedge at work: how far from the mark it traded.
    fn on_paid(&mut self, fill: &Fill) {
        let Some((mark, tick)) = self
            .known
            .get(&fill.instrument)
            .and_then(|k| Some((k.mark?, k.tick)))
        else {
            return;
        };
        let Ok(ticks) = i128::try_from(fill.price.0) else {
            return;
        };
        let price = Decimal::from_i128_with_scale(ticks, 0) * tick;
        let away = match fill.side {
            Side::Buy => price - mark,
            Side::Sell => mark - price,
        };
        let paid = away.checked_div(mark).unwrap_or_default().round_dp(6);
        if paid > self.paid.map_or(Decimal::ZERO, |(_, p)| p) {
            self.paid = Some((fill.side, paid));
        }
    }

    /// What it asks for on each side now.
    fn stay_away(&mut self) {
        let of = |o: Option<(Decimal, SimTime)>| o.map_or(Decimal::ZERO, |(paid, _)| paid);
        let (bid, ask) = (of(self.owed[0]), of(self.owed[1]));
        for m in &mut self.linear {
            m.quoting().stay_away(bid, ask);
        }
    }

    /// Requotes the linear book of `instrument` around its last mark.
    fn requote<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
    ) {
        if let Some(Part::Linear(n)) = self.part(instrument)
            && let Some(m) = self.linear.get_mut(n)
        {
            m.on_event(api, &LmmEvent::Refill);
        }
    }

    /// The quotes it has on `side` of `instrument`, sent or resting.
    fn resting(&self, instrument: InstrumentId, side: Side) -> usize {
        let Some(Part::Linear(n)) = self.part(instrument) else {
            return 0;
        };
        let (bids, asks) = self.linear.get(n).map_or((0, 0), LinearMarketMaker::depth);
        match side {
            Side::Buy => bids,
            Side::Sell => asks,
        }
    }

    /// The instrument to hedge in now.
    fn hedge_in(&self, book: HedgeBook, now: SimTime) -> Option<InstrumentId> {
        let of = |kind: InstrumentKind| {
            self.known
                .iter()
                .find(move |(_, k)| k.kind == kind)
                .map(|(id, _)| *id)
        };
        match book {
            HedgeBook::Spot => of(InstrumentKind::Spot),
            HedgeBook::Perpetual => of(InstrumentKind::Perpetual),
            HedgeBook::Future => self
                .known
                .iter()
                .filter(|(_, k)| k.kind == InstrumentKind::Future)
                .filter_map(|(id, k)| k.dates.map(|(expiry, open)| (expiry, open, *id)))
                .filter(|(_, open, _)| now < *open)
                .min()
                .map(|(_, _, id)| id),
        }
    }

    /// The hedge the net delta asks for in `instrument`: the side, the lots
    /// and the price it may reach.
    fn wanted(&self, h: &HedgeConfig, instrument: InstrumentId) -> Option<(Side, Lots, Ticks)> {
        let k = self.known.get(&instrument)?;
        let size = self.net.abs();
        if size <= h.band {
            return None;
        }
        // The nearest whole lots; halfway, the fewer, so the delta left is
        // always smaller than the one it had.
        let exact = size.checked_div(k.unit)?;
        let whole = exact.floor();
        let more = u64::from(exact - whole > Decimal::new(5, 1));
        let lots = u64::try_from(whole.normalize().mantissa())
            .ok()
            .filter(|_| whole.normalize().scale() == 0)?
            .saturating_add(more);
        let lots = Lots(lots.min(k.max.0));
        if lots.0 == 0 {
            return None;
        }
        let mark = k.mark?;
        let (side, price) = if self.net > Decimal::ZERO {
            let to = mark * (Decimal::ONE - REACH);
            (Side::Sell, floor_ticks(to, k.tick)?)
        } else {
            let to = mark * (Decimal::ONE + REACH);
            (Side::Buy, ceil_ticks(to, k.tick)?)
        };
        (price.0 > 0).then_some((side, lots, price))
    }

    /// Looks at the net delta, and takes the hedge one step on.
    fn look<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let Some(h) = self.hedge else {
            return;
        };
        if self.withdrawn {
            return;
        }
        let now = api.now();
        match self.state {
            State::Working(..) => {}
            State::Idle => {
                let waits = self
                    .last
                    .is_some_and(|l| now.0.saturating_sub(l.0) < h.gap.0);
                if waits || self.net.abs() <= h.band {
                    return;
                }
                let Some(instrument) = self.hedge_in(h.book, now) else {
                    return;
                };
                let Some((side, ..)) = self.wanted(&h, instrument) else {
                    return;
                };
                let own = opposite(side);
                self.state = State::Clearing(instrument, side);
                self.each(|m| m.hold(Some((instrument, own))));
                if self.resting(instrument, own) > 0 {
                    self.requote(api, instrument);
                }
                self.send(api, &h, instrument, side);
            }
            State::Clearing(instrument, side) => self.send(api, &h, instrument, side),
        }
    }

    /// Sends the hedge once no quote of its own is in the way.
    fn send<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        h: &HedgeConfig,
        instrument: InstrumentId,
        side: Side,
    ) {
        if self.resting(instrument, opposite(side)) > 0 {
            return;
        }
        // What came while it waited counts.
        let Some((_, qty, price)) = self.wanted(h, instrument).filter(|(now, ..)| *now == side)
        else {
            self.over(api);
            return;
        };
        let sent = api.submit(AgentCommand::New {
            instrument,
            side,
            qty,
            kind: OrderKind::Limit {
                price,
                tif: Tif::Ioc,
            },
            cl_ord_id: None,
        });
        if let Ok(Some(id)) = sent {
            self.state = State::Working(instrument, id, None);
            self.last = Some(api.now());
            self.hedges = self.hedges.saturating_add(1);
            self.paid = None;
        } else {
            self.over(api);
        }
    }
}

impl Agent<DeskEvent> for DeskMarketMaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "desk-market-maker".to_owned(),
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
        event: &DeskEvent,
    ) {
        let now = api.now();
        let mut over = false;
        for o in &mut self.owed {
            over |= o.take_if(|(_, until)| now >= *until).is_some();
        }
        if over {
            self.stay_away();
        }
        match event {
            DeskEvent::Listed(spec) => {
                self.on_listed(spec);
                for m in &mut self.linear {
                    m.on_event(api, &LmmEvent::Listed(spec.clone()));
                }
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Listed(spec.clone()));
                }
            }
            DeskEvent::Expired(id) | DeskEvent::Retired(id) => {
                // The orders of the book are gone with it, and no report of
                // them is of use to its maker.
                if let Some(p) = self.part(*id)
                    && let Part::Linear(n) = p
                {
                    self.refills.remove(&n);
                }
                if matches!(event, DeskEvent::Expired(_)) {
                    self.on_expired(*id);
                }
                for m in &mut self.linear {
                    m.on_event(api, &LmmEvent::Expired(*id));
                }
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Expired(*id));
                }
            }
            DeskEvent::Deltas(deltas) => self.on_deltas(deltas),
            DeskEvent::MarkPass {
                instrument,
                value,
                pass,
            } => {
                let Some(k) = self.known.get_mut(instrument) else {
                    return;
                };
                if matches!(k.kind, InstrumentKind::Option { .. }) {
                    if *pass == Pass::Lead
                        && let Some(o) = &mut self.options
                    {
                        o.on_event(
                            api,
                            &OmmEvent::Mark {
                                instrument: *instrument,
                                value: *value,
                            },
                        );
                    }
                    return;
                }
                k.mark = Some(*value);
                for m in &mut self.linear {
                    m.on_event(
                        api,
                        &LmmEvent::MarkPass {
                            instrument: *instrument,
                            value: *value,
                            pass: *pass,
                        },
                    );
                }
            }
            DeskEvent::Fundamental(value) => {
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Fundamental(*value));
                }
            }
            DeskEvent::Marked => {
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Follow);
                }
                self.look(api);
            }
            DeskEvent::Report(report) => {
                self.on_report(api, report);
                // An answer to a quote on the side it clears: what could not
                // be cancelled before can be now.
                if let State::Clearing(instrument, side) = self.state
                    && self.resting(instrument, opposite(side)) > 0
                    && matches!(
                        report,
                        CoreOutput::Accepted { .. }
                            | CoreOutput::Replaced { .. }
                            | CoreOutput::ReplaceRejected { .. }
                            | CoreOutput::CancelRejected { .. }
                    )
                {
                    self.requote(api, instrument);
                }
                self.look(api);
            }
            DeskEvent::Refill => {
                for n in core::mem::take(&mut self.refills) {
                    if let Some(m) = self.linear.get_mut(n) {
                        m.on_event(api, &LmmEvent::Refill);
                    }
                }
            }
            DeskEvent::Withdraw(on) => {
                self.withdrawn = *on;
                // An order already sent keeps its answer.
                if *on && matches!(self.state, State::Clearing(..)) {
                    self.state = State::Idle;
                    self.each(|m| m.hold(None));
                }
                for m in &mut self.linear {
                    m.on_event(api, &LmmEvent::Withdraw(*on));
                }
                if let Some(o) = &mut self.options {
                    o.on_event(api, &OmmEvent::Withdraw(*on));
                }
            }
        }
    }
}
