//! The live market's taker population (feat/takers): a heterogeneous
//! set of noise traders, momentum and mean reverting takers, limit order
//! takers, parity arbitrageurs on several chains and relation
//! arbitrageurs, each with its own parameters, in place of B4's 50
//! identical noise traders and one parity arbitrageur.
//!
//! [`TakerProfile`] is set by the `serve` presets `seconds` and `short`
//! ([`TakerProfile::live`], [`crate::rfull::RFullConfig::with_takers`]); every
//! other preset and scenario has none, so B4, R-M3, the library, the
//! continuous preset and their goldens are unchanged. A run with a profile
//! records it in its manifest (fundamental block version
//! [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_POPULATION`],
//! [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`] with its
//! market activity, [`crate::activity`], or
//! [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`] with the
//! arbitrage desks' terms too), so a replay rebuilds the same population.
//!
//! ## Latencies of the arbitrageurs
//!
//! Each arbitrageur of a profile has its own three latencies, all distinct
//! across the population, from about 100 us to about 500 ms, so the fast
//! ones take most opportunities and the slow ones the leftovers:
//!
//! - **market data**: its own feed of the books it trades (every delta, a
//!   [`LatencyModel`] on the feed's own `LAT_MD` stream, keyed by its agent
//!   id), in place of feed 0 that the parity arbitrageur of B4 reads;
//! - **orders**: the inbound latency of its slot, in place of the run's
//!   1 ms;
//! - **reports**: its report latency (a [`LatencyModel`] on its report
//!   stream), in place of the run's 1 ms.
//!
//! The noise, signal and limit takers keep the run's latencies (orders and
//! reports 1 ms; the limit takers read the tops of feed 0, 2 ms).
//!
//! ## Arbitrage desks
//!
//! Without the desks' terms ([`TakerProfile::arbitrage`] `None`, every
//! run recorded before feat/arb-packages) the arbitrageurs never started
//! a package in a live run: a cash and carry or perpetual basis of a
//! package that is not a whole XYZ was refused on its spot leg, the best
//! levels held fewer lots than a package, the perpetual waited for a
//! funding record that one run in 24 sees, and the edges left, a few
//! basis points, were below two taker fees of 5 bp. With the terms
//! ([`ArbitrageSpec`], 1 bp in [`TakerProfile::live`]):
//!
//! - each parity and relation arbitrageur's account is on the desks' taker
//!   tier (`Ledger::set_taker_tier`, set by the R-FULL venue), and each
//!   evaluates its legs at that rate;
//! - each relation arbitrageur counts one contract a lot
//!   ([`RelationArbitrageur::with_lot_contracts`]) and reads, for each
//!   book, the levels its package sweeps (the worst of their prices, the
//!   sum of their lots) rather than the best level;
//! - until the first funding record, the relation arbitrageurs read the
//!   venue's rate of a zero premium (the interest rate's share).
//!
//! Each keeps its threshold, size, deadline, slippage, latencies, scan
//! interval and number of packages a run. In 20 minute runs the first
//! relation desk (calendars and the perpetual basis, the lowest threshold
//! and the fastest) starts 15 to 20 packages from about the fifth to the
//! twelfth minute; the others wait for a larger dislocation.
//!
//! ## Agent and account ids
//!
//! Each taker trades for the account of its own number, an internal agent
//! account endowed as every agent (10,000,000 USDC and 100 XYZ) at each
//! run's start and never carried to the next run (ADR 0026 carries only
//! the declared external accounts). The ranges, with room left between
//! them:
//!
//! | Ids | Who |
//! |---|---|
//! | 11 to 17 | linear makers ([`crate::rfull::LMM_FIRST`]) |
//! | 21 to 30 | options makers ([`crate::rfull::OMM_FIRST`]) |
//! | 31, 32, 33 | the parity arbitrageur, the R-M3 relation arbitrageur, the levered account |
//! | 41 to 56 | controlled agents ([`crate::rfull::CONTROLLED_FIRST`]) |
//! | 1,001 to 3,000 | noise traders ([`crate::rfull::NOISE_FIRST`], at most 2,000) |
//! | 3,001 to 4,000 | free |
//! | 4,001 to 4,100 | signal takers ([`SIGNAL_FIRST`]) |
//! | 4,101 to 4,200 | limit order takers ([`LIMIT_FIRST`]) |
//! | 4,201 to 4,300 | parity arbitrageurs of the profile ([`PARITY_FIRST`]) |
//! | 4,301 to 4,400 | relation arbitrageurs of the profile ([`RELATION_FIRST`]) |
//! | 4,401 to 4,500 | value agents ([`VALUE_FIRST`]) |
//! | 4,501 to 10,000 | free |
//! | 10,001 to 10,056 | extra linear makers of a roster ([`crate::rfull::LMM_EXTRA_FIRST`]; 10,057 to 10,999 kept for more) |
//! | 11,001 to 11,008 | market makers of several books ([`crate::desks::DESK_FIRST`]; 11,009 to 11,999 kept for more) |
//! | 12,001 to 13,000 | reserve accounts, for actors added while a run goes on ([`crate::rfull::RESERVE_FIRST`]) |
//! | 13,001 to 99,999 | free |
//! | from 100,000 | external (guest) accounts (`xynthex_auth::db::FIRST_PUBLIC_ACCOUNT_ID`) |
//!
//! Feed ids: 0 to 256 for the run's feeds, 1,000 to 1,999 for the latency
//! agents of the B4 sweep (which have no agent id or account), and each
//! profile arbitrageur's agent id for its own feed. An external feed's
//! stream owner has its top bit set. [`crate::rfull::RFullConfig::validate`]
//! refuses a run whose agent ids repeat.
//!
//! ## Liquidation and funding
//!
//! The live presets run without liquidation (`liquidation: None`): an
//! account past its margin has its new orders refused by the margin gate,
//! and nothing is closed. Every taker bounds its exposure on its own (the
//! signal and limit takers by a position limit, the arbitrageurs by a
//! number of packages per run), far inside its endowment; a spot sell past
//! its 100 XYZ is refused by the gate.

use crate::live::Arrival;
use crate::live_actors::ActorSpec;
use crate::replica::{Place, Replica, Shared};
use crate::rfull::Delivery;
use crate::rm2::Control;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use xynthex_agents::arbitrageur::{ArbEvent, ArbParams, Arbitrageur, BookTop, Known};
use xynthex_agents::limit_taker::{LimitConfig, LimitCounts, LimitEvent, LimitTaker};
use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::noise_trader::NoiseConfig;
use xynthex_agents::relation_arb::{
    RelArbParams, RelEvent, Relation, RelationArbitrageur, Slippage,
};
use xynthex_agents::signal_taker::{Signal, SignalConfig, SignalEvent, SignalTaker};
use xynthex_agents::value_taker::{ValueConfig, ValueEvent, ValueTaker};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::reference::MarkEvent;
use xynthex_driver::agent::{Agent, AgentApi, AgentSlot};
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel};
use xynthex_driver::scheduler::{AgentCx, OrderKey, RouteCx, ScheduleError};
use xynthex_types::{
    AccountId, AgentId, Decimal, InstrumentId, InstrumentKind, Lots, SimDuration, SimTime,
    ValidatedSpec,
};

/// First signal taker (momentum and mean reversion).
pub const SIGNAL_FIRST: u32 = 4_001;
/// First limit order taker.
pub const LIMIT_FIRST: u32 = 4_101;
/// First parity arbitrageur of a profile.
pub const PARITY_FIRST: u32 = 4_201;
/// First relation arbitrageur of a profile.
pub const RELATION_FIRST: u32 = 4_301;
/// First value agent (ADR 0029).
pub const VALUE_FIRST: u32 = 4_401;
/// The most takers of one kind (each kind has 100 ids).
pub const MAX_PER_KIND: usize = 100;
/// The largest weight of a book kind.
const MAX_WEIGHT: u32 = 1_000;
/// The spot book's id in the ECON 3.1 order.
const SPOT: InstrumentId = InstrumentId(0);
/// The futures listed at the start.
const FUTURES: usize = 5;
/// The longest latency a profile arbitrageur declares (each part of a
/// model).
const MAX_LATENCY: SimDuration = SimDuration(1_000_000_000);
/// The longest delay of a value agent's observations.
const MAX_DELAY: SimDuration = SimDuration(60_000_000_000);
/// The most packages a profile arbitrageur starts per run.
const MAX_PACKAGES: u64 = 1_000;
/// The taker rate of the live desks' fee tier, in basis points
/// (feat/arb-packages).
pub const LIVE_ARB_TAKER_BPS: Decimal = Decimal::from_parts(1, 0, 0, false, 0);
/// The taker rate of the desks' fee tier of the hosted market, in basis
/// points (ADR 0035): with its makers within one basis point of each other,
/// a fee of one is as large as the spread that is left.
pub const ACTIVE_ARB_TAKER_BPS: Decimal = Decimal::from_parts(25, 0, 0, false, 2);
/// The lots one trade of spot takes from which it excites the activity of
/// the hosted market (ADR 0035): only its largest orders, not each of them.
const ACTIVE_SPOT_LOTS: u64 = 5_000;

const US: u64 = 1_000;
const MS: u64 = 1_000_000;
const SEC: u64 = 1_000_000_000;

/// A noise trader's weight of each book kind: each listed book of that
/// kind is that many times as likely to be chosen as a book of weight 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindWeights {
    /// The spot book.
    pub spot: u32,
    /// Each future.
    pub future: u32,
    /// The perpetual.
    pub perpetual: u32,
    /// Each option.
    pub option: u32,
}

impl KindWeights {
    /// The weight of a book of `kind`.
    #[must_use]
    pub const fn of(&self, kind: InstrumentKind) -> u32 {
        match kind {
            InstrumentKind::Spot => self.spot,
            InstrumentKind::Future => self.future,
            InstrumentKind::Perpetual => self.perpetual,
            InstrumentKind::Option { .. } => self.option,
        }
    }
}

/// One noise trader of a profile: Poisson market orders (the
/// [`xynthex_agents::noise_trader`] agent) with its own rate, sizes, bias and
/// books.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoiseSpec {
    /// Mean time between two orders.
    pub mean_gap: SimDuration,
    /// Smallest order in lots.
    pub min_lots: u64,
    /// Largest order in lots.
    pub max_lots: u64,
    /// Buys per 1000 orders.
    pub buy_per_mille: u16,
    /// Its weights of the book kinds.
    pub weights: KindWeights,
}

/// The three latencies of a profile arbitrageur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArbLatency {
    /// Its feed's market data latency.
    pub market_data: LatencyModel,
    /// Its orders' inbound latency.
    pub orders: SimDuration,
    /// Its execution reports' latency.
    pub reports: LatencyModel,
}

impl ArbLatency {
    fn valid(&self) -> bool {
        let model = |m: LatencyModel| match m {
            LatencyModel::Fixed(d) => d <= MAX_LATENCY,
            LatencyModel::Exponential { floor, mean } => {
                floor <= MAX_LATENCY && mean.0 > 0 && mean <= MAX_LATENCY
            }
        };
        model(self.market_data)
            && model(self.reports)
            && self.orders.0 > 0
            && self.orders <= MAX_LATENCY
    }
}

