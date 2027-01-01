//! The X-M2 arbitrageur (XM2-17): TWAP-consistent put-call parity against
//! the same-expiry future (ADR 0004), participant side only (ADR 0013).
//!
//! For each strike it is given, it evaluates both parity directions with
//! arbitrage-rs (`parity::evaluate_parity`, XM2-17a-1) on the tops of the
//! call, the put and the future, the published `D(t, T)` and the index.
//! When the executable net edge of one package exceeds `tau` and no package
//! is working, it starts a three-leg [`PackagePlan`] (XM2-17a-2): one IOC
//! order per leg at the edge's prices. Fills, rejects and cancels feed the
//! plan, and its actions (resubmit, unwind, cancel) become new orders. All
//! arithmetic is `Decimal`, so it is `CrossPlatform`.

use arbitrage_rs::legs::{ExecId as ArbExecId, FailurePolicy, PlanState};
use arbitrage_rs::package::{PackageAction, PackageEvent, PackagePlan};
use arbitrage_rs::parity::{OptionFee, ParityFuture, ParityInput, ParityOption, evaluate_parity};
use arbitrage_rs::venues::VenueId;
use arbitrage_rs::{
    Action, Cost, Currency, FeeRate, Instrument, InstrumentId as ArbId, Level, Money, Price,
    Quantity, Rounding, Timestamp, TopOfBook,
};
use std::collections::BTreeMap;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::{CoreOutput, Terminal};
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_tape::manifest::Tier;
use xynthex_types::{ClOrdId, Decimal, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks};

/// The terms of one leg instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegTerms {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Tick, as a price.
    pub tick: Decimal,
    /// Contract size `M`, in XYZ.
    pub contract_size: Decimal,
    /// Contracts per lot.
    pub lot: Decimal,
    /// Taker fee in basis points.
    pub taker_bps: Decimal,
}

/// One strike's three instruments and the option fee cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrikeTerms {
    /// The strike.
    pub strike: Decimal,
    /// The call.
    pub call: LegTerms,
    /// The put.
    pub put: LegTerms,
    /// The future of the same expiry.
    pub future: LegTerms,
    /// The option fee cap, as a fraction of the premium.
    pub option_cap: Decimal,
    /// The expiry, in ms.
    pub expiry_ms: i64,
}

/// The arbitrageur's parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArbParams {
    /// Least net edge of one package to act, in USDC.
    pub tau: Decimal,
    /// XYZ per package, a multiple of the legs' grid.
    pub package: Decimal,
    /// How long a package may work.
    pub deadline: SimDuration,
    /// The strikes.
    pub strikes: Vec<StrikeTerms>,
}

/// A top of book in ticks and lots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BookTop {
    /// Best bid and its size.
    pub bid: Option<(Ticks, Lots)>,
    /// Best ask and its size.
    pub ask: Option<(Ticks, Lots)>,
}

/// What the arbitrageur receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArbEvent {
    /// The tops of its instruments, with the published discount factor of
    /// their expiry and the index, at `t`.
    Market {
        /// The instant.
        t: SimTime,
        /// The tops.
        tops: BTreeMap<InstrumentId, BookTop>,
        /// `D(t, T)`.
        discount: Decimal,
        /// `I_t`.
        index: Decimal,
    },
    /// One of its execution reports.
    Report(CoreOutput),
}

#[derive(Debug, Clone)]
struct Working {
    plan: PackagePlan,
    /// The leg instruments, in plan order.
    legs: [LegTerms; 3],
    /// The package's strike.
    strike: Decimal,
    /// The plan leg and attempt of each order, and its cumulative fills.
    orders: BTreeMap<OrderId, (usize, u32, Decimal)>,
    /// The plan leg and attempt of each order sent and not acknowledged.
    pending: BTreeMap<ClOrdId, (usize, u32)>,
    /// The next attempt of each leg.
    attempts: [u32; 3],
    /// Unwind orders sent and not acknowledged, with their leg and lots.
    unwind_pending: BTreeMap<ClOrdId, (usize, u64)>,
    /// Live unwind orders, with their leg and open lots.
    unwinds: BTreeMap<OrderId, (usize, u64)>,
    /// Unwind lots the plan asked for and not yet executed, per leg. Only
    /// a fill lowers it: a rejected or cancelled unwind leaves it.
    unwind_open: [u64; 3],
    /// True once an unwind is still owed and no retry is left: the package
    /// stays, blocked, with its residual exposure visible.
    stuck: bool,
    /// Market retries left for unwinds that did not fully execute.
    unwind_retries: u32,
    /// Unwind lots to send again at the next market data, per leg.
    retry: [u64; 3],
    /// The legs with at least one entry fill.
    filled: [bool; 3],
}

