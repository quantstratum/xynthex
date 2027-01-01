//! The X-M3 relation arbitrageur (XM3-17): the ADR 0004 relations beyond
//! parity, participant side only (ADR 0013).
//!
//! The XM2-17 [`Arbitrageur`](crate::arbitrageur::Arbitrageur) keeps the
//! TWAP-consistent put-call parity against the same-expiry future. This
//! agent trades the other relations with arbitrage-rs 0.3.4:
//!
//! | [`Relation`] | Legs | arbitrage-rs |
//! |---|---|---|
//! | `CashAndCarry` | spot, a future | `linear::evaluate_cash_and_carry` |
//! | `PerpBasis` | spot, the perpetual | `linear::evaluate_perp_basis` |
//! | `Calendar` | two futures, or the perpetual and a future | `linear::evaluate_calendar` |
//! | `Synthetic` | a call and a put of one strike, the perpetual | `parity::evaluate_synthetic` |
//! | `Box` | calls and puts of two adjacent strikes, one expiry | `box_spread::evaluate_box` |
//!
//! The box is evaluated on adjacent strikes of one expiry only (each
//! listed strike with the next one that has both a call and a put), not
//! on every pair of strikes.
//!
//! The synthetic is taken against the perpetual only: against the dated
//! future of the same expiry it is the parity of the XM2-17 arbitrageur.
//!
//! ## Inputs
//!
//! - **Carry** comes from the published discount factors (ECON rule 3):
//!   spot to a future carries `1 / D(t, T) - 1`, a near future to a far one
//!   `D(t, T_near) / D(t, T_far) - 1`, each as a rate over one unit of time.
//! - **Funding** is the venue's (ADR 0013): the last published funding
//!   record's rate and mark, held for `ceil((T - t) / H)` intervals to a
//!   dated leg's expiry `T`, or [`RelArbParams::basis_intervals`] for the
//!   perpetual basis. Until a record is published, the relations with a
//!   perpetual leg are not evaluated.
//! - **Fees:** each leg pays its listing's taker rate; options pay it on
//!   the underlying notional at the index, capped at
//!   [`RelArbParams::option_cap`] of the premium.
//!
//! ## Decision
//!
//! At each market update with no plan working and no package stuck, every
//! candidate of every enabled relation is evaluated in a fixed order
//! (relation, then expiry and instrument ids). The candidate with the
//! largest net edge above `tau` starts; on a tie the first in that order.
//! A package is one [`PackagePlan`] with [`FailurePolicy::Unwind`]: one IOC
//! order per leg at the edge's prices, fills, rejects and cancels fed back,
//! resubmits and cancels sent as the plan asks.
//!
//! ## Held packages
//!
//! A package whose plan completes is **held**: it keeps its signed
//! position per leg (a cash and carry is held to the future's expiry) and
//! does not block the next package. When the plan ends otherwise (a leg
//! failed under the fallback), the package is held at its **matched**
//! size, the largest package every leg still holds on the legs' common
//! grid (the least common multiple of their lots in XYZ, as the plan's
//! own matched package), and the excess of each leg is unwound at market.
//! A held package that is flat with nothing out is dropped.
//!
//! ## Price tolerance
//!
//! Each leg's IOC is priced at the top it saw, or [`RelArbParams::slippage`]
//! ticks beyond it, and the edge is evaluated at those worst prices. In
//! R-FULL without tolerance every package had one leg refused: the top
//! held the package's lots but had moved 2 to 17 ticks against the order
//! in the about 5 ms of inbound latency (XM3-17-3). A half-filled package
//! then unwinds its filled leg with a market order that can meet an empty
//! side, since its own fill just took the maker's level; that unwind goes
//! through the bounded retry path below.
//!
//! ## Rolls
//!
//! The host forwards each listing ([`RelEvent::Listed`], the grid listing
//! and the replacements of a roll) and each settled instrument
//! ([`RelEvent::Expired`]). Only listed, unexpired instruments are
//! candidates, and a dated leg must expire after `t + deadline`, so a new
//! package never runs into an expiry. A newly listed instrument is a
//! candidate at the next market update.
//!
//! ## A leg removed: `AdlClose` and expiry
//!
//! An `AdlClose` addressed to the agent (ADR 0014 section 5) closes lots
//! of a future or the perpetual toward flat with no fill of its own. The
//! lots are taken from the packages holding that instrument **on the
//! closed side** (the sign of the account's position before the close:
//! that of the reported position after it, or, if the close took it flat,
//! that of the agent's own net position), **oldest first**, never past a
//! leg's flat. Lots no such package held, or a reported position that
//! differs from the packages' net, are recorded as an [`AdlGap`] and stop
//! new packages ([`RelationArbitrageur::is_stuck`]). For each package hit:
//!
//! 1. a working plan is dropped and its live entry orders are cancelled:
//!    the package can no longer complete as priced;
//! 2. the package is brought back to its matched size: each leg's excess,
//!    the orphaned legs' included, is unwound at market;
//! 3. an entry fill that arrives after that is excess too, and unwound.
//!
//! A settled leg (its expiry, [`RelEvent::Expired`]) is removed the same
//! way with its position at zero, so the other legs are unwound: at the
//! future's expiry a cash and carry sells its spot. The record keeps the
//! first removal ([`PackageRecord::removal`]).
//!
//! Unwinds that do not fully execute are sent again at the next market
//! updates, up to [`RelArbParams::unwind_retries`] times; after that the
//! package is **stuck**: it stays, with its residual visible
//! ([`RelationArbitrageur::positions`]), and no new package starts.
//!
//! ## Reporting
//!
//! [`RelationArbitrageur::records`] lists every package started, with its
//! relation, instruments, start time, expected net edge, whether it
//! executed (an entry fill on every leg) and its first leg removal;
//! [`RelationArbitrageur::executed_by_relation`] counts the executed ones
//! per relation for the gate run.
//!
//! All arithmetic is `Decimal` and every container is ordered, so the tier
//! is `CrossPlatform`.

use crate::arbitrageur::{BookTop, LegTerms};
use arbitrage_rs::box_spread::{BoxInput, evaluate_box};
use arbitrage_rs::legs::{ExecId as ArbExecId, FailurePolicy, LegSpec, PlanState};
use arbitrage_rs::linear::{
    CalendarInput, CashAndCarryInput, LinearEvaluation, LinearLeg, LinearTerms, PerpBasisInput,
    PerpFunding, evaluate_calendar, evaluate_cash_and_carry, evaluate_perp_basis,
};
use arbitrage_rs::package::{PackageAction, PackageEvent, PackageLegSpec, PackagePlan};
use arbitrage_rs::parity::{
    OptionFee, ParityFuture, ParityInput, ParityOption, SyntheticInput, evaluate_synthetic,
};
use arbitrage_rs::venues::VenueId;
use arbitrage_rs::{
    Action, Cost, Currency, FeeRate, Instrument, InstrumentId as ArbId, Leg, Level, Money, Price,
    Quantity, Rounding, Timestamp, TopOfBook,
};
use std::collections::{BTreeMap, BTreeSet};
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::{CoreOutput, Terminal};
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    ClOrdId, Decimal, InstrumentId, InstrumentKind, OptionRight, OrderId, SimDuration, SimTime,
    Ticks, ValidatedSpec,
};