/// One parity arbitrageur of a profile ([`xynthex_agents::arbitrageur`]): the
/// chain of the future of rank `rank` (0 the nearest live future), with its
/// own threshold, package, deadline and latencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParitySpec {
    /// The rank of its future among the live futures, by expiry.
    pub rank: u8,
    /// Least net edge of one package to act, in USDC.
    pub tau: Decimal,
    /// XYZ per package, a multiple of 0.1 (an option lot).
    pub package: Decimal,
    /// How long a package may work.
    pub deadline: SimDuration,
    /// Its latencies.
    pub latency: ArbLatency,
    /// The least time between two looks at the market while no package
    /// works; zero looks at every delivery of its feed.
    pub scan: SimDuration,
    /// The most packages it starts per run.
    pub max_packages: u64,
}

/// One relation arbitrageur of a profile
/// ([`xynthex_agents::relation_arb`]) on the linear relations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationSpec {
    /// The relations it trades: cash and carry, the perpetual basis,
    /// calendars; no option relation.
    pub relations: BTreeSet<Relation>,
    /// Least net edge of one package to act, in USDC.
    pub tau: Decimal,
    /// XYZ per package.
    pub package: Decimal,
    /// How long a package may work.
    pub deadline: SimDuration,
    /// Ticks each leg's IOC may pay beyond the top it saw.
    pub slippage: u32,
    /// Its latencies.
    pub latency: ArbLatency,
    /// The least time between two evaluations while no package works.
    pub scan: SimDuration,
    /// Funding intervals a perpetual basis is held for.
    pub basis_intervals: u32,
    /// The most packages it starts per run.
    pub max_packages: u64,
}

/// The terms of a profile's arbitrage desks (feat/arb-packages; fundamental
/// block version
/// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_ARBITRAGE`]). See the
/// module documentation, section "Arbitrage desks".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArbitrageSpec {
    /// The taker rate of the desks' fee tier, in basis points: every
    /// parity and relation arbitrageur of the profile pays it when it
    /// takes, in place of an instrument's taker rate that is higher.
    pub taker_bps: Decimal,
}

/// One value agent of a profile (ADR 0029, [`xynthex_agents::value_taker`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueSpec {
    /// Its parameters.
    pub config: ValueConfig,
    /// How old the value it observes is, at most one minute.
    pub delay: SimDuration,
}

/// The live market's value agents (ADR 0029): five on the perpetual and
/// three on spot, from a quick one that acts on small distances with small
/// orders to a slow one that waits for a large distance.
#[must_use]
pub fn live_value_agents() -> Vec<ValueSpec> {
    LIVE_VALUE
        .iter()
        .map(
            |&(perp, delay, gap, noise_bps, weight, threshold_bps, min, max, max_position)| {
                ValueSpec {
                    config: ValueConfig {
                        instrument: if perp { crate::rfull::PERP } else { SPOT },
                        tick: LINEAR_TICK,
                        mean_gap: SimDuration(gap * MS),
                        noise_bps,
                        weight,
                        threshold_bps,
                        exit_bps: threshold_bps / 4,
                        min_lots: Lots(min),
                        max_lots: Lots(max),
                        max_position,
                    },
                    delay: SimDuration(delay * MS),
                }
            },
        )
        .collect()
}

/// The live value agents: the perpetual or spot, delay and mean gap in ms,
/// observation noise in basis points, weight in thousandths, threshold in
/// basis points, smallest and largest order and largest position in lots.
type LiveValue = (bool, u64, u64, u32, u32, u32, u64, u64, u64);
const LIVE_VALUE: [LiveValue; 8] = [
    (true, 200, 1_000, 5, 500, 8, 1, 10, 60),
    (true, 500, 2_000, 8, 300, 10, 5, 30, 150),
    (true, 1_000, 5_000, 10, 200, 12, 10, 60, 300),
    (true, 2_000, 8_000, 15, 200, 16, 20, 100, 400),
    (true, 5_000, 15_000, 20, 100, 20, 30, 150, 500),
    (false, 500, 2_000, 6, 400, 9, 50, 500, 5_000),
    (false, 1_000, 6_000, 12, 200, 13, 100, 1_000, 10_000),
    (false, 3_000, 12_000, 20, 150, 18, 200, 2_000, 20_000),
];