/// How many times an unwind that did not fully execute is sent again, one
/// try per market data update.
const UNWIND_RETRIES: u32 = 100;

/// The arbitrageur.
#[derive(Debug, Clone)]
pub struct Arbitrageur {
    params: ArbParams,
    working: Option<Working>,
    started: u64,
    executed: BTreeMap<Decimal, u64>,
    /// The most packages it starts; `None` has no bound.
    max_packages: Option<u64>,
    /// Whether the next market data fills `seen`.
    look: bool,
    /// What the best package left at the last look.
    seen: Option<Decimal>,
    /// What each strike read when it last gave no package.
    quiet: Vec<Option<Quiet>>,
    /// The last look.
    looked: Option<Looked>,
    /// The instant, the discount and the index of the last market data, if
    /// no strike paid then.
    nothing: Option<(SimTime, Decimal, Decimal)>,
}

/// What a strike read when it gave no package. The answer is a pure function
/// of it, so the strike is not evaluated again until one of these changes:
/// most market data is of another book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quiet {
    /// The tops of the call, the put and the future.
    tops: [BookTop; 3],
    discount: Decimal,
    /// The index and the instant, if the exact evaluation read them.
    exact: Option<(Decimal, Timestamp)>,
}

/// The best edge a look found, with what it read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Looked {
    t: SimTime,
    tops: BTreeMap<InstrumentId, BookTop>,
    discount: Decimal,
    index: Decimal,
    best: Option<Decimal>,
}

/// What an arbitrageur worked out of its strikes, for one alike
/// ([`Arbitrageur::is_like`]): each answer is a pure function of what it
/// read, which goes with it.
#[derive(Debug, Clone)]
pub struct Known {
    nothing: Option<(SimTime, Decimal, Decimal)>,
    quiet: Vec<Option<Quiet>>,
    looked: Option<Looked>,
}

fn ms(t: SimTime) -> Timestamp {
    Timestamp::from_millis(i64::try_from(t.0 / 1_000_000).unwrap_or(i64::MAX))
}

fn arb_id(id: InstrumentId) -> Option<ArbId> {
    ArbId::new(&id.get().to_string()).ok()
}

fn level(price: Ticks, size: Lots, terms: &LegTerms) -> Option<Level> {
    Some(Level {
        price: Price::new(Decimal::from(price.0).checked_mul(terms.tick)?).ok()?,
        size: Quantity::new(Decimal::from(size.0).checked_mul(terms.lot)?).ok()?,
    })
}

fn top(book: &BookTop, terms: &LegTerms) -> TopOfBook {
    TopOfBook {
        bid: book.bid.and_then(|(p, q)| level(p, q, terms)),
        ask: book.ask.and_then(|(p, q)| level(p, q, terms)),
    }
}

impl Arbitrageur {
    /// An arbitrageur with `params`.
    #[must_use]
    pub const fn new(params: ArbParams) -> Self {
        Self {
            params,
            working: None,
            started: 0,
            executed: BTreeMap::new(),
            max_packages: None,
            look: false,
            seen: None,
            quiet: Vec::new(),
            looked: None,
            nothing: None,
        }
    }

    /// The same arbitrageur starting at most `max` packages (feat/takers):
    /// once it has started `max`, it only works the last one to its end,
    /// so its positions stay within `max` packages. Without it there is no
    /// bound (B4, R-M3).
    #[must_use]
    pub const fn with_max_packages(mut self, max: u64) -> Self {
        self.max_packages = Some(max);
        self
    }

    /// What its best package left after fees when it last looked, if its books
    /// priced one, and what a package has to leave more than. It looks again
    /// at its next market data with no package under way. An operator reads
    /// it; nothing it decides does (ADR 0033).
    pub const fn look(&mut self) -> (Option<Decimal>, Decimal) {
        self.look = true;
        (self.seen, self.params.tau)
    }

    /// What it worked out of its strikes, for one alike.
    #[must_use]
    pub fn known(&self) -> Known {
        Known {
            nothing: self.nothing,
            quiet: self.quiet.clone(),
            looked: self.looked.clone(),
        }
    }