/// A relation of ADR 0004 beyond parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Relation {
    /// Spot against a dated future.
    CashAndCarry,
    /// Spot against the perpetual, with its funding.
    PerpBasis,
    /// A future against a later future, or the perpetual against a future.
    Calendar,
    /// A call minus a put of one strike against the perpetual.
    Synthetic,
    /// Calls and puts of two adjacent strikes of one expiry.
    Box,
}

/// The relation arbitrageur's parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelArbParams {
    /// Least net edge of one package to act, in USDC.
    pub tau: Decimal,
    /// XYZ per package, a whole number of lots on every leg.
    pub package: Decimal,
    /// How long a package may work.
    pub deadline: SimDuration,
    /// The option fee cap, as a fraction of the premium.
    pub option_cap: Decimal,
    /// The funding interval `H`.
    pub funding_interval: SimDuration,
    /// Funding intervals the perpetual basis is held for.
    pub basis_intervals: u32,
    /// Market retries of an unwind that did not fully execute.
    pub unwind_retries: u32,
    /// Least time between two evaluations of the candidates while no
    /// package works; zero evaluates at every market update. Plan ticks
    /// and unwind retries still run at every update. A host with many
    /// books sets it so the evaluation does not run on every feed delta.
    pub scan_interval: SimDuration,
    /// Ticks each leg's IOC may pay beyond the top it saw, by leg kind.
    /// Zero, the default, trades at the top.
    pub slippage: Slippage,
    /// The relations traded.
    pub relations: BTreeSet<Relation>,
}

impl RelArbParams {
    /// The domains, so a configuration read from a manifest is refused,
    /// typed, before an agent is built from it: `package` in `(0, 10^6]`,
    /// `deadline` in `(0, 1 day]`, `option_cap` in `[0, 1]`,
    /// `funding_interval` positive, `basis_intervals` in `[1, 10^4]`,
    /// `unwind_retries` and each slippage at most `10^4`, `scan_interval`
    /// at most one day, `|tau|` at most `10^9`, and at least one relation.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self) -> Result<(), &'static str> {
        const DAY: u64 = 86_400_000_000_000;
        const MAX: u32 = 10_000;
        if self.tau.abs() > Decimal::from(1_000_000_000) {
            return Err("relation_arb.tau");
        }
        if self.package <= Decimal::ZERO || self.package > Decimal::from(1_000_000) {
            return Err("relation_arb.package");
        }
        if self.deadline.0 == 0 || self.deadline.0 > DAY {
            return Err("relation_arb.deadline");
        }
        if self.option_cap < Decimal::ZERO || self.option_cap > Decimal::ONE {
            return Err("relation_arb.option_cap");
        }
        if self.funding_interval.0 == 0 {
            return Err("relation_arb.funding_interval");
        }
        if self.basis_intervals == 0 || self.basis_intervals > MAX {
            return Err("relation_arb.basis_intervals");
        }
        if self.unwind_retries > MAX {
            return Err("relation_arb.unwind_retries");
        }
        if self.scan_interval.0 > DAY {
            return Err("relation_arb.scan_interval");
        }
        let s = self.slippage;
        if [s.spot, s.perpetual, s.future, s.option]
            .iter()
            .any(|k| *k > MAX)
        {
            return Err("relation_arb.slippage");
        }
        if self.relations.is_empty() {
            return Err("relation_arb.relations");
        }
        Ok(())
    }
}

/// Ticks of price tolerance per leg kind (XM3-17-3).
///
/// A leg's IOC is priced at its top moved `k` ticks against the agent (a
/// buy above the ask, a sell below the bid), and the candidate's edge is
/// evaluated at those prices, so the expected net that must clear `tau` is
/// the one at the worst fill it accepts, never the top's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Slippage {
    /// Spot legs.
    pub spot: u32,
    /// Perpetual legs.
    pub perpetual: u32,
    /// Future legs.
    pub future: u32,
    /// Option legs.
    pub option: u32,
}

impl Slippage {
    /// The ticks of a leg of `kind`.
    #[must_use]
    pub const fn of(&self, kind: InstrumentKind) -> u32 {
        match kind {
            InstrumentKind::Spot => self.spot,
            InstrumentKind::Perpetual => self.perpetual,
            InstrumentKind::Future => self.future,
            InstrumentKind::Option { .. } => self.option,
        }
    }
}

/// What the relation arbitrageur receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelEvent {
    /// An instrument listed, with its taker fee in basis points.
    Listed {
        /// The listing.
        spec: ValidatedSpec,
        /// Its taker fee, in basis points.
        taker_bps: Decimal,
    },
    /// An instrument settled at its expiry.
    Expired(InstrumentId),
    /// A published funding record of the perpetual.
    Funding {
        /// The rate per interval.
        rate: Decimal,
        /// `mark_P(t_f)`.
        mark: Decimal,
    },
    /// The tops of the listed instruments at `t`, with the published
    /// discount factor of each expiry and the index.
    Market {
        /// The instant.
        t: SimTime,
        /// The tops.
        tops: BTreeMap<InstrumentId, BookTop>,
        /// `D(t, T)` by expiry `T`.
        discounts: BTreeMap<SimTime, Decimal>,
        /// `I_t`.
        index: Decimal,
    },
    /// One of its execution reports, or an `AdlClose` on its account.
    Report(CoreOutput),
}

/// Why a package lost position it did not trade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegRemoval {
    /// An `AdlClose` closed lots of this leg.
    Adl {
        /// The instrument.
        instrument: InstrumentId,
        /// The lots closed.
        lots: u64,
    },
    /// This leg expired and settled.
    Expiry(InstrumentId),
}

/// An `AdlClose` the agent could not reconcile with its packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdlGap {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The lots the venue closed.
    pub lots: u64,
    /// The lots no package of the closed side held.
    pub unmatched: u64,
    /// The position after the close, as the venue reports it.
    pub reported: i64,
    /// The agent's net position over its packages after booking the close.
    pub held: i64,
}

/// One package started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRecord {
    /// Its relation.
    pub relation: Relation,
    /// Its legs' instruments, in plan order.
    pub instruments: Vec<InstrumentId>,
    /// When it started.
    pub started: SimTime,
    /// The expected net edge at the start, in USDC.
    pub expected_net: Decimal,
    /// True once every leg had an entry fill.
    pub executed: bool,
    /// The first leg removal it suffered, if any.
    pub removal: Option<LegRemoval>,
    /// True once an unwind order of the package filled: a leg bought or
    /// sold back toward flat (a package that missed a leg, or the excess
    /// of a held one).
    pub unwound: bool,
}