/// A taker population (feat/takers). See the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakerProfile {
    /// The noise traders, agent ids from [`crate::rfull::NOISE_FIRST`].
    pub noise: Vec<NoiseSpec>,
    /// The momentum and mean reverting takers, from [`SIGNAL_FIRST`].
    pub signal: Vec<SignalConfig>,
    /// The limit order takers, from [`LIMIT_FIRST`].
    pub limit: Vec<LimitConfig>,
    /// The parity arbitrageurs, from [`PARITY_FIRST`].
    pub parity: Vec<ParitySpec>,
    /// The relation arbitrageurs, from [`RELATION_FIRST`].
    pub relation: Vec<RelationSpec>,
    /// The market activity that scales the noise and limit takers' order
    /// rates (feat/volume-activity, [`crate::activity`]); `None` keeps
    /// their base rates, as before it.
    pub activity: Option<crate::activity::ActivitySpec>,
    /// The arbitrage desks' terms (feat/arb-packages); `None` runs the
    /// arbitrageurs as before it (versions 15 and 16).
    pub arbitrage: Option<ArbitrageSpec>,
    /// The value agents (ADR 0029), from [`VALUE_FIRST`]; none in
    /// [`TakerProfile::live`], which
    /// [`crate::rfull::RFullConfig::with_value_agents`] adds to. Only in a
    /// run whose transient impact is bounded, and recorded as fundamental
    /// block version
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_VALUE`].
    pub value: Vec<ValueSpec>,
}

/// Where a noise trader of the live profile sends its orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// Mostly the perpetual (90 %).
    Perp,
    /// Mostly spot (95 %).
    Spot,
    /// Mostly the futures (95 %).
    Futures,
    /// Mostly the options (about 99 %), the rest spot and the perpetual.
    Options,
    /// As the live weights before: spot 20, each future 10, the perpetual
    /// 60.
    Mixed,
    /// Large orders: spot and the futures only, half each, so a 500 lot
    /// order is at most 0.5 XYZ on spot and 5 XYZ on a future.
    Large,
}

impl Focus {
    const fn weights(self) -> KindWeights {
        let (spot, future, perpetual, option) = match self {
            Self::Perp => (5, 1, 90, 0),
            Self::Spot => (95, 1, 0, 0),
            Self::Futures => (5, 19, 0, 0),
            Self::Options => (3, 0, 3, 1),
            Self::Mixed => (20, 10, 60, 0),
            Self::Large => (50, 10, 0, 0),
        };
        KindWeights {
            spot,
            future,
            perpetual,
            option,
        }
    }
}

/// The live noise traders: mean gap in ms, smallest and largest order in
/// lots, buys per mille, books. No two share a gap and a size range.
/// Sizes are in lots of the book they hit: 0.001 XYZ on spot, 0.01 XYZ on
/// a future, 1 XYZ on the perpetual, 0.1 XYZ on an option; so the large
/// orders go to spot and the futures, and the perpetual sees small ones.
const LIVE_NOISE: [(u64, u64, u64, u16, Focus); 46] = [
    // Very fast (0.1 to 0.5 s), small.
    (100, 1, 2, 500, Focus::Spot),
    (150, 1, 3, 500, Focus::Futures),
    (200, 1, 1, 500, Focus::Perp),
    (250, 2, 5, 520, Focus::Spot),
    (300, 1, 4, 480, Focus::Futures),
    (400, 1, 2, 500, Focus::Mixed),
    (500, 3, 8, 500, Focus::Spot),
    // Fast retail (0.6 to 2 s), 1 to 10 lots.
    (600, 1, 5, 500, Focus::Mixed),
    (700, 1, 3, 550, Focus::Perp),
    (750, 1, 3, 450, Focus::Perp),
    (800, 2, 6, 500, Focus::Futures),
    (900, 1, 5, 600, Focus::Spot),
    (1_000, 1, 10, 500, Focus::Mixed),
    (1_100, 1, 5, 400, Focus::Spot),
    (1_200, 1, 4, 500, Focus::Options),
    (1_300, 2, 5, 500, Focus::Perp),
    (1_500, 1, 3, 500, Focus::Options),
    (1_700, 1, 2, 650, Focus::Futures),
    (1_800, 1, 2, 350, Focus::Futures),
    (2_000, 3, 10, 500, Focus::Mixed),
    // Medium (2.5 to 10 s), 5 to 50 lots.
    (2_500, 5, 20, 500, Focus::Spot),
    (3_000, 5, 15, 550, Focus::Futures),
    (3_500, 5, 15, 450, Focus::Futures),
    (4_000, 5, 10, 500, Focus::Perp),
    (5_000, 10, 30, 500, Focus::Spot),
    (6_000, 5, 25, 600, Focus::Mixed),
    (7_000, 5, 25, 400, Focus::Mixed),
    (8_000, 10, 50, 500, Focus::Futures),
    (9_000, 2, 8, 500, Focus::Options),
    (10_000, 20, 50, 500, Focus::Spot),
    // Slow (12 to 30 s).
    (12_000, 5, 20, 650, Focus::Perp),
    (13_000, 5, 20, 350, Focus::Perp),
    (15_000, 20, 50, 500, Focus::Futures),
    (18_000, 1, 5, 500, Focus::Options),
    (20_000, 30, 50, 550, Focus::Spot),
    (25_000, 30, 50, 450, Focus::Spot),
    (30_000, 10, 20, 500, Focus::Perp),
    // Very slow (35 to 120 s): a few large orders and two small ones.
    (35_000, 1, 3, 500, Focus::Mixed),
    (40_000, 50, 200, 500, Focus::Large),
    (45_000, 50, 150, 600, Focus::Large),
    (50_000, 50, 150, 400, Focus::Large),
    (60_000, 100, 300, 500, Focus::Large),
    (75_000, 100, 500, 550, Focus::Large),
    (90_000, 100, 500, 450, Focus::Large),
    (100_000, 1, 5, 500, Focus::Perp),
    (120_000, 200, 500, 500, Focus::Large),
];

/// A large order on spot.
const LARGE_SPOT: KindWeights = KindWeights {
    spot: 100,
    future: 0,
    perpetual: 0,
    option: 0,
};
/// A large order on one of the futures. A trader keeps some weight on a book
/// that never expires.
const LARGE_FUTURE: KindWeights = KindWeights {
    spot: 1,
    future: 100,
    perpetual: 0,
    option: 0,
};
/// The traders of large orders of the hosted market (ADR 0035): their books,
/// the mean gap in seconds, the smallest and the largest order in lots. The
/// larger the rarer, so the sizes have a heavy tail as those of a real
/// market, and the largest take several levels of every maker of the book
/// they hit, and of no other.
const LARGE_ORDERS: [(KindWeights, u64, u64, u64); 6] = [
    (LARGE_SPOT, 30, 500, 3_000),
    (LARGE_SPOT, 75, 3_000, 8_000),
    (LARGE_SPOT, 240, 8_000, 20_000),
    (LARGE_FUTURE, 60, 200, 800),
    (LARGE_FUTURE, 130, 800, 2_500),
    (LARGE_FUTURE, 300, 2_500, 8_000),
];

/// The tick of every linear book of R-FULL.
const LINEAR_TICK: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

const fn fixed(ns: u64) -> LatencyModel {
    LatencyModel::Fixed(SimDuration(ns))
}

const fn exp(floor_ns: u64, mean_ns: u64) -> LatencyModel {
    LatencyModel::Exponential {
        floor: SimDuration(floor_ns),
        mean: SimDuration(mean_ns),
    }
}

const fn lat(market_data: LatencyModel, orders_ns: u64, reports: LatencyModel) -> ArbLatency {
    ArbLatency {
        market_data,
        orders: SimDuration(orders_ns),
        reports,
    }
}

impl TakerProfile {
    /// The live market's population (the `serve` presets `seconds` and
    /// `short`):
    ///
    /// - 46 noise traders, from a 0.1 s to a 120 s mean gap and from 1 to
    ///   500 lot orders (most of them small; the seven above 50 lots send
    ///   at most one order every 40 s, on spot and the futures), buys from
    ///   350 to 650 per mille (paired around 500 so the net flow is about
    ///   balanced), focused on the perpetual, spot, the futures, the
    ///   options, or mixed. About 49 orders a second in all, B4's rate.
    /// - 3 momentum takers and 3 mean reverting takers on the perpetual and
    ///   spot, from a 5 s to a 120 s lookback, with position limits.
    /// - 4 limit order takers on the perpetual and spot, GTC or IOC at or
    ///   inside the spread, the GTC orders cancelled after 5 s to 60 s.
    /// - 4 parity arbitrageurs on the chains of the first, third, fourth
    ///   and fifth futures (the fixed one, id 31, keeps the second), from a
    ///   fast and tight one to a slow and wide one, each 0.1 XYZ a package
    ///   (the options makers show one lot, 0.1 XYZ, at their top, and the
    ///   parity evaluation needs the package at the top).
    /// - 4 relation arbitrageurs on cash and carry, the perpetual basis and
    ///   calendars, with distinct thresholds, packages, slippage and
    ///   latencies.
    ///
    /// The eight arbitrageurs' latencies interleave, fastest first: parity
    /// 1 (about 0.1 ms), relation 1 (0.2 to 0.3 ms), parity 2 (about 1 ms),
    /// relation 2 (3 to 5 ms), parity 3 (10 to 30 ms), relation 3 (30 to
    /// 90 ms), parity 4 (100 to 300 ms), relation 4 (200 to 750 ms).
    ///
    /// The noise and limit takers' rates follow the market's activity
    /// ([`crate::activity::ActivitySpec::live`], feat/volume-activity), so
    /// the volume varies in regimes, bursts and over the day; the order
    /// rate quoted above is its average.
    #[must_use]
    pub fn live() -> Self {
        let noise = LIVE_NOISE
            .iter()
            .map(|&(gap, min, max, buy, focus)| NoiseSpec {
                mean_gap: SimDuration(gap * MS),
                min_lots: min,
                max_lots: max,
                buy_per_mille: buy,
                weights: focus.weights(),
            })
            .collect();
        let perp = crate::rfull::PERP;
        let signal = |signal,
                      instrument,
                      lookback,
                      threshold_bps,
                      cooldown_s: u64,
                      lots: (u64, u64),
                      max_position| {
            SignalConfig {
                signal,
                instrument,
                lookback,
                threshold_bps,
                cooldown: SimDuration(cooldown_s * SEC),
                min_lots: Lots(lots.0),
                max_lots: Lots(lots.1),
                max_position,
            }
        };
        let signal = vec![
            signal(Signal::Momentum, perp, 5, 5, 5, (1, 3), 20),
            signal(Signal::Momentum, perp, 30, 10, 20, (3, 10), 50),
            signal(Signal::Momentum, SPOT, 10, 6, 10, (50, 200), 2_000),
            signal(Signal::MeanReversion, perp, 20, 6, 8, (1, 5), 30),
            signal(Signal::MeanReversion, SPOT, 60, 10, 30, (100, 400), 3_000),
            signal(Signal::MeanReversion, perp, 120, 15, 60, (5, 20), 60),
        ];
        let limit = |instrument,
                     gap_ms: u64,
                     lots: (u64, u64),
                     buy,
                     gtc,
                     improve,
                     timeout_s: u64,
                     out,
                     max_position| {
            LimitConfig {
                instrument,
                tick: LINEAR_TICK,
                mean_gap: SimDuration(gap_ms * MS),
                buy_per_mille: buy,
                min_lots: Lots(lots.0),
                max_lots: Lots(lots.1),
                gtc_per_mille: gtc,
                improve_ticks: improve,
                timeout: SimDuration(timeout_s * SEC),
                max_outstanding: out,
                max_position,
                band_bps: 400,
            }
        };
        let limit = vec![
            limit(perp, 800, (1, 3), 500, 700, 3, 5, 4, 30),
            limit(perp, 3_000, (2, 8), 550, 400, 0, 15, 3, 40),
            limit(SPOT, 1_600, (20, 100), 450, 800, 5, 10, 6, 3_000),
            limit(SPOT, 22_000, (200, 500), 500, 1_000, 2, 60, 2, 5_000),
        ];
        let parity =
            |rank, tau, deadline_ms: u64, latency, scan_ms: u64, max_packages| ParitySpec {
                rank,
                tau,
                package: Decimal::new(1, 1),
                deadline: SimDuration(deadline_ms * MS),
                latency,
                scan: SimDuration(scan_ms * MS),
                max_packages,
            };
        let parity = vec![
            parity(
                0,
                Decimal::new(5, 3),
                300,
                lat(fixed(100 * US), 150 * US, fixed(120 * US)),
                20,
                50,
            ),
            parity(
                2,
                Decimal::new(5, 2),
                1_000,
                lat(exp(500 * US, 500 * US), 700 * US, exp(400 * US, 400 * US)),
                500,
                30,
            ),
            parity(
                3,
                Decimal::new(25, 2),
                2_000,
                lat(exp(10 * MS, 10 * MS), 15 * MS, fixed(12 * MS)),
                2_000,
                20,
            ),
            parity(
                4,
                Decimal::ONE,
                5_000,
                lat(exp(100 * MS, 100 * MS), 150 * MS, fixed(120 * MS)),
                5_000,
                10,
            ),
        ];
        let relation = |relations: &[Relation],
                        tau,
                        package,
                        deadline_ms: u64,
                        slippage,
                        latency,
                        scan_ms: u64,
                        max_packages| RelationSpec {
            relations: relations.iter().copied().collect(),
            tau,
            package,
            deadline: SimDuration(deadline_ms * MS),
            slippage,
            latency,
            scan: SimDuration(scan_ms * MS),
            basis_intervals: 3,
            max_packages,
        };
        let relation = vec![
            relation(
                &[Relation::Calendar, Relation::PerpBasis],
                Decimal::new(5, 2),
                Decimal::ONE,
                300,
                2,
                lat(exp(200 * US, 100 * US), 250 * US, fixed(200 * US)),
                250,
                20,
            ),
            relation(
                &[Relation::CashAndCarry],
                Decimal::new(10, 2),
                Decimal::new(2, 1),
                1_000,
                5,
                lat(fixed(5 * MS), 3 * MS, fixed(4 * MS)),
                1_000,
                20,
            ),
            relation(
                &[Relation::CashAndCarry, Relation::Calendar],
                Decimal::new(5, 1),
                Decimal::new(5, 1),
                2_000,
                10,
                lat(exp(30 * MS, 30 * MS), 50 * MS, exp(20 * MS, 20 * MS)),
                3_000,
                10,
            ),
            relation(
                &[Relation::PerpBasis, Relation::Calendar],
                Decimal::TWO,
                Decimal::TWO,
                5_000,
                20,
                lat(exp(250 * MS, 250 * MS), 400 * MS, exp(200 * MS, 100 * MS)),
                10_000,
                5,
            ),
        ];
        Self {
            noise,
            signal,
            limit,
            parity,
            relation,
            activity: Some(crate::activity::ActivitySpec::live()),
            arbitrage: Some(ArbitrageSpec {
                taker_bps: LIVE_ARB_TAKER_BPS,
            }),
            value: Vec::new(),
        }
    }

    /// The population of the hosted market (ADR 0035): [`TakerProfile::live`]
    /// with
    ///
    /// - 6 retail traders more, whose orders are large and rare
    ///   (`LARGE_ORDERS`): each opens the basis of the one book it hits.
    /// - 7 relation arbitrageurs, three on the perpetual basis and four on cash
    ///   and carry, which differ in the edge they ask for, their package, how
    ///   often they look and their latency. None trades calendars, which lose:
    ///   both legs pay a spread, and the one that is off comes back later than
    ///   a run lasts.
    /// - no parity arbitrageur: the options follow the mark of their future,
    ///   so parity pays only while that mark is outside its own quotes, which
    ///   is what the mark must not be.
    /// - the desks' fee tier at [`ACTIVE_ARB_TAKER_BPS`].
    #[must_use]
    pub fn active() -> Self {
        let mut p = Self::live();
        let large = |(weights, gap_s, min_lots, max_lots)| NoiseSpec {
            mean_gap: SimDuration(gap_s * SEC),
            min_lots,
            max_lots,
            buy_per_mille: 500,
            weights,
        };
        p.noise.extend(LARGE_ORDERS.map(large));
        p.parity = Vec::new();
        let quick = lat(exp(200 * US, 100 * US), 250 * US, fixed(200 * US));
        let middle = lat(fixed(5 * MS), 3 * MS, fixed(4 * MS));
        let slow = lat(exp(30 * MS, 30 * MS), 50 * MS, exp(20 * MS, 20 * MS));
        let desk = |relation, tau, package, deadline_ms: u64, slippage, latency, scan_ms: u64| {
            RelationSpec {
                relations: BTreeSet::from([relation]),
                tau: Decimal::new(tau, 2),
                package: Decimal::new(package, 2),
                deadline: SimDuration(deadline_ms * MS),
                slippage,
                latency,
                scan: SimDuration(scan_ms * MS),
                // Funding is every eight hours: one interval is what a run
                // that ends before it may count on.
                basis_intervals: if relation == Relation::PerpBasis {
                    1
                } else {
                    3
                },
                max_packages: 1_000,
            }
        };
        let (basis, carry) = (Relation::PerpBasis, Relation::CashAndCarry);
        p.relation = vec![
            desk(basis, 5, 100, 300, 2, quick, 100),
            desk(carry, 10, 50, 1_000, 3, middle, 500),
            desk(carry, 30, 100, 2_000, 3, slow, 1_000),
            desk(basis, 6, 100, 1_000, 1, middle, 200),
            desk(carry, 5, 25, 1_000, 3, quick, 200),
            desk(carry, 13, 50, 1_000, 3, slow, 500),
            desk(basis, 5, 100, 1_000, 2, middle, 500),
        ];
        if let Some(a) = &mut p.activity {
            a.spot_lots = ACTIVE_SPOT_LOTS;
        }
        p.arbitrage = Some(ArbitrageSpec {
            taker_bps: ACTIVE_ARB_TAKER_BPS,
        });
        p
    }

    /// The agent ids of its takers other than the noise traders,
    /// ascending: signal, limit, parity, relation, value.
    #[must_use]
    pub fn ids(&self) -> Vec<u32> {
        let block = |first: u32, n: usize| {
            (0..n).map(move |k| first + u32::try_from(k).unwrap_or(u32::MAX))
        };
        block(SIGNAL_FIRST, self.signal.len())
            .chain(block(LIMIT_FIRST, self.limit.len()))
            .chain(block(PARITY_FIRST, self.parity.len()))
            .chain(block(RELATION_FIRST, self.relation.len()))
            .chain(block(VALUE_FIRST, self.value.len()))
            .collect()
    }

    /// The agent ids of its parity and relation arbitrageurs, ascending.
    #[must_use]
    pub fn arbitrageur_ids(&self) -> Vec<u32> {
        let block = |first: u32, n: usize| {
            (0..n).map(move |k| first + u32::try_from(k).unwrap_or(u32::MAX))
        };
        block(PARITY_FIRST, self.parity.len())
            .chain(block(RELATION_FIRST, self.relation.len()))
            .collect()
    }

    /// The report latency of agent `id` when it is one of its
    /// arbitrageurs; `None` for every other agent, which keeps the run's.
    #[must_use]
    pub fn report_latency(&self, id: u32) -> Option<LatencyModel> {
        let at = |first: u32| usize::try_from(id.checked_sub(first)?).ok();
        if let Some(p) = at(PARITY_FIRST).and_then(|n| self.parity.get(n)) {
            return Some(p.latency.reports);
        }
        at(RELATION_FIRST)
            .and_then(|n| self.relation.get(n))
            .map(|r| r.latency.reports)
    }

    /// The noise config of noise trader `n` at the start: every book of
    /// the R-FULL listing at `t_0`, repeated by its weight.
    #[must_use]
    pub fn noise_config(&self, n: usize) -> Option<NoiseConfig> {
        let s = self.noise.get(n)?;
        let instruments = (0..crate::rfull::BOOKS)
            .flat_map(|id| {
                let w = match crate::rfull::linear_book(InstrumentId(id)) {
                    Some(LinearBook::Spot) => s.weights.spot,
                    Some(LinearBook::Future { .. }) => s.weights.future,
                    Some(LinearBook::Perpetual) => s.weights.perpetual,
                    None => s.weights.option,
                };
                std::iter::repeat_n(InstrumentId(id), w as usize)
            })
            .collect();
        Some(NoiseConfig {
            instruments,
            mean_gap: s.mean_gap,
            buy_per_mille: s.buy_per_mille,
            min_lots: Lots(s.min_lots),
            max_lots: Lots(s.max_lots),
        })
    }

    /// Checks the profile: at least one noise trader (at most 2,000), at
    /// most [`MAX_PER_KIND`] takers of each other kind; each noise trader's
    /// config valid, its weights at most 1,000 with spot or the perpetual
    /// weighted (books that never expire, so a roll never leaves it with
    /// nothing); each signal and limit taker valid on spot or the
    /// perpetual, a limit taker at the linear tick; each parity
    /// arbitrageur on a rank below 5, with a package a multiple of 0.1 XYZ
    /// up to 100; each relation arbitrageur on linear relations only, with
    /// valid parameters; every latency of an arbitrageur at most 1 s (its
    /// order latency positive) and its package bound in `1..=1000`.
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.noise.is_empty() || self.noise.len() > 2_000 {
            return Err("takers.noise");
        }
        if [
            self.signal.len(),
            self.limit.len(),
            self.parity.len(),
            self.relation.len(),
            self.value.len(),
        ]
        .iter()
        .any(|n| *n > MAX_PER_KIND)
        {
            return Err("takers.count");
        }
        for (n, s) in self.noise.iter().enumerate() {
            let w = s.weights;
            if [w.spot, w.future, w.perpetual, w.option]
                .iter()
                .any(|x| *x > MAX_WEIGHT)
                || w.spot + w.perpetual == 0
            {
                return Err("takers.noise.weights");
            }
            if self.noise_config(n).is_none_or(|c| c.validate().is_err()) {
                return Err("takers.noise");
            }
        }
        let linear = |i: InstrumentId| i == SPOT || i == crate::rfull::PERP;
        for s in &self.signal {
            if !linear(s.instrument) || s.validate().is_err() {
                return Err("takers.signal");
            }
        }
        for l in &self.limit {
            if !linear(l.instrument) || l.tick != LINEAR_TICK || l.validate().is_err() {
                return Err("takers.limit");
            }
        }
        for v in &self.value {
            let c = &v.config;
            if !linear(c.instrument)
                || c.tick != LINEAR_TICK
                || c.validate().is_err()
                || v.delay > MAX_DELAY
            {
                return Err("takers.value");
            }
        }
        let packages = |m: u64| (1..=MAX_PACKAGES).contains(&m);
        let day = SimDuration(86_400 * SEC);
        for p in &self.parity {
            if usize::from(p.rank) >= FUTURES
                || p.tau < Decimal::ZERO
                || p.tau > Decimal::from(1_000_000)
                || p.package <= Decimal::ZERO
                || p.package > Decimal::ONE_HUNDRED
                || (p.package * Decimal::TEN).fract() != Decimal::ZERO
                || p.deadline.0 == 0
                || p.deadline > day
                || p.scan > day
                || !p.latency.valid()
                || !packages(p.max_packages)
            {
                return Err("takers.parity");
            }
        }
        for r in &self.relation {
            let linear_only = r.relations.iter().all(|x| {
                matches!(
                    x,
                    Relation::CashAndCarry | Relation::PerpBasis | Relation::Calendar
                )
            });
            if !linear_only
                || !r.latency.valid()
                || !packages(r.max_packages)
                || relation_params(r, SimDuration(8 * 3_600 * SEC))
                    .validate()
                    .is_err()
            {
                return Err("takers.relation");
            }
        }
        if let Some(a) = &self.activity {
            a.validate()?;
        }
        // The desks' terms are recorded after the activity (version 17).
        if let Some(a) = &self.arbitrage
            && (self.activity.is_none()
                || a.taker_bps < Decimal::ZERO
                || a.taker_bps > Decimal::from(10_000))
        {
            return Err("takers.arbitrage");
        }
        Ok(())
    }
}

/// The relation arbitrageur parameters of `r` in a run funding every
/// `funding`.
fn relation_params(r: &RelationSpec, funding: SimDuration) -> RelArbParams {
    RelArbParams {
        tau: r.tau,
        package: r.package,
        deadline: r.deadline,
        option_cap: Decimal::new(125, 3),
        funding_interval: funding,
        basis_intervals: r.basis_intervals,
        unwind_retries: 100,
        scan_interval: r.scan,
        slippage: Slippage {
            spot: r.slippage,
            perpetual: r.slippage,
            future: r.slippage,
            option: 0,
        },
        relations: r.relations.clone(),
    }
}

/// The tops of `instrument` on `feed` as one package of `need` lots
/// trades them: each side at the worst price of the levels that hold
/// `need` lots from the best one, with the lots of those levels; a side
/// that holds fewer is its best level alone.
fn sweep(feed: &Feed, instrument: InstrumentId, need: u64) -> BookTop {
    let side = |s| swept(&feed.levels(instrument, s), need);
    BookTop {
        bid: side(xynthex_core::orders::Side::Buy),
        ask: side(xynthex_core::orders::Side::Sell),
    }
}

/// One side of [`sweep`]: `levels` best first.
fn swept<P: Copy>(levels: &[(P, Lots)], need: u64) -> Option<(P, Lots)> {
    let mut cum = 0_u64;
    for (price, lots) in levels {
        cum = cum.saturating_add(lots.0);
        if cum >= need {
            return Some((*price, Lots(cum)));
        }
    }
    levels.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A momentum taker a change adds to the run follows the index as those
    /// of the start do, until a change makes it another (QA P78).
    #[test]
    fn a_trend_follower_of_a_change_follows() {
        let cfg = crate::rfull::RFullConfig::hosted_market(7, 60);
        let taker = |signal| SignalConfig {
            signal,
            instrument: crate::rfull::PERP,
            lookback: 5,
            threshold_bps: 5,
            cooldown: SimDuration(1_000_000_000),
            min_lots: Lots(1),
            max_lots: Lots(2),
            max_position: 20,
        };
        let mut profile = cfg.takers.clone().expect("takers");
        profile.signal = vec![taker(Signal::Momentum), taker(Signal::MeanReversion)];
        let terms = ArbTerms {
            option_bps: Decimal::ONE,
            future_bps: Decimal::ONE,
            option_cap: Decimal::ONE,
            linear_bps: Decimal::ONE,
            funding_prior: None,
        };
        let inbound = SimDuration(1_000_000);
        let mut host = TakerHost::new(&profile, 7, cfg.funding, inbound, cfg.end(), terms);
        assert!(host.follows(AgentId(SIGNAL_FIRST)));
        assert!(!host.follows(AgentId(SIGNAL_FIRST + 1)));
        let added = AgentId(crate::rfull::RESERVE_FIRST);
        assert!(!host.follows(added), "nobody yet");
        for (signal, follows) in [
            (Signal::Momentum, true),
            (Signal::MeanReversion, false),
            (Signal::Momentum, true),
        ] {
            let t = SignalTaker::new(7, added, taker(signal)).expect("valid");
            let slot = AgentSlot::new(added, AccountId(added.0), t.descriptor(), inbound);
            host.seat_signal(added, t, slot);
            assert_eq!(host.follows(added), follows, "{signal:?}");
        }
    }

    /// A package reads the worst price of the levels it needs, with their
    /// lots; a side too thin for it reads its best level alone, and an
    /// empty side none.
    #[test]
    fn a_sweep_reads_the_levels_a_package_takes() {
        let asks = [(100_u32, Lots(100)), (101, Lots(300)), (103, Lots(1_000))];
        assert_eq!(swept(&asks, 1), Some((100, Lots(100))));
        assert_eq!(swept(&asks, 100), Some((100, Lots(100))));
        assert_eq!(swept(&asks, 101), Some((101, Lots(400))));
        assert_eq!(swept(&asks, 500), Some((103, Lots(1_400))));
        assert_eq!(swept(&asks, 1_401), Some((100, Lots(100))));
        assert_eq!(swept::<u32>(&[], 1), None);
    }
}

/// What the profile's takers did over a run (the noise traders are in
/// the run's `noise_sent`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakerCounts {
    /// Orders the signal takers sent.
    pub signal_sent: u64,
    /// Rejections of the signal takers' orders.
    pub signal_rejected: u64,
    /// The limit takers' counts, summed.
    pub limit: LimitCounts,
    /// Packages the profile's parity arbitrageurs started.
    pub parity_started: u64,
    /// Of them, executed (a fill on each leg).
    pub parity_executed: u64,
    /// Moves of a profile parity arbitrageur to a new chain.
    pub parity_rolls: u64,
    /// Packages the profile's relation arbitrageurs started.
    pub relation_started: u64,
    /// Of them, executed.
    pub relation_executed: u64,
    /// Market updates the profile's parity arbitrageurs evaluated.
    pub parity_scans: u64,
    /// Market updates the profile's relation arbitrageurs evaluated.
    pub relation_scans: u64,
    /// Orders the value agents sent.
    pub value_sent: u64,
    /// Of them, buys.
    pub value_buys: u64,
    /// Rejections of the value agents' orders.
    pub value_rejected: u64,
    /// Lots the value agents' orders filled.
    pub value_filled: u64,
}

impl TakerCounts {
    const fn signal(&mut self, t: &SignalTaker) {
        self.signal_sent += t.sent();
        self.signal_rejected += t.rejected();
    }

    fn limit(&mut self, t: &LimitTaker) {
        let l = t.counts();
        self.limit.gtc += l.gtc;
        self.limit.ioc += l.ioc;
        self.limit.skipped += l.skipped;
        self.limit.timeouts += l.timeouts;
        self.limit.rejected += l.rejected;
        self.limit.filled += l.filled;
    }

    fn value(&mut self, t: &ValueTaker) {
        let v = t.counts();
        self.value_sent += v.sent;
        self.value_buys += v.buys;
        self.value_rejected += v.rejected;
        self.value_filled += v.filled;
    }

    fn parity(&mut self, a: &Arbitrageur) {
        self.parity_started += a.started();
        self.parity_executed += a.executed();
    }

    fn relation(&mut self, a: &RelationArbitrageur) {
        self.relation_started += u64::try_from(a.records().len()).unwrap_or(u64::MAX);
        self.relation_executed += a.executed_by_relation().values().sum::<u64>();
    }
}

/// A parity arbitrageur of the profile: built at the first listing on the
/// chain of its rank, moved to the chain of that rank when its own retires.
struct ParityArb {
    agent: AgentId,
    spec: ParitySpec,
    slot: AgentSlot,
    /// Its feed: every dated book listed.
    feed: Replica,
    /// The agent, its chain's expiry and the instruments it reads.
    arb: Option<(Arbitrageur, SimTime, Vec<InstrumentId>)>,
    /// Those with the same one have the same strikes, package and threshold.
    alike: u64,
    last: Option<SimTime>,
    rolls: u64,
    scans: u64,
}

/// A relation arbitrageur of the profile.
struct RelArb {
    agent: AgentId,
    arb: RelationArbitrageur,
    slot: AgentSlot,
    /// Its feed: every linear book listed.
    feed: Replica,
    scan: SimDuration,
    last: Option<SimTime>,
    scans: u64,
}

/// Whether a scan every `scan` is due at `t`, the last one at `last`.
fn due(last: Option<SimTime>, scan: SimDuration, t: SimTime) -> bool {
    last.is_none_or(|l| l.checked_add(scan).is_ok_and(|next| t >= next))
}

/// The first message of `feed` its arbitrageur looks at: the next one if it
/// works a package, otherwise the first at which its scan is due.
fn next_look(
    feed: &Replica,
    working: bool,
    last: Option<SimTime>,
    scan: SimDuration,
) -> Option<Place> {
    match last.filter(|_| !working) {
        None => feed.first_from(SimTime(0)),
        Some(l) => feed.first_from(l.checked_add(scan).ok()?),
    }
}

impl ParityArb {
    fn is_working(&self) -> bool {
        self.arb.as_ref().is_some_and(|(a, _, _)| a.is_working())
    }
}

/// Which taker an agent id is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Signal(usize),
    Limit(usize),
    Parity(usize),
    Relation(usize),
    Value(usize),
}

type Cx<'a> = AgentCx<'a, Control, Arrival, Delivery>;
type Route<'a> = RouteCx<'a, Control, Arrival, Delivery>;

/// The terms the host gives its parity arbitrageurs: the option and future
/// taker bps and the option fee cap; the linear taker bps of its relation
/// arbitrageurs (each the desks' tier when lower, feat/arb-packages); and
/// the funding rate before the first record (the venue's rate of a zero
/// premium, its interest).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ArbTerms {
    pub(crate) option_bps: Decimal,
    pub(crate) future_bps: Decimal,
    pub(crate) option_cap: Decimal,
    pub(crate) linear_bps: Decimal,
    pub(crate) funding_prior: Option<Decimal>,
}

/// The host side of a profile's takers other than the noise traders,
/// which the R-FULL host keeps with its own (`crate::rfull`).
pub(crate) struct TakerHost {
    signal: Vec<(SignalTaker, AgentSlot)>,
    /// Each limit taker, its slot and its armed wakeup.
    limit: Vec<(LimitTaker, AgentSlot, Option<SimTime>)>,
    parity: Vec<ParityArb>,
    relation: Vec<RelArb>,
    /// Each value agent, its slot and its observation delay.
    value: Vec<(ValueTaker, AgentSlot, SimDuration)>,
    /// The values the value agents may still observe, oldest first.
    values: VecDeque<(SimTime, Decimal)>,
    who: BTreeMap<AgentId, Who>,
    /// The latest reference price of spot (the index) and the perpetual
    /// (its mark).
    prices: BTreeMap<InstrumentId, Decimal>,
    /// The expiries listed to the relation arbitrageurs.
    expiries: BTreeSet<SimTime>,
    terms: ArbTerms,
    end: SimTime,
    /// The funding rate the relation arbitrageurs read until the first
    /// funding record (feat/arb-packages); `None` once given or without
    /// the desks' terms.
    funding_prior: Option<Decimal>,
    /// The relation arbitrageurs read the tops a package sweeps
    /// (feat/arb-packages), not the best levels alone.
    sweep: bool,
    /// The last funding rate and its mark, for a relation arbitrageur that
    /// starts while the run goes on (ADR 0033).
    funding: Option<(Decimal, Decimal)>,
    /// Takers a change stopped: nothing reaches them.
    off: BTreeSet<AgentId>,
    /// What those a change replaced had done.
    past: TakerCounts,
    /// The dated books listed and not settled, which every parity
    /// arbitrageur's feed follows, and the linear ones, for the relation
    /// arbitrageurs.
    dated: BTreeSet<InstrumentId>,
    linear: BTreeSet<InstrumentId>,
    /// The place of the delivery being handled.
    now: Place,
    /// The books the arbitrageurs of a fixed latency share.
    shared: Vec<Shared>,
    /// The messages of the dated books so far, and of the linear ones.
    sent: [u64; 2],
    /// The last `ParityArb::alike` given.
    alikes: u64,
    /// What the last parity arbitrageur to look worked out.
    known: Option<LastLook>,
    /// The last discount read: its instant, its expiry and its value.
    discount: Option<(SimTime, SimTime, Decimal)>,
}

/// What a parity arbitrageur worked out at its look.
struct LastLook {
    alike: u64,
    /// The books it read ([`Replica::version`]).
    books: Option<(usize, u64)>,
    known: Known,
}

/// What a taker that starts while the run goes on needs of it (ADR 0033).
pub(crate) struct Seat<'a> {
    pub(crate) agent: AgentId,
    /// Of its own streams.
    pub(crate) seed: u64,
    pub(crate) inbound: SimDuration,
    pub(crate) rate: Option<u32>,
    /// The positions of its account in lots.
    pub(crate) nets: &'a [(InstrumentId, i64, Decimal)],
    /// The run's feed 0.
    pub(crate) feed: &'a Feed,
    /// Every instrument listed and not retired for the takers.
    pub(crate) live: &'a [ValidatedSpec],
    pub(crate) funding: SimDuration,
}

impl TakerHost {
    /// The takers of `profile` in run `seed`: the signal and limit takers'
    /// orders arrive at the run's inbound latency `inbound`, each
    /// arbitrageur's at its own.
    pub(crate) fn new(
        profile: &TakerProfile,
        seed: u64,
        funding: SimDuration,
        inbound: SimDuration,
        end: SimTime,
        terms: ArbTerms,
    ) -> Self {
        let mut who = BTreeMap::new();
        let id = |first: u32, n: usize| AgentId(first + u32::try_from(n).unwrap_or(u32::MAX));
        let slot = |a: AgentId, d: xynthex_driver::agent::AgentDescriptor, l: SimDuration| {
            AgentSlot::new(a, AccountId(a.0), d, l)
        };
        let mut shared = Vec::new();
        let mut groups: Vec<(bool, SimDuration)> = Vec::new();
        let mut feed = |a: AgentId, l: LatencyModel, dated: bool| {
            let new = || {
                Feed::new(a.0, [], Conflation::EveryDelta, l, seed)
                    .expect("an every delta feed has no interval")
            };
            let LatencyModel::Fixed(d) = l else {
                return Replica::new(new());
            };
            let of = groups.iter().position(|g| *g == (dated, d));
            Replica::new(new()).sharing(of.unwrap_or_else(|| {
                groups.push((dated, d));
                shared.push(Shared::new(new()));
                shared.len() - 1
            }))
        };
        let signal = profile
            .signal
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let a = id(SIGNAL_FIRST, n);
                who.insert(a, Who::Signal(n));
                let t = SignalTaker::new(seed, a, *c)
                    .expect("signal taker: validated with the profile");
                let s = slot(a, t.descriptor(), inbound);
                (t, s)
            })
            .collect();
        let limit = profile
            .limit
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let a = id(LIMIT_FIRST, n);
                who.insert(a, Who::Limit(n));
                let t =
                    LimitTaker::new(seed, a, *c).expect("limit taker: validated with the profile");
                let s = slot(a, t.descriptor(), inbound);
                (t, s, None)
            })
            .collect();
        let parity = profile
            .parity
            .iter()
            .enumerate()
            .map(|(n, p)| {
                let a = id(PARITY_FIRST, n);
                who.insert(a, Who::Parity(n));
                let d = Arbitrageur::new(ArbParams {
                    tau: p.tau,
                    package: p.package,
                    deadline: p.deadline,
                    strikes: Vec::new(),
                })
                .descriptor();
                ParityArb {
                    agent: a,
                    spec: *p,
                    slot: slot(a, d, p.latency.orders),
                    feed: feed(a, p.latency.market_data, true),
                    arb: None,
                    alike: 0,
                    last: None,
                    rolls: 0,
                    scans: 0,
                }
            })
            .collect();
        let relation = profile
            .relation
            .iter()
            .enumerate()
            .map(|(n, r)| {
                let a = id(RELATION_FIRST, n);
                who.insert(a, Who::Relation(n));
                let arb = RelationArbitrageur::new(relation_params(r, funding))
                    .with_max_packages(usize::try_from(r.max_packages).unwrap_or(usize::MAX));
                let arb = if profile.arbitrage.is_some() {
                    arb.with_lot_contracts()
                } else {
                    arb
                };
                let d = arb.descriptor();
                RelArb {
                    agent: a,
                    arb,
                    slot: slot(a, d, r.latency.orders),
                    feed: feed(a, r.latency.market_data, false),
                    scan: r.scan,
                    last: None,
                    scans: 0,
                }
            })
            .collect();
        let value = profile
            .value
            .iter()
            .enumerate()
            .map(|(n, v)| {
                let a = id(VALUE_FIRST, n);
                who.insert(a, Who::Value(n));
                let t = ValueTaker::new(seed, a, v.config)
                    .expect("value agent: validated with the profile");
                let s = slot(a, t.descriptor(), inbound);
                (t, s, v.delay)
            })
            .collect();
        Self {
            signal,
            limit,
            parity,
            relation,
            value,
            values: VecDeque::new(),
            who,
            prices: BTreeMap::new(),
            expiries: BTreeSet::new(),
            terms,
            end,
            funding_prior: terms.funding_prior.filter(|_| profile.arbitrage.is_some()),
            sweep: profile.arbitrage.is_some(),
            funding: None,
            off: BTreeSet::new(),
            past: TakerCounts::default(),
            dated: BTreeSet::new(),
            linear: BTreeSet::new(),
            now: (SimTime(0), 0),
            shared,
            sent: [0; 2],
            alikes: 0,
            known: None,
            discount: None,
        }
    }

    /// The delivery at `key` is being handled.
    pub(crate) fn at(&mut self, key: OrderKey) {
        self.now = (key.t, key.ins);
    }

    /// Schedules the next look of arbitrageur `agent` at its books. Called
    /// after whatever may bring it forward. The messages that arrived are
    /// taken first: it did not look at them.
    fn look_next(&mut self, cx: &mut Cx<'_>, agent: AgentId) -> Result<(), ScheduleError> {
        let (feed, working, last, scan) = match self.who.get(&agent) {
            Some(Who::Parity(n)) => {
                let Some(p) = self.parity.get_mut(*n) else {
                    return Ok(());
                };
                let working = p.is_working();
                (&mut p.feed, working, p.last, p.spec.scan)
            }
            Some(Who::Relation(n)) => {
                let Some(r) = self.relation.get_mut(*n) else {
                    return Ok(());
                };
                (&mut r.feed, r.arb.is_working(), r.last, r.scan)
            }
            _ => return Ok(()),
        };
        if self.off.contains(&agent) {
            return Ok(());
        }
        feed.take_to(&mut self.shared, self.now);
        if let Some(place) = next_look(feed, working, last, scan)
            && feed.needs_event(place)
        {
            cx.push_delivery_reserved(place.0, Delivery::TakerFeed(agent), place.1)?;
        }
        Ok(())
    }

    /// [`Self::look_next`] of every relation arbitrageur.
    fn relations_look_next(&mut self, cx: &mut Cx<'_>) -> Result<(), ScheduleError> {
        for n in 0..self.relation.len() {
            self.look_next(cx, self.relation[n].agent)?;
        }
        Ok(())
    }

    pub(crate) fn has(&self, agent: AgentId) -> bool {
        self.who.contains_key(&agent)
    }

    /// Whether `agent` is a trend follower now, one of the start or one a
    /// change brought (QA P78).
    pub(crate) fn follows(&self, agent: AgentId) -> bool {
        matches!(self.who.get(&agent), Some(Who::Signal(n))
            if self.signal.get(*n).is_some_and(|(t, _)| t.config().signal == Signal::Momentum))
    }

    pub(crate) fn slot(&mut self, agent: AgentId) -> Option<&mut AgentSlot> {
        match self.who.get(&agent).copied()? {
            Who::Signal(n) => self.signal.get_mut(n).map(|(_, s)| s),
            Who::Limit(n) => self.limit.get_mut(n).map(|(_, s, _)| s),
            Who::Value(n) => self.value.get_mut(n).map(|(_, s, _)| s),
            Who::Parity(n) => self.parity.get_mut(n).map(|p| &mut p.slot),
            Who::Relation(n) => self.relation.get_mut(n).map(|r| &mut r.slot),
        }
    }

    /// Nothing reaches `agent` from now on.
    pub(crate) fn mute(&mut self, agent: AgentId) {
        self.off.insert(agent);
    }

    /// An arbitrageur only ends what it has under way; false for any other.
    pub(crate) fn wind_down(&mut self, agent: AgentId) -> bool {
        match self.who.get(&agent).copied() {
            Some(Who::Parity(n)) => {
                if let Some((a, _, _)) = self.parity.get_mut(n).and_then(|p| p.arb.as_mut()) {
                    a.wind_down();
                }
                true
            }
            Some(Who::Relation(n)) => {
                if let Some(r) = self.relation.get_mut(n) {
                    r.arb.wind_down();
                }
                true
            }
            _ => false,
        }
    }

    /// Whether `agent` is an arbitrageur with a package under way.
    pub(crate) fn is_working(&self, agent: AgentId) -> bool {
        match self.who.get(&agent).copied() {
            Some(Who::Parity(n)) => self
                .parity
                .get(n)
                .and_then(|p| p.arb.as_ref())
                .is_some_and(|(a, _, _)| a.is_working()),
            Some(Who::Relation(n)) => self.relation.get(n).is_some_and(|r| r.arb.is_working()),
            _ => false,
        }
    }

    /// Whether `agent` is an arbitrageur with a package under way or open: it
    /// alone knows which of its positions belong together.
    pub(crate) fn has_packages(&self, agent: AgentId) -> bool {
        self.is_working(agent)
            || matches!(self.who.get(&agent), Some(Who::Relation(n))
                if self.relation.get(*n).is_some_and(|r| !r.arb.positions().is_empty()))
    }

    /// What each arbitrageur waits for, those that are off too, by account.
    pub(crate) fn edges(&mut self) -> Vec<(u32, (Option<Decimal>, Decimal))> {
        let mut all = Vec::new();
        for (agent, who) in &self.who {
            let edge = match who {
                Who::Parity(n) => {
                    let arb = self.parity.get_mut(*n).and_then(|p| p.arb.as_mut());
                    arb.map(|(a, _, _)| a.look())
                }
                Who::Relation(n) => self.relation.get_mut(*n).map(|r| r.arb.look()),
                _ => None,
            };
            all.extend(edge.map(|e| (agent.0, e)));
        }
        all
    }

    /// The arbitrageurs, those that are off too.
    pub(crate) fn arbitrageurs(&self) -> impl Iterator<Item = AgentId> {
        let arb = |w: &Who| matches!(w, Who::Parity(_) | Who::Relation(_));
        self.who
            .iter()
            .filter(move |(_, w)| arb(w))
            .map(|(a, _)| *a)
    }

    /// Starts the taker of `spec` in the place of the one `seat` names, or
    /// after the others of its type when the run never had it. False when
    /// the one there is of another type, or `spec` is not a taker's.
    pub(crate) fn seat(&mut self, cx: &mut Cx<'_>, seat: &Seat<'_>, spec: &ActorSpec) -> bool {
        let Seat { agent, seed, .. } = *seat;
        let who = self.who.get(&agent).copied();
        let held = |i: InstrumentId| {
            let of = seat.nets.iter().find(|(n, _, _)| *n == i);
            of.map_or(0, |(_, q, _)| *q)
        };
        let slot = |d: xynthex_driver::agent::AgentDescriptor, l: SimDuration| {
            AgentSlot::new(agent, AccountId(agent.0), d, l)
        };
        match (spec, who) {
            (ActorSpec::Signal(c), None | Some(Who::Signal(_))) => {
                let Ok(t) = SignalTaker::new(seed, agent, *c) else {
                    return false;
                };
                let t = t.with_position(held(c.instrument));
                let s = slot(t.descriptor(), seat.inbound);
                self.seat_signal(agent, t, s);
            }
            (ActorSpec::Limit(c), None | Some(Who::Limit(_))) => {
                let Ok(t) = LimitTaker::new(seed, agent, *c) else {
                    return false;
                };
                let mut t = t.with_position(held(c.instrument));
                t.set_rate(seat.rate);
                let n = if let Some(Who::Limit(n)) = who {
                    self.limit[n].2 = None;
                    let gone = std::mem::replace(&mut self.limit[n].0, t);
                    self.past.limit(&gone);
                    n
                } else {
                    let s = slot(t.descriptor(), seat.inbound);
                    self.who.insert(agent, Who::Limit(self.limit.len()));
                    self.limit.push((t, s, None));
                    self.limit.len() - 1
                };
                let (t, s, _) = &mut self.limit[n];
                t.on_start(&mut AgentApi::new(s, cx));
                let _ = self.arm(cx, n);
            }
            (ActorSpec::Value(v), None | Some(Who::Value(_))) => {
                let Ok(t) = ValueTaker::new(seed, agent, v.config) else {
                    return false;
                };
                let t = t.with_position(held(v.config.instrument));
                let n = if let Some(Who::Value(n)) = who {
                    self.value[n].2 = v.delay;
                    let gone = std::mem::replace(&mut self.value[n].0, t);
                    self.past.value(&gone);
                    n
                } else {
                    let s = slot(t.descriptor(), seat.inbound);
                    self.who.insert(agent, Who::Value(self.value.len()));
                    self.value.push((t, s, v.delay));
                    self.value.len() - 1
                };
                let (t, s, _) = &mut self.value[n];
                t.on_start(&mut AgentApi::new(s, cx));
                let _ = self.arm_value(cx, n);
            }
            (ActorSpec::Parity(p), None | Some(Who::Parity(_))) => {
                if let Some(Who::Parity(n)) = who {
                    let old = &mut self.parity[n];
                    if let Some((gone, _, _)) = old.arb.take() {
                        self.past.parity(&gone);
                    }
                    (old.spec, old.last) = (*p, None);
                    old.slot.inbound = p.latency.orders;
                    let latency = p.latency.market_data;
                    old.feed.take_to(&mut self.shared, self.now);
                    old.feed.set_latency(&self.shared, agent.0, latency, seed);
                } else {
                    let d = Arbitrageur::new(ArbParams {
                        tau: p.tau,
                        package: p.package,
                        deadline: p.deadline,
                        strikes: Vec::new(),
                    })
                    .descriptor();
                    let ids = self.dated.iter().copied();
                    let feed = seat.feed.fork(agent.0, ids, p.latency.market_data, seed);
                    self.who.insert(agent, Who::Parity(self.parity.len()));
                    self.parity.push(ParityArb {
                        agent,
                        spec: *p,
                        slot: slot(d, p.latency.orders),
                        feed: Replica::new(feed),
                        alike: 0,
                        arb: None,
                        last: None,
                        rolls: 0,
                        scans: 0,
                    });
                }
                self.off.remove(&agent);
                self.follow(seat.live);
            }
            (ActorSpec::Relation(r), None | Some(Who::Relation(_))) => {
                self.seat_relation(cx, seat, r, who);
            }
            _ => return false,
        }
        self.off.remove(&agent);
        // A refusal is of a run at the end of its time, which ends.
        let _ = self.look_next(cx, agent);
        true
    }

    /// Puts `t` in the place of `agent`, or after the others.
    fn seat_signal(&mut self, agent: AgentId, t: SignalTaker, slot: AgentSlot) {
        if let Some(Who::Signal(n)) = self.who.get(&agent).copied() {
            let gone = std::mem::replace(&mut self.signal[n].0, t);
            self.past.signal(&gone);
        } else {
            self.who.insert(agent, Who::Signal(self.signal.len()));
            self.signal.push((t, slot));
        }
    }

    fn seat_relation(
        &mut self,
        cx: &mut Cx<'_>,
        seat: &Seat<'_>,
        r: &RelationSpec,
        who: Option<Who>,
    ) {
        let Seat { agent, seed, .. } = *seat;
        let most = usize::try_from(r.max_packages).unwrap_or(usize::MAX);
        let mut arb =
            RelationArbitrageur::new(relation_params(r, seat.funding)).with_max_packages(most);
        if self.sweep {
            arb = arb.with_lot_contracts();
        }
        let linear = |s: &&ValidatedSpec| !matches!(s.spec().kind, InstrumentKind::Option { .. });
        let n = if let Some(Who::Relation(n)) = who {
            let old = &mut self.relation[n];
            let gone = std::mem::replace(&mut old.arb, arb);
            self.past.relation(&gone);
            (old.scan, old.last) = (r.scan, None);
            old.slot.inbound = r.latency.orders;
            old.feed.take_to(&mut self.shared, self.now);
            old.feed
                .set_latency(&self.shared, agent.0, r.latency.market_data, seed);
            n
        } else {
            let ids = self.linear.iter().copied();
            let feed = seat.feed.fork(agent.0, ids, r.latency.market_data, seed);
            let d = arb.descriptor();
            self.who.insert(agent, Who::Relation(self.relation.len()));
            self.relation.push(RelArb {
                agent,
                arb,
                slot: AgentSlot::new(agent, AccountId(agent.0), d, r.latency.orders),
                feed: Replica::new(feed),
                scan: r.scan,
                last: None,
                scans: 0,
            });
            self.relation.len() - 1
        };
        let prior = self.terms.funding_prior.filter(|_| self.sweep);
        let mark = self.prices.get(&crate::rfull::PERP).copied();
        let funding = self.funding.or_else(|| Some((prior?, mark?)));
        let now = cx.now();
        for spec in seat.live.iter().filter(linear) {
            if let Some(d) = spec.spec().dated.filter(|d| d.expiry > now) {
                self.expiries.insert(d.expiry);
            }
        }
        let a = &mut self.relation[n];
        let listed = seat
            .live
            .iter()
            .filter(linear)
            .map(|spec| RelEvent::Listed {
                spec: spec.clone(),
                taker_bps: self.terms.linear_bps,
            });
        let funding = funding.map(|(rate, mark)| RelEvent::Funding { rate, mark });
        for event in listed.chain(funding) {
            a.arb.on_event(&mut AgentApi::new(&mut a.slot, cx), &event);
        }
    }

    /// True if it has a value agent, which reads the value.
    pub(crate) fn wants_value(&self) -> bool {
        !self.value.is_empty()
    }

    /// The value of XYZ at `t`, the index without the order flow's impact
    /// (ADR 0029), kept for the longest delay.
    pub(crate) fn value(&mut self, t: SimTime, value: Decimal) {
        self.values.push_back((t, value));
        // The entry in force `MAX_DELAY` ago stays.
        while self
            .values
            .get(1)
            .is_some_and(|(next, _)| next.0.saturating_add(MAX_DELAY.0) <= t.0)
        {
            self.values.pop_front();
        }
    }

    /// Arms value agent `n`'s wakeup at its next arrival.
    fn arm_value(&self, cx: &mut Cx<'_>, n: usize) -> Result<(), ScheduleError> {
        if let Some((t, _, _)) = self.value.get(n)
            && let Some(at) = t.next_arrival().filter(|at| *at <= self.end)
        {
            cx.push_timer(at, Delivery::Wake(t.agent()))?;
        }
        Ok(())
    }

    /// True if it has a relation arbitrageur, which reads the funding
    /// records.
    pub(crate) fn wants_funding(&self) -> bool {
        !self.relation.is_empty()
    }

    /// The outputs of one input at `t`: each arbitrageur's feed follows the
    /// books just listed (the parity ones every dated book, the relation
    /// ones every linear book), takes the deltas, then drops the books
    /// just settled. Each message waits in the replica for its own latency,
    /// and is an event if its arbitrageur looks then.
    pub(crate) fn on_outputs(
        &mut self,
        cx: &mut Route<'_>,
        orders: &[CoreOutput],
        listed: &[ValidatedSpec],
        expired: &[InstrumentId],
    ) -> Result<(), ScheduleError> {
        let t = cx.now();
        let overflow = || ScheduleError::TimeExhausted { now: t };
        for spec in listed {
            let s = spec.spec();
            if s.dated.is_some() {
                self.dated.insert(s.id);
            }
            if !matches!(s.kind, InstrumentKind::Option { .. }) {
                self.linear.insert(s.id);
            }
        }
        let message = |of: &BTreeSet<InstrumentId>| {
            let deltas: Vec<_> = orders
                .iter()
                .filter_map(|o| match o {
                    CoreOutput::Level(d) if of.contains(&d.instrument) => Some(*d),
                    _ => None,
                })
                .collect();
            (!deltas.is_empty()).then(|| Arc::new(FeedMessage::Deltas(deltas)))
        };
        if !self.parity.is_empty()
            && let Some(m) = message(&self.dated)
        {
            self.sent[0] += 1;
            let m = (self.sent[0], &m);
            for p in &mut self.parity {
                let place = p.feed.send(&mut self.shared, t, cx.reserve_ins()?, m);
                let place = place.map_err(|_| overflow())?;
                if !self.off.contains(&p.agent)
                    && (p.is_working() || due(p.last, p.spec.scan, place.0))
                    && p.feed.needs_event(place)
                {
                    cx.push_delivery_reserved(place.0, Delivery::TakerFeed(p.agent), place.1)?;
                }
            }
        }
        if !self.relation.is_empty()
            && let Some(m) = message(&self.linear)
        {
            self.sent[1] += 1;
            let m = (self.sent[1], &m);
            for r in &mut self.relation {
                let place = r.feed.send(&mut self.shared, t, cx.reserve_ins()?, m);
                let place = place.map_err(|_| overflow())?;
                if !self.off.contains(&r.agent)
                    && (r.arb.is_working() || due(r.last, r.scan, place.0))
                    && r.feed.needs_event(place)
                {
                    cx.push_delivery_reserved(place.0, Delivery::TakerFeed(r.agent), place.1)?;
                }
            }
        }
        for id in expired {
            self.dated.remove(id);
            self.linear.remove(id);
        }
        Ok(())
    }

    /// Arms limit taker `n`'s wakeup at its `next_wake()`, unless an
    /// earlier one is armed.
    fn arm(&mut self, cx: &mut Cx<'_>, n: usize) -> Result<(), ScheduleError> {
        let end = self.end;
        let Some((t, _, armed)) = self.limit.get_mut(n) else {
            return Ok(());
        };
        let Some(at) = t.next_wake() else {
            return Ok(());
        };
        let now = cx.now();
        let at = SimTime(at.0.max(now.0));
        if at <= end && armed.is_none_or(|a| at < a) {
            cx.push_timer(at, Delivery::Wake(t.agent()))?;
            *armed = Some(at);
        }
        Ok(())
    }

    /// At the run's start: the limit takers draw their first arrival, at
    /// `rate` (the market's activity, thousandths of their base rate;
    /// `None` without one).
    pub(crate) fn start(
        &mut self,
        cx: &mut Cx<'_>,
        rate: Option<u32>,
    ) -> Result<(), ScheduleError> {
        for n in 0..self.limit.len() {
            if let Some((t, slot, _)) = self.limit.get_mut(n) {
                t.set_rate(rate);
                t.on_start(&mut AgentApi::new(slot, cx));
            }
            self.arm(cx, n)?;
        }
        for n in 0..self.value.len() {
            if let Some((t, slot, _)) = self.value.get_mut(n) {
                t.on_start(&mut AgentApi::new(slot, cx));
            }
            self.arm_value(cx, n)?;
        }
        Ok(())
    }

    /// Instruments listed: the linear ones to the relation arbitrageurs;
    /// then every parity arbitrageur checks its chain against `live`, the
    /// listed instruments not retired for the takers.
    pub(crate) fn listed(
        &mut self,
        cx: &mut Cx<'_>,
        specs: &[ValidatedSpec],
        live: &[ValidatedSpec],
    ) {
        for spec in specs {
            if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
                continue;
            }
            if let Some(d) = spec.spec().dated {
                self.expiries.insert(d.expiry);
            }
            let off = &self.off;
            let on = |r: &&mut RelArb| !off.contains(&r.agent);
            for r in self.relation.iter_mut().filter(on) {
                r.arb.on_event(
                    &mut AgentApi::new(&mut r.slot, cx),
                    &RelEvent::Listed {
                        spec: spec.clone(),
                        taker_bps: self.terms.linear_bps,
                    },
                );
            }
        }
        self.follow(live);
    }

    /// Each parity arbitrageur on the chain of its rank among the live
    /// futures: kept while its own chain is live, moved otherwise.
    pub(crate) fn follow(&mut self, live: &[ValidatedSpec]) {
        let mut futures: Vec<&ValidatedSpec> = live
            .iter()
            .filter(|s| s.spec().kind == InstrumentKind::Future)
            .collect();
        futures.sort_by_key(|s| s.spec().dated.map(|d| d.expiry));
        for n in 0..self.parity.len() {
            let (before, rest) = self.parity.split_at_mut(n);
            let Some((p, after)) = rest.split_first_mut() else {
                continue;
            };
            if self.off.contains(&p.agent) {
                continue;
            }
            if let Some((_, expiry, _)) = &p.arb
                && futures
                    .iter()
                    .any(|f| f.spec().dated.is_some_and(|d| d.expiry == *expiry))
            {
                continue;
            }
            let Some(fut) = futures.get(usize::from(p.spec.rank)) else {
                continue;
            };
            let Some(expiry) = fut.spec().dated.map(|d| d.expiry) else {
                continue;
            };
            let (strikes, ids) = crate::rfull::chain_terms(
                live,
                fut,
                self.terms.option_bps,
                self.terms.future_bps,
                self.terms.option_cap,
            );
            match p.arb.take() {
                Some((mut a, _, _)) => {
                    a.roll(strikes);
                    p.rolls += 1;
                    p.arb = Some((a, expiry, ids));
                }
                None => {
                    let a = Arbitrageur::new(ArbParams {
                        tau: p.spec.tau,
                        package: p.spec.package,
                        deadline: p.spec.deadline,
                        strikes,
                    })
                    .with_max_packages(p.spec.max_packages);
                    p.arb = Some((a, expiry, ids));
                }
            }
            let mut others = before.iter().chain(after.iter());
            let like = others.find(|o| match (&o.arb, &p.arb) {
                (Some((a, e, _)), Some((b, f, _))) => e == f && a.is_like(b),
                _ => false,
            });
            p.alike = like.map_or_else(
                || {
                    self.alikes += 1;
                    self.alikes
                },
                |o| o.alike,
            );
        }
    }

    /// Settled (or retired for the makers) instruments, to the relation
    /// arbitrageurs.
    pub(crate) fn expired(
        &mut self,
        cx: &mut Cx<'_>,
        ids: &[InstrumentId],
    ) -> Result<(), ScheduleError> {
        let now = cx.now();
        self.expiries.retain(|e| *e > now);
        for id in ids {
            let off = &self.off;
            let on = |r: &&mut RelArb| !off.contains(&r.agent);
            for r in self.relation.iter_mut().filter(on) {
                r.arb
                    .on_event(&mut AgentApi::new(&mut r.slot, cx), &RelEvent::Expired(*id));
            }
        }
        self.relations_look_next(cx)
    }

    /// One step's marks and index: the reference prices, then each signal
    /// taker's price and each value agent's observation.
    pub(crate) fn marks(&mut self, cx: &mut Cx<'_>, marks: &[MarkEvent], index: Decimal) {
        self.prices.insert(SPOT, index);
        for m in marks {
            if m.instrument == crate::rfull::PERP {
                self.prices.insert(m.instrument, m.value);
                if let Some(rate) = self.funding_prior.take() {
                    self.funding = Some((rate, m.value));
                    for r in &mut self.relation {
                        r.arb.on_event(
                            &mut AgentApi::new(&mut r.slot, cx),
                            &RelEvent::Funding {
                                rate,
                                mark: m.value,
                            },
                        );
                    }
                }
            }
        }
        for (t, slot) in &mut self.signal {
            if self.off.contains(&slot.agent) {
                continue;
            }
            if let Some(p) = self.prices.get(&t.config().instrument) {
                t.on_event(&mut AgentApi::new(slot, cx), &SignalEvent::Price(*p));
            }
        }
        let now = cx.now();
        for (t, slot, delay) in &mut self.value {
            if self.off.contains(&slot.agent) {
                continue;
            }
            let seen = self
                .values
                .iter()
                .rev()
                .find(|(at, _)| at.0.saturating_add(delay.0) <= now.0);
            if let Some((_, v)) = seen {
                t.on_event(&mut AgentApi::new(slot, cx), &ValueEvent::Value(*v));
            }
        }
    }

    /// A delivery of `agent`'s own feed: its replica takes it, with those
    /// before it, then the tops go to the arbitrageur if it works a package
    /// or its scan is due. Schedules its next look.
    pub(crate) fn feed(
        &mut self,
        cx: &mut Cx<'_>,
        agent: AgentId,
        index: Decimal,
    ) -> Result<(), ScheduleError> {
        self.look(cx, agent, index);
        self.look_next(cx, agent)
    }

    fn look(&mut self, cx: &mut Cx<'_>, agent: AgentId, index: Decimal) {
        let now = cx.now();
        let top = |feed: &Feed, i: InstrumentId| {
            let t = feed.top(i);
            BookTop {
                bid: t.bid,
                ask: t.ask,
            }
        };
        match self.who.get(&agent).copied() {
            Some(Who::Parity(n)) => {
                let Some(p) = self.parity.get_mut(n) else {
                    return;
                };
                debug_assert!(
                    self.off.contains(&agent)
                        || p.feed
                            .passed(self.now)
                            .all(|t| !due(p.last, p.spec.scan, t)),
                    "a look was missed"
                );
                p.feed.arrived(&mut self.shared, self.now);
                if self.off.contains(&agent) {
                    return;
                }
                let Some((a, expiry, ids)) = &mut p.arb else {
                    return;
                };
                if *expiry <= now || !(a.is_working() || due(p.last, p.spec.scan, now)) {
                    return;
                }
                p.last = Some(now);
                p.scans += 1;
                let discount = match self.discount {
                    Some((t, e, d)) if (t, e) == (now, *expiry) => d,
                    _ => crate::rfull::discount(now, *expiry),
                };
                self.discount = Some((now, *expiry, discount));
                // Most of them have the same strikes and terms, and look at
                // the same books at the same instant.
                let version = p.feed.version(&self.shared);
                let alike = self.known.as_mut().filter(|k| k.alike == p.alike);
                if let Some(k) = &alike {
                    if version.is_some()
                        && k.books == version
                        && a.has_nothing_as(&k.known, now, discount, index)
                    {
                        debug_assert!(
                            {
                                let books = p.feed.books(&self.shared);
                                let tops = ids.iter().map(|i| (*i, top(books, *i))).collect();
                                !a.pays(now, &tops, discount, index)
                            },
                            "a look skipped had a package"
                        );
                        return;
                    }
                    a.learn(&k.known);
                }
                let books = p.feed.books(&self.shared);
                let event = ArbEvent::Market {
                    t: now,
                    tops: ids.iter().map(|i| (*i, top(books, *i))).collect(),
                    discount,
                    index,
                };
                a.on_event(&mut AgentApi::new(&mut p.slot, cx), &event);
                if let Some(k) = alike {
                    k.books = version;
                    a.teach(&mut k.known);
                } else {
                    self.known = Some(LastLook {
                        alike: p.alike,
                        books: version,
                        known: a.known(),
                    });
                }
            }
            Some(Who::Relation(n)) => {
                let Some(r) = self.relation.get_mut(n) else {
                    return;
                };
                debug_assert!(
                    self.off.contains(&agent)
                        || r.feed.passed(self.now).all(|t| !due(r.last, r.scan, t)),
                    "a look was missed"
                );
                r.feed.arrived(&mut self.shared, self.now);
                if self.off.contains(&agent) {
                    return;
                }
                if !(r.arb.is_working() || due(r.last, r.scan, now)) {
                    return;
                }
                r.last = Some(now);
                r.scans += 1;
                let discounts = self
                    .expiries
                    .iter()
                    .filter(|e| **e > now)
                    .map(|e| (*e, crate::rfull::discount(now, *e)))
                    .collect();
                let tops = r
                    .arb
                    .universe()
                    .into_iter()
                    .map(|i| {
                        let book = if self.sweep {
                            sweep(
                                r.feed.books(&self.shared),
                                i,
                                r.arb.package_lots(i).unwrap_or(1),
                            )
                        } else {
                            top(r.feed.books(&self.shared), i)
                        };
                        (i, book)
                    })
                    .collect();
                r.arb.on_event(
                    &mut AgentApi::new(&mut r.slot, cx),
                    &RelEvent::Market {
                        t: now,
                        tops,
                        discounts,
                        index,
                    },
                );
            }
            _ => {}
        }
    }

    /// A published funding record, to the relation arbitrageurs.
    pub(crate) fn funding(
        &mut self,
        cx: &mut Cx<'_>,
        rate: Decimal,
        mark: Decimal,
    ) -> Result<(), ScheduleError> {
        self.funding_prior = None;
        self.funding = Some((rate, mark));
        for r in &mut self.relation {
            if self.off.contains(&r.agent) {
                continue;
            }
            r.arb.on_event(
                &mut AgentApi::new(&mut r.slot, cx),
                &RelEvent::Funding { rate, mark },
            );
        }
        self.relations_look_next(cx)
    }

    /// An execution report of `agent`; false if it is not one of these
    /// takers.
    pub(crate) fn report(
        &mut self,
        cx: &mut Cx<'_>,
        agent: AgentId,
        report: CoreOutput,
    ) -> Result<bool, ScheduleError> {
        match self.who.get(&agent).copied() {
            Some(Who::Signal(n)) => {
                if let Some((t, slot)) = self.signal.get_mut(n) {
                    t.on_event(&mut AgentApi::new(slot, cx), &SignalEvent::Report(report));
                }
            }
            Some(Who::Limit(n)) => {
                if let Some((t, slot, _)) = self.limit.get_mut(n) {
                    t.on_event(&mut AgentApi::new(slot, cx), &LimitEvent::Report(report));
                }
                self.arm(cx, n)?;
            }
            Some(Who::Parity(n)) => {
                if let Some(p) = self.parity.get_mut(n)
                    && let Some((a, _, _)) = &mut p.arb
                {
                    a.on_event(
                        &mut AgentApi::new(&mut p.slot, cx),
                        &ArbEvent::Report(report),
                    );
                }
                self.look_next(cx, agent)?;
            }
            Some(Who::Relation(n)) => {
                if let Some(r) = self.relation.get_mut(n) {
                    r.arb.on_event(
                        &mut AgentApi::new(&mut r.slot, cx),
                        &RelEvent::Report(report),
                    );
                }
                self.look_next(cx, agent)?;
            }
            Some(Who::Value(n)) => {
                if let Some((t, slot, _)) = self.value.get_mut(n) {
                    t.on_event(&mut AgentApi::new(slot, cx), &ValueEvent::Report(report));
                }
            }
            None => return Ok(false),
        }
        Ok(true)
    }

    /// A wakeup of `agent`, a limit taker or a value agent, with the top of
    /// its book on
    /// `feed` (the run's feed 0) and the market's activity `rate` its next
    /// gap is drawn at; false if it is not one.
    pub(crate) fn wake(
        &mut self,
        cx: &mut Cx<'_>,
        agent: AgentId,
        feed: &Feed,
        rate: Option<u32>,
    ) -> Result<bool, ScheduleError> {
        if self.off.contains(&agent) {
            return Ok(true);
        }
        let n = match self.who.get(&agent).copied() {
            Some(Who::Limit(n)) => n,
            // A wake of the one that was there before a change.
            Some(Who::Value(n))
                if self
                    .value
                    .get(n)
                    .is_some_and(|(t, _, _)| t.next_arrival() != Some(cx.now())) =>
            {
                return Ok(true);
            }
            Some(Who::Value(n)) => {
                if let Some((t, slot, _)) = self.value.get_mut(n) {
                    let top = feed.top(t.config().instrument);
                    let top = BookTop {
                        bid: top.bid,
                        ask: top.ask,
                    };
                    t.on_event(&mut AgentApi::new(slot, cx), &ValueEvent::Wake(top));
                }
                self.arm_value(cx, n)?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        if let Some((t, slot, armed)) = self.limit.get_mut(n) {
            *armed = None;
            t.set_rate(rate);
            let i = t.config().instrument;
            let top = feed.top(i);
            let event = LimitEvent::Wake {
                top: BookTop {
                    bid: top.bid,
                    ask: top.ask,
                },
                reference: self.prices.get(&i).copied(),
            };
            t.on_event(&mut AgentApi::new(slot, cx), &event);
        }
        self.arm(cx, n)?;
        Ok(true)
    }

    /// The packages its arbitrageurs have started, and those executed.
    pub(crate) fn packages(&self) -> (u64, u64) {
        let c = self.counts();
        (
            c.parity_started + c.relation_started,
            c.parity_executed + c.relation_executed,
        )
    }

    /// The counts of the run so far.
    pub(crate) fn counts(&self) -> TakerCounts {
        let mut c = self.past;
        for (t, _) in &self.signal {
            c.signal(t);
        }
        for (t, _, _) in &self.limit {
            c.limit(t);
        }
        for (t, _, _) in &self.value {
            c.value(t);
        }
        for p in &self.parity {
            c.parity_rolls += p.rolls;
            c.parity_scans += p.scans;
            if let Some((a, _, _)) = &p.arb {
                c.parity(a);
            }
        }
        for r in &self.relation {
            c.relation_scans += r.scans;
            c.relation(&r.arb);
        }
        c
    }
}