    /// Whether `other` has its strikes, package and threshold: with the same
    /// market data they work out the same.
    #[must_use]
    pub fn is_like(&self, other: &Self) -> bool {
        let (a, b) = (&self.params, &other.params);
        a.tau == b.tau && a.package == b.package && a.strikes == b.strikes
    }

    /// Whether a strike pays with `tops`, worked out from nothing kept.
    #[must_use]
    pub fn pays(
        &self,
        t: SimTime,
        tops: &BTreeMap<InstrumentId, BookTop>,
        discount: Decimal,
        index: Decimal,
    ) -> bool {
        let ArbParams { tau, package, .. } = self.params;
        let edge = |s| executable_edge(s, tops, discount, index, package, t);
        self.params.strikes.iter().filter_map(edge).any(|e| e > tau)
    }

    /// Whether market data at `t` changes nothing in it, given that the tops
    /// are those of its last: no strike paid, and nothing else moved.
    #[must_use]
    pub fn has_nothing(&self, t: SimTime, discount: Decimal, index: Decimal) -> bool {
        self.working.is_none() && !self.look && self.nothing == Some((t, discount, index))
    }

    /// [`Self::has_nothing`], given that the tops are those of the last of
    /// the one alike `known` is of.
    #[must_use]
    pub fn has_nothing_as(
        &self,
        known: &Known,
        t: SimTime,
        discount: Decimal,
        index: Decimal,
    ) -> bool {
        self.working.is_none() && !self.look && known.nothing == Some((t, discount, index))
    }

    /// Puts what it worked out since in `known`, of one alike.
    pub fn teach(&self, known: &mut Known) {
        known.nothing = self.nothing;
        known.quiet.clone_from(&self.quiet);
        if self.looked != known.looked {
            known.looked.clone_from(&self.looked);
        }
    }

    /// Takes what one alike worked out: it decides the same as alone, without
    /// working it out again.
    pub fn learn(&mut self, known: &Known) {
        self.quiet.clone_from(&known.quiet);
        self.looked.clone_from(&known.looked);
    }

    /// Starts no more packages: it only works the one under way to its end
    /// (ADR 0033, an actor about to be changed or removed).
    pub const fn wind_down(&mut self) {
        self.max_packages = Some(self.started);
    }

    /// Moves to the chain of `strikes` after a roll (XM9-M4): the chain it
    /// traded settled, so the venue cancelled its resting orders and closed
    /// its positions there. A package still working is dropped; its
    /// reports name orders it no longer knows and are ignored. Its counts
    /// carry over.
    pub fn roll(&mut self, strikes: Vec<StrikeTerms>) {
        self.params.strikes = strikes;
        self.working = None;
        self.quiet.clear();
        self.looked = None;
        self.nothing = None;
    }

    /// The strikes of its chain.
    #[must_use]
    pub fn strikes(&self) -> &[StrikeTerms] {
        &self.params.strikes
    }

    /// Packages started so far.
    #[must_use]
    pub const fn started(&self) -> u64 {
        self.started
    }

    /// Packages executed so far: those with at least one fill on each leg
    /// (plan section 6.2).
    #[must_use]
    pub fn executed(&self) -> u64 {
        self.executed.values().sum()
    }

    /// Packages executed so far, per strike.
    #[must_use]
    pub const fn executed_by_strike(&self) -> &BTreeMap<Decimal, u64> {
        &self.executed
    }

    /// True while a package works.
    #[must_use]
    pub const fn is_working(&self) -> bool {
        self.working.is_some()
    }