#[derive(Debug, Clone, Copy)]
struct Listing {
    terms: LegTerms,
    kind: InstrumentKind,
    expiry: Option<SimTime>,
}

/// One package: the working one, with its plan, or a held one.
#[derive(Debug, Clone)]
struct Package {
    /// `Some` while the plan works; `None` once it completed or ended, or a
    /// leg was removed.
    plan: Option<PackagePlan>,
    legs: Vec<LegTerms>,
    /// The plan leg and attempt of each live entry order, and its fills.
    orders: BTreeMap<OrderId, (usize, u32, Decimal)>,
    /// Entry orders sent and not acknowledged.
    pending: BTreeMap<ClOrdId, (usize, u32)>,
    attempts: Vec<u32>,
    /// Signed position per leg, in lots (long positive).
    position: Vec<i64>,
    /// Unwind lots owed per leg, not yet sent.
    owed: Vec<u64>,
    /// Unwind orders sent and not acknowledged: leg and lots.
    unwind_pending: BTreeMap<ClOrdId, (usize, u64)>,
    /// Live unwind orders: leg and open lots.
    unwinds: BTreeMap<OrderId, (usize, u64)>,
    retries: u32,
    stuck: bool,
    filled: Vec<bool>,
    record: usize,
}

impl Package {
    fn in_flight(&self, leg: usize) -> u64 {
        self.unwind_pending
            .values()
            .chain(self.unwinds.values())
            .filter(|(l, _)| *l == leg)
            .map(|(_, n)| *n)
            .sum()
    }

    fn idle(&self) -> bool {
        self.owed.iter().all(|n| *n == 0)
            && self.unwind_pending.is_empty()
            && self.unwinds.is_empty()
            && self.orders.is_empty()
            && self.pending.is_empty()
    }

    /// The lots of each leg in the largest package that every leg still
    /// holds, on the legs' common grid (the least common multiple of their
    /// lots in XYZ, as the plan's matched package).
    fn targets(&self) -> Option<Vec<u64>> {
        let units = self
            .legs
            .iter()
            .map(|l| l.lot.checked_mul(l.contract_size))
            .collect::<Option<Vec<Decimal>>>()?;
        let grid = decimal_lcm(&units)?;
        let held = self
            .position
            .iter()
            .zip(&units)
            .map(|(p, u)| Decimal::from(p.unsigned_abs()).checked_mul(*u))
            .collect::<Option<Vec<Decimal>>>()?
            .into_iter()
            .min()?;
        let matched = held.checked_div(grid)?.trunc().checked_mul(grid)?;
        units
            .iter()
            .map(|u| u64::try_from(matched.checked_div(*u)?.trunc()).ok())
            .collect()
    }

    /// Owes, per leg, the excess over the matched package, net of the
    /// unwinds in flight.
    fn rebalance(&mut self) {
        let Some(targets) = self.targets() else {
            return;
        };
        for (leg, target) in targets.into_iter().enumerate() {
            self.owed[leg] = self.position[leg]
                .unsigned_abs()
                .saturating_sub(target)
                .saturating_sub(self.in_flight(leg));
        }
    }
}

/// The least common multiple of positive decimals.
fn decimal_lcm(values: &[Decimal]) -> Option<Decimal> {
    let scale = values.iter().map(Decimal::scale).max()?;
    let pow = 10_u128.checked_pow(scale)?;
    let mut acc: u128 = 1;
    for v in values {
        let mut n = *v;
        n.rescale(scale);
        let n = u128::try_from(n.mantissa()).ok().filter(|n| *n > 0)?;
        let (mut a, mut b) = (acc, n);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        acc = acc.checked_div(a)?.checked_mul(n)?;
    }
    Decimal::from(acc).checked_div(Decimal::from(pow))
}

/// The relation arbitrageur.
#[derive(Debug, Clone)]
pub struct RelationArbitrageur {
    params: RelArbParams,
    listings: BTreeMap<InstrumentId, Listing>,
    funding: Option<(Decimal, Decimal)>,
    /// Oldest first; at most one with a plan, the last.
    packages: Vec<Package>,
    records: Vec<PackageRecord>,
    executed: BTreeMap<Relation, u64>,
    adl_gaps: Vec<AdlGap>,
    /// The last evaluation of the candidates.
    last_scan: Option<SimTime>,
    /// The most packages it starts; `None` has no bound.
    max_packages: Option<usize>,
    /// One contract a lot ([`RelationArbitrageur::with_lot_contracts`]).
    lot_contracts: bool,
    /// Whether the next evaluation of the candidates fills `seen`.
    look: bool,
    /// What the best candidate left at the last look.
    seen: Option<Decimal>,
}

struct Candidate {
    relation: Relation,
    legs: Vec<LegTerms>,
    edge_legs: Vec<Leg>,
    net: Decimal,
    plan: PackagePlan,
}

fn ms(t: SimTime) -> Timestamp {
    Timestamp::from_millis(i64::try_from(t.0 / 1_000_000).unwrap_or(i64::MAX))
}

fn arb_id(id: InstrumentId) -> Option<ArbId> {
    ArbId::new(&id.get().to_string()).ok()
}

/// The top as the agent may trade it: the bid `k` ticks lower and the ask
/// `k` ticks higher, the worst prices its IOC accepts. A bid at or below
/// `k` ticks is dropped.
fn top(book: &BookTop, terms: &LegTerms, k: u32) -> TopOfBook {
    let level = |price: u128, size: xynthex_types::Lots| -> Option<Level> {
        Some(Level {
            price: Price::new(Decimal::from(price).checked_mul(terms.tick)?).ok()?,
            size: Quantity::new(Decimal::from(size.0).checked_mul(terms.lot)?).ok()?,
        })
    };
    let k = u128::from(k);
    TopOfBook {
        bid: book
            .bid
            .and_then(|(p, q)| level(p.0.checked_sub(k).filter(|p| *p > 0)?, q)),
        ask: book.ask.and_then(|(p, q)| level(p.0.checked_add(k)?, q)),
    }
}

/// `ceil(span / interval)` funding intervals, at least one.
fn intervals(from: SimTime, to: SimTime, interval: SimDuration) -> Option<u32> {
    let span = to.0.checked_sub(from.0)?;
    let n = span.checked_add(interval.0.checked_sub(1)?)? / interval.0.max(1);
    u32::try_from(n.max(1)).ok()
}

struct Ctx<'a> {
    at: Timestamp,
    now: SimTime,
    tops: &'a BTreeMap<InstrumentId, BookTop>,
    discounts: &'a BTreeMap<SimTime, Decimal>,
    index: Decimal,
    usdc: Currency,
    package: Quantity,
    slippage: Slippage,
}