    fn input(
        terms: &StrikeTerms,
        tops: &BTreeMap<InstrumentId, BookTop>,
        discount: Decimal,
        index: Decimal,
        package: Decimal,
        at: Timestamp,
    ) -> Option<ParityInput> {
        let book = |t: &LegTerms| top(&tops.get(&t.instrument).copied().unwrap_or_default(), t);
        let dated = |t: &LegTerms| {
            Some(Instrument::dated(
                arb_id(t.instrument)?,
                Timestamp::from_millis(terms.expiry_ms),
            ))
        };
        let option_fee = |t: &LegTerms| -> Option<OptionFee> {
            Some(OptionFee::UnderlyingCapped {
                rate: FeeRate::from_bps(t.taker_bps).ok()?,
                cap: terms.option_cap,
            })
        };
        let option = |t: &LegTerms| -> Option<ParityOption> {
            Some(ParityOption {
                instrument: dated(t)?,
                book: book(t),
                contract_size: Quantity::new(t.contract_size).ok()?,
                lot: Quantity::new(t.lot).ok()?,
                fee: option_fee(t)?,
            })
        };
        Some(ParityInput {
            as_of: at,
            quote_currency: Currency::new("USDC").ok()?,
            strike: Price::new(terms.strike).ok()?,
            discount,
            index: Price::new(index).ok()?,
            call: option(&terms.call)?,
            put: option(&terms.put)?,
            future: ParityFuture {
                instrument: dated(&terms.future)?,
                book: book(&terms.future),
                contract_size: Quantity::new(terms.future.contract_size).ok()?,
                lot: Quantity::new(terms.future.lot).ok()?,
                fee: FeeRate::from_bps(terms.future.taker_bps).ok()?,
            },
            package: Quantity::new(package).ok()?,
            fee_dp: 6,
            fee_rounding: Rounding::TowardZero,
            edge_dp: 6,
            edge_rounding: Rounding::HalfEven,
        })
    }

    /// Sends one IOC order for `leg` and records it as its next attempt.
    fn send<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        working: &mut Working,
        leg: usize,
        side: Action,
        contracts: Decimal,
        price: Option<Decimal>,
    ) {
        let attempt = working.attempts[leg];
        if let Some((id, _)) = Self::order(api, working, leg, side, contracts, price) {
            working.pending.insert(id, (leg, attempt));
            working.attempts[leg] = attempt.saturating_add(1);
        }
    }

    /// Sends an unwind of `contracts` on `leg` at market, tracked apart
    /// from the plan's attempts.
    fn send_unwind<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        working: &mut Working,
        leg: usize,
        side: Action,
        contracts: Decimal,
    ) -> bool {
        match Self::order(api, working, leg, side, contracts, None) {
            Some((id, lots)) => {
                working.unwind_pending.insert(id, (leg, lots));
                true
            }
            None => false,
        }
    }

    /// Submits one IOC order (or a market order with no price) and returns
    /// its `ClOrdId` and lots.
    fn order<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        working: &Working,
        leg: usize,
        side: Action,
        contracts: Decimal,
        price: Option<Decimal>,
    ) -> Option<(ClOrdId, u64)> {
        let terms = working.legs.get(leg).copied()?;
        let lots = u64::try_from(contracts.checked_div(terms.lot)?.trunc()).ok()?;
        if lots == 0 {
            return None;
        }
        // A price is a limit on the tick grid; none is a market order with
        // the venue's collar (an unwind).
        let kind = match price {
            Some(price) => {
                let ticks = u128::try_from(price.checked_div(terms.tick)?.round()).ok()?;
                if ticks == 0 {
                    return None;
                }
                OrderKind::Limit {
                    price: Ticks(ticks),
                    tif: Tif::Ioc,
                }
            }
            None => OrderKind::Market,
        };
        let command = AgentCommand::New {
            instrument: terms.instrument,
            side: if side == Action::Buy {
                Side::Buy
            } else {
                Side::Sell
            },
            qty: Lots(lots),
            kind,
            cl_ord_id: None,
        };
        api.submit(command).ok().flatten().map(|id| (id, lots))
    }

    fn on_market<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        t: SimTime,
        tops: &BTreeMap<InstrumentId, BookTop>,
        discount: Decimal,
        index: Decimal,
    ) {
        self.nothing = None;
        if self.working.is_some() {
            self.feed(api, &PackageEvent::Tick { at: ms(t) });
            self.retry_unwinds(api);
            return;
        }
        if self.max_packages.is_some_and(|m| self.started >= m) {
            return;
        }
        if std::mem::take(&mut self.look) {
            let q = self.params.package;
            self.seen = match &self.looked {
                Some(l)
                    if l.t == t
                        && l.discount == discount
                        && l.index == index
                        && l.tops == *tops =>
                {
                    l.best
                }
                _ => {
                    let strikes = self.params.strikes.iter();
                    strikes
                        .filter_map(|s| executable_edge(s, tops, discount, index, q, t))
                        .max()
                }
            };
            self.looked = Some(Looked {
                t,
                tops: tops.clone(),
                discount,
                index,
                best: self.seen,
            });
        }
        let at = ms(t);
        let deadline = t.checked_add(self.params.deadline).ok().map(ms);
        self.quiet.resize(self.params.strikes.len(), None);
        for (terms, quiet) in self.params.strikes.iter().zip(&mut self.quiet) {
            let read = [&terms.call, &terms.put, &terms.future]
                .map(|l| tops.get(&l.instrument).copied().unwrap_or_default());
            if quiet.is_some_and(|q| {
                q.tops == read && q.discount == discount && q.exact.is_none_or(|e| e == (index, at))
            }) {
                continue;
            }
            *quiet = None;
            // Most strikes have no edge before fees: they skip the exact
            // evaluation, which held the commands behind it (QA N116).
            if !may_pay(terms, tops, discount, self.params.package, self.params.tau) {
                *quiet = Some(Quiet {
                    tops: read,
                    discount,
                    exact: None,
                });
                continue;
            }
            let none = Some(Quiet {
                tops: read,
                discount,
                exact: Some((index, at)),
            });
            let Some(input) = Self::input(terms, tops, discount, index, self.params.package, at)
            else {
                continue;
            };
            let Ok(evaluation) = evaluate_parity(&input) else {
                continue;
            };
            let Some(edge) = evaluation.executable() else {
                *quiet = none;
                continue;
            };
            if edge.expected_net.amount() <= self.params.tau {
                *quiet = none;
                continue;
            }
            let Ok(venue) = VenueId::new("xynthex") else {
                return;
            };
            let Ok(plan) =
                PackagePlan::from_parity(&input, edge, &venue, deadline, FailurePolicy::Unwind)
            else {
                continue;
            };
            let mut working = Working {
                plan,
                strike: terms.strike,
                legs: [terms.call, terms.put, terms.future],
                orders: BTreeMap::new(),
                pending: BTreeMap::new(),
                attempts: [0; 3],
                unwind_pending: BTreeMap::new(),
                unwinds: BTreeMap::new(),
                unwind_open: [0; 3],
                unwind_retries: UNWIND_RETRIES,
                retry: [0; 3],
                stuck: false,
                filled: [false; 3],
            };
            for (leg, l) in [&edge.legs.call, &edge.legs.put, &edge.legs.future]
                .into_iter()
                .enumerate()
            {
                Self::send(
                    api,
                    &mut working,
                    leg,
                    l.side,
                    l.quantity.value(),
                    Some(l.price.value()),
                );
            }
            self.started = self.started.saturating_add(1);
            self.working = Some(working);
            return;
        }
        self.nothing = Some((t, discount, index));
    }

    /// Applies a plan event and carries out its actions.
    fn feed<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &PackageEvent,
    ) {
        let Some(working) = &mut self.working else {
            return;
        };
        let Ok(report) = working.plan.apply(event) else {
            // An event the plan refuses (a stale or inconsistent report)
            // changes nothing; the package keeps working until it ends.
            return;
        };
        for action in report.actions {
            match action {
                PackageAction::Resubmit {
                    leg,
                    quantity,
                    price,
                    ..
                } => {
                    if let Some(side) = working.plan.legs().get(leg).map(|l| l.spec.spec.leg.side) {
                        Self::send(
                            api,
                            working,
                            leg,
                            side,
                            quantity.value(),
                            Some(price.value()),
                        );
                    }
                }
                PackageAction::Unwind {
                    leg,
                    side,
                    quantity,
                    ..
                } => {
                    let lots = quantity
                        .value()
                        .checked_div(working.legs[leg].lot)
                        .and_then(|v| u64::try_from(v.trunc()).ok())
                        .unwrap_or(0);
                    working.unwind_open[leg] = working.unwind_open[leg].saturating_add(lots);
                    if !Self::send_unwind(api, working, leg, side, quantity.value()) {
                        working.stuck = true;
                    }
                }
                PackageAction::Cancel { leg, attempt } => {
                    let order = working
                        .orders
                        .iter()
                        .find(|(_, (l, a, _))| *l == leg && *a == attempt)
                        .map(|(o, _)| *o);
                    if let Some(order) = order {
                        let _ = api.submit(AgentCommand::Cancel { order });
                    }
                }
            }
        }
        self.release_if_done(report.state);
    }

    /// Ends the package once the plan is done, or once every unwind it asked
    /// for has executed (an unwind is an intent the plan does not track).
    fn release_if_done(&mut self, state: PlanState) {
        let Some(working) = &self.working else {
            return;
        };
        let unwound = state == PlanState::UnwindRequested
            && !working.stuck
            && working.retry.iter().all(|left| *left == 0)
            && working.unwind_pending.is_empty()
            && working.unwinds.is_empty()
            && working.unwind_open.iter().all(|open| *open == 0);
        if matches!(state, PlanState::Completed | PlanState::Aborted) || unwound {
            self.working = None;
        }
    }

    /// An unwind order ended with `left` lots not executed: they are sent
    /// again at the next market data, while retries last; after that the
    /// package is stuck with its residual, and no new package starts.
    fn unwind_left<S: ArrivalSink<AgentArrival>>(
        &mut self,
        _api: &mut AgentApi<'_, S>,
        leg: usize,
        left: u64,
    ) {
        let Some(working) = &mut self.working else {
            return;
        };
        if left > 0 {
            if working.unwind_retries > 0 {
                working.retry[leg] = working.retry[leg].saturating_add(left);
            } else {
                working.stuck = true;
            }
        }
        let state = working.plan.state();
        self.release_if_done(state);
    }

    /// Sends the unwinds waiting for a retry.
    fn retry_unwinds<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let Some(working) = &mut self.working else {
            return;
        };
        for leg in 0..3 {
            let left = std::mem::take(&mut working.retry[leg]);
            if left == 0 {
                continue;
            }
            let side = working.plan.legs().get(leg).map(|l| {
                if l.spec.spec.leg.side == Action::Buy {
                    Action::Sell
                } else {
                    Action::Buy
                }
            });
            let contracts = Decimal::from(left) * working.legs[leg].lot;
            let sent = working.unwind_retries > 0
                && side.is_some_and(|side| Self::send_unwind(api, working, leg, side, contracts));
            if sent {
                working.unwind_retries -= 1;
            } else {
                working.stuck = true;
            }
        }
    }

    /// The unwind lots still owed per leg, in plan order.
    #[must_use]
    pub fn residual(&self) -> [u64; 3] {
        self.working.as_ref().map_or([0; 3], |w| w.unwind_open)
    }

    /// True if an unwind is owed with no retry left.
    #[must_use]
    pub fn is_stuck(&self) -> bool {
        self.working.as_ref().is_some_and(|w| w.stuck)
    }

    fn on_report<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        report: &CoreOutput,
    ) {
        let at = ms(api.now());
        let Some(working) = &mut self.working else {
            return;
        };
        let event = match report {
            CoreOutput::Accepted {
                order, cl_ord_id, ..
            } => {
                if let Some((leg, attempt)) = working.pending.remove(cl_ord_id) {
                    working.orders.insert(*order, (leg, attempt, Decimal::ZERO));
                } else if let Some(unwind) = working.unwind_pending.remove(cl_ord_id) {
                    working.unwinds.insert(*order, unwind);
                }
                None
            }
            CoreOutput::Rejected { cl_ord_id, .. } => {
                if let Some((leg, attempt)) = working.pending.remove(cl_ord_id) {
                    Some(PackageEvent::Rejected { leg, attempt, at })
                } else if let Some((leg, lots)) = working.unwind_pending.remove(cl_ord_id) {
                    self.unwind_left(api, leg, lots);
                    None
                } else {
                    None
                }
            }
            CoreOutput::Fill(fill) => {
                if let Some(entry) = working.unwinds.get_mut(&fill.order) {
                    entry.1 = entry.1.saturating_sub(fill.qty.0);
                    let leg = entry.0;
                    working.unwind_open[leg] = working.unwind_open[leg].saturating_sub(fill.qty.0);
                    return;
                }
                let Some(entry) = working.orders.get_mut(&fill.order) else {
                    return;
                };
                let terms = working.legs[entry.0];
                if fill.qty.0 > 0 && !working.filled.iter().all(|f| *f) {
                    if let Some(f) = working.filled.get_mut(entry.0) {
                        *f = true;
                    }
                    if working.filled.iter().all(|f| *f) {
                        let n = self.executed.entry(working.strike).or_insert(0);
                        *n = n.saturating_add(1);
                    }
                }
                let contracts = Decimal::from(fill.qty.0) * terms.lot;
                entry.2 += contracts;
                let price = Decimal::from(fill.price.0) * terms.tick;
                let (Ok(quantity), Ok(cum), Ok(price), Ok(usdc)) = (
                    Quantity::new(contracts),
                    Quantity::new(entry.2),
                    Price::new(price),
                    Currency::new("USDC"),
                ) else {
                    return;
                };
                Some(PackageEvent::Fill {
                    leg: entry.0,
                    attempt: entry.1,
                    exec_id: ArbExecId(format!("{}-{}", fill.exec.seq.0, fill.exec.index)),
                    quantity,
                    cum_qty: cum,
                    price,
                    fee: Cost::new(Money::new(Decimal::ZERO, usdc)),
                    at,
                })
            }
            CoreOutput::Done { order, terminal } => {
                if let Some((leg, left)) = working.unwinds.remove(order) {
                    self.unwind_left(api, leg, left);
                    return;
                }
                working
                    .orders
                    .remove(order)
                    .and_then(|(leg, attempt, cum)| {
                        matches!(terminal, Terminal::Cancelled(_)).then_some(
                            PackageEvent::CancelAck {
                                leg,
                                attempt,
                                cum_qty: cum,
                                at,
                            },
                        )
                    })
            }
            _ => None,
        };
        if let Some(event) = event {
            self.feed(api, &event);
        }
    }
}