impl RelationArbitrageur {
    /// A relation arbitrageur with `params` and nothing listed yet.
    #[must_use]
    pub fn new(params: RelArbParams) -> Self {
        Self {
            params,
            listings: BTreeMap::new(),
            funding: None,
            packages: Vec::new(),
            records: Vec::new(),
            executed: BTreeMap::new(),
            adl_gaps: Vec::new(),
            last_scan: None,
            max_packages: None,
            lot_contracts: false,
            look: false,
            seen: None,
        }
    }

    /// The same arbitrageur counting one contract a lot on every leg
    /// (feat/arb-packages): arbitrage-rs counts a package in whole
    /// contracts, and spot's contract (1 XYZ) trades in lots of 0.001 XYZ,
    /// so without it a package that is not a whole XYZ is refused on its
    /// spot leg, and every cash and carry and perpetual basis of such a
    /// package with it. A lot of `lot` contracts of `M` is one contract of
    /// `lot * M`, the same size, price and fee. Off by default (R-M3 and
    /// the runs before it).
    #[must_use]
    pub const fn with_lot_contracts(mut self) -> Self {
        self.lot_contracts = true;
        self
    }

    /// The same arbitrageur starting at most `max` packages (feat/takers):
    /// once it has started `max`, it holds, unwinds and retries what it has
    /// but starts nothing new, so its positions stay within `max`
    /// packages. Without it there is no bound (R-M3).
    #[must_use]
    pub const fn with_max_packages(mut self, max: usize) -> Self {
        self.max_packages = Some(max);
        self
    }

    /// What its best package left after fees when it last looked, if its books
    /// priced one, and what a package has to leave more than. It looks again
    /// at its next evaluation of the candidates. An operator reads it;
    /// nothing it decides does (ADR 0033).
    pub const fn look(&mut self) -> (Option<Decimal>, Decimal) {
        self.look = true;
        (self.seen, self.params.tau)
    }

    /// Starts no more packages: it only works those it has (ADR 0033, an
    /// actor about to be changed or removed).
    pub fn wind_down(&mut self) {
        self.max_packages = Some(self.records.len());
    }

    /// Every package started, in order.
    #[must_use]
    pub fn records(&self) -> &[PackageRecord] {
        &self.records
    }

    /// Packages with an entry fill on every leg, per relation.
    #[must_use]
    pub const fn executed_by_relation(&self) -> &BTreeMap<Relation, u64> {
        &self.executed
    }

    /// True while a package's plan works.
    #[must_use]
    pub fn is_working(&self) -> bool {
        self.packages.iter().any(|p| p.plan.is_some())
    }

    /// True if an unwind is owed with no retry left.
    #[must_use]
    pub fn is_stuck(&self) -> bool {
        self.packages.iter().any(|p| p.stuck) || !self.adl_gaps.is_empty()
    }

    /// The `AdlClose` reports it could not reconcile with its packages.
    #[must_use]
    pub fn adl_gaps(&self) -> &[AdlGap] {
        &self.adl_gaps
    }

    /// The packages it holds, oldest first: each one's record index and
    /// signed position per leg in lots, in plan order.
    #[must_use]
    pub fn positions(&self) -> Vec<(usize, Vec<(InstrumentId, i64)>)> {
        self.packages
            .iter()
            .map(|p| {
                (
                    p.record,
                    p.legs
                        .iter()
                        .zip(&p.position)
                        .map(|(l, n)| (l.instrument, *n))
                        .collect(),
                )
            })
            .collect()
    }

    /// The instruments it may trade now: listed and not expired.
    #[must_use]
    pub fn universe(&self) -> Vec<InstrumentId> {
        self.listings.keys().copied().collect()
    }

    /// The lots of `instrument` one package trades, rounded up; `None` for
    /// an instrument it does not list.
    #[must_use]
    pub fn package_lots(&self, instrument: InstrumentId) -> Option<u64> {
        let l = self.listings.get(&instrument)?;
        let unit = l.terms.contract_size.checked_mul(l.terms.lot)?;
        u64::try_from(self.params.package.checked_div(unit)?.ceil()).ok()
    }

    fn on_listed(&mut self, spec: &ValidatedSpec, taker_bps: Decimal) {
        let s = spec.spec();
        self.listings.insert(
            s.id,
            Listing {
                terms: if self.lot_contracts {
                    LegTerms {
                        instrument: s.id,
                        tick: s.tick,
                        contract_size: s.contract_size * s.lot,
                        lot: Decimal::ONE,
                        taker_bps,
                    }
                } else {
                    LegTerms {
                        instrument: s.id,
                        tick: s.tick,
                        contract_size: s.contract_size,
                        lot: s.lot,
                        taker_bps,
                    }
                },
                kind: s.kind,
                expiry: s.dated.map(|d| d.expiry),
            },
        );
    }

    /// A settled instrument leaves the universe; in every package that
    /// holds it, its position is gone and the other legs are brought back
    /// to the matched package (all of them, since the settled leg holds
    /// nothing).
    fn on_expired<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        id: InstrumentId,
    ) {
        self.listings.remove(&id);
        for i in 0..self.packages.len() {
            let Some(leg) = self.packages[i]
                .legs
                .iter()
                .position(|l| l.instrument == id)
            else {
                continue;
            };
            let p = &mut self.packages[i];
            p.position[leg] = 0;
            self.leg_removed(api, i, LegRemoval::Expiry(id));
        }
        self.cleanup();
    }

    /// An `AdlClose` on the agent's account closed `lots` of `instrument`
    /// toward flat. The lots are taken from the packages holding that
    /// instrument, oldest first, never past a leg's flat; each package hit
    /// is brought back to its matched package.
    fn on_adl<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        instrument: InstrumentId,
        lots: u64,
        position: i64,
    ) {
        // The side the lots were closed from: the account's position before
        // the close. After it, `position` keeps that sign unless the close
        // took it flat; then the agent's own net position on the
        // instrument, before booking, gives it.
        let side = match position.signum() {
            0 => self.net(instrument).signum(),
            s => s,
        };
        let mut left = lots;
        for i in 0..self.packages.len() {
            if left == 0 || side == 0 {
                break;
            }
            let p = &mut self.packages[i];
            let Some(leg) = p.legs.iter().position(|l| l.instrument == instrument) else {
                continue;
            };
            let pos = p.position[leg];
            // Only packages holding that side: a package of the other sign
            // on the same instrument did not lose these lots.
            if pos.signum() != side {
                continue;
            }
            let closed = left.min(pos.unsigned_abs());
            if closed == 0 {
                continue;
            }
            let c = i64::try_from(closed).unwrap_or(i64::MAX);
            p.position[leg] = if pos > 0 { pos - c } else { pos + c };
            left -= closed;
            self.leg_removed(
                api,
                i,
                LegRemoval::Adl {
                    instrument,
                    lots: closed,
                },
            );
        }
        // Reconcile with the venue: lots the packages did not hold, or a
        // net position that differs from the one the venue reports, are a
        // gap the agent cannot attribute. It is recorded and stops new
        // packages, so the gate run sees it.
        //
        // This relies on the report router delivering each account's reports
        // in venue order (per-account FIFO), so every fill booked before the
        // close has reached the agent before its `AdlClose`. Reports
        // reordered across the close would raise a spurious gap.
        let net = self.net(instrument);
        if left > 0 || net != position {
            self.adl_gaps.push(AdlGap {
                instrument,
                lots,
                unmatched: left,
                reported: position,
                held: net,
            });
        }
        self.cleanup();
    }

    /// The agent's net position on `instrument` over its packages, in lots.
    fn net(&self, instrument: InstrumentId) -> i64 {
        self.packages
            .iter()
            .flat_map(|p| p.legs.iter().zip(&p.position))
            .filter(|(l, _)| l.instrument == instrument)
            .map(|(_, n)| *n)
            .fold(0_i64, i64::saturating_add)
    }

    /// A leg of package `i` lost position it did not trade: a working plan
    /// is dropped and its live entry orders cancelled (it can no longer
    /// complete as priced), the record keeps the first cause, and the
    /// excess over the matched package is unwound at market.
    fn leg_removed<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        i: usize,
        why: LegRemoval,
    ) {
        let p = &mut self.packages[i];
        if p.plan.take().is_some() {
            for order in p.orders.keys() {
                let _ = api.submit(AgentCommand::Cancel { order: *order });
            }
        }
        if let Some(r) = self.records.get_mut(p.record) {
            r.removal.get_or_insert(why);
        }
        p.rebalance();
        Self::send_owed(api, p);
    }

    /// Drops the packages that are flat with nothing out.
    fn cleanup(&mut self) {
        self.packages.retain(|p| {
            p.plan.is_some() || p.stuck || !(p.idle() && p.position.iter().all(|n| *n == 0))
        });
    }
    fn input_terms(&self, ctx: &Ctx<'_>) -> LinearTerms {
        LinearTerms {
            as_of: ctx.at,
            quote_currency: ctx.usdc,
            package: ctx.package,
            fee_dp: 6,
            fee_rounding: Rounding::TowardZero,
            edge_dp: 6,
            edge_rounding: Rounding::HalfEven,
        }
    }

    fn instrument(l: &Listing) -> Option<Instrument> {
        let id = arb_id(l.terms.instrument)?;
        Some(match l.expiry {
            Some(e) => Instrument::dated(id, ms(e)),
            None => Instrument::undated(id),
        })
    }

    fn linear_leg(l: &Listing, ctx: &Ctx<'_>) -> Option<LinearLeg> {
        Some(LinearLeg {
            instrument: Self::instrument(l)?,
            book: top(
                &ctx.tops
                    .get(&l.terms.instrument)
                    .copied()
                    .unwrap_or_default(),
                &l.terms,
                ctx.slippage.of(l.kind),
            ),
            contract_size: Quantity::new(l.terms.contract_size).ok()?,
            lot: Quantity::new(l.terms.lot).ok()?,
            fee: FeeRate::from_bps(l.terms.taker_bps).ok()?,
        })
    }

    fn option_leg(&self, l: &Listing, ctx: &Ctx<'_>) -> Option<ParityOption> {
        Some(ParityOption {
            instrument: Self::instrument(l)?,
            book: top(
                &ctx.tops
                    .get(&l.terms.instrument)
                    .copied()
                    .unwrap_or_default(),
                &l.terms,
                ctx.slippage.of(l.kind),
            ),
            contract_size: Quantity::new(l.terms.contract_size).ok()?,
            lot: Quantity::new(l.terms.lot).ok()?,
            fee: OptionFee::UnderlyingCapped {
                rate: FeeRate::from_bps(l.terms.taker_bps).ok()?,
                cap: self.params.option_cap,
            },
        })
    }

    fn perp_funding(&self, to: SimTime, ctx: &Ctx<'_>) -> Option<PerpFunding> {
        let (rate, mark) = self.funding?;
        Some(PerpFunding {
            rate,
            mark: Price::new(mark).ok()?,
            intervals: intervals(ctx.now, to, self.params.funding_interval)?,
        })
    }

    /// A dated leg may join a package that can work until `now + deadline`.
    fn usable(&self, l: &Listing, ctx: &Ctx<'_>) -> bool {
        match l.expiry {
            Some(e) => ctx
                .now
                .checked_add(self.params.deadline)
                .is_ok_and(|until| e > until),
            None => true,
        }
    }

    fn by_kind(&self, ctx: &Ctx<'_>) -> Kinds {
        let mut k = Kinds::default();
        for l in self.listings.values().filter(|l| self.usable(l, ctx)) {
            match l.kind {
                InstrumentKind::Spot => k.spot = k.spot.or(Some(*l)),
                InstrumentKind::Perpetual => k.perp = k.perp.or(Some(*l)),
                InstrumentKind::Future => k.futures.push(*l),
                InstrumentKind::Option { strike, right } => {
                    if let Some(e) = l.expiry {
                        let slot = k.options.entry((e, strike)).or_default();
                        match right {
                            OptionRight::Call => slot.0 = Some(*l),
                            OptionRight::Put => slot.1 = Some(*l),
                        }
                    }
                }
            }
        }
        // Nearest expiry first, then id.
        k.futures.sort_by_key(|l| (l.expiry, l.terms.instrument));
        k
    }

    fn linear_candidate(
        &self,
        relation: Relation,
        legs: [&Listing; 2],
        evaluation: Option<LinearEvaluation>,
        ctx: &Ctx<'_>,
        deadline: Option<Timestamp>,
    ) -> Option<Candidate> {
        let edge = evaluation?.executable()?.clone();
        let venue = VenueId::new("xynthex").ok()?;
        let spec = |leg: &Leg, l: &Listing| -> Option<PackageLegSpec> {
            Some(PackageLegSpec {
                spec: LegSpec {
                    leg: leg.clone(),
                    deadline,
                    venue: venue.clone(),
                },
                contract_size: Quantity::new(l.terms.contract_size).ok()?,
                lot: Quantity::new(l.terms.lot).ok()?,
            })
        };
        let plan = PackagePlan::new(
            vec![
                spec(&edge.legs.near, legs[0])?,
                spec(&edge.legs.far, legs[1])?,
            ],
            ctx.package,
            FailurePolicy::Unwind,
            ctx.usdc,
            edge.as_of,
        )
        .ok()?;
        Some(Candidate {
            relation,
            legs: vec![legs[0].terms, legs[1].terms],
            edge_legs: vec![edge.legs.near, edge.legs.far],
            net: edge.expected_net.amount(),
            plan,
        })
    }

    /// Every candidate, in the fixed order: relation, then instruments.
    #[allow(clippy::too_many_lines)]
    fn candidates(&self, ctx: &Ctx<'_>) -> Vec<Candidate> {
        let mut out = Vec::new();
        let k = self.by_kind(ctx);
        let deadline = ctx.now.checked_add(self.params.deadline).ok().map(ms);
        let terms = self.input_terms(ctx);
        let on = |r| self.params.relations.contains(&r);
        let discount = |l: &Listing| l.expiry.and_then(|e| ctx.discounts.get(&e).copied());
        let one = Decimal::ONE;

        if on(Relation::CashAndCarry)
            && let Some(spot) = &k.spot
        {
            for fut in &k.futures {
                let Some(d) = discount(fut).filter(|d| !d.is_zero()) else {
                    continue;
                };
                let eval = (|| {
                    evaluate_cash_and_carry(&CashAndCarryInput {
                        terms,
                        spot: Self::linear_leg(spot, ctx)?,
                        future: Self::linear_leg(fut, ctx)?,
                        carry_rate: one.checked_div(d)?.checked_sub(one)?,
                        time_to_expiry: one,
                    })
                    .ok()
                })();
                out.extend(self.linear_candidate(
                    Relation::CashAndCarry,
                    [spot, fut],
                    eval,
                    ctx,
                    deadline,
                ));
            }
        }
        if on(Relation::PerpBasis)
            && let (Some(spot), Some(perp), Some((rate, mark))) = (&k.spot, &k.perp, self.funding)
        {
            let eval = (|| {
                evaluate_perp_basis(&PerpBasisInput {
                    terms,
                    spot: Self::linear_leg(spot, ctx)?,
                    perp: Self::linear_leg(perp, ctx)?,
                    funding: PerpFunding {
                        rate,
                        mark: Price::new(mark).ok()?,
                        intervals: self.params.basis_intervals,
                    },
                })
                .ok()
            })();
            out.extend(self.linear_candidate(
                Relation::PerpBasis,
                [spot, perp],
                eval,
                ctx,
                deadline,
            ));
        }
        if on(Relation::Calendar) {
            for (i, near) in k.futures.iter().enumerate() {
                for far in k.futures.iter().skip(i + 1) {
                    if near.expiry >= far.expiry {
                        continue;
                    }
                    let (Some(dn), Some(df)) = (discount(near), discount(far)) else {
                        continue;
                    };
                    let eval = (|| {
                        evaluate_calendar(&CalendarInput {
                            terms,
                            near: Self::linear_leg(near, ctx)?,
                            far: Self::linear_leg(far, ctx)?,
                            carry_rate: dn.checked_div(df)?.checked_sub(one)?,
                            time_between: one,
                            funding: None,
                        })
                        .ok()
                    })();
                    out.extend(self.linear_candidate(
                        Relation::Calendar,
                        [near, far],
                        eval,
                        ctx,
                        deadline,
                    ));
                }
            }
            if let Some(perp) = &k.perp {
                for far in &k.futures {
                    let eval = (|| {
                        evaluate_calendar(&CalendarInput {
                            terms,
                            near: Self::linear_leg(perp, ctx)?,
                            far: Self::linear_leg(far, ctx)?,
                            carry_rate: Decimal::ZERO,
                            time_between: one,
                            funding: Some(self.perp_funding(far.expiry?, ctx)?),
                        })
                        .ok()
                    })();
                    out.extend(self.linear_candidate(
                        Relation::Calendar,
                        [perp, far],
                        eval,
                        ctx,
                        deadline,
                    ));
                }
            }
        }
        let usdc = ctx.usdc;
        let parity = |strike: u64,
                      d: Decimal,
                      call: ParityOption,
                      put: ParityOption,
                      future: ParityFuture|
         -> Option<ParityInput> {
            Some(ParityInput {
                as_of: ctx.at,
                quote_currency: usdc,
                strike: Price::new(Decimal::from(strike)).ok()?,
                discount: d,
                index: Price::new(ctx.index).ok()?,
                call,
                put,
                future,
                package: ctx.package,
                fee_dp: 6,
                fee_rounding: Rounding::TowardZero,
                edge_dp: 6,
                edge_rounding: Rounding::HalfEven,
            })
        };
        if on(Relation::Synthetic)
            && let Some(perp) = &k.perp
        {
            for (&(expiry, strike), pair) in &k.options {
                let (Some(call), Some(put)) = pair else {
                    continue;
                };
                let Some(d) = ctx.discounts.get(&expiry).copied() else {
                    continue;
                };
                let found = (|| {
                    let input = SyntheticInput {
                        parity: parity(
                            strike,
                            d,
                            self.option_leg(call, ctx)?,
                            self.option_leg(put, ctx)?,
                            ParityFuture {
                                instrument: Self::instrument(perp)?,
                                book: top(
                                    &ctx.tops
                                        .get(&perp.terms.instrument)
                                        .copied()
                                        .unwrap_or_default(),
                                    &perp.terms,
                                    ctx.slippage.of(perp.kind),
                                ),
                                contract_size: Quantity::new(perp.terms.contract_size).ok()?,
                                lot: Quantity::new(perp.terms.lot).ok()?,
                                fee: FeeRate::from_bps(perp.terms.taker_bps).ok()?,
                            },
                        )?,
                        funding: Some(self.perp_funding(expiry, ctx)?),
                    };
                    let ev = evaluate_synthetic(&input).ok()?;
                    let edge = ev.executable()?.clone();
                    let plan = PackagePlan::from_synthetic(
                        &input,
                        &edge,
                        &VenueId::new("xynthex").ok()?,
                        deadline,
                        FailurePolicy::Unwind,
                    )
                    .ok()?;
                    Some(Candidate {
                        relation: Relation::Synthetic,
                        legs: vec![call.terms, put.terms, perp.terms],
                        edge_legs: vec![edge.legs.call, edge.legs.put, edge.legs.future],
                        net: edge.expected_net.amount(),
                        plan,
                    })
                })();
                out.extend(found);
            }
        }
        if on(Relation::Box) {
            let complete: Vec<(SimTime, u64, Listing, Listing)> = k
                .options
                .iter()
                .filter_map(|(&(e, s), (c, p))| Some((e, s, (*c)?, (*p)?)))
                .collect();
            for pair in complete.windows(2) {
                let [(e1, k1, c1, p1), (e2, k2, c2, p2)] = pair else {
                    continue;
                };
                if e1 != e2 {
                    continue;
                }
                let Some(d) = ctx.discounts.get(e1).copied() else {
                    continue;
                };
                let found = (|| {
                    let input = BoxInput {
                        as_of: ctx.at,
                        quote_currency: usdc,
                        low_strike: Price::new(Decimal::from(*k1)).ok()?,
                        high_strike: Price::new(Decimal::from(*k2)).ok()?,
                        discount: d,
                        index: Price::new(ctx.index).ok()?,
                        low_call: self.option_leg(c1, ctx)?,
                        low_put: self.option_leg(p1, ctx)?,
                        high_call: self.option_leg(c2, ctx)?,
                        high_put: self.option_leg(p2, ctx)?,
                        package: ctx.package,
                        fee_dp: 6,
                        fee_rounding: Rounding::TowardZero,
                        edge_dp: 6,
                        edge_rounding: Rounding::HalfEven,
                    };
                    let ev = evaluate_box(&input).ok()?;
                    let edge = ev.executable()?.clone();
                    let plan = PackagePlan::from_box(
                        &input,
                        &edge,
                        &VenueId::new("xynthex").ok()?,
                        deadline,
                        FailurePolicy::Unwind,
                    )
                    .ok()?;
                    let l = edge.legs;
                    Some(Candidate {
                        relation: Relation::Box,
                        legs: vec![c1.terms, p1.terms, c2.terms, p2.terms],
                        edge_legs: vec![l.low_call, l.low_put, l.high_call, l.high_put],
                        net: edge.expected_net.amount(),
                        plan,
                    })
                })();
                out.extend(found);
            }
        }
        out
    }

    fn on_market<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        t: SimTime,
        tops: &BTreeMap<InstrumentId, BookTop>,
        discounts: &BTreeMap<SimTime, Decimal>,
        index: Decimal,
    ) {
        if let Some(i) = self.active() {
            self.feed(api, i, &PackageEvent::Tick { at: ms(t) });
        }
        self.retry_owed(api);
        self.cleanup();
        if self.is_working()
            || self.is_stuck()
            || self.max_packages.is_some_and(|m| self.records.len() >= m)
        {
            return;
        }
        if self.params.scan_interval.0 > 0
            && let Some(last) = self.last_scan
            && last
                .checked_add(self.params.scan_interval)
                .is_ok_and(|next| t < next)
        {
            return;
        }
        self.last_scan = Some(t);
        let (Ok(usdc), Ok(package)) = (Currency::new("USDC"), Quantity::new(self.params.package))
        else {
            return;
        };
        let ctx = Ctx {
            at: ms(t),
            now: t,
            tops,
            discounts,
            index,
            usdc,
            package,
            slippage: self.params.slippage,
        };
        let mut best: Option<Candidate> = None;
        let candidates = self.candidates(&ctx);
        if std::mem::take(&mut self.look) {
            self.seen = candidates.iter().map(|c| c.net).max();
        }
        for c in candidates {
            if c.net <= self.params.tau {
                continue;
            }
            // Strictly larger: on a tie the earlier candidate stays.
            if best.as_ref().is_none_or(|b| c.net > b.net) {
                best = Some(c);
            }
        }
        let Some(c) = best else {
            return;
        };
        let n = c.legs.len();
        self.records.push(PackageRecord {
            relation: c.relation,
            instruments: c.legs.iter().map(|l| l.instrument).collect(),
            started: t,
            expected_net: c.net,
            executed: false,
            removal: None,
            unwound: false,
        });
        let mut p = Package {
            plan: Some(c.plan),
            legs: c.legs,
            orders: BTreeMap::new(),
            pending: BTreeMap::new(),
            attempts: vec![0; n],
            position: vec![0; n],
            owed: vec![0; n],
            unwind_pending: BTreeMap::new(),
            unwinds: BTreeMap::new(),
            retries: self.params.unwind_retries,
            stuck: false,
            filled: vec![false; n],
            record: self.records.len() - 1,
        };
        for (leg, l) in c.edge_legs.iter().enumerate() {
            Self::send(
                api,
                &mut p,
                leg,
                l.side,
                l.quantity.value(),
                Some(l.price.value()),
            );
        }
        self.packages.push(p);
    }

    /// The package whose plan works.
    fn active(&self) -> Option<usize> {
        self.packages.iter().position(|p| p.plan.is_some())
    }

    fn send<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        p: &mut Package,
        leg: usize,
        side: Action,
        contracts: Decimal,
        price: Option<Decimal>,
    ) {
        let attempt = p.attempts[leg];
        if let Some((id, _)) = Self::order(api, &p.legs[leg], side, contracts, price) {
            p.pending.insert(id, (leg, attempt));
            p.attempts[leg] = attempt.saturating_add(1);
        }
    }

    fn order<S: ArrivalSink<AgentArrival>>(
        api: &mut AgentApi<'_, S>,
        terms: &LegTerms,
        side: Action,
        contracts: Decimal,
        price: Option<Decimal>,
    ) -> Option<(ClOrdId, u64)> {
        let lots = u64::try_from(contracts.checked_div(terms.lot)?.trunc()).ok()?;
        if lots == 0 {
            return None;
        }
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
            qty: xynthex_types::Lots(lots),
            kind,
            cl_ord_id: None,
        };
        api.submit(command).ok().flatten().map(|id| (id, lots))
    }

    /// Sends a market unwind of every owed leg toward flat.
    fn send_owed<S: ArrivalSink<AgentArrival>>(api: &mut AgentApi<'_, S>, p: &mut Package) {
        for leg in 0..p.legs.len() {
            let lots = std::mem::take(&mut p.owed[leg]);
            if lots == 0 {
                continue;
            }
            // Toward flat: sell a long, buy a short.
            let side = if p.position[leg] > 0 {
                Action::Sell
            } else {
                Action::Buy
            };
            let contracts = Decimal::from(lots) * p.legs[leg].lot;
            match Self::order(api, &p.legs[leg], side, contracts, None) {
                Some((id, sent)) => {
                    p.unwind_pending.insert(id, (leg, sent));
                }
                None => {
                    p.owed[leg] = lots;
                    p.stuck = true;
                }
            }
        }
    }

    /// At a market update: owed unwinds go out again while retries last;
    /// after that the package is stuck.
    fn retry_owed<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        for p in &mut self.packages {
            if p.owed.iter().all(|n| *n == 0) {
                continue;
            }
            if p.retries == 0 {
                p.stuck = true;
                continue;
            }
            p.retries -= 1;
            Self::send_owed(api, p);
        }
    }

    /// Applies a plan event to package `i` and carries out its actions.
    /// Once the plan completes or ends, the package is held: an unwind the
    /// plan asked for is the excess over the matched package, unwound at
    /// market.
    fn feed<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        i: usize,
        event: &PackageEvent,
    ) {
        let p = &mut self.packages[i];
        let Some(plan) = &mut p.plan else {
            return;
        };
        let Ok(report) = plan.apply(event) else {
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
                    let side = p
                        .plan
                        .as_ref()
                        .and_then(|pl| pl.legs().get(leg).map(|l| l.spec.spec.leg.side));
                    if let Some(side) = side {
                        Self::send(api, p, leg, side, quantity.value(), Some(price.value()));
                    }
                }
                // The excess is recomputed from the positions below.
                PackageAction::Unwind { .. } => {}
                PackageAction::Cancel { leg, attempt } => {
                    let order = p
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
        if matches!(
            report.state,
            PlanState::Completed | PlanState::Aborted | PlanState::UnwindRequested
        ) {
            p.plan = None;
            p.rebalance();
            Self::send_owed(api, p);
        }
        self.cleanup();
    }

    /// The package holding the entry or unwind order `order`, or the one
    /// that sent `cl`.
    fn find(&self, order: Option<OrderId>, cl: Option<ClOrdId>) -> Option<usize> {
        self.packages.iter().position(|p| {
            order.is_some_and(|o| p.orders.contains_key(&o) || p.unwinds.contains_key(&o))
                || cl.is_some_and(|c| {
                    p.pending.contains_key(&c) || p.unwind_pending.contains_key(&c)
                })
        })
    }

    #[allow(clippy::too_many_lines)]
    fn on_report<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        report: &CoreOutput,
    ) {
        let at = ms(api.now());
        let event = match report {
            CoreOutput::AdlClose(a) => {
                self.on_adl(api, a.instrument, a.lots.0, a.position);
                return;
            }
            CoreOutput::Accepted {
                order, cl_ord_id, ..
            } => {
                let Some(i) = self.find(None, Some(*cl_ord_id)) else {
                    return;
                };
                let p = &mut self.packages[i];
                if let Some((leg, attempt)) = p.pending.remove(cl_ord_id) {
                    p.orders.insert(*order, (leg, attempt, Decimal::ZERO));
                    // Accepted after its plan was dropped: cancel it.
                    if p.plan.is_none() {
                        let _ = api.submit(AgentCommand::Cancel { order: *order });
                    }
                } else if let Some(u) = p.unwind_pending.remove(cl_ord_id) {
                    p.unwinds.insert(*order, u);
                }
                return;
            }
            CoreOutput::Rejected { cl_ord_id, .. } => {
                let Some(i) = self.find(None, Some(*cl_ord_id)) else {
                    return;
                };
                let p = &mut self.packages[i];
                if let Some((leg, attempt)) = p.pending.remove(cl_ord_id) {
                    (i, PackageEvent::Rejected { leg, attempt, at })
                } else {
                    // An unwind refused: owed again, retried at the next
                    // market update.
                    p.unwind_pending.remove(cl_ord_id);
                    p.rebalance();
                    self.cleanup();
                    return;
                }
            }
            CoreOutput::Fill(fill) => {
                let Some(i) = self.find(Some(fill.order), None) else {
                    return;
                };
                let p = &mut self.packages[i];
                let n = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                if let Some(entry) = p.unwinds.get_mut(&fill.order) {
                    entry.1 = entry.1.saturating_sub(fill.qty.0);
                    let leg = entry.0;
                    let pos = p.position[leg];
                    p.position[leg] = if pos > 0 {
                        pos - n.min(pos)
                    } else {
                        pos + n.min(-pos)
                    };
                    let record = p.record;
                    if fill.qty.0 > 0
                        && let Some(r) = self.records.get_mut(record)
                    {
                        r.unwound = true;
                    }
                    return;
                }
                let Some(entry) = p.orders.get_mut(&fill.order) else {
                    return;
                };
                let leg = entry.0;
                p.position[leg] = if fill.side == Side::Buy {
                    p.position[leg].saturating_add(n)
                } else {
                    p.position[leg].saturating_sub(n)
                };
                let terms = p.legs[leg];
                let contracts = Decimal::from(fill.qty.0) * terms.lot;
                entry.2 += contracts;
                let (attempt, cum) = (entry.1, entry.2);
                if fill.qty.0 > 0 && !p.filled[leg] {
                    p.filled[leg] = true;
                    if p.filled.iter().all(|f| *f)
                        && let Some(r) = self.records.get_mut(p.record)
                    {
                        r.executed = true;
                        let c = self.executed.entry(r.relation).or_insert(0);
                        *c = c.saturating_add(1);
                    }
                }
                if p.plan.is_none() {
                    // A late entry fill of a held package is excess.
                    p.rebalance();
                    Self::send_owed(api, p);
                    return;
                }
                let price = Decimal::from(fill.price.0) * terms.tick;
                let (Ok(quantity), Ok(cum), Ok(price), Ok(usdc)) = (
                    Quantity::new(contracts),
                    Quantity::new(cum),
                    Price::new(price),
                    Currency::new("USDC"),
                ) else {
                    return;
                };
                (
                    i,
                    PackageEvent::Fill {
                        leg,
                        attempt,
                        exec_id: ArbExecId(format!("{}-{}", fill.exec.seq.0, fill.exec.index)),
                        quantity,
                        cum_qty: cum,
                        price,
                        fee: Cost::new(Money::new(Decimal::ZERO, usdc)),
                        at,
                    },
                )
            }
            CoreOutput::Done { order, terminal } => {
                let Some(i) = self.find(Some(*order), None) else {
                    return;
                };
                let p = &mut self.packages[i];
                if p.unwinds.remove(order).is_some() {
                    // What it left is owed again, retried at the next
                    // market update.
                    p.rebalance();
                    self.cleanup();
                    return;
                }
                let ended = p.orders.remove(order);
                if p.plan.is_none() {
                    self.cleanup();
                    return;
                }
                let Some((leg, attempt, cum)) = ended else {
                    return;
                };
                if !matches!(terminal, Terminal::Cancelled(_)) {
                    return;
                }
                (
                    i,
                    PackageEvent::CancelAck {
                        leg,
                        attempt,
                        cum_qty: cum,
                        at,
                    },
                )
            }
            _ => return,
        };
        let (i, event) = event;
        self.feed(api, i, &event);
    }
}

#[derive(Default)]
struct Kinds {
    spot: Option<Listing>,
    perp: Option<Listing>,
    futures: Vec<Listing>,
    /// `(call, put)` by `(expiry, strike)`.
    options: BTreeMap<(SimTime, u64), (Option<Listing>, Option<Listing>)>,
}

impl Agent<RelEvent> for RelationArbitrageur {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "relation_arbitrageur".to_owned(),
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
        event: &RelEvent,
    ) {
        match event {
            RelEvent::Listed { spec, taker_bps } => self.on_listed(spec, *taker_bps),
            RelEvent::Expired(id) => self.on_expired(api, *id),
            RelEvent::Funding { rate, mark } => self.funding = Some((*rate, *mark)),
            RelEvent::Market {
                t,
                tops,
                discounts,
                index,
            } => self.on_market(api, *t, tops, discounts, *index),
            RelEvent::Report(report) => self.on_report(api, report),
        }
    }
}