/// The executable net edge of one package at `terms`, the larger of the two
/// directions (plan section 6.1), or `None` if a book lacks a side.
#[must_use]
pub fn executable_edge(
    terms: &StrikeTerms,
    tops: &BTreeMap<InstrumentId, BookTop>,
    discount: Decimal,
    index: Decimal,
    package: Decimal,
    t: SimTime,
) -> Option<Decimal> {
    let input = Arbitrageur::input(terms, tops, discount, index, package, ms(t))?;
    let evaluation = evaluate_parity(&input).ok()?;
    evaluation
        .executable()
        .map(|edge| edge.expected_net.amount())
}

/// False only if no direction of `terms` can have a net edge above `tau`:
/// its edge before fees, on the tops, is not above it. The fees only lower
/// an edge, so skipping such a strike never changes what the arbitrageur
/// does; a value this cannot compute, or a negative fee, answers true.
#[must_use]
pub fn may_pay(
    terms: &StrikeTerms,
    tops: &BTreeMap<InstrumentId, BookTop>,
    discount: Decimal,
    package: Decimal,
    tau: Decimal,
) -> bool {
    let legs = [&terms.call, &terms.put, &terms.future];
    if terms.option_cap < Decimal::ZERO || legs.iter().any(|l| l.taker_bps < Decimal::ZERO) {
        return true;
    }
    let price = |leg: &LegTerms, bid: bool| -> Option<Option<Decimal>> {
        let top = tops.get(&leg.instrument).copied().unwrap_or_default();
        match if bid { top.bid } else { top.ask } {
            Some((p, _)) => Decimal::from(p.0).checked_mul(leg.tick).map(Some),
            None => Some(None),
        }
    };
    // `Q * (D * (F - K) + P - C)`: a reversal sells the future and the put
    // and buys the call; a conversion is the opposite.
    let edge = |reversal: bool| -> Option<Option<Decimal>> {
        let (Some(call), Some(put), Some(future)) = (
            price(&terms.call, !reversal)?,
            price(&terms.put, reversal)?,
            price(&terms.future, reversal)?,
        ) else {
            return Some(None);
        };
        let unit = future
            .checked_sub(terms.strike)?
            .checked_mul(discount)?
            .checked_add(put)?
            .checked_sub(call)?;
        let unit = if reversal { unit } else { -unit };
        unit.checked_mul(package).map(Some)
    };
    // Above the rounding of the exact evaluation (6 decimal places).
    let slack = Decimal::new(1, 5);
    [true, false]
        .into_iter()
        .any(|reversal| match edge(reversal) {
            Some(Some(e)) => e.checked_add(slack).is_none_or(|e| e > tau),
            Some(None) => false,
            None => true,
        })
}

impl Agent<ArbEvent> for Arbitrageur {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "arbitrageur".to_owned(),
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
        event: &ArbEvent,
    ) {
        match event {
            ArbEvent::Market {
                t,
                tops,
                discount,
                index,
            } => self.on_market(api, *t, tops, *discount, *index),
            ArbEvent::Report(report) => self.on_report(api, report),
        }
    }
}
