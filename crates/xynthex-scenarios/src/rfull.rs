//! R-FULL (XM3-18, CORE 14 B4): the full listing on the real calendar, with
//! the B4 agents, through the dispatch loop and the real tape writer.
//!
//! - **Instruments:** `lifecycle.listing = grid` at `t_0`: spot, five
//!   futures, the perpetual and eight chains of 40 strikes, 647 books
//!   (ECON 3.6, 3.9). The start is chosen so that no expiry falls in the
//!   warm-up or the measured hour: B4 has no roll (CORE 14).
//! - **Agents:** one linear market maker per linear book
//!   ([`LinearMmConfig::per_book`] with five futures) and, with a market
//!   profile that has a roster ([`MarketProfile::ACTIVE`] in the `serve`
//!   presets, [`MarketProfile::LAYERED`]), several more on each ([`extra_makers`]), `options_mms` options
//!   market makers on every series, 50 Poisson noise traders on every
//!   instrument listed at `t_0`, and one parity arbitrageur on the chain of
//!   the second future. The `serve` presets `seconds` and `short` replace
//!   the noise traders with a taker population ([`RFullConfig::takers`],
//!   [`crate::takers`]): 52 noise traders each with its own rate, sizes,
//!   bias and books, momentum, mean reverting and limit order takers, and
//!   parity and relation arbitrageurs with their own latencies, in place of
//!   the parity arbitrageur above.
//! - **Host rules** (the coordinator's notes for XM3-18):
//!   1. a step's marks reach the agents before its fundamental: one
//!      delivery carries both, marks first;
//!   2. the fundamental an agent sees is the published index (CORE 2.4),
//!      never the latent process;
//!   3. a futures maker binds to its rank at the initial listing and keeps
//!      that instrument until it expires (the maker's own rule);
//!   4. fills at the options maker's floor price are counted apart;
//!   5. each noise trader is woken exactly at its `next_arrival()`, so its
//!      `late` counter stays 0.
//!   6. with a requote interval below the option mark interval (1 s),
//!      each options maker is also woken at its `next_requote()`
//!      (XM3-16b). The index still reaches it with the marks, so a timer
//!      requote reads the latest delivered marks and index: it moves
//!      orders only with `requote_refresh`, which replaces every resting
//!      order at each requote. Between two marks the index it reads is the
//!      last one published (`index_interval` 1 s), not a fresher one.
//!
//! The index source is `fundamental` (`I_t = S_t`, ECON 4): the published
//! index follows the GBM-with-jumps process of R-M2 from `S_0 = 1000`, and
//! it is the only fundamental the agents see (host rule 2).
//!
//! Every input is written to the real tape writer (inputs, outputs hashed,
//! journal entries), with counting sinks, so B4 pays the tape cost and
//! reports the tape bytes per simulated second without keeping them.

mod changes;

use crate::gate::RelationReport;
use crate::live::Arrival;
use crate::rm2::{Control, FUNDAMENTAL_STREAM, MAX_HORIZON, Out, constants, fundamental_params};
use crate::run_files::{Entry, input_bytes};
use crate::stable::Stable;
use rust_decimal::MathematicalOps;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;
use xynthex_agents::arbitrageur::{
    ArbEvent, ArbParams, Arbitrageur, BookTop, LegTerms, StrikeTerms,
};
use xynthex_agents::linear_mm::{LinearMarketMaker, LinearMmConfig, LmmEvent};
use xynthex_agents::market_maker::Ladder;
use xynthex_agents::noise_trader::{NoiseConfig, NoiseEvent, NoiseTrader, population};
use xynthex_agents::options_mm::{OmmEvent, OptionsMarketMaker, OptionsMmConfig};
use xynthex_agents::relation_arb::{RelArbParams, RelEvent, Relation, RelationArbitrageur};
use xynthex_core::calendar::{Calendar, Grid, Rule, StrikeParams, days_from_civil, grid_at};
use xynthex_core::exchange::Exchange;
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::fees::FeeSchedule;
use xynthex_core::ledger::{Ledger, LedgerInput};
use xynthex_core::liquidation::{FundParams, LiquidationParams, LiquidationRecord};
use xynthex_core::listing::{GridListing, Template, grid_specs};
use xynthex_core::outputs::CoreOutput as Order;
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{FuturesBasis, MarkEvent, ReferenceEngine};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_core::scenario_margin::MarginRule;
use xynthex_core::sessions::{ExternalAccount, validate_external};
use xynthex_core::venue::{Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_driver::agent::{Agent, AgentApi, AgentSlot};
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel, ReportRouter};
use xynthex_driver::fundamental::{Feedback, FundamentalSource, LinearImpactTerm, LiveFundamental};
use xynthex_driver::scheduler::{
    AgentCx, CalendarCx, ClockMode, CoreEvent, CoreMachine, Dispatcher, EventQueue, Hooks,
    IngressClock, IngressPort, InputTape, Limits, OrderKey, RouteCx, RunResults, ScheduleError,
    Slot, SystemStep,
};
use xynthex_kernels::fundamental::GbmJumpParams;
use xynthex_tape::InputHeader;
use xynthex_tape::writer::{Sink, TapeWriter};
use xynthex_types::xenc::to_bytes;
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, Lots, OptionRight, Seq, SimDuration, SimTime, Ticks, ValidatedSpec,
};

const SEC: SimDuration = SimDuration(1_000_000_000);
const MIN: SimDuration = SimDuration(60_000_000_000);
const HOUR: SimDuration = SimDuration(3_600_000_000_000);

/// Books listed at `t_0`: 1 spot, 5 futures, 1 perpetual, 8 x 40 x 2.
pub const BOOKS: u32 = 647;
/// The perpetual's id in the ECON 3.1 order.
pub const PERP: InstrumentId = InstrumentId(6);

/// The decision offset of the library rows (XM6-27), the value of
/// [`RFullControlled::decision_offset`] for every benchmark slot. The marks
/// fall on the whole seconds and the linear makers of a library row (one a
/// book, no roster) refill a side only on a
/// mark, 2 ms after it (the report latency and one more); on the mark
/// instant a decision saw the side a sweep had emptied (on jump crash, the
/// levered account's 10 lot buys at `t_0 + k + 501 ms`) as still empty. A
/// quarter second is after the refill at +2 ms and before that sweep.
pub const LIBRARY_DECISION_OFFSET: SimDuration = SimDuration(250_000_000);
/// The near future at the start: the first future of the listing (ECON
/// 3.1 ids), whose maker the noise focus skews.
pub const NEAR_FUTURE: InstrumentId = InstrumentId(1);
/// First linear maker's account and agent id.
pub const LMM_FIRST: u32 = 11;
/// The linear books of the listing at the start: the spot book, the
/// perpetual and five futures, one base maker each.
const LINEAR_BOOKS: u32 = 7;
/// First extra linear maker's account and agent id, when the market
/// profile has a roster ([`LinearMakers`]). Book `b` (the spot book 0, the
/// perpetual 1, the future of rank `r` at `2 + r`) holds the ids
/// `LMM_EXTRA_FIRST + b * MAX_BOOK_MAKERS + k` of its `k`th extra maker.
/// The range (10,001 to 10,056) is above the noise traders (1,001 up to
/// 3,000) and apart from the declared external accounts of a deployment
/// (100 to 999) and the accounts opened during runs (100,000 onwards).
pub const LMM_EXTRA_FIRST: u32 = 10_001;
/// The most extra makers of one linear book.
pub const MAX_BOOK_MAKERS: usize = 8;
/// First options maker's account and agent id.
pub const OMM_FIRST: u32 = 21;
/// The arbitrageur.
pub const ARB: u32 = 31;
/// The relation arbitrageur (XM3-17-2), when [`RFullConfig::relation_arb`]
/// is set.
pub const RELARB: u32 = 32;
/// The leveraged account of the liquidation variants (XM3-20c), when
/// [`RFullConfig::levered`] is set.
pub const LEVERED: u32 = 33;
/// The leveraged account's resting buy: 500.00 USDC, far below the market.
const LEVERED_REST_TICKS: u128 = 50_000;
/// First noise trader.
pub const NOISE_FIRST: u32 = 1_001;
/// The options makers' price floor, in ticks.
const OMM_FLOOR_TICKS: u64 = 1;
/// The interval of the published option marks of R-FULL. A requote
/// interval below it needs the options makers' timer (XM3-16b); at or
/// above it the mark deliveries reach them often enough.
const OPTION_MARKS: SimDuration = SEC;
/// Kind of an output record in the tape (as `run_files`).
pub(crate) const KIND_OUTPUT_LINE: u16 = 1;
/// Kind of a journal entry record in the tape.
const KIND_JOURNAL_ENTRY: u16 = 2;

/// The shortest options maker requote interval a run may declare: B4's
/// sweep goes down to 100 ms.
const MIN_REQUOTE: SimDuration = SimDuration(10_000_000);
/// The most resting levels a side (B4's ladder sweep uses 3).
const MAX_LADDER_LEVELS: u32 = 64;
/// The most ticks between two levels.
const MAX_LADDER_STEP: u64 = 10_000;
/// The most resting levels a side of an extra linear maker
/// ([`MakerLayout`]) and of a market maker of several books
/// ([`crate::desks`]): the deep makers of [`MarketProfile::LAYERED`] rest
/// 100. What a run can take is bounded by the orders of all its actors
/// ([`crate::roster::MAX_ORDERS`]), not by this. Apart from
/// [`MAX_LADDER_LEVELS`], which bounds the run's ladder and the base
/// makers' as before.
pub(crate) const MAX_MAKER_LEVELS: u32 = 250;
/// The largest inventory limit of an extra linear maker, in lots.
const MAX_MAKER_LIMIT: u64 = 1_000_000;
/// The most lots a level of an extra maker adds to the one before.
const MAX_MAKER_SIZE_STEP: u64 = 1_000;
/// The longest refill delay of a linear maker.
const MAX_REFILL: SimDuration = SEC;
/// The ticks of the nominal price, 1,000.00 at a tick of 0.01 (the tick of
/// every linear book and `S_0` of every preset), that
/// [`MarketProfile::validate`] measures a ladder's span against.
const NOMINAL_PRICE_TICKS: u64 = 100_000;
/// The most extra feeds (B4's sweep uses 16).
const MAX_EXTRA_FEEDS: u32 = 256;
/// The most latency agents (B4's sweep uses 50).
const MAX_LATENCY_AGENTS: u32 = 1_000;
/// The most noise traders (B4 has 50).
const MAX_NOISE_TRADERS: u32 = 2_000;

/// The length of an R-M3 calendar day.
pub const RM3_DAY: SimDuration = SimDuration(9 * SEC.0);
/// R-M3 days: 2027-03-23 to 2027-04-30 inclusive, and the first day of May
/// so the 2027-04-30 settlement and its roll are inside the run.
pub const RM3_DAYS: u64 = 40;
/// The R-M3 start, in seconds of simulated time.
const RM3_START_S: u64 = 1_000_000;

/// The relation arbitrageur of R-M3: every relation at `tau = 0`, the
/// zero baseline of a market quoted around fair (XM3-17-3), one package
/// of 0.1 XYZ.
fn rm3_relations(funding: SimDuration) -> RelArbParams {
    RelArbParams {
        tau: Decimal::ZERO,
        package: Decimal::new(1, 1),
        deadline: SimDuration(500_000_000),
        option_cap: Decimal::new(125, 3),
        funding_interval: funding,
        basis_intervals: 3,
        unwind_retries: 100,
        scan_interval: SEC,
        slippage: xynthex_agents::relation_arb::Slippage::default(),
        relations: [
            Relation::CashAndCarry,
            Relation::PerpBasis,
            Relation::Calendar,
            Relation::Synthetic,
            Relation::Box,
        ]
        .into_iter()
        .collect(),
    }
}

/// The run parameters of R-FULL. [`RFullConfig::b4`] is the CORE 14
/// workload; the sweeps change one field at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RFullConfig {
    /// Run seed.
    pub seed: u64,
    /// The start instant, on the real calendar.
    pub start: SimTime,
    /// Warm-up, not measured.
    pub warm_up: SimDuration,
    /// The measured span after the warm-up.
    pub measured: SimDuration,
    /// Fundamental step.
    pub step: SimDuration,
    /// The options makers' longest time between requotes.
    pub requote_interval: SimDuration,
    /// The options makers replace every resting order at each requote
    /// (XM3-16b); off in B4.
    pub requote_refresh: bool,
    /// The options makers' resting depth (XM3-16b), and the linear
    /// makers' when `market` is `None`; one level in B4.
    pub ladder: Ladder,
    /// Options makers.
    pub options_mms: u32,
    /// Feeds with a book replica, beyond the arbitrageur's.
    pub extra_feeds: u32,
    /// Agents with their own feed, replica and stochastic market data
    /// latency (CORE 14 sweep); they only keep the replica.
    pub latency_agents: u32,
    /// Noise traders.
    pub noise_traders: u32,
    /// The parity arbitrageur on.
    pub arbitrageur: bool,
    /// The relation arbitrageur (XM3-17). `None` in B4: its account, feed
    /// work and report routing exist only when it is set, so B4 and its
    /// baseline are unchanged.
    pub relation_arb: Option<RelArbParams>,
    /// Lets an expiry, and so a roll, fall inside the run. B4 has no roll
    /// (CORE 14), so it is off there; a run across a roll sets it, with the
    /// parity arbitrageur off ([`RFullConfig::validate`] refuses both)
    /// unless the run follows the grid ([`RFullConfig::follows_grid`]).
    /// With [`RFullConfig::funding_on_grid`] (the `serve` presets `seconds`
    /// and `short`, ADR 0025) it also lists every expiry after the start
    /// ([`RFullConfig::rolls_in_run`]).
    pub allow_roll: bool,
    /// The run calendar (ECON 3.7): the real one in B4, a declared
    /// compressed one in R-M3 (D7).
    pub calendar: Calendar,
    /// The TWAP settlement window of every dated instrument.
    pub window: SimDuration,
    /// The funding interval `H` of the perpetual.
    pub funding: SimDuration,
    /// The perpetual's premium sample interval; it divides `funding`.
    pub premium_interval: SimDuration,
    /// `S_0` and `strikes.*` (ECON 3.9): the default in B4; R-M3 refreshes
    /// once per compressed day.
    pub strikes: StrikeParams,
    /// `margin.rule` (ADR 0014 section 6): `xynthex-m2/1` in B4, R-M3 and
    /// its liquidation variants (the D4 fallback, XM3-20c).
    pub margin_rule: MarginRule,
    /// `liq.*`; `None` keeps liquidation off.
    pub liquidation: Option<LiquidationParams>,
    /// `insurance.endowment_usdc` and `adl.max_shift`.
    pub fund: Option<FundParams>,
    /// The fundamental's process (CORE 8.4; exogenous, ADR 0006): the
    /// scenario's GBM with jumps at `S_0 = 1000`, a declared jump kernel in
    /// the liquidation variants.
    pub fundamental: GbmJumpParams,
    /// The leveraged account of the liquidation variants.
    pub levered: Option<Levered>,
    /// The noise traders all trade one instrument with a buy bias: the
    /// bounded mispricing source of the relation variant (XM3-20d).
    /// `None` spreads them over every book, as in B4.
    pub noise_focus: Option<NoiseFocus>,
    /// The declared external accounts, ascending by id (XM4-07b; gateway.md
    /// 7.1). Empty in every run before R-FULL config schema 4.
    pub external: Vec<ExternalAccount>,
    /// The trigger cascade cap (XM8-15a): the most triggers one input
    /// fires. Recorded in the manifest's trigger block only when it is not
    /// [`xynthex_core::triggers::DEFAULT_CASCADE_CAP`].
    pub trigger_cap: u32,
    /// The declared external feeds (`docs/design/gateway.md` 6.2, 13.2;
    /// XM4-09): each schedules a class 4 `FeedRelease` per input that
    /// carries any of its outputs. None in R-FULL, R-M3 and B4. They never
    /// reach the core or the tape, and their `LAT_MD` streams are apart
    /// from every agent's.
    pub external_feeds: Vec<xynthex_driver::external::ExternalFeedSpec>,
    /// The library scenario (XM5-10, DES-SCEN 6.2): its fundamental
    /// schedule drives the fundamental, and its blocks go to the manifest's
    /// library extension. `None` outside the library, so every other run is
    /// unchanged.
    pub library: Option<crate::library::Library>,
    /// The fundamental's feedback, a declared run parameter (ADR 0006; ADR
    /// 0017 section 2; XM6-13). The live adapter (XM6-12) always steps the
    /// kernel with the committed `Trade` outputs of each step's window at
    /// hand; `exogenous` adds no term, so its path is that of the plain
    /// source. `linear-impact` is recorded in the manifest (R-FULL config
    /// schema [`crate::run_files::RFULL_CONFIG_SCHEMA_FEEDBACK`]) and
    /// covered by the scenario hash.
    pub feedback: Feedback,
    /// The half life of a transient feedback impact, in fundamental steps
    /// (ADR 0017 amendment, feat/liquidation-impact;
    /// [`LinearImpactTerm::with_half_life`]): each step's impact decays
    /// geometrically, half of it in this many steps. Only with
    /// `linear-impact` and a taker profile with the arbitrage desks' terms
    /// (the `serve` presets `seconds` and `short`); `None` keeps every
    /// step's impact for good, as every run recorded before. Recorded as
    /// fundamental block version
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_IMPACT`].
    pub impact_half_life: Option<u32>,
    /// The largest level, either way, of the transient impact (QA N37;
    /// [`LinearImpactTerm::with_level_cap`]), in log units with at most 9
    /// decimals: however much volume is chained, the index is at most this
    /// far from the path of the process alone. Only with a half life;
    /// `None` leaves the level unbounded, as every run recorded before.
    /// Recorded as fundamental block version
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_IMPACT_CAP`].
    pub impact_level_cap: Option<Decimal>,
    /// How the mark of a future follows the middle of its book (ADR 0035): the
    /// half life of its basis average, how far it goes from the forward and how
    /// much it moves at one mark. The perpetual keeps the rule of every run.
    /// Only in a run that [rolls in the run](RFullConfig::rolls_in_run) with a
    /// market profile, within the bounds of [`futures_basis_is_valid`]; `None`
    /// is the rule of every run recorded before. Recorded as fundamental block
    /// version [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_FAIR`].
    pub futures_basis: Option<FuturesBasis>,
    /// The controlled agents of a lockstep run (XM6-22; ADR 0016 sections
    /// 3 and 13; DES-MARL 3): agents [`CONTROLLED_FIRST`] onwards, each on
    /// its own account of the same number, endowed as every agent. `None`
    /// outside lockstep, so every other run is unchanged. An AFAP host runs
    /// them silent (no slot, no order), which is the tape of a lockstep run
    /// whose controller never submits.
    pub controlled: Option<RFullControlled>,
    /// The baseline block (XM6-17b; DES-BENCH 4 and 10.1): the controlled
    /// slots are taken by in process baseline agents of
    /// `xynthex_agents::baseline` instead of an external controller. Only
    /// with `controlled`, whose slots, accounts, decision step, latency and
    /// `think` the baselines use unchanged. `None` everywhere else, so every
    /// other run is unchanged.
    pub baselines: Option<RFullBaselines>,
    /// The market profile (XM8-26): the linear makers' depth and spread,
    /// the options makers' spread and the option mark surface, in place of
    /// the pinned B4 values, and the roster of extra linear makers. Set by
    /// the `serve` presets `seconds` and `short`
    /// ([`MarketProfile::ACTIVE`]) and, as [`MarketProfile::LAYERED`], by the
    /// execution environment; `None` everywhere else, so every
    /// other run is unchanged. Recorded in the fundamental block (schema
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET`], or
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_POPULATION`] with a
    /// roster).
    pub market: Option<MarketProfile>,
    /// The continuous market (XM9-M4; continuous market design 5, 6 and
    /// 9.3): roll aware agents, funding and premium samples on the epoch
    /// grid, a weak pull of the fundamental toward `S_0`, agent cash top
    /// ups, no horizon. `None` everywhere else, so every other run is
    /// unchanged. Recorded in the fundamental block (schema
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_CONTINUOUS`]).
    pub continuous: Option<Continuous>,
    /// Funding and premium samples on the epoch grid of their intervals
    /// (ECON 15.3: funding at 00, 08 and 16 UTC for an `H` of 8 h), as a
    /// continuous run's, for a run with a market profile that is not
    /// continuous (QA item 58): the `serve` presets `seconds` and `short`,
    /// whose runs continue the simulated clock from one to the next, so the
    /// next funding instant stays put across runs; a grid instant at the
    /// start is paid one second in ([`RFullConfig::first_funding`]), so the
    /// one a run ends on is paid by the next. `false` funds `H` after the start, as B4, R-M3, the
    /// library and every run recorded before it. Recorded as fundamental
    /// block version [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_GRID`].
    pub funding_on_grid: bool,
    /// The positions the declared external accounts carry from the
    /// previous run (ADR 0026), by symbol, set at the grid listing of
    /// `t_0`. Empty everywhere else, so every other run is unchanged.
    /// Recorded in the manifest's carry block
    /// ([`xynthex_tape::identity::SCHEMA_CARRY`]).
    pub carried: Vec<xynthex_core::venue::CarryIn>,
    /// The carried positions settled into the declared accounts' cash at
    /// the run change (ADR 0026): the run does not list their
    /// instruments. Told at the grid listing of `t_0`, so the account's
    /// settlements show them; they move no cash (it is in `external`).
    /// Empty everywhere else. Recorded in the manifest's carry block,
    /// version [`crate::run_files::CARRY_VERSION_SETTLED`].
    pub carry_settled: Vec<xynthex_core::venue::CarrySettled>,
    /// The declared accounts that start in hedge mode (ADR 0028). Empty
    /// everywhere else, so every other run is unchanged. Recorded in the
    /// manifest's carry block, version
    /// [`crate::run_files::CARRY_VERSION_HEDGE`].
    pub hedged: Vec<AccountId>,
    /// The legs those accounts carry, by symbol, beside the net positions
    /// of `carried`; recorded with them.
    pub carried_legs: Vec<xynthex_core::venue::CarryLegsIn>,
    /// The settlement windows that opened before the run's start, with
    /// the samples earlier runs fixed in them (ADR 0025 addendum), by
    /// ascending expiry: each is listed with its full window and settles
    /// at the TWAP of every sample of it. Only in a run that rolls in the
    /// run; empty everywhere else, so every other run is unchanged.
    /// Recorded in the manifest's carry block, version
    /// [`crate::run_files::CARRY_VERSION_WINDOWS`].
    pub carried_fixings: Vec<xynthex_core::reference::CarriedFixings>,
    /// The taker population (feat/takers): heterogeneous noise traders,
    /// signal and limit order takers, parity arbitrageurs on several chains
    /// and relation arbitrageurs, each with its own parameters
    /// ([`crate::takers`]). Set by the `serve` presets `seconds` and
    /// `short` ([`crate::takers::TakerProfile::active`]); `None` everywhere
    /// else, so every other run keeps B4's identical noise traders. Only in
    /// a run that [rolls in the run](RFullConfig::rolls_in_run), with
    /// `noise_traders` at most the profile's (a run with fewer, as the
    /// light test venues, has the profile's first ones; the other takers
    /// are all there). Recorded in the fundamental block
    /// (schema [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_POPULATION`]).
    pub takers: Option<crate::takers::TakerProfile>,
    /// The market makers of several books (ADR 0034), at most
    /// [`crate::desks::MAX_DESKS`]. Only beside a taker profile and a
    /// bounded impact; empty everywhere else, so every other run is
    /// unchanged. Recorded in the fundamental block (schema
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_DESKS`]).
    pub desks: Vec<crate::desks::DeskLayout>,
    /// The accounts with nothing in them that an administrator's change
    /// gives to new actors while the run goes on (ADR 0033). Only beside a
    /// taker profile; [`Reserves::NONE`] everywhere but in the hosted
    /// venue, so every other run is unchanged. Recorded in the fundamental
    /// block (schema
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_RESERVES`]).
    pub reserves: Reserves,
}

/// The reserve accounts of a run by what an actor of theirs needs
/// ([`RFullConfig::reserves`]): they start empty, and no agent trades for
/// them until an administrator adds one. Those of the arbitrageurs have
/// their fee tier, which the venue fixes at its start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reserves {
    /// Makers of one linear book; one of the futures takes five.
    pub makers: u32,
    /// Takers of every type: retail, momentum, limit, value.
    pub takers: u32,
    /// Parity and relation arbitrageurs.
    pub arbitrageurs: u32,
    /// Market makers of several books and of the options.
    pub desks: u32,
}

/// The id of the first reserve account: after every other agent's, and far
/// below the accounts from outside.
pub const RESERVE_FIRST: u32 = 12_001;

/// The most reserve accounts of a run.
pub const MAX_RESERVES: u32 = 1_000;

impl Reserves {
    /// None, as every run but those of the hosted venue.
    pub const NONE: Self = Self {
        makers: 0,
        takers: 0,
        arbitrageurs: 0,
        desks: 0,
    };

    /// Those of the hosted venue (measured in ADR 0033).
    pub const LIVE: Self = Self {
        makers: 15,
        takers: 40,
        arbitrageurs: 8,
        desks: 8,
    };

    /// All of them.
    #[must_use]
    pub const fn total(&self) -> u32 {
        self.makers
            .saturating_add(self.takers)
            .saturating_add(self.arbitrageurs)
            .saturating_add(self.desks)
    }

    /// The ids of its accounts, in order: makers, takers, arbitrageurs,
    /// desks.
    #[must_use]
    pub fn ids(&self) -> [core::ops::Range<u32>; 4] {
        let mut next = RESERVE_FIRST;
        [self.makers, self.takers, self.arbitrageurs, self.desks].map(|n| {
            let first = next;
            next = next.saturating_add(n);
            first..next
        })
    }

    /// True for one of its accounts.
    #[must_use]
    pub const fn has(&self, id: u32) -> bool {
        id >= RESERVE_FIRST && id < RESERVE_FIRST.saturating_add(self.total())
    }
}

/// The most carried settlement windows a run declares (ADR 0025
/// addendum): one expiry a day settles, so a run holds one open window.
pub const MAX_CARRIED_WINDOWS: usize = 64;

/// The most carried positions a run declares (ADR 0026): far above an
/// account's open positions, so a crafted manifest cannot make a replay
/// arbitrarily slow.
pub const MAX_CARRIED: usize = 65_536;

/// The live market's `liq.*` (feat/liquidation-impact; ADR 0014 sections 3
/// and 4.2): a slippage cap of 1 % from the mark on spot, the futures and the
/// perpetual, where the core's default is 5 % (QA P70: an account that emptied
/// a future's book for a few seconds bought the liquidations of others 5 %
/// below the mark); the 5 % stays on options, whose offers after a fall rest
/// further than 1 % from the mark; ten levels a book offered to the plan, the `MaintenanceBuffer` target (a pass closes
/// what brings the account back above maintenance with a tenth to spare, QA
/// N34; `Maintenance` until 1.2.25) and the default `largest-mm` order (XM6-19:
/// `cash-first` is refused until the margin-rs release that supports it). An
/// account with positions stays at most 30 s with a shortfall (section 5.1, QA
/// P71): then auto-deleveraging closes them, the insurance fund paying first.
pub const LIVE_LIQUIDATION: LiquidationParams = LiquidationParams {
    max_slippage: Decimal::from_parts(1, 0, 0, false, 2),
    option_max_slippage: Some(Decimal::from_parts(5, 0, 0, false, 2)),
    max_levels: 10,
    target: xynthex_core::liquidation::Target::MaintenanceBuffer,
    order: xynthex_core::liquidation::Order::LargestMm,
    bankrupt_wait: Some(SimDuration(30_000_000_000)),
};

/// The live market's insurance fund (ADR 0014 section 4; ECON 10.5): an
/// endowment of 1,000,000 USDC posted at each run's `t_0`, and the default
/// ADL price cap `adl.max_shift = 0.10`. A run is endowed afresh: the
/// fund is a run's, not an account's, so it is not carried (ADR 0026).
pub const LIVE_FUND: FundParams = FundParams {
    endowment: 1_000_000_000_000,
    max_shift: Decimal::from_parts(10, 0, 0, false, 2),
};

/// The live market's order flow impact (feat/liquidation-impact; ADR 0017
/// section 2 and its amendment): `lambda = 0.000003` log return per XYZ
/// of signed taker volume on spot, the perpetual and the dated futures, so
/// a 1,000 lot (1,000 XYZ) perpetual market order moves the index by about
/// 30 bp at once, with a cap of 2 % a step.
pub const LIVE_IMPACT: xynthex_driver::fundamental::LinearImpactParams =
    xynthex_driver::fundamental::LinearImpactParams {
        lambda: Decimal::from_parts(3, 0, 0, false, 6),
        instruments: xynthex_driver::fundamental::FeedbackKinds::DEFAULT
            .with(xynthex_driver::fundamental::FeedbackKinds::FUTURE),
        cap: Decimal::from_parts(2, 0, 0, false, 2),
    };

/// The half life of the live impact, in fundamental steps: 600 steps of
/// 100 ms, one minute.
pub const LIVE_IMPACT_HALF_LIFE: u32 = 600;

/// How the marks of the futures of the hosted market follow their books (ADR
/// 0035). Those books leave their fair price by several basis points after a
/// large order and come back in seconds: with the half life of a minute of the
/// other runs the mark is outside the best bid and ask most of the time. The
/// two limits are what one account can do with a book it has emptied.
pub const LIVE_FUTURES_BASIS: FuturesBasis = FuturesBasis {
    half_life: SimDuration(5 * SEC.0),
    max: Decimal::from_parts(5, 0, 0, false, 3),
    max_step: Decimal::from_parts(1, 0, 0, false, 4),
};

/// True for a basis rule of the futures a run declares: a half life of whole
/// seconds up to an hour, a distance above zero and up to the 5 % of every run,
/// and a step above zero and up to the distance.
#[must_use]
pub fn futures_basis_is_valid(rule: &FuturesBasis) -> bool {
    (SEC..=HOUR).contains(&rule.half_life)
        && rule.half_life.0.is_multiple_of(SEC.0)
        && rule.max <= constants().reference.fut_max_basis
        && rule.max_step > Decimal::ZERO
        && rule.max_step <= rule.max
}

/// The bound of the live impact's level (QA N37): 3 % either way, ten times
/// the move of a 1,000 lot order, so chained orders cannot carry the index
/// further and push other accounts into liquidation.
pub const LIVE_IMPACT_LEVEL_CAP: Decimal = Decimal::from_parts(3, 0, 0, false, 2);

/// The longest transient impact half life a run declares, in steps.
pub const MAX_IMPACT_HALF_LIFE: u32 = 100_000_000;

/// The settings of a continuous run (XM9-M4), declared in its manifest and
/// reported in the world status (design 13 item 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Continuous {
    /// The share of the log distance to `S_0` the fundamental closes per
    /// step (the kernel's `Pull`, design 5.2), at most 9 decimals.
    pub pull: Decimal,
    /// An agent account whose USDC falls below this (cash quanta) is topped
    /// back to its endowment, at most once a simulated day (design 9.3);
    /// its XYZ likewise below `top_up_base`. Zero turns the top up off.
    pub top_up_cash: i128,
    /// The XYZ threshold of the top up, in base quanta.
    pub top_up_base: i128,
}

/// An agent's endowment: USDC cash quanta and XYZ base quanta.
pub const AGENT_CASH: i128 = 10_000_000_000_000;
/// An agent's XYZ endowment, in base quanta.
pub const AGENT_BASE: i128 = 100_000_000;

/// The step pull of the continuous preset: a half life of 30 days at a
/// 100 ms step, `ln 2 / 25,920,000`, to 9 decimals (design 5.2).
pub const CONTINUOUS_PULL: Decimal = Decimal::from_parts(27, 0, 0, false, 9);

/// A simulated day.
pub const DAY: SimDuration = SimDuration(86_400_000_000_000);

/// The length of a continuous run declared with no length: a century, so
/// the run has no end in practice and its last instant (2127) is far
/// inside the clock and the `i64` expiry ceiling of 2262.
pub const CONTINUOUS_OPEN_DAYS: u64 = 36_500;

impl Continuous {
    /// The continuous preset's settings: the 30 day pull, a top up below
    /// half the endowment.
    pub const DEFAULT: Self = Self {
        pull: CONTINUOUS_PULL,
        top_up_cash: AGENT_CASH / 2,
        top_up_base: AGENT_BASE / 2,
    };

    /// Checks the settings.
    ///
    /// # Errors
    ///
    /// The name of the first field out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.pull < Decimal::ZERO || self.pull > Decimal::ONE || self.pull.scale() > 9 {
            return Err("continuous.pull");
        }
        if !(0..=AGENT_CASH).contains(&self.top_up_cash) {
            return Err("continuous.top_up_cash");
        }
        if !(0..=AGENT_BASE).contains(&self.top_up_base) {
            return Err("continuous.top_up_base");
        }
        Ok(())
    }
}

/// A market profile (XM8-26): what a live run shows a trader, the resting
/// depth and spreads of the makers, the option mark surface and where the
/// noise flow goes, departing from B4's pinned load figure (one level a
/// side of 10 lots on every linear book, a 0.2 % half spread, a mark
/// surface at 300 % whatever the fundamental's volatility, and the noise
/// flow spread evenly over all 647 books).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketProfile {
    /// Lots per resting order of the linear makers, per book kind.
    pub linear_size: LinearSizes,
    /// The linear makers' half spread, as a fraction of the mark.
    pub linear_half_spread: Decimal,
    /// The linear makers' resting depth.
    pub linear_ladder: Ladder,
    /// The options makers' half spread, as a fraction of the mark.
    pub options_half_spread: Decimal,
    /// The `fundamental` option mark surface (ECON 6.6).
    pub vol: xynthex_core::reference::VolSurface,
    /// The noise traders' weight of the spot book, the futures and the
    /// perpetual: each is that many times as likely to be chosen as an
    /// option. The order rate is unchanged, so this moves flow from the
    /// options to the linear books. A run with a taker profile
    /// ([`RFullConfig::takers`]) gives each noise trader its own weights
    /// instead.
    pub noise_weights: NoiseWeights,
    /// The extra linear makers of each book, beside its base maker (the
    /// one `linear_size`, `linear_half_spread` and `linear_ladder`
    /// describe); none in [`MarketProfile::LIQUID`].
    pub linear_makers: LinearMakers,
    /// How long after a fill the base linear makers requote the levels it
    /// emptied; zero waits for the next mark, as
    /// [`MarketProfile::LIQUID`]. Each extra maker has its own
    /// ([`MakerLayout::refill`]).
    pub linear_refill: SimDuration,
}

/// One extra linear maker of a market profile: its own agent and account,
/// with its own ladder, sizes, spread, skew and inventory limit, so the
/// makers of a book rest at different distances from the mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MakerLayout {
    /// Resting levels a side, `1..=250`.
    pub levels: u32,
    /// Ticks between two levels.
    pub step: u64,
    /// Lots of the nearest level.
    pub size: Lots,
    /// Lots each level adds to the one before: level `i` rests
    /// `size + i * size_step`. Zero rests `size` at every level.
    pub size_step: u64,
    /// Half spread, as a fraction of the mark.
    pub half_spread: Decimal,
    /// Skew at the inventory limit, as a fraction of the mark.
    pub skew: Decimal,
    /// Inventory limit in lots, at least the lots of one whole side and at
    /// most 1,000,000. Its account is endowed for it
    /// ([`maker_endowment`]).
    pub limit: u64,
    /// A mark moves its quotes only when it is at least this fraction
    /// away from the mark of its last requote; below `half_spread`, so a
    /// quote left behind by a maker without inventory never crosses the
    /// mark (an inventory skews its quotes through the mark with or
    /// without a threshold). Zero moves them at every mark.
    pub requote_move: Decimal,
    /// How long after a fill it requotes the levels the fill emptied, in
    /// whole milliseconds up to one second; zero waits for the next mark.
    pub refill: SimDuration,
    /// The weight of the fair price, `0..=1`, in the price it quotes around:
    /// the index with its carry to the expiry of a future, the index on the
    /// perpetual (ADR 0035). Zero quotes around the mark, which drifts with
    /// what the makers lean. Without effect on spot, whose mark is the index.
    pub fair_weight: Decimal,
    /// Lots it takes past `limit`, at the skew of the limit and no more (ADR
    /// 0035): what a flow that does not stop finds in its far levels. Its
    /// account is endowed for both. Zero stops at the limit.
    pub past_limit: u64,
}

impl MakerLayout {
    /// The padding of a [`MakerSet`].
    pub(crate) const EMPTY: Self = Self {
        levels: 0,
        step: 0,
        size: Lots(0),
        size_step: 0,
        half_spread: Decimal::ZERO,
        skew: Decimal::ZERO,
        limit: 0,
        requote_move: Decimal::ZERO,
        refill: SimDuration(0),
        fair_weight: Decimal::ZERO,
        past_limit: 0,
    };

    /// The most lots it holds: its limit and those past it.
    #[must_use]
    pub const fn most_lots(&self) -> u64 {
        self.limit.saturating_add(self.past_limit)
    }

    /// The lots of one whole side of its ladder, `None` on overflow.
    #[must_use]
    pub fn side_lots(&self) -> Option<u64> {
        let n = u64::from(self.levels);
        // sum of `size + i * size_step` for `i` in `0..n`.
        let steps = n.checked_mul(n.checked_sub(1)?)? / 2;
        self.size
            .0
            .checked_mul(n)?
            .checked_add(self.size_step.checked_mul(steps)?)
    }

    /// The ticks from its nearest level to its farthest.
    #[must_use]
    pub fn span_ticks(&self) -> u64 {
        u64::from(self.levels.saturating_sub(1)).saturating_mul(self.step)
    }

    /// Its own rules (see [`MarketProfile::validate`]).
    pub(crate) fn valid(&self) -> bool {
        self.check(|lots| lots.to_string()).is_ok()
    }

    /// Its own rules, with what breaks them and what to change in words.
    /// `amount` says lots as their owner sets them.
    pub(crate) fn check(&self, amount: impl Fn(u64) -> String) -> Result<(), String> {
        let no = |why: &str| Err(format!("the ladder: {why}"));
        let unit = |d: Decimal| d > Decimal::ZERO && d < Decimal::ONE;
        let ms = 1_000_000;
        // The fractions first: the sums below then stay far from an
        // overflow, whatever a manifest holds.
        if !unit(self.half_spread) || self.skew < Decimal::ZERO || self.skew >= Decimal::ONE {
            return no("the half spread is above 0 and below 100%, the skew from 0 to below 100%");
        }
        if !(1..=MAX_MAKER_LEVELS).contains(&self.levels) {
            return no(&format!("from 1 to {MAX_MAKER_LEVELS} levels a side"));
        }
        if !(1..=MAX_LADDER_STEP).contains(&self.step) {
            return no("the step is from 1 to 10,000 ticks");
        }
        if self.size.0 == 0 || self.size_step > MAX_MAKER_SIZE_STEP {
            return no("the size is above 0 and grows by at most 1,000 lots a level");
        }
        if self.limit > MAX_MAKER_LIMIT {
            return no("the inventory limit is at most 1,000,000 lots");
        }
        if self.most_lots() > MAX_MAKER_LIMIT {
            return no("the inventory limit and the lots past it are at most 1,000,000");
        }
        let side = self.side_lots();
        if side.is_none_or(|lots| lots > self.most_lots()) {
            let side = side.map_or_else(|| "too much".to_owned(), &amount);
            let past = if self.past_limit == 0 {
                ""
            } else {
                " with the lots past it"
            };
            return no(&format!(
                "one whole side is {side} and the inventory limit{past} {}: lower the levels or \
                 the size, or raise the limit",
                amount(self.most_lots())
            ));
        }
        if self.requote_move < Decimal::ZERO || self.requote_move >= self.half_spread {
            return no("the requote move is from 0 to below the half spread");
        }
        if self.refill > MAX_REFILL || !self.refill.0.is_multiple_of(ms) {
            return no("the refill is whole milliseconds up to 1 s");
        }
        if self.fair_weight < Decimal::ZERO || self.fair_weight > Decimal::ONE {
            return no("the weight of the fair price is from 0 to 1");
        }
        // The farthest level at the nominal price stays inside the venue's
        // price band (ADR 0027) with the maker at its inventory limit:
        // depth beyond the band is depth no order can take.
        let band = xynthex_core::exchange::PRICE_BAND;
        let nominal = Decimal::from(NOMINAL_PRICE_TICKS);
        let quotes = self.half_spread + self.skew;
        let reach = quotes + Decimal::from(self.span_ticks()) / nominal;
        if reach <= band {
            return Ok(());
        }
        let most = (band * Decimal::ONE_HUNDRED).normalize();
        if quotes > band {
            return no(&format!(
                "the half spread and the skew together are at most {most}% of the price: lower them"
            ));
        }
        // Rounded up: what is over the band never reads as the band.
        let far = ((reach * Decimal::from(10_000)).ceil() / Decimal::ONE_HUNDRED).normalize();
        let fit = ((band - quotes) * nominal / Decimal::from(self.step)).floor() + Decimal::ONE;
        no(&format!(
            "its farthest level, with the half spread and the skew, is {far}% from the price and \
             the most is {most}%: lower the levels to {fit}, or the step"
        ))
    }
}

/// The extra makers of one linear book: at most [`MAX_BOOK_MAKERS`], in
/// the order of their ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MakerSet {
    makers: [MakerLayout; MAX_BOOK_MAKERS],
    count: usize,
}

impl MakerSet {
    /// No extra maker.
    pub const NONE: Self = Self {
        makers: [MakerLayout::EMPTY; MAX_BOOK_MAKERS],
        count: 0,
    };

    /// The set of `makers`, `None` for more than [`MAX_BOOK_MAKERS`].
    #[must_use]
    pub const fn try_of(makers: &[MakerLayout]) -> Option<Self> {
        if makers.len() > MAX_BOOK_MAKERS {
            return None;
        }
        let mut set = Self::NONE;
        let mut k = 0;
        while k < makers.len() {
            set.makers[k] = makers[k];
            k += 1;
        }
        set.count = makers.len();
        Some(set)
    }

    /// The set of `makers`.
    ///
    /// # Panics
    ///
    /// For more than [`MAX_BOOK_MAKERS`]; in a constant, at compile time.
    #[must_use]
    pub const fn of(makers: &[MakerLayout]) -> Self {
        match Self::try_of(makers) {
            Some(set) => set,
            None => panic!("more than MAX_BOOK_MAKERS makers"),
        }
    }

    /// Its makers.
    #[must_use]
    pub fn as_slice(&self) -> &[MakerLayout] {
        self.makers.get(..self.count).unwrap_or(&[])
    }
}

/// The extra linear makers of a market profile, per book kind: each of the
/// five futures has the `future` set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearMakers {
    /// The spot book.
    pub spot: MakerSet,
    /// Each future.
    pub future: MakerSet,
    /// The perpetual.
    pub perpetual: MakerSet,
}

impl LinearMakers {
    /// No extra maker on any book: one maker a book.
    pub const NONE: Self = Self {
        spot: MakerSet::NONE,
        future: MakerSet::NONE,
        perpetual: MakerSet::NONE,
    };

    /// The extra makers of `book`.
    #[must_use]
    pub fn of(&self, book: xynthex_agents::linear_mm::LinearBook) -> &[MakerLayout] {
        use xynthex_agents::linear_mm::LinearBook;
        match book {
            LinearBook::Spot => self.spot.as_slice(),
            LinearBook::Future { .. } => self.future.as_slice(),
            LinearBook::Perpetual => self.perpetual.as_slice(),
        }
    }

    /// True with no extra maker.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.spot.count == 0 && self.future.count == 0 && self.perpetual.count == 0
    }
}

/// The linear makers' lots per resting order, per book kind (XM8-26). A
/// lot is 0.001 XYZ on the spot book, 0.01 XYZ on a future and 1 XYZ on
/// the perpetual, so one size for all would rest 1,000 times less on the
/// spot book than on the perpetual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearSizes {
    /// The spot book.
    pub spot: Lots,
    /// Each future.
    pub future: Lots,
    /// The perpetual.
    pub perpetual: Lots,
}

impl LinearSizes {
    /// The size of `book`.
    #[must_use]
    pub const fn of(&self, book: xynthex_agents::linear_mm::LinearBook) -> Lots {
        use xynthex_agents::linear_mm::LinearBook;
        match book {
            LinearBook::Spot => self.spot,
            LinearBook::Future { .. } => self.future,
            LinearBook::Perpetual => self.perpetual,
        }
    }
}

/// The noise traders' weights of the linear books (XM8-26), each at least
/// 1 (an option's weight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoiseWeights {
    /// The spot book.
    pub spot: u32,
    /// Each future.
    pub future: u32,
    /// The perpetual.
    pub perpetual: u32,
}

/// The largest noise weight of a book.
const MAX_NOISE_WEIGHT: u32 = 1_000;

/// `n / 10^scale` basis points, as a fraction.
const fn bp(n: u32, scale: u32) -> Decimal {
    Decimal::from_parts(n, 0, 0, false, 4 + scale)
}

/// `n` milliseconds.
const fn ms(n: u64) -> SimDuration {
    SimDuration(n * 1_000_000)
}

impl MarketProfile {
    /// A liquid market around B4's fundamental (`sigma` 0.8 with jumps,
    /// about 80 % realized).
    ///
    /// - Linear makers: ten levels a side, ten ticks apart (1 bp at
    ///   1,000), from a 1 bp half spread. Sizes by notional: 500 lots
    ///   (0.5 XYZ, about 500 USDC) a level on the spot book, 250 lots
    ///   (2.5 XYZ) on each future, 10 lots (10 XYZ) on the perpetual, so
    ///   one noise order (at most 10 lots) takes at most a level there.
    ///   Ten levels stay within the pinned inventory limit of 10,000 lots.
    /// - Options maker: a 2 % half spread.
    /// - Option surface: the at the money volatility is the fundamental's
    ///   80 % at 30 days, rising with the expiry (`beta` 0.05: about 67 %
    ///   at one day, 87 % at six months), with a put skew (`a` -0.3) and a
    ///   smile (`c` 0.1). The core's factor is in raw `ln(K/F)`, so the
    ///   long dated chains (strikes 50 to 2,000) reach `k` of -3.3; at
    ///   these values their marks stay monotone and convex in the strike
    ///   for forwards from 600 to 1,600, and the factor stays inside
    ///   `[f_min, f_max] = [0.5, 4]`, so the clamp never kinks a listed
    ///   chain.
    /// - Noise flow, at B4's order rate: weighted to the linear books
    ///   (spot 20, each future 10, the perpetual 60 to an option's 1), so
    ///   about four orders a second reach the perpetual and each option a
    ///   few a minute.
    pub const LIQUID: Self = Self {
        linear_size: LinearSizes {
            spot: Lots(500),
            future: Lots(250),
            perpetual: Lots(10),
        },
        linear_half_spread: Decimal::from_parts(1, 0, 0, false, 4),
        linear_ladder: Ladder {
            levels: 10,
            step: 10,
        },
        options_half_spread: Decimal::from_parts(2, 0, 0, false, 2),
        vol: xynthex_core::reference::VolSurface {
            sigma_base: Decimal::from_parts(8, 0, 0, false, 1),
            a: Decimal::from_parts(3, 0, 0, true, 1),
            c: Decimal::from_parts(1, 0, 0, false, 1),
            f_min: Decimal::from_parts(5, 0, 0, false, 1),
            f_max: Decimal::from_parts(4, 0, 0, false, 0),
            tau_ref: SimDuration(30 * 86_400_000_000_000),
            beta: Decimal::from_parts(5, 0, 0, false, 2),
        },
        noise_weights: NoiseWeights {
            spot: 20,
            future: 10,
            perpetual: 60,
        },
        linear_makers: LinearMakers::NONE,
        linear_refill: SimDuration(0),
    };

    /// [`MarketProfile::LIQUID`] with a roster of linear makers on every
    /// linear book, the market of the `serve` presets `seconds` and
    /// `short`. One maker a book rests about 100 lots a side on the
    /// perpetual within 1.00 USDC of the mark, which one large market
    /// order sweeps, and it rests again only at the next mark, a second
    /// later (ADR 0027). Here each book has several makers, each its own
    /// agent and account, no two alike: thin tight quotes near the mark
    /// from makers with a small inventory limit, which skew and step back
    /// early, and deep ladders further out from makers that hold up to
    /// 1,000,000 lots, which absorb a large sweep. All of them requote the
    /// levels a fill emptied a few milliseconds after it (`refill`),
    /// without waiting for the mark.
    ///
    /// The perpetual (a tick is 0.1 bp at 1,000; sizes in lots of 1 XYZ),
    /// the base maker first:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|-------:|
    /// | 10 | 10 | 10 | 0 | 1 bp | 10 bp | 10,000 | every mark | 15 ms |
    /// | 10 | 1 | 1 | 0 | 0.5 bp | 5 bp | 1,000 | every mark | 5 ms |
    /// | 20 | 3 | 3 | 0 | 2 bp | 8 bp | 2,500 | every mark | 10 ms |
    /// | 30 | 5 | 5 | 1 | 3 bp | 15 bp | 25,000 | 1.5 bp | 20 ms |
    /// | 50 | 8 | 8 | 0 | 5 bp | 20 bp | 100,000 | 2.5 bp | 50 ms |
    /// | 100 | 4 | 4 | 0 | 8 bp | 30 bp | 250,000 | 4 bp | 100 ms |
    /// | 100 | 20 | 25 | 0 | 20 bp | 50 bp | 1,000,000 | 10 bp | 250 ms |
    ///
    /// About 4,050 lots a side, 430 of them within 10 bp of the mark and
    /// the farthest level 2.2 % away, inside the 5 % price band.
    ///
    /// The spot book (lots of 0.001 XYZ), the base maker first:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|-------:|
    /// | 10 | 10 | 500 | 0 | 1 bp | 10 bp | 10,000 | every mark | 15 ms |
    /// | 10 | 2 | 100 | 0 | 0.5 bp | 5 bp | 5,000 | every mark | 5 ms |
    /// | 30 | 6 | 300 | 20 | 3 bp | 15 bp | 100,000 | 1.5 bp | 25 ms |
    /// | 100 | 15 | 800 | 0 | 10 bp | 40 bp | 1,000,000 | 5 bp | 100 ms |
    ///
    /// Each of the five futures (lots of 0.01 XYZ), the base maker first:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|-------:|
    /// | 10 | 10 | 250 | 0 | 1 bp | 10 bp | 10,000 | every mark | 15 ms |
    /// | 10 | 3 | 40 | 0 | 2 bp | 8 bp | 2,000 | 1 bp | 10 ms |
    /// | 30 | 8 | 120 | 10 | 5 bp | 20 bp | 50,000 | 2.5 bp | 40 ms |
    /// | 60 | 12 | 300 | 0 | 12 bp | 40 bp | 500,000 | 6 bp | 150 ms |
    ///
    /// `grows` is the lots a level adds to the one before, `requote` the
    /// move of the mark that moves the ladder: half the half spread for
    /// every maker but the tightest ones, so a ladder of 100 levels is
    /// replaced every few seconds at most and not at every mark, and its
    /// quotes sit between half and one and a half times its half spread
    /// from the mark. An extra maker's account is
    /// endowed for its limit ([`maker_endowment`]); the base makers keep
    /// the pinned skew and limit of B4. The noise traders' orders are at
    /// most 10 lots, so on the perpetual one takes several of the thin
    /// levels and prints more, smaller trades than against one maker.
    pub const LAYERED: Self = Self {
        linear_makers: LinearMakers {
            spot: MakerSet::of(&[
                MakerLayout {
                    levels: 10,
                    step: 2,
                    size: Lots(100),
                    size_step: 0,
                    half_spread: bp(5, 1),
                    skew: bp(5, 0),
                    limit: 5_000,
                    requote_move: Decimal::ZERO,
                    refill: ms(5),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 30,
                    step: 6,
                    size: Lots(300),
                    size_step: 20,
                    half_spread: bp(3, 0),
                    skew: bp(15, 0),
                    limit: 100_000,
                    requote_move: bp(15, 1),
                    refill: ms(25),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 100,
                    step: 15,
                    size: Lots(800),
                    size_step: 0,
                    half_spread: bp(10, 0),
                    skew: bp(40, 0),
                    limit: 1_000_000,
                    requote_move: bp(5, 0),
                    refill: ms(100),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
            ]),
            future: MakerSet::of(&[
                MakerLayout {
                    levels: 10,
                    step: 3,
                    size: Lots(40),
                    size_step: 0,
                    half_spread: bp(2, 0),
                    skew: bp(8, 0),
                    limit: 2_000,
                    requote_move: bp(1, 0),
                    refill: ms(10),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 30,
                    step: 8,
                    size: Lots(120),
                    size_step: 10,
                    half_spread: bp(5, 0),
                    skew: bp(20, 0),
                    limit: 50_000,
                    requote_move: bp(25, 1),
                    refill: ms(40),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 60,
                    step: 12,
                    size: Lots(300),
                    size_step: 0,
                    half_spread: bp(12, 0),
                    skew: bp(40, 0),
                    limit: 500_000,
                    requote_move: bp(6, 0),
                    refill: ms(150),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
            ]),
            perpetual: MakerSet::of(&[
                MakerLayout {
                    levels: 10,
                    step: 1,
                    size: Lots(1),
                    size_step: 0,
                    half_spread: bp(5, 1),
                    skew: bp(5, 0),
                    limit: 1_000,
                    requote_move: Decimal::ZERO,
                    refill: ms(5),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 20,
                    step: 3,
                    size: Lots(3),
                    size_step: 0,
                    half_spread: bp(2, 0),
                    skew: bp(8, 0),
                    limit: 2_500,
                    requote_move: Decimal::ZERO,
                    refill: ms(10),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 30,
                    step: 5,
                    size: Lots(5),
                    size_step: 1,
                    half_spread: bp(3, 0),
                    skew: bp(15, 0),
                    limit: 25_000,
                    requote_move: bp(15, 1),
                    refill: ms(20),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 50,
                    step: 8,
                    size: Lots(8),
                    size_step: 0,
                    half_spread: bp(5, 0),
                    skew: bp(20, 0),
                    limit: 100_000,
                    requote_move: bp(25, 1),
                    refill: ms(50),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 100,
                    step: 4,
                    size: Lots(4),
                    size_step: 0,
                    half_spread: bp(8, 0),
                    skew: bp(30, 0),
                    limit: 250_000,
                    requote_move: bp(4, 0),
                    refill: ms(100),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 100,
                    step: 20,
                    size: Lots(25),
                    size_step: 0,
                    half_spread: bp(20, 0),
                    skew: bp(50, 0),
                    limit: 1_000_000,
                    requote_move: bp(10, 0),
                    refill: ms(250),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
            ]),
        },
        linear_refill: ms(15),
        ..Self::LIQUID
    };

    /// The makers of the hosted market (ADR 0035): the books of
    /// [`MarketProfile::LAYERED`] with half spreads within one basis point of
    /// each other, so each of them trades. What sets them apart is how much
    /// they show, how deep, how far they let their inventory go and how soon
    /// they come back. On the futures and the perpetual they quote around the
    /// fair price, the index with its carry, and lean by their own position:
    /// flow that hits one book opens its basis, and who closes it is paid. The
    /// far ones go on for some lots past their limit, at the prices of the
    /// limit ([`MakerLayout::past_limit`]): who pushes a book pays for all of
    /// them. The columns are those of [`MarketProfile::LAYERED`] with these
    /// lots.
    ///
    /// Spot:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | past it | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|--------:|-------:|
    /// | 3 | 6 | 40 | 0 | 0.5 bp | 6 bp | 600 | 0 | every mark | 5 ms |
    /// | 7 | 12 | 300 | 75 | 0.6 bp | 20 bp | 15,000 | 0 | 0.25 bp | 25 ms |
    /// | 12 | 80 | 700 | 950 | 0.7 bp | 60 bp | 60,000 | 100,000 | 0.3 bp | 100 ms |
    ///
    /// Each of the five futures:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | past it | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|--------:|-------:|
    /// | 3 | 6 | 10 | 0 | 0.7 bp | 8 bp | 200 | 0 | 0.3 bp | 10 ms |
    /// | 8 | 15 | 120 | 45 | 0.75 bp | 24 bp | 6,000 | 100,000 | 0.35 bp | 40 ms |
    /// | 10 | 80 | 300 | 1000 | 0.9 bp | 45 bp | 15,000 | 900,000 | 0.4 bp | 150 ms |
    ///
    /// The perpetual:
    ///
    /// | levels | step | size | grows | half spread | skew | limit | past it | requote | refill |
    /// |-------:|-----:|-----:|------:|------------:|-----:|------:|--------:|--------:|-------:|
    /// | 3 | 6 | 1 | 0 | 0.5 bp | 6 bp | 60 | 0 | every mark | 5 ms |
    /// | 8 | 6 | 4 | 0 | 0.6 bp | 12 bp | 1,500 | 0 | every mark | 10 ms |
    /// | 10 | 10 | 6 | 4 | 0.7 bp | 30 bp | 6,000 | 200,000 | 0.3 bp | 20 ms |
    /// | 9 | 23 | 16 | 4 | 0.8 bp | 50 bp | 10,000 | 100,000 | 0.35 bp | 50 ms |
    /// | 10 | 50 | 32 | 12 | 0.9 bp | 100 bp | 25,000 | 200,000 | 0.4 bp | 100 ms |
    /// | 12 | 160 | 66 | 200 | 1.1 bp | 100 bp | 100,000 | 900,000 | 0.5 bp | 250 ms |
    pub const ACTIVE: Self = Self {
        linear_makers: LinearMakers {
            spot: MakerSet::of(&[
                MakerLayout {
                    levels: 3,
                    step: 6,
                    size: Lots(40),
                    size_step: 0,
                    half_spread: bp(5, 1),
                    skew: bp(6, 0),
                    limit: 600,
                    requote_move: Decimal::ZERO,
                    refill: ms(5),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 7,
                    step: 12,
                    size: Lots(300),
                    size_step: 75,
                    half_spread: bp(6, 1),
                    skew: bp(20, 0),
                    limit: 15_000,
                    requote_move: bp(25, 2),
                    refill: ms(25),
                    fair_weight: Decimal::ZERO,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 12,
                    step: 80,
                    size: Lots(700),
                    size_step: 950,
                    half_spread: bp(7, 1),
                    skew: bp(60, 0),
                    limit: 60_000,
                    requote_move: bp(3, 1),
                    refill: ms(100),
                    fair_weight: Decimal::ZERO,
                    past_limit: 100_000,
                },
            ]),
            future: MakerSet::of(&[
                MakerLayout {
                    levels: 3,
                    step: 6,
                    size: Lots(10),
                    size_step: 0,
                    half_spread: bp(7, 1),
                    skew: bp(8, 0),
                    limit: 200,
                    requote_move: bp(3, 1),
                    refill: ms(10),
                    fair_weight: Decimal::ONE,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 8,
                    step: 15,
                    size: Lots(120),
                    size_step: 45,
                    half_spread: bp(75, 2),
                    skew: bp(24, 0),
                    limit: 6_000,
                    requote_move: bp(35, 2),
                    refill: ms(40),
                    fair_weight: Decimal::ONE,
                    past_limit: 100_000,
                },
                MakerLayout {
                    levels: 10,
                    step: 80,
                    size: Lots(300),
                    size_step: 1_000,
                    half_spread: bp(9, 1),
                    skew: bp(45, 0),
                    limit: 15_000,
                    requote_move: bp(4, 1),
                    refill: ms(150),
                    fair_weight: Decimal::ONE,
                    past_limit: 900_000,
                },
            ]),
            perpetual: MakerSet::of(&[
                MakerLayout {
                    levels: 3,
                    step: 6,
                    size: Lots(1),
                    size_step: 0,
                    half_spread: bp(5, 1),
                    skew: bp(6, 0),
                    limit: 60,
                    requote_move: Decimal::ZERO,
                    refill: ms(5),
                    fair_weight: Decimal::ONE,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 8,
                    step: 6,
                    size: Lots(4),
                    size_step: 0,
                    half_spread: bp(6, 1),
                    skew: bp(12, 0),
                    limit: 1_500,
                    requote_move: Decimal::ZERO,
                    refill: ms(10),
                    fair_weight: Decimal::ONE,
                    past_limit: 0,
                },
                MakerLayout {
                    levels: 10,
                    step: 10,
                    size: Lots(6),
                    size_step: 4,
                    half_spread: bp(7, 1),
                    skew: bp(30, 0),
                    limit: 6_000,
                    requote_move: bp(3, 1),
                    refill: ms(20),
                    fair_weight: Decimal::ONE,
                    past_limit: 200_000,
                },
                MakerLayout {
                    levels: 9,
                    step: 23,
                    size: Lots(16),
                    size_step: 4,
                    half_spread: bp(8, 1),
                    skew: bp(50, 0),
                    limit: 10_000,
                    requote_move: bp(35, 2),
                    refill: ms(50),
                    fair_weight: Decimal::ONE,
                    past_limit: 100_000,
                },
                MakerLayout {
                    levels: 10,
                    step: 50,
                    size: Lots(32),
                    size_step: 12,
                    half_spread: bp(9, 1),
                    skew: bp(100, 0),
                    limit: 25_000,
                    requote_move: bp(4, 1),
                    refill: ms(100),
                    fair_weight: Decimal::ONE,
                    past_limit: 200_000,
                },
                MakerLayout {
                    levels: 12,
                    step: 160,
                    size: Lots(66),
                    size_step: 200,
                    half_spread: bp(11, 1),
                    skew: bp(100, 0),
                    limit: 100_000,
                    requote_move: bp(5, 1),
                    refill: ms(250),
                    fair_weight: Decimal::ONE,
                    past_limit: 900_000,
                },
            ]),
        },
        ..Self::LAYERED
    };

    /// True with a roster of extra makers or a refill delay: a run whose
    /// manifest records them
    /// ([`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_POPULATION`]).
    #[must_use]
    pub const fn has_roster(&self) -> bool {
        !self.linear_makers.is_empty() || self.linear_refill.0 != 0
    }

    /// Checks the profile, at least as strictly as the makers and the
    /// reference engine would: each size positive and, over the whole
    /// ladder, within the pinned inventory limit; half spreads in
    /// `(0, 1)`, the options maker's with its pinned skew below 1; the
    /// ladder bounds of [`RFullConfig::ladder`]; the noise weights in
    /// `1..=1000`; and a surface with `0 <= sigma_base <= 10`,
    /// `|a|, |c| <= 10`, `|beta| <= 1`, a positive `tau_ref` and
    /// `0 < f_min <= f_max <= 100`.
    ///
    /// Each extra maker ([`MakerLayout`]): `1..=250` levels, a step in the
    /// ladder's bounds, a positive size growing by at most 1,000 lots a
    /// level, a limit of at most 1,000,000 lots that holds one whole side
    /// of its ladder, a half spread in `(0, 1)` with its skew below 1, a
    /// requote threshold below its half spread, a refill delay of whole
    /// milliseconds up to one second, a weight of the fair price in
    /// `0..=1`, and a farthest level inside the 5 %
    /// price band (ADR 0027) at the nominal price of 1,000 with the maker
    /// at its limit (`half_spread + skew + span <= 5 %`). No two makers of
    /// a book, its base maker included, share a half spread, so no two
    /// quote the same prices. The base makers' refill delay has the same
    /// bounds.
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate(&self) -> Result<(), &'static str> {
        let pinned = agent_params(SEC);
        let unit = |d: Decimal| d > Decimal::ZERO && d < Decimal::ONE;
        let l = self.linear_ladder;
        if l.levels == 0 || l.levels > MAX_LADDER_LEVELS || l.step == 0 || l.step > MAX_LADDER_STEP
        {
            return Err("market.linear_ladder");
        }
        let s = self.linear_size;
        if [s.spot, s.future, s.perpetual].iter().any(|z| {
            z.0 == 0
                || z.0
                    .checked_mul(u64::from(l.levels))
                    .is_none_or(|r| r > pinned.linear.limit)
        }) {
            return Err("market.linear_size");
        }
        if !unit(self.linear_half_spread)
            || self.linear_half_spread + pinned.linear.skew >= Decimal::ONE
        {
            return Err("market.linear_half_spread");
        }
        if self.linear_refill > MAX_REFILL || !self.linear_refill.0.is_multiple_of(1_000_000) {
            return Err("market.linear_refill");
        }
        let r = &self.linear_makers;
        for set in [&r.spot, &r.future, &r.perpetual] {
            let makers = set.as_slice();
            let distinct = makers.iter().enumerate().all(|(k, m)| {
                m.half_spread != self.linear_half_spread
                    && makers
                        .iter()
                        .skip(k + 1)
                        .all(|o| o.half_spread != m.half_spread)
            });
            if !distinct || !makers.iter().all(MakerLayout::valid) {
                return Err("market.linear_makers");
            }
        }
        if !unit(self.options_half_spread)
            || self.options_half_spread + pinned.options.skew >= Decimal::ONE
        {
            return Err("market.options_half_spread");
        }
        let w = self.noise_weights;
        if [w.spot, w.future, w.perpetual]
            .iter()
            .any(|x| *x == 0 || *x > MAX_NOISE_WEIGHT)
        {
            return Err("market.noise_weights");
        }
        let v = self.vol;
        let ten = Decimal::TEN;
        if v.sigma_base < Decimal::ZERO
            || v.sigma_base > ten
            || v.a.abs() > ten
            || v.c.abs() > ten
            || v.beta.abs() > Decimal::ONE
            || v.tau_ref.0 == 0
            || v.f_min <= Decimal::ZERO
            || v.f_max < v.f_min
            || v.f_max > Decimal::ONE_HUNDRED
        {
            return Err("market.vol");
        }
        Ok(())
    }
}

/// The baselines of an in process baseline run (XM6-17b): a roster id of
/// DES-BENCH 5, its parameters by name (the point's tuned levels and the
/// fixed ones, `n_active` and `h_trig` among them), ascending by name, the
/// run limit `max_commands` of each slot per decision, and `max_steps`: the
/// baselines act at `b_0` to `b_(max_steps - 1)` and the run ends at
/// `b_(max_steps)`, where the environment truncates a policy episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RFullBaselines {
    /// The roster id: `none`, `mm-grid`, `mm-depth` or `mm-adaptive`.
    pub roster: String,
    /// The parameters, ascending by name, no name twice.
    pub params: Vec<(String, Decimal)>,
    /// The most commands a slot submits per decision.
    pub max_commands: u64,
    /// The decisions the baselines act at, as the policy's `max_steps`.
    pub max_steps: u64,
    /// Market orders each slot sends at its first decision, before the slot
    /// rule: an initial position (XM6-17d), e.g. lots of the near future
    /// whose delta the hedge then reduces. `(instrument, buy, lots)`; empty
    /// in the gate.
    pub initial: Vec<(InstrumentId, bool, u64)>,
}

/// The first controlled agent id of a lockstep R-FULL run (XM6-22): above
/// every in process agent id below the noise traders.
pub const CONTROLLED_FIRST: u32 = 41;

/// The largest number of controlled agents of an R-FULL run.
pub const MAX_CONTROLLED: u32 = 16;

/// The controlled agents of a lockstep R-FULL run (XM6-22; DES-MARL 1 and
/// 3): one profile for all, the same descriptor and decision step, one
/// account each. Recorded in the agents block of config version
/// `RFULL_CONFIG_SCHEMA_LOCKSTEP`, so the step and the ids enter the
/// scenario hash and the `RunId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RFullControlled {
    /// The number of controlled agents, `1..=MAX_CONTROLLED`.
    pub count: u32,
    /// The controller's kind.
    pub kind: String,
    /// The controller's crate.
    pub crate_name: String,
    /// That crate's version.
    pub version: String,
    /// The decision latency `think`, below the step.
    pub think: SimDuration,
    /// The decision step `step_ns`: decision `j` is at
    /// `start + (j + 1) * step + decision_offset` (DES-MARL 1, the schedule
    /// rule).
    pub step: SimDuration,
    /// The offset of every decision from the step grid (XM6-27), below the
    /// step, in whole milliseconds; [`LIBRARY_DECISION_OFFSET`] for the
    /// library rows. Recorded with the step, so it enters the scenario hash
    /// and the `RunId`.
    pub decision_offset: SimDuration,
}

impl RFullControlled {
    /// The controlled agents with their accounts, ascending.
    #[must_use]
    pub fn agents(&self) -> Vec<(AgentId, AccountId)> {
        (0..self.count)
            .map(|k| {
                (
                    AgentId(CONTROLLED_FIRST + k),
                    AccountId(CONTROLLED_FIRST + k),
                )
            })
            .collect()
    }

    /// The controlled agents' descriptor: tier `External` (DES-MARL 1).
    #[must_use]
    pub fn descriptor(&self) -> xynthex_driver::agent::AgentDescriptor {
        xynthex_driver::agent::AgentDescriptor {
            kind: self.kind.clone(),
            crate_name: self.crate_name.clone(),
            version: self.version.clone(),
            tier: xynthex_tape::manifest::Tier::External,
            think: self.think,
        }
    }

    /// Checks the profile.
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.count == 0 || self.count > MAX_CONTROLLED {
            return Err("controlled.count");
        }
        // ADR 0016 section 12: the step is a whole number of seconds, the
        // collateral view grid, so every decision instant has a view.
        if self.step.0 == 0 || !self.step.0.is_multiple_of(SEC.0) || self.step > MAX_HORIZON {
            return Err("controlled.step");
        }
        // ADR 0016 section 3: `think + L_max < step`, the inbound latency
        // being fixed, so every command arrives before the next decision.
        let l_max = constants().inbound_latency;
        if !self.think.0.is_multiple_of(1_000_000)
            || self
                .think
                .0
                .checked_add(l_max.0)
                .is_none_or(|a| a >= self.step.0)
        {
            return Err("controlled.think");
        }
        if self.decision_offset >= self.step || !self.decision_offset.0.is_multiple_of(1_000_000) {
            return Err("controlled.decision_offset");
        }
        if self.kind.is_empty() || self.kind.len() > 64 {
            return Err("controlled.kind");
        }
        if self.crate_name.is_empty() || self.crate_name.len() > 64 || self.version.len() > 64 {
            return Err("controlled.crate");
        }
        Ok(())
    }
}

/// Noise flow concentrated on the near future (XM3-20d): every noise
/// trader sends its orders there, `buy_per_mille` of them buys,
/// `1..=max_lots` lots each, and the near future's maker skews its quotes
/// by `maker_skew` of the mark at an inventory of `maker_limit` lots (B4's
/// makers: 0.001 at 10,000). The maker sells into the flow and moves its
/// quotes up with its short inventory, so the future trades rich against
/// the perpetual and spot; the mispricing is bounded by `maker_skew`, and
/// the maker stops quoting the side that would pass its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoiseFocus {
    /// The instrument: the near future at the start.
    pub instrument: InstrumentId,
    /// Buys per 1000 orders.
    pub buy_per_mille: u16,
    /// The largest order in lots.
    pub max_lots: u64,
    /// The near future maker's skew at its limit, a fraction of the mark.
    pub maker_skew: Decimal,
    /// The near future maker's inventory limit, in lots.
    pub maker_limit: u64,
}

/// The leveraged account of a liquidation variant (plan section 6 item 5):
/// endowed with `endowment` USDC quanta and no XYZ, it sends `orders`
/// market buys of `lots` perpetual lots each, the first at `start + at`
/// and then every `every` (the makers' depth refills in between), and
/// holds them, so the declared jump kernel takes it below maintenance.
///
/// With the live taker population (feat/liquidation-impact) it is the
/// scripted account of the live market's release tests: an underwater
/// account to liquidate, or one large market order to measure the order
/// flow impact with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levered {
    /// Its USDC endowment, in cash quanta.
    pub endowment: i128,
    /// Perpetual lots per order.
    pub lots: u64,
    /// The number of orders.
    pub orders: u32,
    /// When the first is sent, after the start.
    pub at: SimDuration,
    /// Between two orders.
    pub every: SimDuration,
}

impl RFullConfig {
    /// CORE 14 B4: 2027-01-04T09:00:00Z (a Monday, the next expiry is
    /// 2027-01-05T08:00), 5 minutes of warm-up, one measured hour, a 100 ms
    /// fundamental, requotes at least every 1 s, one options maker, one
    /// feed, 50 noise traders and the arbitrageur.
    #[must_use]
    pub fn b4(seed: u64) -> Self {
        let day = u64::try_from(days_from_civil(2027, 1, 4)).unwrap_or(0);
        Self {
            seed,
            start: SimTime(day * 86_400_000_000_000 + 9 * HOUR.0),
            warm_up: SimDuration(5 * MIN.0),
            measured: HOUR,
            step: SimDuration(100_000_000),
            requote_interval: SEC,
            requote_refresh: false,
            ladder: Ladder::ONE,
            options_mms: 1,
            extra_feeds: 0,
            latency_agents: 0,
            noise_traders: 50,
            arbitrageur: true,
            relation_arb: None,
            allow_roll: false,
            calendar: calendar(),
            window: SimDuration(30 * MIN.0),
            funding: SimDuration(8 * HOUR.0),
            premium_interval: MIN,
            strikes: StrikeParams::default(),
            margin_rule: MarginRule::M2,
            liquidation: None,
            fund: None,
            fundamental: GbmJumpParams {
                s0: Decimal::ONE_THOUSAND,
                ..fundamental_params()
            },
            levered: None,
            noise_focus: None,
            external: Vec::new(),
            trigger_cap: xynthex_core::triggers::DEFAULT_CASCADE_CAP,
            carried: Vec::new(),
            carry_settled: Vec::new(),
            hedged: Vec::new(),
            carried_legs: Vec::new(),
            carried_fixings: Vec::new(),
            external_feeds: Vec::new(),
            library: None,
            feedback: Feedback::Exogenous,
            impact_half_life: None,
            impact_level_cap: None,
            futures_basis: None,
            controlled: None,
            baselines: None,
            market: None,
            continuous: None,
            funding_on_grid: false,
            takers: None,
            desks: Vec::new(),
            reserves: Reserves::NONE,
        }
    }

    /// The continuous market (XM9-M4): B4's agents and listing on the real
    /// calendar from B4's start, with the live market profile, every roll
    /// inside the run (the parity arbitrageur rolls with the grid), funding
    /// at 00, 08 and 16 UTC, the weak pull and the agent top up. `days`
    /// simulated days; `None` is [`CONTINUOUS_OPEN_DAYS`], no end in
    /// practice.
    #[must_use]
    pub fn continuous(seed: u64, days: Option<u64>) -> Self {
        Self {
            warm_up: SimDuration(0),
            measured: SimDuration(days.unwrap_or(CONTINUOUS_OPEN_DAYS).saturating_mul(DAY.0)),
            allow_roll: true,
            market: Some(MarketProfile::LIQUID),
            continuous: Some(Continuous::DEFAULT),
            ..Self::b4(seed)
        }
    }

    /// R-M3, the X-M3 gate scenario (plan section 6; D7): the full listing
    /// on a declared compressed calendar where a day lasts [`RM3_DAY`]
    /// (9 s), from 2027-03-23 for [`RM3_DAYS`] days, so every rule settles
    /// and rolls: daily dates each day, weekly ones each Friday, the
    /// quarterly (and March monthly) date of 2027-03-26, the monthly
    /// 2027-04-30. Expiries at 3 s into a day (08:00 compressed), a 2 s
    /// TWAP window, a 2 s listing lead, funding every 3 s (8 compressed
    /// hours) with a premium sample every second, strike refresh once a
    /// day.
    ///
    /// The load departs from B4 on purpose: R-M3 is a correctness gate and
    /// B4 is the load figure. B4's agents run at a lighter load (the
    /// options maker requotes at least every 5 s; 10 noise traders), the
    /// relation arbitrageur at `tau = 0` (the zero baseline of a market
    /// quoted around fair), and no parity arbitrageur, which does not roll.
    /// The whole run is a release test (`make gate`); `make ci` keeps a
    /// short one. `CrossPlatform` like every scenario.
    #[must_use]
    pub fn rm3(seed: u64) -> Self {
        let start = SimTime(RM3_START_S * SEC.0);
        let calendar = Calendar {
            day: RM3_DAY,
            anchor_instant: start,
            anchor_day: days_from_civil(2027, 3, 23),
            expiry_time_of_day: SimDuration(3 * SEC.0),
            min_listing_lead: SimDuration(2 * SEC.0),
        };
        // Eight compressed hours, a third of the day.
        let funding = SimDuration(RM3_DAY.0 / 3);
        Self {
            seed,
            start,
            warm_up: SimDuration(0),
            measured: SimDuration(RM3_DAYS * RM3_DAY.0),
            requote_interval: SimDuration(5 * SEC.0),
            noise_traders: 10,
            arbitrageur: false,
            relation_arb: Some(rm3_relations(funding)),
            allow_roll: true,
            calendar,
            window: SimDuration(2 * SEC.0),
            funding,
            premium_interval: SEC,
            strikes: StrikeParams {
                refresh_interval: Some(RM3_DAY),
                ..StrikeParams::default()
            },
            ..Self::b4(seed)
        }
    }

    /// A liquidation variant of R-M3 (plan section 6 item 5), under the M2
    /// rule, the D4 fallback, at R-M3's full listing. The third variant,
    /// under the scenario rule, is [`RFullConfig::rm3_liquidation_pm`]
    /// (XM4-00). Liquidation is on (`liq.target =
    /// Flat`, the default `liq.max_slippage = 0.05`). A leveraged account
    /// rests one buy far below the market (the order phase 1 cancels),
    /// buys 100 perps (ten market orders of 10, from 10 s, 2 s apart) with
    /// 12,000 USDC, and a declared jump kernel (mean log jump -0.25) takes
    /// it past bankruptcy. Sub-step 2.9 runs at the mark instant before any
    /// agent input, so the first plan order can take the makers' pre-jump
    /// bids. `covered`: an insurance fund of 1,000,000 USDC covers
    /// the shortfall (`ClosedCovered`); otherwise a fund of 1 USDC is
    /// exhausted and auto-deleveraging runs, within `adl.max_shift = 0.10`
    /// (`ClosedByAdl`). Seed 6 is the gate's.
    #[must_use]
    pub fn rm3_liquidation(seed: u64, covered: bool) -> Self {
        Self {
            liquidation: Some(LiquidationParams {
                max_slippage: Decimal::new(5, 2),
                option_max_slippage: None,
                max_levels: 10,
                target: xynthex_core::liquidation::Target::Flat,
                order: xynthex_core::liquidation::Order::LargestMm,
                bankrupt_wait: None,
            }),
            fund: Some(FundParams {
                endowment: if covered {
                    1_000_000_000_000
                } else {
                    1_000_000
                },
                max_shift: Decimal::new(10, 2),
            }),
            fundamental: GbmJumpParams {
                jump_rate: Decimal::from(100_000),
                jump_mean: Decimal::new(-25, 2),
                jump_std: Decimal::new(2, 2),
                ..Self::rm3(seed).fundamental
            },
            levered: Some(Levered {
                endowment: 12_000_000_000,
                lots: 10,
                orders: 10,
                at: SimDuration(10 * SEC.0),
                every: SimDuration(2 * SEC.0),
            }),
            ..Self::rm3(seed)
        }
    }

    /// The third liquidation variant (XM4-00, carried from XM3-13c): the
    /// covered variant of [`RFullConfig::rm3_liquidation`] under the
    /// scenario rule `xynthex-scenario-pm/1` with the default `pm.*`, over
    /// R-M3's first 7 compressed days, which hold the whole liquidation
    /// (trigger to `ClosedCovered`). Its admission and views take the exact
    /// fixed-point figures of [`xynthex_core::scenario_exact`].
    #[must_use]
    pub fn rm3_liquidation_pm(seed: u64) -> Self {
        Self {
            margin_rule: MarginRule::ScenarioPm(xynthex_core::scenario_margin::PmParams::default()),
            measured: SimDuration(7 * RM3_DAY.0),
            ..Self::rm3_liquidation(seed, true)
        }
    }

    /// The relation variant of R-M3 (XM3-20d): its first 3 compressed days,
    /// before the near future (id 1, 2027-03-26) settles, with every noise
    /// trader buying the near future 800 times in 1000 (1 lot each) and
    /// its maker skewing up to 2 % at 500 lots short: a bounded mispricing
    /// of the future against the perpetual and spot.
    /// The relation arbitrageur trades at `tau = 0` as in R-M3, with a
    /// package of 0.02 XYZ (two near-future contracts); its executions per
    /// relation are reported, not gated (plan section 6). The tradable
    /// direction is the calendar short the near future against a later
    /// one; the perpetual (a 1 XYZ lot) and spot (a top of 0.01 XYZ) legs
    /// do not fit the package.
    #[must_use]
    pub fn rm3_relations(seed: u64) -> Self {
        Self {
            noise_focus: Some(NoiseFocus {
                instrument: NEAR_FUTURE,
                buy_per_mille: 800,
                max_lots: 1,
                maker_skew: Decimal::new(2, 2),
                maker_limit: 500,
            }),
            relation_arb: Some(RelArbParams {
                // Two near-future contracts: the near future's top rarely
                // holds the ten that 0.1 XYZ needs once the noise flow has
                // taken from it, and the evaluation then reports
                // insufficient liquidity on that leg.
                package: Decimal::new(2, 2),
                ..rm3_relations(SimDuration(RM3_DAY.0 / 3))
            }),
            ..Self::rm3_days(seed, 3)
        }
    }

    /// R-M3 over its first `days` compressed days.
    #[must_use]
    pub fn rm3_days(seed: u64, days: u64) -> Self {
        Self {
            measured: SimDuration(days * RM3_DAY.0),
            ..Self::rm3(seed)
        }
    }

    /// A shortened R-FULL: the B4 set over `minutes` of simulated time with
    /// no warm-up.
    #[must_use]
    pub fn short(seed: u64, minutes: u64) -> Self {
        Self::seconds(seed, minutes * 60)
    }

    /// This run with the market profile `profile` (XM8-26).
    #[must_use]
    pub fn with_market(self, profile: MarketProfile) -> Self {
        Self {
            market: Some(profile),
            ..self
        }
    }

    /// This run with the taker population `profile` (feat/takers), whose
    /// noise traders replace the run's.
    #[must_use]
    pub fn with_takers(self, profile: crate::takers::TakerProfile) -> Self {
        Self {
            noise_traders: u32::try_from(profile.noise.len()).unwrap_or(u32::MAX),
            takers: Some(profile),
            ..self
        }
    }

    /// This run with these market makers of several books (ADR 0034).
    #[must_use]
    pub fn with_desks(self, desks: Vec<crate::desks::DeskLayout>) -> Self {
        Self { desks, ..self }
    }

    /// This run with liquidation on as the live market runs it
    /// (feat/liquidation-impact; ADR 0014 amendment): [`LIVE_LIQUIDATION`]
    /// and the insurance fund [`LIVE_FUND`]. Recorded in the risk record of
    /// the initial config block, which every R-FULL version from 2 carries,
    /// so only the options' own slippage cap and the bound on a shortfall move
    /// the version ([`crate::run_files::RFULL_CONFIG_SCHEMA_OPTION_SLIPPAGE`],
    /// [`crate::run_files::RFULL_CONFIG_SCHEMA_BANKRUPT_WAIT`]).
    #[must_use]
    pub fn with_live_liquidation(self) -> Self {
        Self {
            liquidation: Some(LIVE_LIQUIDATION),
            fund: Some(LIVE_FUND),
            ..self
        }
    }

    /// This run with the live order flow impact (feat/liquidation-impact;
    /// ADR 0017 amendment): `linear-impact` over [`LIVE_IMPACT`], decaying
    /// with a half life of [`LIVE_IMPACT_HALF_LIFE`] steps, its level within
    /// [`LIVE_IMPACT_LEVEL_CAP`].
    #[must_use]
    pub fn with_live_impact(self) -> Self {
        Self {
            feedback: Feedback::LinearImpact(LIVE_IMPACT),
            impact_half_life: Some(LIVE_IMPACT_HALF_LIFE),
            impact_level_cap: Some(LIVE_IMPACT_LEVEL_CAP),
            ..self
        }
    }

    /// This run with the live value agents
    /// ([`crate::takers::live_value_agents`], ADR 0029) in its taker
    /// profile; without a profile it is unchanged.
    #[must_use]
    pub fn with_value_agents(mut self) -> Self {
        if let Some(t) = &mut self.takers {
            t.value = crate::takers::live_value_agents();
        }
        self
    }

    /// The live market over `seconds` of simulated time: the market of the
    /// execution environment (ADR 0030), and what the `serve` presets add
    /// to ([`RFullConfig::hosted_market`]). Its makers are [`MarketProfile::LAYERED`], its
    /// takers [`crate::takers::TakerProfile::live`] with the value agents
    /// (ADR 0029), its funding follows the epoch grid, it holds its expiries
    /// (ADR 0025), liquidation and the insurance fund are on (ADR 0014), and
    /// taker flow moves the index with a transient impact (ADR 0017).
    #[must_use]
    pub fn live_market(seed: u64, seconds: u64) -> Self {
        Self::seconds(seed, seconds)
            .with_market(MarketProfile::LAYERED)
            .with_funding_on_grid()
            .with_roll()
            .with_takers(crate::takers::TakerProfile::live())
            .with_live_liquidation()
            .with_live_impact()
            .with_value_agents()
    }

    /// The market of the `serve` presets `seconds` and `short`, and the
    /// roster of the build: [`RFullConfig::live_market`] with the makers of
    /// [`MarketProfile::ACTIVE`] and the takers of
    /// [`crate::takers::TakerProfile::active`] (ADR 0035), and a market maker
    /// on the options that hedges
    /// ([`crate::desks::DeskLayout::LIVE_OPTIONS`], ADR 0034). It has no
    /// fixed parity arbitrageur: its package is ten times what the options
    /// show, so it never trades. The marks of its futures follow their books
    /// by [`LIVE_FUTURES_BASIS`]. The execution environment keeps the market it
    /// was trained on.
    #[must_use]
    pub fn hosted_market(seed: u64, seconds: u64) -> Self {
        crate::depth::priced(Self {
            arbitrageur: false,
            futures_basis: Some(LIVE_FUTURES_BASIS),
            ..Self::live_market(seed, seconds)
                .with_market(MarketProfile::ACTIVE)
                .with_takers(crate::takers::TakerProfile::active())
                .with_value_agents()
                .with_desks(vec![crate::desks::DeskLayout::LIVE_OPTIONS])
        })
    }

    /// A shortened R-FULL over `seconds` of simulated time, no warm-up.
    #[must_use]
    pub fn seconds(seed: u64, seconds: u64) -> Self {
        Self {
            warm_up: SimDuration(0),
            measured: SimDuration(seconds * SEC.0),
            ..Self::b4(seed)
        }
    }

    /// This run with its expiries inside it (ADR 0025): `allow_roll`, so
    /// with [`RFullConfig::funding_on_grid`] it
    /// [rolls in the run](RFullConfig::rolls_in_run).
    #[must_use]
    pub fn with_roll(self) -> Self {
        Self {
            allow_roll: true,
            ..self
        }
    }

    /// True if the run is a `serve` preset run that holds its expiries
    /// (ADR 0025): `allow_roll` with [`RFullConfig::funding_on_grid`],
    /// outside a continuous run. Its listing at `t_0` has no lead (every
    /// expiry after the start, a window that opened before the start
    /// carried from the runs before it ([`RFullConfig::carried_fixings`])
    /// or else cut to `(t_0, T]`; [`GridListing::near_at_start`]) and its agents
    /// follow the grid ([`RFullConfig::follows_grid`]). A manifest records
    /// both fields (fundamental block version 14 and `allow_roll`), so a
    /// replay rebuilds the same run; every version 14 run recorded before
    /// has `allow_roll` off.
    #[must_use]
    pub const fn rolls_in_run(&self) -> bool {
        self.allow_roll && self.funding_on_grid && self.continuous.is_none()
    }

    /// True if the host follows the grid: a continuous run (XM9-M4) or one
    /// that [rolls in the run](RFullConfig::rolls_in_run). Its takers drop
    /// each expiry when its settlement window opens and its makers just
    /// before it ([`MAKER_RETIRE_LEAD`]), its noise traders and its parity
    /// arbitrageur move to the live instruments, and its feeds follow each
    /// listing. Only a continuous run tops up its agents and gives its
    /// noise traders the option series.
    #[must_use]
    pub const fn follows_grid(&self) -> bool {
        self.continuous.is_some() || self.rolls_in_run()
    }

    /// This run with its funding and premium samples on the epoch grid
    /// ([`RFullConfig::funding_on_grid`]; QA item 58).
    #[must_use]
    pub fn with_funding_on_grid(self) -> Self {
        Self {
            funding_on_grid: true,
            ..self
        }
    }

    /// True if the run samples the premium and funds on the epoch grid of
    /// their intervals: a continuous run (XM9-M4) or one with
    /// [`RFullConfig::funding_on_grid`].
    #[must_use]
    pub const fn funds_on_epoch_grid(&self) -> bool {
        self.continuous.is_some() || self.funding_on_grid
    }

    /// The first funding instant of a run that starts at `t0`: on the
    /// epoch grid of `H` (00, 08 and 16 UTC for 8 h; ECON 15.3) for a run
    /// that [funds on it](RFullConfig::funds_on_epoch_grid), `t0 + H`
    /// otherwise. `None` past the clock. The scheduler arms the first
    /// funding here, and the WS edge counts the next ones from it
    /// (`docs/design/gateway.md` 13.8.2).
    ///
    /// With [`RFullConfig::funding_on_grid`] a grid instant at `t0` itself
    /// is paid at `t0 + 1 s`, the run's first mark instant (QA item 58):
    /// a run's stop comes first at its end instant (class 0), so the run
    /// that ends on a grid instant never pays it, and at `t0` the funding
    /// (sub-step 2.5) would come before the listing (2.7) and the first
    /// mark (`t0 + 1 s`). A `serve` run continued from that end starts
    /// there (the start is aligned up to the minute, and every grid
    /// instant is on it), so each grid instant is paid once: inside the
    /// run that holds it, or one second into the run that starts on it.
    /// A continuous run (version 13) keeps its rule, strictly after `t0`.
    #[must_use]
    pub fn first_funding(&self, t0: SimTime) -> Option<SimTime> {
        if self.funding_on_grid && self.funding.0 != 0 && t0.0.is_multiple_of(self.funding.0) {
            return t0.checked_add(SEC).ok();
        }
        if self.funds_on_epoch_grid() {
            next_on_grid(t0, self.funding).ok()
        } else {
            t0.checked_add(self.funding).ok()
        }
    }

    /// The fundamental's regime changes: the library scenario's, or none.
    #[must_use]
    pub fn regimes(&self) -> xynthex_kernels::fundamental::Regimes {
        if let Some(c) = &self.continuous {
            // The weak pull toward `S_0` from the first step (design 5.2),
            // the process's own law otherwise.
            let f = self.fundamental;
            return xynthex_kernels::fundamental::Regimes {
                schedule: vec![(
                    1,
                    xynthex_kernels::fundamental::Regime {
                        sigma: f.sigma,
                        jump_rate: f.jump_rate,
                        jump_mean: f.jump_mean,
                        jump_std: f.jump_std,
                        pull: Some(xynthex_kernels::fundamental::Pull {
                            target: f.s0,
                            strength: c.pull,
                        }),
                    },
                )],
                ..Default::default()
            };
        }
        self.library
            .as_ref()
            .map(|l| l.regimes.clone())
            .unwrap_or_default()
    }

    /// The grid a continued start is aligned to (soft continuity): the
    /// least common multiple of the mark grid and the premium sample
    /// interval, so the system steps keep their phase from run to run.
    /// The funding interval is left out: its epochs are not checked for
    /// alignment, and an 8 h grid would drop up to 8 h at each run.
    #[must_use]
    pub fn schedule_grid(&self) -> SimDuration {
        SimDuration(lcm(mark_grid().0, self.premium_interval.0))
    }

    /// The end instant.
    #[must_use]
    pub fn end(&self) -> SimTime {
        self.checked_end().unwrap_or(SimTime(u64::MAX))
    }

    /// The end instant, `None` if it overflows the clock;
    /// [`RFullConfig::validate`] refuses such a configuration.
    #[must_use]
    pub fn checked_end(&self) -> Option<SimTime> {
        self.start
            .0
            .checked_add(self.warm_up.0)?
            .checked_add(self.measured.0)
            .map(SimTime)
    }

    /// The instant the measurement starts.
    #[must_use]
    pub fn measured_from(&self) -> SimTime {
        SimTime(self.start.0 + self.warm_up.0)
    }

    /// [`Self::validate`], plus the rule of a live `serve` run:
    /// external accounts need a declared external feed, since
    /// under fail closed an account whose feed has no view never sees its
    /// collateral views. A replay of a version 4 run (accounts, no feed)
    /// still validates with [`Self::validate`].
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate_serve(&self) -> Result<(), &'static str> {
        self.validate()?;
        if !self.external.is_empty() && self.external_feeds.is_empty() {
            return Err("external_feeds");
        }
        Ok(())
    }

    /// Checks the run: positive intervals, at least one options maker and
    /// one noise trader, agent ids that do not collide (no noise trader of
    /// `xynthex-agents` shares an id with another agent of the run), no
    /// expiry instant before the end unless `allow_roll` (B4 has no roll),
    /// not `allow_roll` with the parity arbitrageur, which does not roll,
    /// and `funding_on_grid` only with a market profile outside a continuous
    /// run.
    ///
    /// # Errors
    ///
    /// The name of the first field that breaks a rule.
    pub fn validate(&self) -> Result<(), &'static str> {
        let agents: Vec<AccountId> = agent_ids(self).into_iter().map(AccountId).collect();
        if self.trigger_cap == 0 {
            return Err("trigger_cap");
        }
        // Recorded only beside a market profile (fundamental block version
        // 14); a continuous run funds on the grid whatever it says.
        if self.funding_on_grid && (self.market.is_none() || self.continuous.is_some()) {
            return Err("funding_on_grid");
        }
        validate_external(&self.external, &agents)?;
        if self.carried.len() > MAX_CARRIED
            || self.carried.iter().any(|c| {
                c.q == 0
                    || c.symbol.is_empty()
                    || !self.external.iter().any(|e| e.account == c.account)
            })
        {
            return Err("carried");
        }
        if self.carry_settled.len() > MAX_CARRIED
            || self.carry_settled.iter().any(|c| {
                c.q == 0
                    || c.symbol.is_empty()
                    || c.price <= Decimal::ZERO
                    || !self.external.iter().any(|e| e.account == c.account)
            })
        {
            return Err("carry_settled");
        }
        if !self.hedged.is_sorted_by(|a, b| a < b)
            || !self
                .hedged
                .iter()
                .all(|a| self.external.iter().any(|e| e.account == *a))
        {
            return Err("hedged");
        }
        // Each leg set belongs to a hedged account, has the signs of its
        // sides and adds up to the net position carried on its symbol.
        let mut seen = std::collections::BTreeSet::new();
        if self.carried_legs.len() > MAX_CARRIED
            || self.carried_legs.iter().any(|c| {
                let net = self
                    .carried
                    .iter()
                    .find(|p| p.account == c.account && p.symbol == c.symbol)
                    .map_or(0, |p| p.q);
                c.long.0 < 0
                    || c.short.0 > 0
                    || (c.long.0 == 0 && c.short.0 == 0)
                    || c.long.0.checked_add(c.short.0) != Some(net)
                    || !self.hedged.contains(&c.account)
                    || !seen.insert((c.account, &c.symbol))
            })
        {
            return Err("carried_legs");
        }
        if !self.carried_fixings.is_empty() {
            let delta = constants().reference.fixing_interval.0;
            let ends_at_start = |c: &xynthex_core::reference::CarriedFixings| {
                c.count
                    .checked_mul(delta)
                    .and_then(|d| c.start.0.checked_add(d))
                    == Some(self.start.0)
            };
            if !self.rolls_in_run()
                || self.carried_fixings.len() > MAX_CARRIED_WINDOWS
                || !self
                    .carried_fixings
                    .windows(2)
                    .all(|w| w[0].expiry < w[1].expiry)
                || self.carried_fixings.iter().any(|c| {
                    c.count == 0
                        || c.sum <= Decimal::ZERO
                        || c.expiry <= self.start
                        || !ends_at_start(c)
                        || c.expiry.since(c.start).is_none_or(|w| w > self.window)
                })
            {
                return Err("carried_fixings");
            }
        }
        if self.feedback.validate().is_err() {
            return Err("feedback");
        }
        // Makers that quote ahead of the marks follow the level of a
        // transient impact (ADR 0017 section 2.2).
        if let Feedback::LinearImpact(p) = self.feedback
            && p.instruments.by_makers()
            && self.impact_half_life.is_none()
        {
            return Err("feedback.instruments");
        }
        // A transient impact needs the term and is recorded beside the
        // arbitrage desks' terms (fundamental block version 18).
        if let Some(h) = self.impact_half_life
            && (h == 0
                || h > MAX_IMPACT_HALF_LIFE
                || !matches!(self.feedback, Feedback::LinearImpact(_))
                || self.continuous.is_some()
                || self.market.is_none()
                || !self.takers.as_ref().is_some_and(|t| t.arbitrage.is_some()))
        {
            return Err("feedback.half_life");
        }
        if let Some(cap) = self.impact_level_cap
            && (self.impact_half_life.is_none()
                || xynthex_kernels::fundamental::impact_level_cap(cap).is_none())
        {
            return Err("feedback.level_cap");
        }
        if let Some(rule) = &self.futures_basis
            && (!futures_basis_is_valid(rule) || self.market.is_none() || !self.rolls_in_run())
        {
            return Err("futures_basis");
        }
        // Value agents are recorded after the bound (version 20).
        if self.impact_level_cap.is_none()
            && self.takers.as_ref().is_some_and(|t| !t.value.is_empty())
        {
            return Err("takers.value");
        }
        // Each counted kind's `lot * contract_size` in the run's listing has
        // at most 9 decimals (ADR 0017 section 2 (c)).
        if let Feedback::LinearImpact(p) = self.feedback {
            let g = grid_listing(self);
            for (kind, t) in [
                (InstrumentKind::Spot, &g.spot),
                (InstrumentKind::Perpetual, &g.perpetual),
                (InstrumentKind::Future, &g.future),
            ] {
                if p.instruments.counts(&kind)
                    && xynthex_driver::fundamental::feedback_factor(t.lot, t.contract_size)
                        .is_none()
                {
                    return Err("feedback.instruments");
                }
            }
        }
        if xynthex_driver::external::validate(&self.external_feeds).is_err() {
            return Err("external_feeds");
        }
        // When the run declares external feeds (version 5), each external
        // account's feed is one of them (gateway.md 5.5.1, 7.1; XM4-09c). A
        // run that declares none (version 4, XM4-07b) serves no feed, so its
        // accounts' feed field is not checked and every version 4 run still
        // reads and replays.
        if !self.external_feeds.is_empty() {
            let declared: Vec<u32> = self.external_feeds.iter().map(|f| f.id).collect();
            xynthex_core::sessions::validate_external_feeds(&self.external, &declared)?;
        }
        if let Some(c) = &self.continuous {
            c.validate()?;
            // A continuous run rolls; its agents follow the grid alone.
            if !self.allow_roll
                || self.library.is_some()
                || self.controlled.is_some()
                || self.noise_focus.is_some()
                || self.levered.is_some()
            {
                return Err("continuous");
            }
        }
        // Spans as R-M2 bounds them: whole milliseconds within
        // `MAX_HORIZON`, and an end on the clock. A continuous run has no
        // horizon (design 6 item 5): its span is bounded by the clock.
        let horizon = if self.continuous.is_some() {
            SimDuration(u64::MAX)
        } else {
            MAX_HORIZON
        };
        let ms = |d: SimDuration| d.0.is_multiple_of(1_000_000) && d <= horizon;
        if self.step.0 == 0 || !SEC.0.is_multiple_of(self.step.0) {
            return Err("step");
        }
        if self.measured.0 == 0 || !ms(self.measured) {
            return Err("measured");
        }
        if !ms(self.warm_up) {
            return Err("warm_up");
        }
        // The start is an instant (B4's is in 2027): only the end must stay
        // on the clock, with a horizon of room for the run's schedule.
        let room = if self.continuous.is_some() {
            DAY
        } else {
            MAX_HORIZON
        };
        if self
            .checked_end()
            .and_then(|e| e.0.checked_add(room.0))
            .is_none()
        {
            return Err("start");
        }
        // The index, marks and option marks are armed at `start + k * 1 s`
        // and an option mark is published only at an instant on its grid
        // (ECON 5): a start off that grid would run with no option mark
        // and no option quote.
        if !self.start.0.is_multiple_of(mark_grid().0) {
            return Err("start: off the mark grid");
        }
        // Sizes: bounded well above every value of B4, its sweeps, R-FULL
        // and R-M3, so a manifest cannot ask for an unbounded run.
        if self.requote_interval < MIN_REQUOTE || self.requote_interval > HOUR {
            return Err("requote_interval");
        }
        if self.ladder.levels == 0
            || self.ladder.levels > MAX_LADDER_LEVELS
            || self.ladder.step == 0
            || self.ladder.step > MAX_LADDER_STEP
        {
            return Err("ladder");
        }
        if let Some(m) = &self.market {
            m.validate()?;
            // A roster is recorded in fundamental block version 15 only,
            // which funds on the grid; a continuous run's block (version
            // 13) records none.
            if m.has_roster() && (!self.funding_on_grid || self.continuous.is_some()) {
                return Err("market.linear_makers");
            }
            // The fair price of a future needs its expiry from the grid.
            let fair = |m: &MakerLayout| !m.fair_weight.is_zero();
            let r = &m.linear_makers;
            if [&r.spot, &r.future, &r.perpetual]
                .iter()
                .any(|set| set.as_slice().iter().any(fair))
                && !self.rolls_in_run()
            {
                return Err("market.linear_makers");
            }
            // Every extra maker's endowment has a value ([`maker_endowment`]).
            if extra_makers(self)
                .iter()
                .any(|(_, book, m)| limit_notional(self, *book, m.most_lots()).is_none())
            {
                return Err("market.linear_makers");
            }
        }
        if let Some(t) = &self.takers {
            t.validate()?;
            // The profile follows the grid (its noise traders, its parity
            // arbitrageurs), beside the live market profile only.
            if self.market.is_none()
                || !self.rolls_in_run()
                || !(1..=t.noise.len())
                    .contains(&usize::try_from(self.noise_traders).unwrap_or(usize::MAX))
                || self.noise_focus.is_some()
                || self.library.is_some()
            {
                return Err("takers");
            }
        }
        if !crate::desks::valid(self) {
            return Err("desks");
        }
        // Recorded beside a population, whose parameters they take.
        if self.reserves != Reserves::NONE
            && (self.takers.is_none()
                || self.impact_level_cap.is_none()
                || self.reserves.total() > MAX_RESERVES)
        {
            return Err("reserves");
        }
        if self.extra_feeds > MAX_EXTRA_FEEDS {
            return Err("extra_feeds");
        }
        if self.latency_agents > MAX_LATENCY_AGENTS {
            return Err("latency_agents");
        }
        if self.noise_traders > MAX_NOISE_TRADERS {
            return Err("noise_traders");
        }
        if self.options_mms == 0 || OMM_FIRST + self.options_mms > ARB {
            return Err("options_mms");
        }
        if self.noise_traders == 0 {
            return Err("noise_traders");
        }
        if let Some(b) = &self.baselines {
            if self.controlled.is_none() {
                return Err("baselines without controlled slots");
            }
            if b.max_commands == 0
                || b.max_steps == 0
                // Initial orders go to a linear instrument listed at t_0
                // (spot, the futures, the perpetual: ids 0 to PERP).
                || b.initial.iter().any(|(i, _, lots)| *lots == 0 || i.0 > PERP.0)
                || u64::try_from(b.initial.len()).unwrap_or(u64::MAX) >= b.max_commands
                || !b.params.windows(2).all(|w| w[0].0 < w[1].0)
                || xynthex_agents::baseline::BaselineSpec::from_params(&b.roster, &b.params)
                    .is_err()
            {
                return Err("baselines");
            }
            // The run ends at b_(max_steps): it must come before the
            // scheduled stop, as for a policy episode (DES-BENCH 4.1).
            if let Some(c) = &self.controlled {
                let last = c
                    .step
                    .0
                    .checked_mul(b.max_steps.saturating_add(1))
                    .and_then(|d| d.checked_add(c.decision_offset.0))
                    .and_then(|d| self.start.0.checked_add(d));
                if last.is_none_or(|l| l >= self.end().0) {
                    return Err("baselines past the scenario stop");
                }
            }
        }
        if let Some(c) = &self.controlled {
            c.validate()?;
            // At least one decision inside the run. That the stop falls
            // after `b_(max_steps)` is the environment's check, which
            // knows `max_steps` (ADR 0016 section 3).
            if c.step.0.saturating_add(c.decision_offset.0)
                > self.warm_up.0.saturating_add(self.measured.0)
            {
                return Err("controlled.step");
            }
            // A lockstep run has no external participant of the gateway:
            // its controllers are its only external agents.
            if !self.external.is_empty() || !self.external_feeds.is_empty() {
                return Err("controlled with external accounts");
            }
        }
        let ids = agent_ids(self);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() != ids.len() {
            return Err("agent ids");
        }
        // The calendar first: `initial_grid` divides by its day.
        self.calendar.validate().map_err(|_| "calendar")?;
        let grid = grid_listing(self)
            .start_grid(self.start)
            .map_err(|_| "start")?;
        let first = self
            .calendar
            .expiry(grid.option_days()[0])
            .map_err(|_| "start")?;
        // The parity arbitrageur is built once on the chain of the second
        // future and never told of a settlement, so across a roll it would
        // keep trading settled instruments: refused unless the host moves
        // it to the next chain (a run that follows the grid).
        if self.allow_roll && self.arbitrageur && !self.follows_grid() {
            return Err("allow_roll with the parity arbitrageur");
        }
        if first <= self.end() && !self.allow_roll {
            return Err("start: an expiry falls in the run");
        }
        // Every value a constructor of the run would refuse is refused
        // here, typed, so a configuration read from a manifest never
        // panics a replay (CORE 10.2).
        let k = constants();
        grid_listing(self)
            .validate(
                self.start,
                k.reference.fixing_interval,
                k.reference.index_interval,
            )
            .map_err(|_| "calendar, window or strikes")?;
        FundingEngine::new(funding_params(self), &[PERP]).map_err(|_| "funding")?;
        if let Some(p) = &self.relation_arb {
            p.validate()?;
        }
        if let Some(l) = &self.library {
            if l.name.is_empty() || l.name.len() > 64 {
                return Err("library.name");
            }
            if l.tier != xynthex_tape::manifest::Tier::CrossPlatform {
                return Err("library.tier");
            }
            if !self.external_feeds.is_empty() {
                return Err("library with external feeds");
            }
            l.occurrence.validate(self.measured, self.step)?;
        }
        FundamentalSource::with_regimes(
            self.fundamental,
            &self.regimes(),
            self.start,
            self.step,
            self.seed,
            FUNDAMENTAL_STREAM,
        )
        .map_err(|_| "fundamental")?;
        if let Some(p) = &self.liquidation {
            p.validate_under(&self.margin_rule)?;
        }
        if let Some(f) = &self.fund {
            f.validate()?;
        }
        if let Some(pm) = self.margin_rule.pm() {
            pm.validate()?;
        }
        // The maker skew applies to the maker of the focus book, so the
        // focus must be a linear book of the listing at the start (XM5-11,
        // DES-SCEN 4).
        if self
            .noise_focus
            .is_some_and(|f| linear_book(f.instrument).is_none())
        {
            return Err("noise_focus.instrument");
        }
        if let Some(l) = &self.library {
            self.validate_windows(&l.windows)?;
        }
        if let Some(f) = self.noise_focus
            && (f.buy_per_mille > 1000
                || f.max_lots == 0
                || f.max_lots > 1_000
                || f.maker_skew < Decimal::ZERO
                || f.maker_skew >= Decimal::new(5, 2)
                || f.maker_limit < 10
                || f.maker_limit > 1_000_000)
        {
            return Err("noise_focus");
        }
        if let Some(l) = self.levered {
            // At most 1,000 M USDC, what one deposit call may add (QA N37).
            if l.endowment <= 0 || l.endowment > 1_000_000_000_000_000 {
                return Err("levered.endowment");
            }
            if l.lots == 0 || l.lots > 1_000_000 {
                return Err("levered.lots");
            }
            if l.at.0 == 0 || !l.at.0.is_multiple_of(1_000_000) || l.at >= self.measured {
                return Err("levered.at");
            }
            if l.orders == 0
                || l.orders > 1_000
                || (l.orders > 1 && (l.every.0 == 0 || !l.every.0.is_multiple_of(1_000_000)))
            {
                return Err("levered.orders");
            }
        }
        Ok(())
    }
}

/// The linear maker's book of a linear instrument of the listing at the
/// start (ECON 3.1 ids): spot 0, the futures 1 to 5 by rank, the perpetual
/// 6.
pub(crate) fn linear_book(id: InstrumentId) -> Option<xynthex_agents::linear_mm::LinearBook> {
    use xynthex_agents::linear_mm::LinearBook;
    match id.0 {
        0 => Some(LinearBook::Spot),
        1..=5 => Some(LinearBook::Future {
            rank: id.0 as usize - 1,
        }),
        6 => Some(LinearBook::Perpetual),
        _ => None,
    }
}

impl RFullConfig {
    /// The agent windows of a library scenario (DES-SCEN 4): at most
    /// [`crate::library::MAX_WINDOWS`], ascending by agent id then `from`;
    /// each non-empty, inside the run (offsets from `start`, at most
    /// `warm_up + measured`), apart from the agent's
    /// next window; `focus` on a noise trader with the run's noise focus
    /// set, `withdraw` on a linear or an options maker.
    fn validate_windows(
        &self,
        windows: &[crate::library::AgentWindow],
    ) -> Result<(), &'static str> {
        use crate::library::Behaviour;
        if windows.len() > crate::library::MAX_WINDOWS {
            return Err("library.agents");
        }
        for w in windows {
            let span = self
                .warm_up
                .0
                .checked_add(self.measured.0)
                .ok_or("library.agents.span")?;
            if w.from >= w.to || w.to.0 > span {
                return Err("library.agents.span");
            }
            let noise = w.agent >= NOISE_FIRST && w.agent - NOISE_FIRST < self.noise_traders;
            let maker = (LMM_FIRST..LMM_FIRST + LINEAR_BOOKS).contains(&w.agent)
                || extra_maker_ids(self).contains(&w.agent)
                || (w.agent >= OMM_FIRST && w.agent - OMM_FIRST < self.options_mms);
            match w.behaviour {
                Behaviour::Focus if noise && self.noise_focus.is_some() => {}
                Behaviour::Withdraw if maker => {}
                _ => return Err("library.agents.behaviour"),
            }
        }
        if windows.windows(2).any(|p| {
            (p[0].agent, p[0].from) >= (p[1].agent, p[1].from)
                || (p[0].agent == p[1].agent && p[0].to >= p[1].from)
        }) {
            return Err("library.agents.order");
        }
        Ok(())
    }

    /// The windows of `agent`, as instants.
    fn windows_of(&self, agent: u32) -> Vec<(SimTime, SimTime, crate::library::Behaviour)> {
        let Some(l) = &self.library else {
            return Vec::new();
        };
        l.windows
            .iter()
            .filter(|w| w.agent == agent)
            .map(|w| {
                (
                    SimTime(self.start.0.saturating_add(w.from.0)),
                    SimTime(self.start.0.saturating_add(w.to.0)),
                    w.behaviour,
                )
            })
            .collect()
    }
}

/// The linear books in the order of their base makers' ids: the spot
/// book, the perpetual, then the futures by rank.
pub(crate) fn linear_books() -> Vec<xynthex_agents::linear_mm::LinearBook> {
    use xynthex_agents::linear_mm::LinearBook;
    [LinearBook::Spot, LinearBook::Perpetual]
        .into_iter()
        .chain((0..5).map(|rank| LinearBook::Future { rank }))
        .collect()
}

/// The extra linear makers of a run, by id: each with its book and its
/// layout. Empty without a roster in the market profile.
#[must_use]
pub fn extra_makers(
    cfg: &RFullConfig,
) -> Vec<(u32, xynthex_agents::linear_mm::LinearBook, MakerLayout)> {
    let Some(m) = &cfg.market else {
        return Vec::new();
    };
    let per_book = u32::try_from(MAX_BOOK_MAKERS).unwrap_or(u32::MAX);
    linear_books()
        .into_iter()
        .zip(0u32..)
        .flat_map(|(book, b)| {
            m.linear_makers
                .of(book)
                .iter()
                .zip(0u32..)
                .map(move |(layout, k)| (LMM_EXTRA_FIRST + b * per_book + k, book, *layout))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The ids of [`extra_makers`].
fn extra_maker_ids(cfg: &RFullConfig) -> Vec<u32> {
    extra_makers(cfg).into_iter().map(|(id, _, _)| id).collect()
}

/// XYZ per lot of a linear book of the grid listing: 0.001 on the spot
/// book, 0.01 on a future, 1 on the perpetual.
pub(crate) fn xyz_per_lot(book: xynthex_agents::linear_mm::LinearBook) -> Decimal {
    use xynthex_agents::linear_mm::LinearBook;
    match book {
        LinearBook::Spot => Decimal::new(1, 3),
        LinearBook::Future { .. } => Decimal::new(1, 2),
        LinearBook::Perpetual => Decimal::ONE,
    }
}

/// The USDC an extra maker's account is endowed with, in cash quanta:
/// every agent's [`AGENT_CASH`] plus the whole notional of its inventory
/// limit at the run's initial index (`limit * XYZ per lot * S_0`). The
/// gate checks the makers' orders against their collateral like anyone's
/// (initial margin 10 %), and [`AGENT_CASH`] (10,000,000 USDC) covers only
/// about 100,000 lots of the perpetual: a maker with a limit of 1,000,000
/// lots there holds up to 1,000,000,000 USDC of notional. With its limit's
/// notional in cash its collateral stays above ten times the initial
/// margin of a full inventory, so its orders are never refused for margin
/// and, in a run with liquidation on, it is never liquidated short of the
/// index moving by more than its whole value against a full inventory.
///
/// [`RFullConfig::validate`] refuses a roster whose notional has no value
/// in cash quanta (an initial index out of any range), so a validated run
/// never falls back to [`AGENT_CASH`] alone.
#[must_use]
pub fn maker_endowment(
    cfg: &RFullConfig,
    book: xynthex_agents::linear_mm::LinearBook,
    limit: u64,
) -> i128 {
    AGENT_CASH.saturating_add(limit_notional(cfg, book, limit).unwrap_or(0))
}

/// The notional of `limit` lots of `book` at the initial index, in cash
/// quanta, rounded up; `None` if it has no value there.
fn limit_notional(
    cfg: &RFullConfig,
    book: xynthex_agents::linear_mm::LinearBook,
    limit: u64,
) -> Option<i128> {
    Decimal::from(limit)
        .checked_mul(xyz_per_lot(book))
        .and_then(|x| x.checked_mul(cfg.fundamental.s0))
        .and_then(|x| x.checked_mul(Decimal::from(1_000_000)))
        .map(|x| x.ceil())
        .filter(|x| x.scale() == 0 && x.mantissa() >= 0)
        .map(|x| x.mantissa())
}

/// Every agent id of a run, ascending: the base linear makers, options
/// makers, the arbitrageur, the relation arbitrageur, the leveraged
/// account, the controlled agents, the noise traders, the other takers of
/// a taker profile ([`crate::takers`]), the extra linear makers of a
/// roster ([`extra_makers`]), the makers of several books
/// ([`crate::desks`]), the reserve accounts ([`Reserves`]).
///
/// Ascending is a rule, not a habit: the venue registers the accounts in
/// this order and reports them in it (the collateral step's views), while
/// a venue restored from a checkpoint lists them by id, so any other order
/// would make a replay through a checkpoint differ from the run. A test
/// holds it for the `serve` presets.
pub(crate) fn agent_ids(cfg: &RFullConfig) -> Vec<u32> {
    let mut ids: Vec<u32> = (0..LINEAR_BOOKS).map(|k| LMM_FIRST + k).collect();
    ids.extend((0..cfg.options_mms).map(|k| OMM_FIRST + k));
    if cfg.arbitrageur {
        ids.push(ARB);
    }
    if cfg.relation_arb.is_some() {
        ids.push(RELARB);
    }
    if cfg.levered.is_some() {
        ids.push(LEVERED);
    }
    if let Some(c) = &cfg.controlled {
        ids.extend((0..c.count).map(|k| CONTROLLED_FIRST + k));
    }
    ids.extend((0..cfg.noise_traders).map(|k| NOISE_FIRST + k));
    if let Some(t) = &cfg.takers {
        ids.extend(t.ids());
    }
    ids.extend(extra_maker_ids(cfg));
    ids.extend(crate::desks::desk_ids(cfg));
    ids.extend(cfg.reserves.ids().into_iter().flatten());
    ids
}

/// A maker of a roster on `book` and its refill delay.
fn linear_maker(
    book: xynthex_agents::linear_mm::LinearBook,
    layout: &MakerLayout,
) -> (LinearMarketMaker, Option<SimDuration>) {
    let refill = (layout.refill.0 != 0).then_some(layout.refill);
    let m = LinearMarketMaker::new(LinearMmConfig {
        book,
        size: layout.size,
        half_spread: layout.half_spread,
        skew: layout.skew,
        limit: layout.limit,
    })
    .with_ladder(Ladder {
        levels: layout.levels,
        step: layout.step,
    })
    .with_size_step(layout.size_step)
    .with_requote_move(layout.requote_move)
    .with_fair_weight(layout.fair_weight)
    .with_past_limit(layout.past_limit)
    .with_refill(refill.is_some());
    (m, refill)
}

/// What agent `id` starts the run with: cash and base quanta.
fn endowment_of(cfg: &RFullConfig, id: u32) -> (i128, i128) {
    if cfg.reserves.has(id) {
        return (0, 0);
    }
    if let Some(l) = cfg.levered
        && id == LEVERED
    {
        return (l.endowment, 0);
    }
    // An extra maker is endowed for its inventory limit, a maker of several
    // books for all of them.
    let desk = crate::desks::desk_ids(cfg)
        .zip(&cfg.desks)
        .find(|(desk, _)| *desk == id);
    let cash = match desk {
        Some((_, d)) => crate::desks::desk_endowment(cfg, d),
        None => extra_makers(cfg)
            .into_iter()
            .find(|(maker, _, _)| *maker == id)
            .map_or(AGENT_CASH, |(_, book, layout)| {
                maker_endowment(cfg, book, layout.most_lots())
            }),
    };
    (cash, AGENT_BASE)
}

/// The real calendar, expiries at 08:00 UTC, a one hour listing lead.
fn calendar() -> Calendar {
    Calendar::real(SimDuration(8 * HOUR.0), HOUR)
}

fn template(m: Decimal, lot: Decimal, fees: FeeSchedule) -> Template {
    Template {
        contract_size: m,
        tick: Decimal::new(1, 2),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        collar: Ticks(1_000),
        fees,
    }
}

/// The grid listing of R-FULL: ECON 3.9 strikes around `S_0 = 1000`, a 30
/// minute window, the R-M2 instrument terms and fees.
fn grid_listing(cfg: &RFullConfig) -> GridListing {
    let k = constants();
    GridListing {
        calendar: cfg.calendar,
        strikes: cfg.strikes.clone(),
        second_weekly: true,
        window: cfg.window,
        near_at_start: cfg.rolls_in_run(),
        window_starts: cfg
            .carried_fixings
            .iter()
            .map(|c| (c.expiry, c.start))
            .collect(),
        underlying: AssetCode::new("XYZ").expect("code"),
        quote: AssetCode::new("USDC").expect("code"),
        spot: template(Decimal::ONE, Decimal::new(1, 3), k.linear_fees),
        future: template(Decimal::new(1, 2), Decimal::ONE, k.linear_fees),
        perpetual: template(Decimal::ONE, Decimal::ONE, k.linear_fees),
        option: template(Decimal::new(1, 1), Decimal::ONE, k.option_fees),
        cash_quantum: CashQuantum::MICRO,
    }
}

/// The funding parameters of a run of `cfg`.
pub(crate) fn funding_params(cfg: &RFullConfig) -> FundingParams {
    let k = constants();
    FundingParams {
        interval: cfg.funding,
        premium_interval: cfg.premium_interval,
        impact_qty: k.funding_impact_qty,
        r: k.reference.r,
        q: k.reference.q,
        c1: k.funding_c1,
        cap: k.funding_cap,
    }
}

/// The instruments a run of `cfg` lists at its start (the grid listing
/// at `t_0`), each with its listing price, as a fresh venue lists them
/// (XM6-23: the environment checks its profile against them).
#[must_use]
pub fn initial_listing(cfg: &RFullConfig) -> Vec<(ValidatedSpec, Ticks)> {
    let (mut venue, mut clock) = venue(cfg);
    if clock.set(cfg.start).is_err() {
        return Vec::new();
    }
    venue
        .apply(Seq(1), cfg.start, &VenueInput::Step(VenueStep::GridListing))
        .into_iter()
        .filter_map(|o| match o {
            VenueOutput::Listed(spec, price, _) => Some((spec, price)),
            _ => None,
        })
        .collect()
}

/// The venue of a run, before its listing: every agent's account endowed.
/// A fresh venue of `cfg` with no input applied: for a replay one input at
/// a time (the hub's differential test, XM4-09).
#[must_use]
pub fn fresh_venue(cfg: &RFullConfig) -> (Venue, BookClockSetter) {
    venue(cfg)
}

/// The reference engine of a run of `cfg`, before its first input.
fn references(cfg: &RFullConfig) -> ReferenceEngine {
    let mut reference = constants().reference;
    // `I_t = S_t` (ECON 4): the index starts at the fundamental's initial
    // value, 1,000 in every preset unless a run carries another (`s0`).
    reference.initial_index = cfg.fundamental.s0;
    if let Some(m) = cfg.market {
        reference.vol = m.vol;
    }
    ReferenceEngine::new(reference)
        .and_then(|r| match cfg.futures_basis {
            Some(rule) => r.with_futures_basis(rule),
            None => Ok(r),
        })
        .and_then(|r| r.with_carried_fixings(&cfg.carried_fixings))
        .expect("references")
}

/// The options of [`initial_listing`], each with the mark it is listed at.
/// Without the venue, whose books take a second to build.
pub(crate) fn initial_options(cfg: &RFullConfig) -> Vec<(ValidatedSpec, MarkEvent)> {
    let (mut refs, grid, t) = (references(cfg), grid_listing(cfg), cfg.start);
    let carried = cfg.carried.iter().map(|c| c.symbol.clone());
    let legs = cfg.carried_legs.iter().map(|c| c.symbol.clone());
    let keep: Vec<String> = carried.chain(legs).collect();
    let listed = grid_specs(&grid, t, 0, &keep, |expiry| {
        refs.listing_centre(t, expiry, grid.window_at(expiry, t))
            .map_err(|e| e.to_string())
    });
    let Ok((listed, _)) = listed else {
        return Vec::new();
    };
    let mut taus = xynthex_core::reference::TauCache::new();
    listed
        .into_iter()
        .filter_map(|(spec, _, _)| {
            let mark = refs.list_with(&spec, t, Some(&mut taus)).ok()??;
            linear_book(spec.spec().id)
                .is_none()
                .then_some((spec, mark))
        })
        .collect()
}

fn venue(cfg: &RFullConfig) -> (Venue, BookClockSetter) {
    let k = constants();
    let accounts: Vec<AccountId> = agent_ids(cfg).into_iter().map(AccountId).collect();
    let (clock, setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u64_pair(k.namespace, cfg.seed), false);
    let mut grants: Vec<(AccountId, CashQ, BaseQ)> = accounts
        .iter()
        .map(|a| {
            let (cash, base) = endowment_of(cfg, a.0);
            (*a, CashQ(cash), BaseQ(base))
        })
        .collect();
    grants.extend(cfg.external.iter().map(|e| (e.account, e.cash, e.base)));
    let accounts: Vec<AccountId> = grants.iter().map(|(a, _, _)| *a).collect();
    let mut ledger = Ledger::new(CashQuantum::MICRO, &accounts, Vec::new()).expect("ledger");
    // The arbitrage desks' fee tier (feat/arb-packages): configuration, so
    // a restored venue has it too.
    if let Some((t, a)) = cfg
        .takers
        .as_ref()
        .and_then(|t| t.arbitrage.map(|a| (t, a)))
    {
        let [_, _, reserves, _] = cfg.reserves.ids();
        for id in t.arbitrageur_ids().into_iter().chain(reserves) {
            ledger
                .set_taker_tier(AccountId(id), a.taker_bps)
                .expect("fee tier: an agent account, validated with the profile");
        }
    }
    ledger
        .apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: cfg.start,
            grants,
        })
        .expect("endowment");
    if let Some(fund) = cfg.fund {
        ledger
            .apply(&LedgerInput::InsuranceEndowment {
                seq: Seq(0),
                t: cfg.start,
                amount: CashQ(fund.endowment),
            })
            .expect("insurance endowment");
    }
    let gate = Gate::new(k.margin, None).with_rule(cfg.margin_rule.clone());
    let exchange = LedgeredExchange::new(Exchange::new(router, gate), ledger).expect("venue");
    let refs = references(cfg);
    let funding = FundingEngine::new(funding_params(cfg), &[PERP]).expect("funding");
    let mut venue = Venue::new(exchange, refs, funding, k.margin, k.decimals, accounts)
        .with_grid(grid_listing(cfg))
        .with_external_accounts(cfg.external.iter().map(|e| (e.account, e.max_sessions)))
        .expect("external accounts: validated with the configuration");
    if let Some(params) = cfg.liquidation {
        venue = venue.with_liquidation(params);
    }
    if let Some(fund) = cfg.fund {
        venue = venue.with_adl_max_shift(fund.max_shift);
    }
    venue.set_trigger_cascade_cap(cfg.trigger_cap);
    let venue = venue
        .with_carried(cfg.carried.clone())
        .with_carry_settled(cfg.carry_settled.clone())
        .with_hedged(cfg.hedged.iter().copied(), cfg.carried_legs.clone())
        .expect("hedged accounts: validated with the configuration");
    (venue, setter)
}

/// What R-FULL fixes for its agents: every quoting, trading and latency
/// parameter in one value, so a change shows in one place and in the test
/// that pins it. R-FULL run files (XM3-20) record it in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentParams {
    /// Linear makers: size, half spread, skew and limit (the book is set
    /// per maker by `per_book`).
    pub linear: LinearMmConfig,
    /// Options makers, with the run's requote interval.
    pub options: OptionsMmConfig,
    /// Noise traders' defaults on the 647 instruments.
    pub noise: NoiseConfig,
    /// Arbitrageur: `tau`, package, deadline, taker fees of the option and
    /// the future legs in bps, and the option fee cap.
    pub arb_tau: Decimal,
    /// XYZ per package.
    pub arb_package: Decimal,
    /// How long a package may work.
    pub arb_deadline: SimDuration,
    /// Taker bps of an option leg.
    pub arb_option_bps: i64,
    /// Taker bps of the future leg.
    pub arb_future_bps: i64,
    /// Option fee cap.
    pub arb_option_cap: Decimal,
    /// Report latency of every agent.
    pub report_latency: LatencyModel,
    /// Market data latency of the stochastic latency agents.
    pub latency_agent_model: LatencyModel,
}

/// The pinned agent parameters of R-FULL, with the options makers'
/// `requote_interval`.
#[must_use]
pub fn agent_params(requote_interval: SimDuration) -> AgentParams {
    AgentParams {
        linear: LinearMmConfig {
            book: xynthex_agents::linear_mm::LinearBook::Spot,
            size: Lots(10),
            half_spread: Decimal::new(2, 3),
            skew: Decimal::new(1, 3),
            limit: 10_000,
        },
        options: OptionsMmConfig {
            size: Lots(1),
            half_spread: Decimal::new(5, 2),
            skew: Decimal::new(1, 2),
            limit: 1_000,
            requote_move: Decimal::new(2, 3),
            requote_interval,
            floor_ticks: OMM_FLOOR_TICKS,
        },
        noise: NoiseConfig::new((0..BOOKS).map(InstrumentId)),
        arb_tau: Decimal::new(1, 2),
        arb_package: Decimal::ONE,
        arb_deadline: SimDuration(500_000_000),
        arb_option_bps: 3,
        arb_future_bps: 5,
        arb_option_cap: Decimal::new(125, 3),
        report_latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        latency_agent_model: LatencyModel::Exponential {
            floor: SimDuration(1_000_000),
            mean: SimDuration(5_000_000),
        },
    }
}

/// [`agent_params`] of `cfg`, with its market profile's spreads and noise
/// weights (XM8-26) when it has one. The profile's linear sizes are per
/// book, applied where the linear makers are built.
#[must_use]
pub fn agent_params_of(cfg: &RFullConfig) -> AgentParams {
    let mut p = agent_params(cfg.requote_interval);
    if let Some(m) = cfg.market {
        p.linear.half_spread = m.linear_half_spread;
        p.options.half_spread = m.options_half_spread;
        let w = m.noise_weights;
        p.noise.instruments = (0..BOOKS)
            .flat_map(|id| {
                let n = match linear_book(InstrumentId(id)) {
                    Some(xynthex_agents::linear_mm::LinearBook::Spot) => w.spot,
                    Some(xynthex_agents::linear_mm::LinearBook::Perpetual) => w.perpetual,
                    Some(xynthex_agents::linear_mm::LinearBook::Future { .. }) => w.future,
                    None => 1,
                };
                std::iter::repeat_n(InstrumentId(id), n as usize)
            })
            .collect();
    }
    p
}

/// A class 4 delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// Start every agent.
    Start,
    /// Instruments listed at one input, to the makers.
    Listed(Vec<ValidatedSpec>),
    /// Instruments settled at one input, to the makers.
    Expired(Vec<InstrumentId>),
    /// One step's published marks, then the published index as the
    /// fundamental (host rules 1 and 2).
    Marks(Vec<MarkEvent>, Decimal),
    /// A feed delivery and the index at its batch, for feed `id`, with the
    /// public trades of the batch's input on feed 0 of a run with
    /// controlled agents (XM6-17b0), empty otherwise.
    Feed(
        u32,
        FeedMessage,
        Decimal,
        Vec<crate::lockstep_rfull::PublicTrade>,
    ),
    /// An execution report.
    Report(AgentId, Order),
    /// A noise trader's wakeup at its `next_arrival()`, or a limit
    /// taker's at its `next_wake()` (feat/takers).
    Wake(AgentId),
    /// A delivery of a taker profile arbitrageur's own feed at which it may
    /// look at its books, by agent (feat/takers). The message waits in its
    /// replica, and the books take it when it looks.
    TakerFeed(AgentId),
    /// An options maker's requote timer, by index (XM3-16b).
    Requote(usize),
    /// A linear maker's refill timer, by index: its refill delay after the
    /// first of the fills it answers (a market profile with a roster).
    Refill(usize),
    /// The refill timer of a maker of several books, by index.
    DeskRefill(usize),
    /// The makers look at the flow since the last marks (ADR 0017 section
    /// 2.2).
    Flow,
    /// The host wake at an edge of an agent window (XM5-11, DES-SCEN 4):
    /// `true` at `from`, `false` at `to`.
    Window(AgentId, bool),
    /// A published funding record (rate, mark), to the relation
    /// arbitrageur only.
    Funding(Decimal, Decimal),
    /// External feed `feed`'s release at `at` (`docs/design/gateway.md`
    /// 6.2): the loop tells the hub up to which input, the last one whose
    /// release landed on `at` (one delivery per feed and instant);
    /// no agent reads it.
    FeedRelease {
        /// The feed.
        feed: u32,
        /// The release instant.
        at: SimTime,
    },
    /// A controlled agent's decision timer (XM6-22; DES-MARL 1): the only
    /// decision delivery of a lockstep run. The AFAP host never arms it.
    Decide(AgentId),
    /// A funding flow of a controlled agent's account, booked at the
    /// instant it carries, delivered at the marks latency after it (ADR
    /// 0016 sections 4 and 12). The AFAP host never pushes it.
    AccountFunding(AgentId, xynthex_core::ledger::CcpFlow, SimTime),
    /// A continuous run's retirement of the instruments of expiry `expiry`
    /// (XM9-M4): the takers (noise traders, the parity arbitrageur) at the
    /// opening of its settlement window, the makers [`MAKER_RETIRE_LEAD`]
    /// before it, so no agent sends an order that reaches a settled book.
    Retire {
        /// The expiry.
        expiry: SimTime,
        /// The takers, or the makers.
        takers: bool,
    },
    /// A lifecycle event of a controlled agent's account (settlement or
    /// exercise, liquidation, ADL), delivered at the marks latency after
    /// its input (XM6-23; ADR 0016 section 12). The AFAP host never
    /// pushes it.
    AccountLifecycle(AgentId, crate::lockstep_rfull::Lifecycle),
}

/// Who an agent id belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Linear(usize),
    Options(usize),
    Arb,
    Rel,
    Noise(usize),
    Levered,
    Desk(usize),
}

/// How far the flow since the last marks moves the value before the makers
/// quote ahead of them, in log units: one basis point, under what a taker
/// pays in fees.
const FLOW_MOVE: f64 = 1e-4;
/// How long after a trade they do: before any refill, whose delay counts from
/// the maker's report.
const FLOW_DELAY: SimDuration = SimDuration(5_000_000);

/// What the linear makers quote around between two marks (ADR 0017 section
/// 2.2).
#[derive(Default)]
struct FlowQuotes {
    /// The last marks of the books whose trades count, as delivered, each
    /// with the fair price there (ADR 0035), if it has one.
    marks: Vec<(MarkEvent, Option<Decimal>)>,
    /// The impact level in those marks, and in the ones on their way.
    level: f64,
    coming: f64,
    /// How far ahead of the marks the makers quote, in log units.
    ahead: f64,
    /// A [`Delivery::Flow`] is on its way.
    armed: bool,
    /// What the impact also reads of the trades, if it does (ADR 0017
    /// section 2.3).
    by_delta: Option<crate::flow::ByDelta>,
}

/// The driver side of R-FULL.
pub struct RFullHooks {
    cfg: RFullConfig,
    end: SimTime,
    /// The fundamental through the live adapter (XM6-12) with the declared
    /// feedback term (XM6-13); with no term (`exogenous`) its path is the
    /// plain source's.
    fundamental: LiveFundamental<(SimTime, xynthex_core::outputs::Trade), Option<LinearImpactTerm>>,
    /// There when the impact counts what the makers take.
    flow: Option<FlowQuotes>,
    feeds: Vec<Feed>,
    reports: ReportRouter,
    linear: Vec<(LinearMarketMaker, AgentSlot)>,
    /// Each linear maker's refill delay, `None` for one that waits for the
    /// next mark, and whether its refill timer is armed.
    refills: Vec<(Option<SimDuration>, bool)>,
    options: Vec<(OptionsMarketMaker, AgentSlot)>,
    /// The market makers of several books (ADR 0034).
    desks: crate::desks::DeskHost,
    /// The accounts of `desks`, in order.
    desk_ids: Vec<u32>,
    /// The instant of each options maker's armed requote timer.
    requote_timers: Vec<Option<SimTime>>,
    arb: Option<(Arbitrageur, AgentSlot, SimTime)>,
    rel: Option<(RelationArbitrageur, AgentSlot)>,
    /// The expiries listed to the relation arbitrageur, for its `D(t, T)`.
    rel_expiries: BTreeSet<SimTime>,
    noise: Vec<(NoiseTrader, AgentSlot)>,
    /// The leveraged account's slot, in the liquidation variants.
    levered: Option<AgentSlot>,
    /// Its orders sent so far.
    levered_sent: u32,
    who: BTreeMap<AgentId, Who>,
    index: Decimal,
    md_latency: SimDuration,
    /// The host's copy of the listed grid, to schedule settlements.
    grid: Option<Grid>,
    listed: bool,
    /// A due list at the last 2.8: 2.9 is scheduled at the same instant.
    liquidation_due: bool,
    /// The tops of the arbitrageur's instruments on feed 0, as it delivers.
    arb_tops: crate::tops::Tops,
    /// The last discount it was given, with its instant and expiry: every
    /// delivery of an instant has the same.
    arb_discount: Option<(SimTime, SimTime, Decimal)>,
    /// Fills of the options makers at their floor price (host rule 4).
    floor_fills: u64,
    /// Fills reported to the options makers.
    omm_fills: u64,
    /// The declared external feeds' schedules.
    external: Vec<xynthex_driver::external::ExternalFeed>,
    /// A continuous run's state (XM9-M4); `None` in every other run.
    roll: Option<RollState>,
    /// The taker profile's takers other than the noise traders
    /// (feat/takers); `None` without a profile.
    takers: Option<crate::takers::TakerHost>,
    /// The market activity of a taker profile that has one
    /// (feat/volume-activity); `None` otherwise.
    activity: Option<crate::activity::ActivityHost>,
    /// Where the arbitrageurs' packages are counted for the run's status;
    /// written only, so no output depends on it.
    packages: Option<Arc<xynthex_ws::status::Packages>>,
    /// What an operator sees of the run (ADR 0033), written only but for the
    /// changes below, which read what an actor has.
    board: Option<crate::board::Board>,
    /// The changes of the actors while the run goes on (ADR 0033); `None`
    /// without a gateway.
    changes: Option<changes::Changes>,
    /// Orders sent, and late ones, of retail traders a change replaced.
    noise_past: (u64, u64),
}

/// How long before an expiry the makers of a continuous run stop quoting
/// its instruments: more than any agent's order and report latency, so
/// nothing they send reaches a settled book.
pub const MAKER_RETIRE_LEAD: SimDuration = SEC;

/// What a continuous run's host keeps to follow the grid (XM9-M4).
#[derive(Debug, Default)]
struct RollState {
    /// Every listed instrument not yet settled, by id.
    live: BTreeMap<InstrumentId, ValidatedSpec>,
    /// The expiries whose retirement timers are armed.
    armed: BTreeSet<SimTime>,
    /// The expiries retired for the takers, not yet settled.
    retired: BTreeSet<SimTime>,
    /// The last top up of each agent account.
    topped: BTreeMap<AccountId, SimTime>,
    /// Top ups decided at the input being routed, sent at its dispatch.
    pending: Vec<xynthex_core::venue::AccountAdjust>,
    /// Top ups sent, and their USDC and XYZ.
    top_ups: ContinuousCounts,
}

/// What a continuous run injected and how its agents followed the grid
/// (XM9-M4), reported per run (design 9.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContinuousCounts {
    /// Top ups sent.
    pub top_ups: u64,
    /// USDC injected, in cash quanta.
    pub cash: i128,
    /// XYZ injected, in base quanta.
    pub base: i128,
    /// Rolls of the parity arbitrageur to a new chain.
    pub arb_rolls: u64,
}

impl RFullHooks {
    /// The end of the run.
    pub(crate) const fn end(&self) -> SimTime {
        self.end
    }

    /// The feed replica of feed 0, the one a controlled agent reads
    /// (XM6-22): every book, every delta, at the feed latency.
    pub(crate) fn feed0(&self) -> &Feed {
        &self.feeds[0]
    }

    pub(crate) fn new(cfg: &RFullConfig) -> Self {
        let k = constants();
        let fundamental = FundamentalSource::with_regimes(
            cfg.fundamental,
            &cfg.regimes(),
            cfg.start,
            cfg.step,
            cfg.seed,
            FUNDAMENTAL_STREAM,
        )
        .expect("fundamental");
        let term = cfg
            .feedback
            .term()
            .expect("feedback")
            .map(|t| match cfg.impact_half_life {
                Some(h) => t.with_half_life(h).expect("feedback.half_life"),
                None => t,
            })
            .map(|t| match cfg.impact_level_cap {
                Some(cap) => t.with_level_cap(cap).expect("feedback.level_cap"),
                None => t,
            });
        let fundamental = LiveFundamental::new(fundamental, term);
        let inbound = k.inbound_latency;
        let ids: Vec<InstrumentId> = (0..BOOKS).map(InstrumentId).collect();
        let mut feeds = Vec::new();
        for id in 0..=cfg.extra_feeds {
            feeds.push(
                Feed::new(
                    id,
                    ids.iter().copied(),
                    Conflation::EveryDelta,
                    k.feed_latency,
                    cfg.seed,
                )
                .expect("feed"),
            );
        }
        let params = agent_params_of(cfg);
        for n in 0..cfg.latency_agents {
            let model = params.latency_agent_model;
            feeds.push(
                Feed::new(
                    1_000 + n,
                    ids.iter().copied(),
                    Conflation::EveryDelta,
                    model,
                    cfg.seed,
                )
                .expect("feed"),
            );
        }
        let report = params.report_latency;
        // Each agent trades for the account of the same number.
        // A taker profile's arbitrageurs have their own report latency.
        let reports = ReportRouter::new(
            agent_ids(cfg).into_iter().map(|a| {
                let own = cfg.takers.as_ref().and_then(|t| t.report_latency(a));
                (AgentId(a), own.unwrap_or(report))
            }),
            cfg.seed,
        )
        .with_accounts(
            agent_ids(cfg)
                .into_iter()
                .map(|a| (AccountId(a), AgentId(a))),
        );
        let mut who = BTreeMap::new();
        let lmm = params.linear;
        let delay = |d: SimDuration| (d.0 != 0).then_some(d);
        let base_refill = cfg.market.and_then(|m| delay(m.linear_refill));
        let mut refills = Vec::new();
        let mut linear: Vec<_> = lmm
            .per_book(5)
            .into_iter()
            .enumerate()
            .map(|(n, c)| {
                let id = LMM_FIRST + u32::try_from(n).unwrap_or(0);
                let mut c = c;
                if let Some(f) = cfg.noise_focus
                    && Some(c.book) == linear_book(f.instrument)
                {
                    c.skew = f.maker_skew;
                    c.limit = f.maker_limit;
                }
                if let Some(m) = cfg.market {
                    c.size = m.linear_size.of(c.book);
                }
                let ladder = cfg.market.map_or(cfg.ladder, |m| m.linear_ladder);
                let m = LinearMarketMaker::new(c)
                    .with_ladder(ladder)
                    .with_refill(base_refill.is_some());
                who.insert(AgentId(id), Who::Linear(n));
                refills.push((base_refill, false));
                let slot = AgentSlot::new(AgentId(id), AccountId(id), m.descriptor(), inbound);
                (m, slot)
            })
            .collect();
        // The roster's extra makers, after the base makers: each its own
        // agent and account, with its own layout.
        for (id, book, layout) in extra_makers(cfg) {
            let (m, refill) = linear_maker(book, &layout);
            who.insert(AgentId(id), Who::Linear(linear.len()));
            refills.push((refill, false));
            let slot = AgentSlot::new(AgentId(id), AccountId(id), m.descriptor(), inbound);
            linear.push((m, slot));
        }
        let omm = params.options;
        for (n, id) in crate::desks::desk_ids(cfg).enumerate() {
            who.insert(AgentId(id), Who::Desk(n));
        }
        let passes = crate::desks::quote_options(cfg);
        let options: Vec<_> = (0..cfg.options_mms)
            .map(|n| {
                let id = OMM_FIRST + n;
                let m = OptionsMarketMaker::new(omm)
                    .with_ladder(cfg.ladder)
                    .with_refresh(cfg.requote_refresh)
                    .with_passes(passes);
                who.insert(AgentId(id), Who::Options(n as usize));
                let slot = AgentSlot::new(AgentId(id), AccountId(id), m.descriptor(), inbound);
                (m, slot)
            })
            .collect();
        let mut focus_config = params.noise.clone();
        if let Some(f) = cfg.noise_focus {
            focus_config.instruments = vec![f.instrument];
            focus_config.buy_per_mille = f.buy_per_mille;
            focus_config.max_lots = Lots(f.max_lots);
        }
        // With focus windows the focus holds in them only (XM5-11);
        // without, for the whole run (XM3-20d).
        let windowed = cfg.library.as_ref().is_some_and(|l| {
            l.windows
                .iter()
                .any(|w| w.behaviour == crate::library::Behaviour::Focus)
        });
        let noise_config = if windowed {
            params.noise.clone()
        } else {
            focus_config.clone()
        };
        let noise: Vec<_> = match &cfg.takers {
            // A taker profile: each noise trader with its own config.
            // Fewer noise traders than the profile has: its first ones.
            Some(t) => (0..t
                .noise
                .len()
                .min(usize::try_from(cfg.noise_traders).unwrap_or(usize::MAX)))
                .map(|n| {
                    let id = AgentId(NOISE_FIRST + u32::try_from(n).unwrap_or(u32::MAX));
                    t.noise_config(n)
                        .and_then(|c| NoiseTrader::new(cfg.seed, id, c).ok())
                        .expect("noise traders: validated with the profile")
                })
                .collect(),
            None => population(
                cfg.seed,
                AgentId(NOISE_FIRST),
                cfg.noise_traders,
                &noise_config,
            )
            .expect("noise traders"),
        }
        .into_iter()
        .map(|trader| {
            let windows: Vec<(SimTime, SimTime)> = cfg
                .windows_of(trader.agent().0)
                .into_iter()
                .filter(|w| w.2 == crate::library::Behaviour::Focus)
                .map(|w| (w.0, w.1))
                .collect();
            if windows.is_empty() {
                trader
            } else {
                trader
                    .with_focus(windows, focus_config.clone())
                    .expect("focus windows: validated with the configuration")
            }
        })
        .enumerate()
        .map(|(n, trader)| {
            let id = trader.agent();
            who.insert(id, Who::Noise(n));
            let slot = AgentSlot::new(id, AccountId(id.0), trader.descriptor(), inbound);
            (trader, slot)
        })
        .collect();
        if cfg.arbitrageur {
            who.insert(AgentId(ARB), Who::Arb);
        }
        let levered = cfg.levered.map(|_| {
            who.insert(AgentId(LEVERED), Who::Levered);
            AgentSlot::new(
                AgentId(LEVERED),
                AccountId(LEVERED),
                xynthex_driver::agent::AgentDescriptor {
                    kind: "levered".to_owned(),
                    crate_name: "xynthex-scenarios".to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    tier: xynthex_tape::manifest::Tier::CrossPlatform,
                    think: SimDuration(0),
                },
                inbound,
            )
        });
        let rel = cfg.relation_arb.as_ref().map(|p| {
            who.insert(AgentId(RELARB), Who::Rel);
            let a = RelationArbitrageur::new(p.clone());
            let slot = AgentSlot::new(AgentId(RELARB), AccountId(RELARB), a.descriptor(), inbound);
            (a, slot)
        });
        Self {
            cfg: cfg.clone(),
            end: cfg.end(),
            fundamental,
            flow: matches!(cfg.feedback, Feedback::LinearImpact(p) if p.instruments.by_makers())
                .then(|| FlowQuotes {
                    by_delta: crate::flow::ByDelta::of_run(cfg),
                    ..FlowQuotes::default()
                }),
            feeds,
            reports,
            linear,
            refills,
            requote_timers: vec![None; options.len()],
            options,
            desks: crate::desks::DeskHost::new(cfg, inbound),
            desk_ids: crate::desks::desk_ids(cfg).collect(),
            arb: None,
            rel,
            rel_expiries: BTreeSet::new(),
            noise,
            levered,
            levered_sent: 0,
            who,
            index: cfg.fundamental.s0,
            md_latency: k.marks_latency,
            grid: None,
            listed: false,
            liquidation_due: false,
            arb_tops: crate::tops::Tops::default(),
            arb_discount: None,
            floor_fills: 0,
            omm_fills: 0,
            external: cfg
                .external_feeds
                .iter()
                .map(|f| xynthex_driver::external::ExternalFeed::new(f, cfg.seed))
                .collect(),
            roll: cfg.follows_grid().then(RollState::default),
            takers: cfg.takers.as_ref().map(|t| {
                crate::takers::TakerHost::new(t, cfg.seed, cfg.funding, inbound, cfg.end(), {
                    // The desks' tier where it is lower (feat/arb-packages).
                    let tier = |bps: Decimal| t.arbitrage.map_or(bps, |a| bps.min(a.taker_bps));
                    crate::takers::ArbTerms {
                        option_bps: tier(Decimal::from(params.arb_option_bps)),
                        future_bps: tier(Decimal::from(params.arb_future_bps)),
                        option_cap: params.arb_option_cap,
                        linear_bps: tier(k.linear_fees.taker_bps),
                        funding_prior: xynthex_core::funding::rate_of(
                            &funding_params(cfg),
                            Decimal::ZERO,
                        )
                        .ok()
                        .map(|(_, rate)| rate),
                    }
                })
            }),
            activity: cfg.takers.as_ref().and_then(|t| t.activity).map(|a| {
                crate::activity::ActivityHost::new(a, cfg.seed, cfg.start)
                    .expect("activity: validated with the profile")
            }),
            packages: None,
            board: None,
            changes: None,
            noise_past: (0, 0),
        }
    }

    /// Writes the packages every arbitrageur of the run has started and
    /// executed where the run's status reads them, if it does: after each
    /// report to one of them, so a package counts from its first answer.
    fn count_packages(&self) {
        let Some(packages) = &self.packages else {
            return;
        };
        let (mut started, mut executed) = self
            .takers
            .as_ref()
            .map_or((0, 0), crate::takers::TakerHost::packages);
        if let Some((a, _, _)) = &self.arb {
            started += a.started();
            executed += a.executed();
        }
        if let Some((a, _)) = &self.rel {
            started += u64::try_from(a.records().len()).unwrap_or(u64::MAX);
            executed += a.executed_by_relation().values().sum::<u64>();
        }
        packages.set(started, executed);
    }

    /// A continuous run's counts (XM9-M4); `None` in any other run.
    pub(crate) fn continuous_counts(&self) -> Option<ContinuousCounts> {
        self.roll
            .as_ref()
            .filter(|_| self.cfg.continuous.is_some())
            .map(|r| r.top_ups)
    }

    /// The noise traders' instruments of a run that follows the grid:
    /// every live instrument not retired for the takers, ascending by id,
    /// weighted by kind as the market profile weights the books at the
    /// start. Outside a continuous run the options are left out, as
    /// [`agent_params_of`] leaves them out at the start.
    fn noise_instruments(&self) -> Vec<InstrumentId> {
        let Some(roll) = &self.roll else {
            return Vec::new();
        };
        let w = self.cfg.market.map(|m| m.noise_weights);
        roll.live
            .values()
            .filter(|s| {
                s.spec()
                    .dated
                    .is_none_or(|d| !roll.retired.contains(&d.expiry))
            })
            .flat_map(|s| {
                let n = match (w, s.spec().kind) {
                    (Some(w), InstrumentKind::Spot) => w.spot,
                    (Some(w), InstrumentKind::Perpetual) => w.perpetual,
                    (Some(w), InstrumentKind::Future) => w.future,
                    (_, InstrumentKind::Option { .. }) if self.cfg.continuous.is_none() => 0,
                    _ => 1,
                };
                std::iter::repeat_n(s.spec().id, n as usize)
            })
            .collect()
    }

    /// A continuous run's top up (design 9.3): an agent account whose USDC
    /// or XYZ in its view at `t` is below the threshold, and that was not
    /// topped up in the last simulated day, is brought back to its
    /// endowment on that asset.
    fn check_top_up(
        &mut self,
        t: SimTime,
        view: &xynthex_core::ledger::collateral::CollateralView,
    ) {
        let (Some(roll), Some(c)) = (&mut self.roll, self.cfg.continuous) else {
            return;
        };
        if !self.who.contains_key(&AgentId(view.account.0)) {
            return;
        }
        let low = |have: i128, below: i128, full: i128| {
            if below > 0 && have < below {
                full - have
            } else {
                0
            }
        };
        let cash = low(view.cash_usdc, c.top_up_cash, AGENT_CASH);
        let base = low(view.xyz, c.top_up_base, AGENT_BASE);
        if cash == 0 && base == 0 {
            return;
        }
        if roll
            .topped
            .get(&view.account)
            .is_some_and(|last| t.0 < last.0.saturating_add(DAY.0))
        {
            return;
        }
        roll.topped.insert(view.account, t);
        roll.pending.push(xynthex_core::venue::AccountAdjust {
            account: view.account,
            cash,
            base,
        });
    }

    /// Gives every noise trader the live set of a continuous run.
    fn follow_listings(&mut self) {
        // A taker profile: each noise trader on the live books by its own
        // weights.
        if let (Some(t), Some(roll)) = (&self.cfg.takers, &self.roll) {
            for (n, (trader, _)) in self.noise.iter_mut().enumerate() {
                let Some(w) = t.noise.get(n).map(|s| s.weights) else {
                    continue;
                };
                let set: Vec<InstrumentId> = roll
                    .live
                    .values()
                    .filter(|s| {
                        s.spec()
                            .dated
                            .is_none_or(|d| !roll.retired.contains(&d.expiry))
                    })
                    .flat_map(|s| std::iter::repeat_n(s.spec().id, w.of(s.spec().kind) as usize))
                    .collect();
                // Spot or the perpetual is weighted, so never empty.
                let _ = trader.set_instruments(set);
            }
            return;
        }
        let set = self.noise_instruments();
        if set.is_empty() {
            return;
        }
        for (trader, _) in &mut self.noise {
            // Not empty, so never refused.
            let _ = trader.set_instruments(set.clone());
        }
    }

    /// A continuous run's parity arbitrageur moves to the chain of the
    /// second live future when its own chain is retired (XM9-M4).
    fn roll_arb(&mut self) {
        let Some(roll) = &self.roll else {
            return;
        };
        if !self.cfg.arbitrageur {
            return;
        }
        if let Some((_, _, expiry)) = &self.arb
            && !roll.retired.contains(expiry)
            && roll
                .live
                .values()
                .any(|s| s.spec().dated.is_some_and(|d| d.expiry == *expiry))
        {
            return;
        }
        let specs: Vec<ValidatedSpec> = roll
            .live
            .values()
            .filter(|s| {
                s.spec()
                    .dated
                    .is_none_or(|d| !roll.retired.contains(&d.expiry))
            })
            .cloned()
            .collect();
        let old = self.arb.take();
        self.build_arb(&specs);
        match (old, self.arb.take()) {
            (Some((mut a, slot, _)), Some((new, _, expiry))) => {
                a.roll(new.strikes().to_vec());
                self.arb = Some((a, slot, expiry));
                if let Some(r) = &mut self.roll {
                    r.top_ups.arb_rolls += 1;
                }
            }
            (None, Some(new)) => self.arb = Some(new),
            (old, None) => self.arb = old,
        }
    }

    fn arm(
        &self,
        cx: &mut CalendarCx<'_, Control, Arrival, Delivery>,
        t: SimTime,
        slot: Slot,
    ) -> Result<(), ScheduleError> {
        if t > self.end {
            return Ok(());
        }
        match slot {
            Slot::Fundamental => cx.reserve_fundamental(t).map(|_| ()),
            Slot::System(step) => cx.reserve_system(t, step).map(|_| ()),
            _ => Ok(()),
        }
    }

    /// The next settlement instant of the host's grid.
    fn next_expiry(&self) -> Option<SimTime> {
        let grid = self.grid.as_ref()?;
        self.cfg.calendar.expiry(*grid.option_days().first()?).ok()
    }

    /// The fair price of `instrument` at `now`: the index with its carry to
    /// the expiry of a future, the index for the perpetual; `None` for spot,
    /// whose mark is the index, and for an option.
    fn fair(&self, instrument: InstrumentId, index: Decimal, now: SimTime) -> Option<Decimal> {
        use xynthex_agents::linear_mm::LinearBook;
        match linear_book(instrument)? {
            LinearBook::Spot => None,
            LinearBook::Perpetual => Some(index),
            LinearBook::Future { .. } => {
                let dated = self.roll.as_ref()?.live.get(&instrument)?.spec().dated?;
                index.checked_div(discount(now, dated.expiry))
            }
        }
    }

    /// Every linear maker quotes around where the flow since the last marks
    /// takes them, once that is [`FLOW_MOVE`] away from where they quote, as
    /// if the marks came early. Without it they give the same depth again and
    /// again at the old price, and who moves the index sells them back what
    /// they bought at the new one (QA P75).
    fn quote_ahead(&mut self, cx: &mut AgentCx<'_, Control, Arrival, Delivery>) {
        use xynthex_agents::market_maker::Pass;
        let (Some(f), Some(term)) = (&mut self.flow, self.fundamental.term()) else {
            return;
        };
        let window = self.fundamental.window().iter().map(|(_, trade)| trade);
        // A volume out of range stops the run at the next step.
        let Ok(Some(level)) = term.level_with(window) else {
            return;
        };
        let ahead = level - f.level;
        if (ahead - f.ahead).abs() < FLOW_MOVE {
            return;
        }
        f.ahead = ahead;
        for (m, fair) in &f.marks {
            let moved = |v| xynthex_kernels::fundamental::without_impact(v, -ahead);
            let Some(value) = moved(m.value) else {
                continue;
            };
            let fair = fair.and_then(moved);
            let m = MarkEvent { value, ..*m };
            // The side that leads of every maker, then the other, as at the
            // marks.
            for pass in [Pass::Lead, Pass::Follow] {
                for (lmm, slot) in &mut self.linear {
                    let value = lmm.around(m.value, fair);
                    lmm.on_event(
                        &mut AgentApi::new(slot, cx),
                        &LmmEvent::MarkPass {
                            instrument: m.instrument,
                            value,
                            pass,
                        },
                    );
                }
                self.desks.mark(cx, &m, pass);
            }
        }
    }

    /// Arms each options maker's requote timer at its `next_requote()`
    /// when the run's interval is below the option mark interval (host
    /// rule 6, XM3-16b). At or above it no timer is armed, so B4 at 1 s is
    /// the run of XM3-18.
    fn arm_requotes(
        &mut self,
        cx: &mut AgentCx<'_, Control, Arrival, Delivery>,
    ) -> Result<(), ScheduleError> {
        if self.cfg.requote_interval >= OPTION_MARKS {
            return Ok(());
        }
        for (n, (omm, _)) in self.options.iter().enumerate() {
            let Some(at) = omm.next_requote() else {
                continue;
            };
            let at = SimTime(at.0.max(cx.now().0));
            let armed = &mut self.requote_timers[n];
            if at <= self.end && armed.is_none_or(|t| at < t) {
                cx.push_timer(at, Delivery::Requote(n))?;
                *armed = Some(at);
            }
        }
        Ok(())
    }

    /// The parity arbitrageur on the chain of the second future, built at
    /// the first listing: one strike entry per listed strike of that chain.
    fn build_arb(&mut self, specs: &[ValidatedSpec]) {
        if !self.cfg.arbitrageur || self.arb.is_some() {
            return;
        }
        let Some(fut) = arb_future(specs.iter()) else {
            return;
        };
        let Some(expiry) = fut.spec().dated.map(|d| d.expiry) else {
            return;
        };
        let params = agent_params(self.cfg.requote_interval);
        let (strikes, ids) = chain_terms(
            specs,
            fut,
            Decimal::from(params.arb_option_bps),
            Decimal::from(params.arb_future_bps),
            params.arb_option_cap,
        );
        self.arb_tops = self
            .feeds
            .first()
            .map(|feed| crate::tops::Tops::of(feed, &ids))
            .unwrap_or_default();
        let p = agent_params(self.cfg.requote_interval);
        let a = Arbitrageur::new(ArbParams {
            tau: p.arb_tau,
            package: p.arb_package,
            deadline: p.arb_deadline,
            strikes,
        });
        let slot = AgentSlot::new(
            AgentId(ARB),
            AccountId(ARB),
            a.descriptor(),
            constants().inbound_latency,
        );
        self.arb = Some((a, slot, expiry));
    }
}

/// The option chains of an R-FULL family run, from the `Listed` outputs
/// of its grid (DES-METRICS 6): one per listed option expiry, each with its call and
/// put pairs, the dated future of its expiry as the future leg, and the
/// parameters of X-M2 6.1. A chain samples from its first listing plus
/// `W_warm` to `T - W`, `W` its options' settlement window; `W_warm` is the
/// run's declared warm-up (`warm_up`), so a chain listed at `t_0` starts
/// where the measurement does ([`RFullConfig::measured_from`]).
/// Only the parity arbitrageur's chain (the second future's, at the first
/// listing) has a declared arbitrageur, so only it is gated; a chain with no
/// dated future of its expiry is not either, and its future leg is a
/// placeholder that is never read.
///
/// # Errors
///
/// The [`xynthex_metrics::parity::GateParamsError`] of the gated chain when
/// its `q_min` does not cover one package on every leg (DES-METRICS 6).
pub fn parity_chains(
    cfg: &RFullConfig,
    inputs: &[(u64, SimTime, VenueInput)],
    outputs: &[Vec<VenueOutput>],
) -> Result<Vec<xynthex_metrics::tape::ParityChain>, xynthex_metrics::parity::GateParamsError> {
    let params = agent_params(cfg.requote_interval);
    let mut first: Option<SimTime> = None;
    // Per expiry: its first listing, its options by strike and right, its
    // future.
    type Chain = (
        SimTime,
        SimDuration,
        BTreeMap<u64, (ValidatedSpec, SimTime)>,
        BTreeMap<u64, (ValidatedSpec, SimTime)>,
        Option<ValidatedSpec>,
    );
    let mut chains: BTreeMap<SimTime, Chain> = BTreeMap::new();
    let mut arb_expiry = None;
    for ((_, t, _), outs) in inputs.iter().zip(outputs) {
        let list: Vec<&ValidatedSpec> = outs
            .iter()
            .filter_map(|o| match o {
                VenueOutput::Listed(spec, _, _) => Some(spec),
                _ => None,
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        let opening = first.is_none();
        let start = *first.get_or_insert(*t);
        if opening && cfg.arbitrageur {
            arb_expiry =
                arb_future(list.iter().copied()).and_then(|f| f.spec().dated.map(|d| d.expiry));
        }
        for spec in list {
            let Some(dated) = spec.spec().dated else {
                continue;
            };
            let c = chains.entry(dated.expiry).or_insert_with(|| {
                (
                    SimTime(t.0.max(start.0)),
                    dated.settlement_window,
                    BTreeMap::new(),
                    BTreeMap::new(),
                    None,
                )
            });
            match spec.spec().kind {
                InstrumentKind::Option { strike, right } => {
                    c.1 = dated.settlement_window;
                    match right {
                        OptionRight::Call => c.2.insert(strike, (spec.clone(), *t)),
                        OptionRight::Put => c.3.insert(strike, (spec.clone(), *t)),
                    };
                }
                InstrumentKind::Future => c.4 = Some(spec.clone()),
                _ => {}
            }
        }
    }
    let leg = |s: &ValidatedSpec, bps: i64| LegTerms {
        instrument: s.spec().id,
        tick: s.spec().tick,
        contract_size: s.spec().contract_size,
        lot: s.spec().lot,
        taker_bps: Decimal::from(bps),
    };
    chains
        .into_iter()
        .filter(|(_, c)| !c.2.is_empty())
        .map(|(expiry, (listed, window, calls, puts, future))| {
            let gated = future.is_some() && arb_expiry == Some(expiry);
            // A strike is sampled from its own listing; the gated chain
            // keeps the strikes of the arbitrageur's, its first listing
            // (`build_arb`).
            let mut listed_at = Vec::new();
            let strikes: Vec<StrikeTerms> = calls
                .iter()
                .filter_map(|(k, (c, tc))| {
                    let (p, tp) = puts.get(k)?;
                    let at = (*tc).max(*tp);
                    if gated && Some(at) != first {
                        return None;
                    }
                    listed_at.push(at);
                    Some(StrikeTerms {
                        strike: Decimal::from(*k),
                        call: leg(c, params.arb_option_bps),
                        put: leg(p, params.arb_option_bps),
                        future: leg(future.as_ref().unwrap_or(c), params.arb_future_bps),
                        option_cap: params.arb_option_cap,
                        expiry_ms: i64::try_from(expiry.0 / 1_000_000).unwrap_or(i64::MAX),
                    })
                })
                .collect();
            let gate = crate::gate::GateParams {
                warm_until: SimTime(listed.0.saturating_add(cfg.warm_up.0)),
                window_opens: SimTime(expiry.0.saturating_sub(window.0)),
                // One package of 1 XYZ on each leg: 10 option lots at
                // M 0.1, 100 future lots at M 0.01 (DES-METRICS 6).
                q_min_option: Lots(10),
                q_min_future: Lots(100),
                tau: params.arb_tau,
                l_max: 30,
                c_min: Decimal::new(5, 1),
                n_app: 1,
                n_exec: 1,
                arbitrageur: AccountId(ARB),
                package_im: crate::rm2::PACKAGE_IM,
                package: params.arb_package,
            };
            let params = checked_if_gated(gated, gate, &strikes)?;
            Ok(xynthex_metrics::tape::ParityChain {
                expiry,
                gated,
                params,
                strikes,
                listed_at,
                discount,
            })
        })
        .collect()
}

/// `gate` checked against `strikes` when the chain is gated
/// (DES-METRICS 6): only a gated chain has applicable views, so a chain
/// that is not gated is not checked.
fn checked_if_gated(
    gated: bool,
    gate: crate::gate::GateParams,
    strikes: &[StrikeTerms],
) -> Result<crate::gate::GateParams, xynthex_metrics::parity::GateParamsError> {
    if gated {
        gate.checked(strikes)
    } else {
        Ok(gate)
    }
}

/// The reference price intervals of an R-FULL family run: `D_max` of its
/// lanes (DES-METRICS 4).
#[must_use]
pub fn reference_intervals() -> xynthex_metrics::pnl::Intervals {
    let r = constants().reference;
    xynthex_metrics::pnl::Intervals {
        index: r.index_interval.0,
        mark: r.mark_interval.0,
        option_mark: r.option_mark_interval.0,
    }
}

/// The parity arbitrageur's future among the specs of the first listing:
/// the second dated future by expiry. Its chain is the arbitrageur's.
fn arb_future<'a>(specs: impl Iterator<Item = &'a ValidatedSpec>) -> Option<&'a ValidatedSpec> {
    let mut futures: Vec<&ValidatedSpec> = specs
        .filter(|s| s.spec().kind == InstrumentKind::Future)
        .collect();
    futures.sort_by_key(|s| s.spec().dated.map(|d| d.expiry));
    futures.get(1).copied()
}

/// The parity terms of the chain of `fut` among `specs`: one strike entry
/// per listed strike of its expiry with both a call and a put, at the
/// option and future taker bps and the option fee cap; and the
/// instruments they read (calls and puts by strike, then the future).
pub(crate) fn chain_terms(
    specs: &[ValidatedSpec],
    fut: &ValidatedSpec,
    option_bps: Decimal,
    future_bps: Decimal,
    option_cap: Decimal,
) -> (Vec<StrikeTerms>, Vec<InstrumentId>) {
    let Some(expiry) = fut.spec().dated.map(|d| d.expiry) else {
        return (Vec::new(), Vec::new());
    };
    let leg = |s: &ValidatedSpec, bps: Decimal| LegTerms {
        instrument: s.spec().id,
        tick: s.spec().tick,
        contract_size: s.spec().contract_size,
        lot: s.spec().lot,
        taker_bps: bps,
    };
    let mut calls: BTreeMap<u64, &ValidatedSpec> = BTreeMap::new();
    let mut puts: BTreeMap<u64, &ValidatedSpec> = BTreeMap::new();
    for s in specs {
        if s.spec().dated.map(|d| d.expiry) != Some(expiry) {
            continue;
        }
        if let InstrumentKind::Option { strike, right } = s.spec().kind {
            match right {
                OptionRight::Call => calls.insert(strike, s),
                OptionRight::Put => puts.insert(strike, s),
            };
        }
    }
    let strikes: Vec<StrikeTerms> = calls
        .iter()
        .filter_map(|(k, c)| {
            let p = puts.get(k)?;
            Some(StrikeTerms {
                strike: Decimal::from(*k),
                call: leg(c, option_bps),
                put: leg(p, option_bps),
                future: leg(fut, future_bps),
                option_cap,
                expiry_ms: i64::try_from(expiry.0 / 1_000_000).unwrap_or(i64::MAX),
            })
        })
        .collect();
    let ids = strikes
        .iter()
        .flat_map(|s| [s.call.instrument, s.put.instrument])
        .chain([fut.spec().id])
        .collect();
    (strikes, ids)
}

/// Every live instrument of a run that follows the grid not retired for
/// the takers, ascending by id.
fn live_specs(roll: &RollState) -> Vec<ValidatedSpec> {
    roll.live
        .values()
        .filter(|s| {
            s.spec()
                .dated
                .is_none_or(|d| !roll.retired.contains(&d.expiry))
        })
        .cloned()
        .collect()
}

/// The first multiple of `d` from the epoch strictly after `t`.
fn next_on_grid(t: SimTime, d: SimDuration) -> Result<SimTime, ScheduleError> {
    t.0.checked_div(d.0)
        .and_then(|n| n.checked_add(1))
        .and_then(|n| n.checked_mul(d.0))
        .map(SimTime)
        .ok_or(ScheduleError::TimeExhausted { now: t })
}

/// The discount factor `D(t, T)` at the run's rate, in `Decimal`.
pub(crate) fn discount(t: SimTime, expiry: SimTime) -> Decimal {
    let r = constants().reference.r;
    let tau =
        Decimal::from(expiry.0.saturating_sub(t.0)) / Decimal::from(31_536_000_000_000_000_u64);
    (-(r * tau)).checked_exp().unwrap_or(Decimal::ONE) // f64-gate: decimal
}

fn step_of(step: SystemStep) -> VenueStep {
    match step {
        SystemStep::Index => VenueStep::Index,
        SystemStep::Twap => VenueStep::Fixings,
        SystemStep::Marks => VenueStep::Marks,
        SystemStep::PremiumSample => VenueStep::PremiumSample,
        SystemStep::Funding => VenueStep::Funding,
        SystemStep::Expiry => VenueStep::Expiry,
        SystemStep::Listing => VenueStep::GridLifecycle,
        SystemStep::Collateral => VenueStep::Collateral,
        SystemStep::Liquidation => VenueStep::Liquidation,
    }
}

impl Hooks<Control, Arrival, Delivery, Out> for RFullHooks {
    type Input = VenueInput;

    fn assemble(&mut self, _key: OrderKey, event: CoreEvent<Control, Arrival>) -> VenueInput {
        match event {
            CoreEvent::Control(control) => control.input(),
            CoreEvent::Fundamental => match self.fundamental.advance() {
                Ok(update) => VenueInput::Fundamental(update.value),
                // A kernel failure is taped as a zero fundamental: the index
                // step refuses a value that is not positive, so the run
                // halts there with a fatal output (tested in
                // xynthex-core tests/venue.rs).
                Err(_) => VenueInput::Fundamental(Decimal::ZERO),
            },
            CoreEvent::System(SystemStep::Listing) if !self.listed => {
                self.listed = true;
                VenueInput::Step(VenueStep::GridListing)
            }
            CoreEvent::System(step) => VenueInput::Step(step_of(step)),
            CoreEvent::Arrival(arrival) => arrival.input(),
        }
    }

    fn route(
        &mut self,
        cx: &mut RouteCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
        outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        let t = key.t;
        if let Some(board) = &mut self.board {
            if board.due(t) {
                let changes = self.changes.as_ref();
                let on = |id: u32| !changes.is_some_and(|c| c.is_muted(AgentId(id)));
                let desks = self.desk_ids.iter().copied().zip(self.desks.deltas_now());
                board.set_desks(desks.filter(|(id, _)| on(*id)));
                let edges = self.takers.as_mut().map(|t| t.edges());
                let mut edges = edges.unwrap_or_default();
                edges.extend(self.arb.as_mut().map(|(a, _, _)| (ARB, a.look())));
                edges.extend(self.rel.as_mut().map(|(a, _)| (RELARB, a.look())));
                board.set_edges(edges.into_iter().filter(|(id, _)| on(*id)));
            }
            board.observe(t, outputs);
        }
        let overflow = || ScheduleError::TimeExhausted { now: t };
        let at = t.checked_add(self.md_latency).map_err(|_| overflow())?;
        let seq = cx.seq();
        for feed in &mut self.external {
            let id = feed.id();
            if let Some(release) = feed
                .on_outputs(t, seq, outputs.iter().map(|o| &o.0))
                .map_err(|_| ScheduleError::FeedOverflow { feed: id, t })?
            {
                cx.push_delivery(
                    release,
                    Delivery::FeedRelease {
                        feed: id,
                        at: release,
                    },
                )?;
            }
        }
        let mut orders = Vec::new();
        let mut marks = Vec::new();
        let mut listed = Vec::new();
        let mut expired = Vec::new();
        // The committed trades of this input, for the window of the next
        // fundamental step (ADR 0017 section 2), and the listings the
        // feedback term counts. The term is present only in `linear-impact`
        // mode; with `exogenous` the window is kept and never read.
        if let Some(term) = self.fundamental.term_mut() {
            for o in outputs {
                if let VenueOutput::Listed(spec, _, _) = &o.0 {
                    term.list(spec);
                }
            }
        }
        if let Some(d) = self.flow.as_mut().and_then(|f| f.by_delta.as_mut()) {
            d.read(outputs);
        }
        if self.flow.is_some() {
            let makes = |a: AccountId| {
                let who = self.who.get(&AgentId(a.0));
                matches!(who, Some(Who::Linear(_) | Who::Options(_) | Who::Desk(_)))
            };
            let by_delta = self.flow.as_ref().and_then(|f| f.by_delta.as_ref());
            let follows = |a: AccountId| {
                let takers = self.takers.as_ref();
                takers.is_some_and(|t| t.follows(AgentId(a.0)))
            };
            let taken = crate::flow::taken(outputs, makes, follows, by_delta);
            let traded = !taken.is_empty();
            self.fundamental
                .observe(taken.into_iter().map(|trade| (t, trade)));
            if let Some(f) = self.flow.as_mut().filter(|f| traded && !f.armed) {
                f.armed = true;
                let soon = t.checked_add(FLOW_DELAY).map_err(|_| overflow())?;
                cx.push_delivery(soon, Delivery::Flow)?;
            }
        } else {
            self.fundamental
                .observe(outputs.iter().filter_map(|o| match &o.0 {
                    VenueOutput::Core(Order::Trade(trade)) => Some((t, *trade)),
                    _ => None,
                }));
        }
        // Large moves and large trades excite the market's activity
        // (feat/volume-activity).
        if let Some(a) = &mut self.activity {
            a.observe(t, outputs);
        }
        for o in outputs {
            match &o.0 {
                VenueOutput::Core(c) => orders.push(c.clone()),
                VenueOutput::Mark(m) => marks.push(*m),
                VenueOutput::Index(i) => {
                    self.index = i.value;
                    // The value agents read the index without the order
                    // flow's impact (ADR 0029).
                    if let Some(h) = self.takers.as_mut().filter(|h| h.wants_value()) {
                        let level = self
                            .fundamental
                            .term()
                            .as_ref()
                            .map_or(0.0, LinearImpactTerm::level);
                        if let Some(v) =
                            xynthex_kernels::fundamental::without_impact(i.value, level)
                        {
                            h.value(t, v);
                        }
                    }
                }
                VenueOutput::Listed(s, _, _) => listed.push(s.clone()),
                VenueOutput::Liquidation(LiquidationRecord::Due(_)) => self.liquidation_due = true,
                VenueOutput::Expiry(e) => {
                    expired.extend(e.settlements.iter().map(|s| s.instrument));
                }
                VenueOutput::Funding(f)
                    if self.rel.is_some()
                        || self.takers.as_ref().is_some_and(|t| t.wants_funding()) =>
                {
                    cx.push_delivery(at, Delivery::Funding(f.rate, f.mark))?;
                }
                VenueOutput::Collateral(view) => self.check_top_up(t, view),
                _ => {}
            }
        }
        // A continuous run retires each new expiry's instruments before it
        // settles: the takers when its settlement window opens, the makers
        // just before the expiry.
        if let Some(roll) = &mut self.roll {
            for spec in &listed {
                let Some(d) = spec.spec().dated else {
                    continue;
                };
                if d.expiry <= t || !roll.armed.insert(d.expiry) {
                    continue;
                }
                for (lead, takers) in [(d.settlement_window, true), (MAKER_RETIRE_LEAD, false)] {
                    let when = SimTime(d.expiry.0.saturating_sub(lead.0).max(at.0));
                    cx.push_delivery(
                        when,
                        Delivery::Retire {
                            expiry: d.expiry,
                            takers,
                        },
                    )?;
                }
            }
        }
        if !listed.is_empty() {
            cx.push_delivery(at, Delivery::Listed(listed.clone()))?;
        }
        if !expired.is_empty() {
            cx.push_delivery(at, Delivery::Expired(expired.clone()))?;
        }
        if !marks.is_empty() {
            if let (Some(f), Some(term)) = (&mut self.flow, self.fundamental.term()) {
                f.coming = term.level();
            }
            cx.push_delivery(at, Delivery::Marks(marks, self.index))?;
        }
        // With controlled agents, feed 0 follows every listed instrument
        // from its listing to its delisting ("every book, every delta"), and
        // carries the input's public trades; without them it keeps the
        // listing at t_0, so every AFAP run is unchanged.
        let controlled = self.cfg.controlled.is_some();
        // A continuous run's feeds follow the grid too (XM9-M4): every
        // feed follows each listing and drops each settled book.
        let continuous = self.roll.is_some();
        for (n, feed) in self.feeds.iter_mut().enumerate() {
            if (controlled && n == 0) || continuous {
                for spec in &listed {
                    feed.follow(spec.spec().id);
                }
            }
        }
        for (n, feed) in self.feeds.iter_mut().enumerate() {
            if let Some((at, msg)) = feed.on_outputs(t, &orders).map_err(|_| overflow())? {
                let id = u32::try_from(n).unwrap_or(u32::MAX);
                let trades = if controlled && n == 0 {
                    orders
                        .iter()
                        .filter_map(|c| match c {
                            Order::Trade(tr) => Some(crate::lockstep_rfull::PublicTrade {
                                t,
                                instrument: tr.instrument,
                                price: tr.price,
                                qty: tr.qty,
                                taker_side: tr.taker_side,
                            }),
                            _ => None,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                cx.push_delivery(at, Delivery::Feed(id, msg, self.index, trades))?;
            }
        }
        for (n, feed) in self.feeds.iter_mut().enumerate() {
            if (controlled && n == 0) || continuous {
                for id in &expired {
                    feed.unfollow(*id);
                }
            }
        }
        if let Some(takers) = &mut self.takers {
            takers.on_outputs(cx, &orders, &listed, &expired)?;
        }
        for (agent, at, report) in self
            .reports
            .on_outputs(t, &orders)
            .map_err(|_| overflow())?
        {
            cx.push_delivery(at, Delivery::Report(agent, report))?;
        }
        Ok(())
    }

    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
    ) -> Result<(), ScheduleError> {
        // A due list at 2.8 schedules 2.9 at the same instant (ADR 0014).
        if std::mem::take(&mut self.liquidation_due) {
            cx.reserve_system(key.t, SystemStep::Liquidation)?;
        }
        // The top ups decided at this input, as class 0 inputs one
        // nanosecond later (design 9.3): on the tape, so replay verifies
        // them.
        if let Some(roll) = &mut self.roll
            && !roll.pending.is_empty()
        {
            let at = key
                .t
                .checked_add(SimDuration(1))
                .map_err(|_| ScheduleError::TimeExhausted { now: key.t })?;
            for adjust in std::mem::take(&mut roll.pending) {
                if at <= self.end {
                    cx.push_control(at, Control::Adjust(adjust))?;
                    roll.top_ups.top_ups += 1;
                    roll.top_ups.cash += adjust.cash;
                    roll.top_ups.base += adjust.base;
                }
            }
        }
        // What an actor that is about to start needs, the same way.
        if let Some(changes) = &mut self.changes
            && let Ok(at) = key.t.checked_add(SimDuration(1))
            && at <= self.end
        {
            for adjust in changes.take_grants() {
                cx.push_control(at, Control::Adjust(adjust))?;
            }
        }
        let Some(slot) = Slot::from_key(key.class, key.sub) else {
            return Ok(());
        };
        let next = |d: SimDuration| {
            key.t
                .checked_add(d)
                .map_err(|_| ScheduleError::TimeExhausted { now: key.t })
        };
        match slot {
            Slot::Fundamental => {
                let at = self.fundamental.next_time();
                self.arm(cx, at, slot)
            }
            Slot::System(SystemStep::Listing) => {
                if self.grid.is_none() {
                    // t_0: start every calendar.
                    self.grid = grid_listing(&self.cfg).start_grid(key.t).ok();
                    self.arm(cx, self.fundamental.next_time(), Slot::Fundamental)?;
                    for step in [
                        SystemStep::Index,
                        SystemStep::Twap,
                        SystemStep::Marks,
                        SystemStep::Collateral,
                    ] {
                        self.arm(cx, next(SEC)?, Slot::System(step))?;
                    }
                    // A continuous run (XM9-M4), and a `serve` preset run
                    // that funds on the grid (QA item 58), samples and pays
                    // on the epoch grid: funding at 00, 08 and 16 UTC
                    // whatever the start, so a run continued at any instant
                    // keeps them.
                    let first = |d: SimDuration| {
                        if self.cfg.funds_on_epoch_grid() {
                            next_on_grid(key.t, d)
                        } else {
                            next(d)
                        }
                    };
                    self.arm(
                        cx,
                        first(self.cfg.premium_interval)?,
                        Slot::System(SystemStep::PremiumSample),
                    )?;
                    // The same instant the WS edge announces as the next
                    // funding (`RFullConfig::first_funding`).
                    self.arm(
                        cx,
                        self.cfg
                            .first_funding(key.t)
                            .ok_or(ScheduleError::TimeExhausted { now: key.t })?,
                        Slot::System(SystemStep::Funding),
                    )?;
                } else if let Some(grid) = &self.grid
                    && self.cfg.calendar.expiry(grid.option_days()[0]).ok() == Some(key.t)
                {
                    // A roll at this settlement: the host's grid follows.
                    self.grid = grid_at(&self.cfg.calendar, key.t, true).ok();
                }
                if let Some(at) = self.next_expiry() {
                    self.arm(cx, at, Slot::System(SystemStep::Expiry))?;
                    self.arm(cx, at, Slot::System(SystemStep::Listing))?;
                }
                Ok(())
            }
            Slot::System(
                step @ (SystemStep::Index
                | SystemStep::Twap
                | SystemStep::Marks
                | SystemStep::Collateral),
            ) => self.arm(cx, next(SEC)?, Slot::System(step)),
            Slot::System(SystemStep::PremiumSample) => {
                self.arm(cx, next(self.cfg.premium_interval)?, slot)
            }
            // On the grid the next instant is the next multiple of `H`, also
            // after a start's instant paid at its first mark (QA item 58);
            // from a grid instant that is `H` later, as before.
            Slot::System(SystemStep::Funding) => {
                let at = if self.cfg.funds_on_epoch_grid() {
                    next_on_grid(key.t, self.cfg.funding)?
                } else {
                    next(self.cfg.funding)?
                };
                self.arm(cx, at, slot)
            }
            _ => Ok(()),
        }
    }

    fn release_of(&self, delivery: &Delivery) -> Option<(u32, u64)> {
        match delivery {
            Delivery::FeedRelease { feed, at } => self
                .external
                .iter()
                .find(|f| f.id() == *feed)
                .and_then(|f| f.release_seq(*at))
                .map(|seq| (*feed, seq)),
            _ => None,
        }
    }

    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
        delivery: Delivery,
    ) -> Result<(), ScheduleError> {
        if let Some(t) = &mut self.takers {
            t.at(key);
        }
        match delivery {
            Delivery::FeedRelease { feed, at } => {
                if let Some(f) = self.external.iter_mut().find(|f| f.id() == feed) {
                    f.released(at);
                }
            }
            Delivery::Start => {
                for (m, slot) in &mut self.linear {
                    m.on_start(&mut AgentApi::new(slot, cx));
                }
                for (m, slot) in &mut self.options {
                    m.on_start(&mut AgentApi::new(slot, cx));
                }
                if let Some((a, slot)) = &mut self.rel {
                    a.on_start(&mut AgentApi::new(slot, cx));
                }
                if let Some(l) = self.cfg.levered {
                    let at = self.cfg.start.checked_add(l.at).map_err(|_| {
                        ScheduleError::TimeExhausted {
                            now: self.cfg.start,
                        }
                    })?;
                    cx.push_timer(at, Delivery::Wake(AgentId(LEVERED)))?;
                }
                // The host wakes each windowed agent at `from` and `to`.
                if let Some(l) = &self.cfg.library {
                    for w in &l.windows {
                        for (d, on) in [(w.from, true), (w.to, false)] {
                            let at = self.cfg.start.checked_add(d).map_err(|_| {
                                ScheduleError::TimeExhausted {
                                    now: self.cfg.start,
                                }
                            })?;
                            if at <= self.end {
                                cx.push_timer(at, Delivery::Window(AgentId(w.agent), on))?;
                            }
                        }
                    }
                }
                let rate = self.activity.as_mut().map(|a| a.rate(cx.now()));
                for (trader, slot) in &mut self.noise {
                    trader.set_rate(rate);
                    trader.on_start(&mut AgentApi::new(slot, cx));
                    if let Some(at) = trader.next_arrival()
                        && at <= self.end
                    {
                        cx.push_timer(at, Delivery::Wake(trader.agent()))?;
                    }
                }
                if let Some(t) = &mut self.takers {
                    t.start(cx, rate)?;
                }
            }
            Delivery::Listed(specs) => {
                if let Some(roll) = &mut self.roll {
                    for spec in &specs {
                        roll.live.insert(spec.spec().id, spec.clone());
                    }
                    self.follow_listings();
                    self.roll_arb();
                    if let Some(t) = &mut self.takers {
                        t.listed(
                            cx,
                            &specs,
                            &self.roll.as_ref().map(live_specs).unwrap_or_default(),
                        );
                    }
                } else {
                    self.build_arb(&specs);
                }
                if let Some((a, slot)) = &mut self.rel {
                    let k = constants();
                    for spec in &specs {
                        let taker_bps = if matches!(spec.spec().kind, InstrumentKind::Option { .. })
                        {
                            k.option_fees.taker_bps
                        } else {
                            k.linear_fees.taker_bps
                        };
                        if let Some(d) = spec.spec().dated {
                            self.rel_expiries.insert(d.expiry);
                        }
                        a.on_event(
                            &mut AgentApi::new(slot, cx),
                            &RelEvent::Listed {
                                spec: spec.clone(),
                                taker_bps,
                            },
                        );
                    }
                }
                for spec in &specs {
                    for (m, slot) in &mut self.linear {
                        m.on_event(
                            &mut AgentApi::new(slot, cx),
                            &LmmEvent::Listed(spec.clone()),
                        );
                    }
                    for (m, slot) in &mut self.options {
                        m.on_event(
                            &mut AgentApi::new(slot, cx),
                            &OmmEvent::Listed(spec.clone()),
                        );
                    }
                    self.desks.listed(cx, spec);
                }
            }
            Delivery::Retire { expiry, takers } => {
                let Some(roll) = &mut self.roll else {
                    return Ok(());
                };
                if takers {
                    roll.retired.insert(expiry);
                    self.follow_listings();
                    self.roll_arb();
                    if let Some(t) = &mut self.takers {
                        t.follow(&self.roll.as_ref().map(live_specs).unwrap_or_default());
                    }
                } else {
                    let ids: Vec<InstrumentId> = roll
                        .live
                        .values()
                        .filter(|s| s.spec().dated.is_some_and(|d| d.expiry == expiry))
                        .map(|s| s.spec().id)
                        .collect();
                    if let Some((a, slot)) = &mut self.rel {
                        for id in &ids {
                            a.on_event(&mut AgentApi::new(slot, cx), &RelEvent::Expired(*id));
                        }
                    }
                    if let Some(t) = &mut self.takers {
                        t.expired(cx, &ids)?;
                    }
                    for id in ids {
                        for (m, slot) in &mut self.linear {
                            m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Expired(id));
                        }
                        for (m, slot) in &mut self.options {
                            m.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Expired(id));
                        }
                        self.desks.retired(cx, id);
                    }
                }
            }
            Delivery::Expired(ids) => {
                if let Some(roll) = &mut self.roll {
                    for id in &ids {
                        roll.live.remove(id);
                    }
                    let now = cx.now();
                    roll.retired.retain(|e| *e > now);
                    roll.armed.retain(|e| *e > now);
                }
                if let Some((a, slot)) = &mut self.rel {
                    for id in &ids {
                        a.on_event(&mut AgentApi::new(slot, cx), &RelEvent::Expired(*id));
                    }
                }
                if let Some(t) = &mut self.takers {
                    t.expired(cx, &ids)?;
                }
                for id in ids {
                    for (m, slot) in &mut self.linear {
                        m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Expired(id));
                    }
                    for (m, slot) in &mut self.options {
                        m.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Expired(id));
                    }
                    self.desks.expired(cx, id);
                }
            }
            Delivery::Marks(marks, index) => {
                // With a roster a book has several makers: each moves the
                // side that leads first, then each the other side, so no
                // maker's new quote trades with another's stale one.
                let passes = self.cfg.market.is_some_and(|m| m.has_roster())
                    || !self.desks.is_empty()
                    || self.linear.len() > LINEAR_BOOKS as usize;
                self.desks.deltas(cx, &marks);
                for m in &marks {
                    if passes {
                        use xynthex_agents::market_maker::Pass;
                        let fair = self.fair(m.instrument, index, cx.now());
                        for pass in [Pass::Lead, Pass::Follow] {
                            for (lmm, slot) in &mut self.linear {
                                let value = lmm.around(m.value, fair);
                                lmm.on_event(
                                    &mut AgentApi::new(slot, cx),
                                    &LmmEvent::MarkPass {
                                        instrument: m.instrument,
                                        value,
                                        pass,
                                    },
                                );
                            }
                            self.desks.mark(cx, m, pass);
                        }
                    } else {
                        for (lmm, slot) in &mut self.linear {
                            lmm.on_event(
                                &mut AgentApi::new(slot, cx),
                                &LmmEvent::Mark {
                                    instrument: m.instrument,
                                    value: m.value,
                                },
                            );
                        }
                    }
                    for (omm, slot) in &mut self.options {
                        omm.on_event(
                            &mut AgentApi::new(slot, cx),
                            &OmmEvent::Mark {
                                instrument: m.instrument,
                                value: m.value,
                            },
                        );
                    }
                }
                // Host rules 1 and 2: the index after the marks of its step.
                for (omm, slot) in &mut self.options {
                    omm.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Fundamental(index));
                }
                self.desks.index(cx, index);
                // The other side of the options, once every maker of them
                // moved the one that leads; nothing without a desk there.
                for (omm, slot) in &mut self.options {
                    omm.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Follow);
                }
                self.desks.marked(cx);
                if let Some(t) = &mut self.takers {
                    t.marks(cx, &marks, index);
                }
                self.arm_requotes(cx)?;
                let now = cx.now();
                let counted = self
                    .fundamental
                    .term()
                    .as_ref()
                    .map_or_else(Vec::new, |term| {
                        let of = marks.iter().filter(|m| term.counts(m.instrument));
                        of.map(|m| (*m, self.fair(m.instrument, index, now)))
                            .collect()
                    });
                if let Some(f) = &mut self.flow {
                    f.marks = counted;
                    f.level = f.coming;
                    f.ahead = 0.0;
                }
                self.quote_ahead(cx);
                self.follow_changes(cx);
            }
            Delivery::Feed(id, msg, index, _) => {
                let Some(feed) = self.feeds.get_mut(id as usize) else {
                    return Ok(());
                };
                feed.deliver(&msg);
                if id == 0 {
                    self.arb_tops.delivered(feed, &msg);
                    self.refilled(cx, &msg);
                }
                if id == 0
                    && let Some((a, slot)) = &mut self.rel
                {
                    let now = cx.now();
                    let feed = &self.feeds[0];
                    let tops: BTreeMap<InstrumentId, BookTop> = a
                        .universe()
                        .into_iter()
                        .map(|i| {
                            let top = feed.top(i);
                            (
                                i,
                                BookTop {
                                    bid: top.bid,
                                    ask: top.ask,
                                },
                            )
                        })
                        .collect();
                    self.rel_expiries.retain(|e| *e > now);
                    let discounts = self
                        .rel_expiries
                        .iter()
                        .map(|e| (*e, discount(now, *e)))
                        .collect();
                    a.on_event(
                        &mut AgentApi::new(slot, cx),
                        &RelEvent::Market {
                            t: now,
                            tops,
                            discounts,
                            index,
                        },
                    );
                }
                // A continuous run's arbitrageur is idle once its chain is
                // retired, until it rolls.
                let idle = self.roll.as_ref().is_some_and(|r| {
                    self.arb
                        .as_ref()
                        .is_some_and(|(_, _, e)| r.retired.contains(e) || *e <= cx.now())
                });
                if id == 0
                    && !idle
                    && let Some((arb, slot, expiry)) = &mut self.arb
                {
                    let now = cx.now();
                    let d = match self.arb_discount {
                        Some((t, e, d)) if (t, e) == (now, *expiry) => d,
                        _ => discount(now, *expiry),
                    };
                    self.arb_discount = Some((now, *expiry, d));
                    let mut api = AgentApi::new(slot, cx);
                    self.arb_tops.offer(arb, &mut api, d, index);
                }
            }
            Delivery::Report(agent, _) if self.muted(agent) => {}
            Delivery::Report(agent, report) => match self.who.get(&agent) {
                Some(Who::Linear(n)) => {
                    if let Some((m, slot)) = self.linear.get_mut(*n) {
                        m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Report(report));
                        // A fill arms its refill timer, one at a time: the
                        // refill answers every fill up to its instant.
                        if m.take_refill()
                            && let Some((Some(delay), armed)) = self.refills.get_mut(*n)
                            && !*armed
                            && let Ok(at) = cx.now().checked_add(*delay)
                            && at <= self.end
                        {
                            cx.push_timer(at, Delivery::Refill(*n))?;
                            *armed = true;
                        }
                    }
                }
                Some(Who::Options(n)) => {
                    if let Order::Fill(fill) = &report {
                        self.omm_fills += 1;
                        if fill.price == Ticks(u128::from(OMM_FLOOR_TICKS)) {
                            self.floor_fills += 1;
                        }
                    }
                    if let Some((m, slot)) = self.options.get_mut(*n) {
                        m.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Report(report));
                    }
                }
                Some(Who::Rel) => {
                    if let Some((a, slot)) = &mut self.rel {
                        a.on_event(&mut AgentApi::new(slot, cx), &RelEvent::Report(report));
                    }
                    self.count_packages();
                }
                Some(Who::Arb) => {
                    if let Some((a, slot, _)) = &mut self.arb {
                        a.on_event(&mut AgentApi::new(slot, cx), &ArbEvent::Report(report));
                    }
                    self.count_packages();
                }
                Some(Who::Noise(n)) => {
                    if let Some((trader, slot)) = self.noise.get_mut(*n) {
                        trader.on_event(&mut AgentApi::new(slot, cx), &NoiseEvent::Report(report));
                    }
                }
                Some(Who::Levered) => {}
                Some(Who::Desk(n)) => {
                    if let Some(delay) = self.desks.report(cx, *n, report)
                        && let Ok(at) = cx.now().checked_add(delay)
                        && at <= self.end
                    {
                        cx.push_timer(at, Delivery::DeskRefill(*n))?;
                        self.desks.arm(*n);
                    }
                }
                None => {
                    if let Some(t) = &mut self.takers {
                        t.report(cx, agent, report)?;
                        self.count_packages();
                    }
                }
            },
            Delivery::TakerFeed(agent) => {
                if let Some(t) = &mut self.takers {
                    t.feed(cx, agent, self.index)?;
                }
            }
            // Lockstep deliveries: the lockstep hooks take them; a
            // controlled agent is silent in an AFAP run.
            Delivery::Decide(_) | Delivery::AccountFunding(..) | Delivery::AccountLifecycle(..) => {
            }
            Delivery::Funding(rate, mark) => {
                if let Some((a, slot)) = &mut self.rel {
                    a.on_event(
                        &mut AgentApi::new(slot, cx),
                        &RelEvent::Funding { rate, mark },
                    );
                }
                if let Some(t) = &mut self.takers {
                    t.funding(cx, rate, mark)?;
                }
            }
            Delivery::Requote(n) => {
                if let Some(armed) = self.requote_timers.get_mut(n) {
                    *armed = None;
                }
                if let Some((omm, slot)) = self.options.get_mut(n) {
                    omm.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Timer);
                }
                self.arm_requotes(cx)?;
            }
            Delivery::Refill(n) => {
                if let Some((_, armed)) = self.refills.get_mut(n) {
                    *armed = false;
                }
                if let Some((m, slot)) = self.linear.get_mut(n) {
                    m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Refill);
                }
            }
            Delivery::DeskRefill(n) => self.desks.refill(cx, n),
            Delivery::Flow => {
                if let Some(f) = &mut self.flow {
                    f.armed = false;
                }
                self.quote_ahead(cx);
            }
            Delivery::Window(agent, on) => match self.who.get(&agent).copied() {
                // A withdraw window: the only behaviour of a maker.
                Some(Who::Linear(n)) => {
                    if let Some((m, slot)) = self.linear.get_mut(n) {
                        m.on_event(&mut AgentApi::new(slot, cx), &LmmEvent::Withdraw(on));
                    }
                }
                Some(Who::Options(n)) => {
                    if let Some((m, slot)) = self.options.get_mut(n) {
                        m.on_event(&mut AgentApi::new(slot, cx), &OmmEvent::Withdraw(on));
                    }
                }
                // A focus window: the trader's arrivals read it by their
                // due instant, so the wake sends nothing.
                _ => {}
            },
            Delivery::Wake(agent) if agent.0 == LEVERED => {
                // One market buy of the perpetual, then hold. A refusal
                // (an order the gate does not admit) is on the tape.
                if let (Some(l), Some(slot)) = (self.cfg.levered, self.levered.as_mut()) {
                    if self.levered_sent == 0 {
                        // One resting buy far below the market: the order
                        // the liquidation cancels in its phase 1.
                        let _ = AgentApi::new(slot, cx).submit(
                            xynthex_driver::agent::AgentCommand::New {
                                instrument: PERP,
                                side: xynthex_core::orders::Side::Buy,
                                qty: Lots(1),
                                kind: xynthex_core::orders::OrderKind::Limit {
                                    price: Ticks(LEVERED_REST_TICKS),
                                    tif: xynthex_core::orders::Tif::Gtc,
                                },
                                cl_ord_id: None,
                            },
                        );
                    }
                    let _ =
                        AgentApi::new(slot, cx).submit(xynthex_driver::agent::AgentCommand::New {
                            instrument: PERP,
                            side: xynthex_core::orders::Side::Buy,
                            qty: Lots(l.lots),
                            kind: xynthex_core::orders::OrderKind::Market,
                            cl_ord_id: None,
                        });
                    self.levered_sent += 1;
                    if self.levered_sent < l.orders {
                        let at = cx
                            .now()
                            .checked_add(l.every)
                            .map_err(|_| ScheduleError::TimeExhausted { now: cx.now() })?;
                        if at <= self.end {
                            cx.push_timer(at, Delivery::Wake(AgentId(LEVERED)))?;
                        }
                    }
                }
            }
            Delivery::Wake(agent)
                if matches!(self.who.get(&agent), Some(Who::Noise(n))
                    if !self.wakes(*n, agent, cx.now())) => {}
            Delivery::Wake(agent) => {
                // The market's activity at this wakeup sets the next gap
                // (feat/volume-activity).
                let rate = self.activity.as_mut().map(|a| a.rate(cx.now()));
                if let Some(Who::Noise(n)) = self.who.get(&agent).copied()
                    && let Some((trader, slot)) = self.noise.get_mut(n)
                {
                    trader.set_rate(rate);
                    trader.on_event(&mut AgentApi::new(slot, cx), &NoiseEvent::Wake);
                    // Host rule 5: the next wakeup exactly at its arrival.
                    if let Some(at) = trader.next_arrival()
                        && at <= self.end
                    {
                        cx.push_timer(at, Delivery::Wake(agent))?;
                    }
                } else if let Some(t) = &mut self.takers {
                    t.wake(cx, agent, &self.feeds[0], rate)?;
                }
            }
        }
        Ok(())
    }
}

/// A sink that keeps only the number of bytes written to it.
#[derive(Debug, Default)]
pub struct Counting(pub u64);

impl std::io::Write for Counting {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink for Counting {}

/// The journal buffer a core shares with its tape writer. `Arc` and
/// `Mutex` keep the run `Send`, so a host pool can own it (ADR 0016
/// section 16); the lock is never contended. A poisoned lock still holds
/// whole entries, so it is used as is.
fn journal_lock(journal: &Mutex<Vec<Vec<u8>>>) -> MutexGuard<'_, Vec<Vec<u8>>> {
    journal.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The venue as the loop's core, with the B4 counters.
pub struct Core {
    /// The venue.
    pub venue: Venue,
    /// Counts.
    pub counts: Counts,
    /// Counts at the end of the warm-up.
    pub warm: Option<Counts>,
    /// The wall instant the first measured input was applied, so B4 times
    /// the measured span exactly (outside the tape and the core state).
    pub measured_wall: Option<std::time::Instant>,
    measured_from: SimTime,
    journal_seen: u64,
    /// Journal entries of the last input, in `xenc`, shared with the tape.
    journal: Arc<Mutex<Vec<Vec<u8>>>>,
    /// The lifecycle seen (gate item 1).
    pub cycles: Cycles,
    /// Check the zero sum after every input ([`HostOptions`]).
    check_zero_sum: bool,
}

/// How the host runs, outside the configuration: nothing here is recorded
/// or hashed, and no output depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostOptions {
    /// Check that the ledger sums to zero after every input (ECON 10.1;
    /// gate item 4). On for R-M3 and the R-FULL tests; off for B4 and its
    /// sweeps, where it costs about 4 to 5 % of throughput and the nightly
    /// baseline was measured without it.
    pub check_zero_sum: bool,
    /// Take the scenario rule's figures from the fast exact path (XM4-00;
    /// the default). Off, every figure comes from margin-rs: the release
    /// comparison of `docs/ci.md`, which must give the same hashes.
    pub fast_scenario_figures: bool,
    /// Keep each fundamental step's window of timed trades (XM6-13 test of
    /// the window `[t_(n-1), t_n)`), in [`RFullRun::fundamental_windows`].
    /// Nothing it keeps reaches the tape.
    pub trace_fundamental: bool,
}

impl HostOptions {
    /// The checks on: R-M3 and the tests.
    pub const CHECKED: Self = Self {
        check_zero_sum: true,
        fast_scenario_figures: true,
        trace_fundamental: false,
    };
    /// The load figure: B4 and its sweeps.
    pub const BENCH: Self = Self {
        check_zero_sum: false,
        fast_scenario_figures: true,
        trace_fundamental: false,
    };
    /// [`HostOptions::CHECKED`] with every scenario figure from margin-rs.
    pub const MARGIN_RS: Self = Self {
        check_zero_sum: true,
        fast_scenario_figures: false,
        trace_fundamental: false,
    };
}

/// The lifecycle of a run, for gate item 1 (plan section 6): the grid's
/// expiry counts at `t_0` and after each roll, and each roll's rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cycles {
    /// `(option expiries, futures)` of the listed grid at `t_0`.
    pub at_start: Option<(usize, usize)>,
    /// Each roll: the rule of the settled date, whether a future listed,
    /// and the grid's `(option expiries, futures)` after it.
    pub rolls: Vec<(Rule, bool, (usize, usize))>,
    /// Instruments listed after `t_0` (rolls and strike refresh).
    pub later_listings: u64,
    /// The grid's option days at `t_0`.
    pub start_days: Vec<i64>,
    /// Each roll record with the grid's option and future days after it.
    pub records: Vec<(xynthex_core::roll::RollRecord, Vec<i64>, Vec<i64>)>,
    /// The first fatal output, if the run halted.
    pub fatal: Option<String>,
    /// The first input after which the ledger did not sum to zero in some
    /// currency (ECON 10.1; gate item 4), checked after every input.
    pub zero_sum_broken: Option<u64>,
    /// Every liquidation record of the run, in order (gate item 5).
    pub liquidations: Vec<LiquidationRecord>,
    /// The orders of the leveraged account the venue accepted.
    pub levered_orders: Vec<xynthex_types::OrderId>,
    /// Orders cancelled with reason `Liquidation`, in order.
    pub liquidation_cancels: Vec<xynthex_types::OrderId>,
    /// Inputs after which the zero sum was checked: 0 when the host ran
    /// with the check off ([`HostOptions::BENCH`]).
    pub zero_sum_checks: u64,
}

/// What B4 counts over the measured span.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Inputs.
    pub inputs: u64,
    /// Outputs.
    pub outputs: u64,
    /// Orders accepted.
    pub accepted: u64,
    /// Orders, replaces and cancels rejected, apart from the accepted ones.
    pub rejected: u64,
    /// Fills.
    pub fills: u64,
}

impl CoreMachine<VenueInput> for Core {
    type Output = Out;
    fn apply(&mut self, seq: u64, t: SimTime, input: &VenueInput) -> Vec<Out> {
        if self.warm.is_none() && t >= self.measured_from {
            self.warm = Some(self.counts);
            self.measured_wall = Some(std::time::Instant::now());
        }
        let out = self.venue.apply(Seq(seq), t, input);
        if self.check_zero_sum {
            self.cycles.zero_sum_checks += 1;
            if self.cycles.zero_sum_broken.is_none()
                && self.venue.exchange().ledger().check_zero_sum().is_err()
            {
                self.cycles.zero_sum_broken = Some(seq);
            }
        }
        let counts = |v: &Venue| {
            v.grid_state()
                .map(|g| (g.grid.option_days().len(), g.grid.future_days().len()))
        };
        for o in &out {
            match o {
                VenueOutput::Roll(r) => {
                    let after = counts(&self.venue).unwrap_or_default();
                    self.cycles.rolls.push((r.class, r.future.is_some(), after));
                    let days = self
                        .venue
                        .grid_state()
                        .map(|g| (g.grid.option_days(), g.grid.future_days()))
                        .unwrap_or_default();
                    self.cycles.records.push((r.clone(), days.0, days.1));
                }
                VenueOutput::Listed(..) if self.cycles.at_start.is_some() => {
                    self.cycles.later_listings += 1;
                }
                VenueOutput::Liquidation(record) => {
                    self.cycles.liquidations.push(record.clone());
                }
                VenueOutput::Core(Order::Accepted { order, owner, .. })
                    if *owner == xynthex_core::orders::Owner::Agent(AgentId(LEVERED)) =>
                {
                    self.cycles.levered_orders.push(*order);
                }
                VenueOutput::Core(Order::Done {
                    order,
                    terminal:
                        xynthex_core::outputs::Terminal::Cancelled(
                            xynthex_core::outputs::CancelReason::Liquidation,
                        ),
                }) => {
                    self.cycles.liquidation_cancels.push(*order);
                }
                VenueOutput::Fatal(f) if self.cycles.fatal.is_none() => {
                    self.cycles.fatal = Some(f.clone());
                }
                _ => {}
            }
        }
        if self.cycles.at_start.is_none()
            && matches!(input, VenueInput::Step(VenueStep::GridListing))
        {
            self.cycles.at_start = counts(&self.venue);
            self.cycles.start_days = self
                .venue
                .grid_state()
                .map(|g| g.grid.option_days())
                .unwrap_or_default();
        }
        self.counts.inputs += 1;
        self.counts.outputs += out.len() as u64;
        for o in &out {
            match o {
                VenueOutput::Core(Order::Accepted { .. }) => self.counts.accepted += 1,
                VenueOutput::Core(
                    Order::Rejected { .. }
                    | Order::ReplaceRejected { .. }
                    | Order::CancelRejected { .. },
                ) => self.counts.rejected += 1,
                VenueOutput::Core(Order::Fill(_)) => self.counts.fills += 1,
                _ => {}
            }
        }
        // An absolute cursor: safe whoever takes the ledger's journal.
        let ledger = self.venue.exchange().ledger();
        journal_lock(&self.journal).extend(
            ledger
                .journal_from(self.journal_seen)
                .iter()
                .map(|e| to_bytes(&Entry(e)).expect("a journal entry encodes")),
        );
        self.journal_seen = ledger.journal_end();
        out.into_iter().map(Out).collect()
    }
}

/// The real tape writer on counting sinks, and the recorded inputs when a
/// replay will follow.
pub struct Tape<W = Box<TapeWriter<Counting>>> {
    writer: W,
    /// The recorded inputs, kept only when asked.
    pub recorded: Option<Vec<(u64, OrderKey, VenueInput)>>,
    /// The results it was sealed with.
    pub sealed: Option<RunResults>,
    journal: Arc<Mutex<Vec<Vec<u8>>>>,
    /// A stream every input is written to as it is taped (XM9-M4: the
    /// long soak replays from it with flat memory); see [`replay_spool`].
    spool: Option<Box<dyn std::io::Write + Send>>,
}

/// One spooled input: `seq`, `t` (u64 little endian), `class`, `sub`, the
/// body length (u32 little endian) and the tape body.
fn spool_input(
    spool: &mut dyn std::io::Write,
    seq: u64,
    key: OrderKey,
    body: &[u8],
) -> std::io::Result<()> {
    let len = u32::try_from(body.len()).map_err(std::io::Error::other)?;
    spool.write_all(&seq.to_le_bytes())?;
    spool.write_all(&key.t.0.to_le_bytes())?;
    spool.write_all(&[key.class, key.sub])?;
    spool.write_all(&len.to_le_bytes())?;
    spool.write_all(body)
}

impl<S: Sink, W: std::ops::DerefMut<Target = TapeWriter<S>>> InputTape<VenueInput, Out>
    for Tape<W>
{
    type Error = xynthex_tape::TapeError;
    fn append_input(
        &mut self,
        seq: u64,
        key: OrderKey,
        input: &VenueInput,
    ) -> Result<(), Self::Error> {
        let body = input_bytes(input).map_err(|source| xynthex_tape::TapeError::Xenc {
            file: "inputs",
            source,
        })?;
        let header = InputHeader {
            seq: Seq(seq),
            t: key.t,
            class: key.class,
            sub: key.sub,
        };
        self.writer
            .begin_input(header, u16::from(body[0]) + 1, &body)?;
        if let Some(spool) = &mut self.spool {
            spool_input(spool.as_mut(), seq, key, &body).map_err(|e| {
                xynthex_tape::TapeError::Io {
                    op: "spool an input",
                    kind: e.kind(),
                    message: e.to_string(),
                }
            })?;
        }
        if let Some(r) = &mut self.recorded {
            r.push((seq, key, input.clone()));
        }
        Ok(())
    }
    fn append_outputs(&mut self, _seq: u64, outputs: &[Out]) -> Result<(), Self::Error> {
        for o in outputs {
            let line = to_bytes(&Stable(&o.0)).map_err(|source| xynthex_tape::TapeError::Xenc {
                file: "outputs",
                source,
            })?;
            self.writer.append_output(KIND_OUTPUT_LINE, &line)?;
        }
        for e in journal_lock(&self.journal).drain(..) {
            self.writer.append_output(KIND_JOURNAL_ENTRY, &e)?;
        }
        self.writer.end_input()
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error> {
        self.sealed = Some(*results);
        Ok(())
    }
}

/// A fundamental step's instant and its window: the trades the step read,
/// each with the instant of the input that committed it.
pub type FundamentalWindow = (SimTime, Vec<(SimTime, xynthex_core::outputs::Trade)>);

impl Tape {
    /// A tape on counting sinks that records every input, sharing
    /// `journal` with its core (XM6-22, the lockstep host).
    pub(crate) fn recording(journal: Arc<Mutex<Vec<Vec<u8>>>>) -> Self {
        Self {
            writer: Box::new(TapeWriter::new(
                Counting::default(),
                None,
                Counting::default(),
                false,
            )),
            recorded: Some(Vec::new()),
            sealed: None,
            journal,
            spool: None,
        }
    }

    /// Seals the writer: the hashes and lengths of the tape.
    ///
    /// # Errors
    ///
    /// The writer's.
    pub(crate) fn seal_writer(
        &mut self,
    ) -> Result<xynthex_tape::writer::SealSummary, xynthex_tape::TapeError> {
        self.writer.seal()
    }
}

/// What a run left.
pub struct RFullRun {
    /// True if the run was started with an ingress queue
    /// ([`run_with_ingress`]): its manifest records tier `External` and
    /// external participants (gateway.md 3.5).
    pub ingress: bool,
    /// The venue after the run.
    pub venue: Venue,
    /// The M2 admission aggregates' counters over the run (ADR 0018;
    /// diagnostic, in no hash).
    pub admission: xynthex_core::m2_aggregates::M2Stats,
    /// The counts over the whole run.
    pub counts: Counts,
    /// The counts at the end of the warm-up.
    pub warm: Counts,
    /// Tape hashes and lengths.
    pub tape: xynthex_tape::writer::SealSummary,
    /// The results of the loop.
    pub results: Option<RunResults>,
    /// The recorded inputs, if asked.
    pub recorded: Option<Vec<(u64, OrderKey, VenueInput)>>,
    /// Orders the noise traders sent, and how many were late.
    pub noise_sent: u64,
    /// Late noise orders; host rule 5 keeps it at 0.
    pub noise_late: u64,
    /// Fills at the options makers' floor price.
    pub floor_fills: u64,
    /// Options makers' requotes.
    pub requotes: u64,
    /// Trades the live fundamental adapter observed (XM6-12).
    pub fundamental_observed: u64,
    /// Each fundamental step's instant and the timed trades of its window,
    /// with [`HostOptions::trace_fundamental`].
    pub fundamental_windows: Option<Vec<FundamentalWindow>>,
    /// Fills reported to the options makers.
    pub omm_fills: u64,
    /// The wall instant the measured span started.
    pub measured_wall: Option<std::time::Instant>,
    /// The relation arbitrageur's executions per relation, for the gate
    /// run (XM3-20); `None` when it is off.
    pub relations: Option<RelationReport>,
    /// The relation arbitrageur at the end, when it ran.
    pub relation_arb: Option<RelationArbitrageur>,
    /// The lifecycle seen (gate item 1).
    pub cycles: Cycles,
    /// A continuous run's top ups and arbitrageur rolls (XM9-M4); `None`
    /// in every other run.
    pub continuous: Option<ContinuousCounts>,
    /// What a taker profile's takers did (feat/takers); `None` without
    /// a profile.
    pub takers: Option<crate::takers::TakerCounts>,
    /// What each market maker of several books did (ADR 0034).
    pub desks: Vec<crate::desks::DeskCounts>,
    /// What the market's activity did (feat/volume-activity); `None`
    /// without one.
    pub activity: Option<crate::activity::ActivityCounts>,
}

/// Runs R-FULL under `mode`; `record` keeps the inputs for a replay.
///
/// # Panics
///
/// If the configuration is invalid.
#[must_use]
pub fn run_with_mode<W: ClockMode>(cfg: &RFullConfig, mode: &mut W, record: bool) -> RFullRun {
    run_with_options(cfg, mode, record, HostOptions::CHECKED)
}

/// [`run_with_mode`] with the host's `options`: B4 and its sweeps pass
/// [`HostOptions::BENCH`].
///
/// # Panics
///
/// On a configuration [`RFullConfig::validate`] refuses.
pub fn run_with_options<W: ClockMode>(
    cfg: &RFullConfig,
    mode: &mut W,
    record: bool,
    options: HostOptions,
) -> RFullRun {
    run_with_hub(cfg, mode, record, options, &mut ())
}

/// [`run_with_options`], sending `hub` the driver's hub notices after each
/// input and at the seal (`docs/design/gateway.md` 6.1; XM4-09). Nothing
/// the hub does reaches the tape.
///
/// # Panics
///
/// As [`run_with_options`].
pub fn run_with_hub<W: ClockMode, B: xynthex_driver::scheduler::HubSink<Out>>(
    cfg: &RFullConfig,
    mode: &mut W,
    record: bool,
    options: HostOptions,
    hub: &mut B,
) -> RFullRun {
    run_inner(cfg, record, options, false, None, |d, h, c, t, s| {
        d.run_with_hub(h, c, t, s, mode, hub).ok()
    })
}

/// [`run_with_hub`] writing every input to `spool` as it is taped
/// (XM9-M4), in place of keeping them: the long soak's record, which
/// [`replay_spool`] replays with flat memory.
///
/// # Panics
///
/// As [`run_with_options`].
pub fn run_spooled<W: ClockMode, B: xynthex_driver::scheduler::HubSink<Out>>(
    cfg: &RFullConfig,
    mode: &mut W,
    options: HostOptions,
    hub: &mut B,
    spool: Box<dyn std::io::Write + Send>,
) -> RFullRun {
    run_inner(cfg, false, options, false, Some(spool), |d, h, c, t, s| {
        d.run_with_hub(h, c, t, s, mode, hub).ok()
    })
}

/// Replays the inputs [`run_spooled`] wrote to `spool` on a fresh venue
/// of `cfg` under the host's `options`, one at a time, calling `each` with every input's seq,
/// instant and outputs: replay equals live when the outputs do (CORE 9
/// item 4). Returns the tape summary of the replay.
///
/// # Errors
///
/// A [`xynthex_tape::TapeError`] for a spool that does not read or
/// decode, or a record the tape refuses.
pub fn replay_spool(
    cfg: &RFullConfig,
    options: HostOptions,
    spool: &mut dyn std::io::Read,
    mut each: impl FnMut(u64, SimTime, &[Out]),
) -> Result<xynthex_tape::writer::SealSummary, xynthex_tape::TapeError> {
    let io = |e: std::io::Error| xynthex_tape::TapeError::Io {
        op: "read the spool",
        kind: e.kind(),
        message: e.to_string(),
    };
    let mut writer = TapeWriter::new(Counting::default(), None, Counting::default(), false);
    let (mut venue, mut setter) = venue(cfg);
    venue.set_fast_scenario_figures(options.fast_scenario_figures);
    let journal = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core::replaying(cfg, venue, Arc::clone(&journal));
    core.check_zero_sum = options.check_zero_sum;
    let mut tape = Tape {
        writer: &mut writer,
        recorded: None,
        sealed: None,
        journal,
        spool: None,
    };
    let mut head = [0u8; 22];
    let mut body = Vec::new();
    loop {
        match spool.read_exact(&mut head) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(io(e)),
        }
        let u64_at = |i: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&head[i..i + 8]);
            u64::from_le_bytes(b)
        };
        let seq = u64_at(0);
        let t = SimTime(u64_at(8));
        let mut len = [0u8; 4];
        len.copy_from_slice(&head[18..22]);
        body.resize(u32::from_le_bytes(len) as usize, 0);
        spool.read_exact(&mut body).map_err(io)?;
        let input = crate::run_files::input_from_bytes(&body).map_err(|source| {
            xynthex_tape::TapeError::Xenc {
                file: "inputs",
                source,
            }
        })?;
        // The insertion counter is not taped; the replay does not read it.
        let key = OrderKey {
            t,
            class: head[16],
            sub: head[17],
            ins: 0,
        };
        setter
            .set(t)
            .map_err(|_| xynthex_tape::TapeError::Corrupt {
                file: "inputs",
                offset: seq,
                reason: "the book clock refused the input's time",
            })?;
        tape.append_input(seq, key, &input)?;
        let out = core.apply(seq, t, &input);
        each(seq, t, &out);
        tape.append_outputs(seq, &out)?;
    }
    drop(tape);
    writer.seal()
}

/// As [`run_with_mode`], draining `ingress` before each peek
/// (`docs/design/gateway.md` 4.2; XM4-07b-2): operator items and external
/// sessions reach the venue through the queue. The run records the inputs,
/// and its manifest records tier `External` and external participants
/// (gateway.md 3.5).
///
/// # Panics
///
/// On a configuration [`RFullConfig::validate`] refuses.
pub fn run_with_ingress<W: IngressClock, P: IngressPort<Control, Arrival, Delivery>>(
    cfg: &RFullConfig,
    mode: &mut W,
    ingress: &mut P,
) -> RFullRun {
    run_inner(
        cfg,
        true,
        HostOptions::CHECKED,
        true,
        None,
        |d, h, c, t, s| d.run_with_ingress(h, c, t, s, mode, ingress).ok(),
    )
}

/// As [`run_with_ingress`], sending `hub` the driver's hub notices
/// (`docs/design/gateway.md` 6.1): the shape of a `serve` run, where the
/// gateway's registry makes the session handles and its hub routes the
/// reports. Nothing the hub does reaches the tape.
///
/// # Panics
///
/// On a configuration [`RFullConfig::validate`] refuses.
pub fn run_with_ingress_and_hub<
    W: IngressClock,
    P: IngressPort<Control, Arrival, Delivery>,
    B: xynthex_driver::scheduler::HubSink<Out>,
>(
    cfg: &RFullConfig,
    mode: &mut W,
    ingress: &mut P,
    hub: &mut B,
) -> RFullRun {
    run_live(cfg, mode, ingress, hub, None)
}

/// Where a run writes what its operator sees of it, and takes the changes of
/// its actors from.
#[derive(Debug, Clone)]
pub struct Watch {
    /// The arbitrageurs' packages, for the run's status.
    pub packages: Arc<xynthex_ws::status::Packages>,
    /// The accounts and the books, once a second (ADR 0033).
    pub venue: Arc<xynthex_ws::venue_state::VenueState>,
    /// The changes of the actors while the run goes on, the one thing here
    /// the run reads: each is on the tape by what it causes.
    pub live: Option<Arc<crate::live_actors::LiveActors>>,
}

/// As [`run_with_ingress_and_hub`], writing what an operator sees of the run
/// to `watch`. The run reads the changes of the actors from it and nothing
/// else, so without one its records and hashes are the same with it and
/// without.
///
/// # Panics
///
/// On a configuration [`RFullConfig::validate`] refuses.
pub fn run_live<
    W: IngressClock,
    P: IngressPort<Control, Arrival, Delivery>,
    B: xynthex_driver::scheduler::HubSink<Out>,
>(
    cfg: &RFullConfig,
    mode: &mut W,
    ingress: &mut P,
    hub: &mut B,
    watch: Option<Watch>,
) -> RFullRun {
    run_inner(
        cfg,
        true,
        HostOptions::CHECKED,
        true,
        None,
        |d, h, c, t, s| {
            let mut live = None;
            if let Some(w) = watch {
                h.packages = Some(w.packages);
                let reserves = cfg.reserves.ids().into_iter().flatten().map(AccountId);
                let board = crate::board::Board::new(w.venue)
                    .with_hedged(cfg.hedged.iter().copied())
                    .with_hidden(reserves);
                h.board = Some(board);
                h.changes = w.live.clone().map(changes::Changes::new);
                live = w.live;
            }
            let results = d
                .run_with_ingress_and_hub(h, c, t, s, mode, ingress, hub)
                .ok();
            if let Some(live) = live {
                live.end();
            }
            results
        },
    )
}

/// The first events of an R-FULL run and its limits, shared by the AFAP
/// host and the lockstep host (XM6-22): the listing at the start, the
/// scenario stop at the end and the start delivery.
///
/// # Errors
///
/// The queue's [`ScheduleError`].
pub(crate) fn first_events(
    cfg: &RFullConfig,
) -> Result<(EventQueue<Control, Arrival, Delivery>, Limits), ScheduleError> {
    let mut queue: EventQueue<Control, Arrival, Delivery> = EventQueue::new();
    queue.reserve_system(cfg.start, SystemStep::Listing)?;
    queue.push_control(cfg.end(), Control::Stop)?;
    queue.push_delivery(cfg.start, Delivery::Start)?;
    let limits = Limits {
        class4_per_instant: NonZeroU64::new(1_000_000).unwrap_or(NonZeroU64::MIN),
    };
    Ok((queue, limits))
}

fn run_inner<'a>(
    cfg: &RFullConfig,
    record: bool,
    options: HostOptions,
    ingress: bool,
    spool: Option<Box<dyn std::io::Write + Send>>,
    go: impl FnOnce(
        Dispatcher<Control, Arrival, Delivery>,
        &mut RFullHooks,
        &mut Core,
        &mut Tape,
        &mut BookClockSetter,
    ) -> Option<RunResults>
    + 'a,
) -> RFullRun {
    cfg.validate().expect("a valid R-FULL configuration");
    let mut hooks = RFullHooks::new(cfg);
    if options.trace_fundamental {
        hooks.fundamental.trace();
    }
    let (queue, limits) = first_events(cfg).expect("the first events");
    let (mut venue, mut setter) = venue(cfg);
    venue.set_fast_scenario_figures(options.fast_scenario_figures);
    let journal = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core {
        venue,
        counts: Counts::default(),
        warm: None,
        measured_wall: None,
        measured_from: cfg.measured_from(),
        journal_seen: 0,
        journal: Arc::clone(&journal),
        cycles: Cycles::default(),
        check_zero_sum: options.check_zero_sum,
    };
    let mut tape = Tape {
        writer: Box::new(TapeWriter::new(
            Counting::default(),
            None,
            Counting::default(),
            false,
        )),
        recorded: record.then(Vec::new),
        sealed: None,
        journal,
        spool,
    };
    let results = go(
        Dispatcher::new(queue, limits),
        &mut hooks,
        &mut core,
        &mut tape,
        &mut setter,
    );
    let summary = tape.writer.seal().expect("tape seal");
    let noise = hooks.noise.iter();
    let noise_sent = noise.clone().map(|(n, _)| n.sent()).sum::<u64>() + hooks.noise_past.0;
    let noise_late = noise.map(|(n, _)| n.late()).sum::<u64>() + hooks.noise_past.1;
    let requotes = hooks.options.iter().map(|(m, _)| m.requotes()).sum();
    let relation_arb = hooks.rel.take().map(|(a, _)| a);
    RFullRun {
        relations: relation_arb.as_ref().map(RelationReport::of),
        relation_arb,
        floor_fills: hooks.floor_fills,
        admission: core
            .venue
            .exchange()
            .exchange()
            .admission()
            .admission_stats(),
        venue: core.venue,
        warm: core.warm.unwrap_or_default(),
        counts: core.counts,
        tape: summary,
        results,
        recorded: tape.recorded,
        noise_sent,
        noise_late,
        requotes,
        omm_fills: hooks.omm_fills,
        fundamental_observed: hooks.fundamental.observed(),
        fundamental_windows: hooks.fundamental.take_trace(),
        measured_wall: core.measured_wall,
        cycles: core.cycles,
        ingress,
        continuous: hooks.continuous_counts(),
        takers: hooks.takers.as_ref().map(crate::takers::TakerHost::counts),
        desks: hooks.desks.counts(),
        activity: hooks
            .activity
            .as_ref()
            .map(crate::activity::ActivityHost::counts),
    }
}

/// Replays recorded inputs on a fresh venue of `cfg` and returns the tape
/// summary: replay equals live when its output hash is the live one (CORE
/// 9 item 4).
///
/// # Errors
///
/// A [`xynthex_tape::TapeError`] if the tape refuses a record.
pub fn replay(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
) -> Result<xynthex_tape::writer::SealSummary, xynthex_tape::TapeError> {
    let mut writer = TapeWriter::new(Counting::default(), None, Counting::default(), false);
    replay_into(cfg, recorded, &mut writer)?;
    writer.seal()
}

impl Core {
    /// The core of a replay (`replay_into`, `replay_visiting`): the zero
    /// sum checked after every input, no warm-up measure.
    pub(crate) fn replaying(
        cfg: &RFullConfig,
        venue: Venue,
        journal: Arc<Mutex<Vec<Vec<u8>>>>,
    ) -> Self {
        Self {
            venue,
            counts: Counts::default(),
            warm: None,
            measured_wall: None,
            measured_from: cfg.measured_from(),
            journal_seen: 0,
            journal,
            cycles: Cycles::default(),
            check_zero_sum: true,
        }
    }
}

/// Replays recorded inputs on a fresh venue of `cfg` and calls `visit`
/// with each output as `(seq, index, output)`, `index` its position among
/// the input's outputs (the `ExecID` of its report). For checks that read
/// the tape's outputs, not the hub's (XM4-20 item 3).
///
/// The ledger's zero sum is checked after every input (ECON 10.1).
///
/// # Errors
///
/// A [`xynthex_tape::TapeError`] if the book clock refuses an input's time.
pub fn replay_visiting(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
    visit: impl FnMut(u64, usize, &VenueOutput),
) -> Result<Visited, xynthex_tape::TapeError> {
    replay_visiting_inputs(cfg, recorded, visit, |_, _, _| {})
}

/// [`replay_visiting`], and `after` with `(seq, t, venue)` once each
/// input's outputs are visited.
///
/// # Errors
///
/// As [`replay_visiting`].
pub fn replay_visiting_inputs(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
    mut visit: impl FnMut(u64, usize, &VenueOutput),
    mut after: impl FnMut(u64, SimTime, &Venue),
) -> Result<Visited, xynthex_tape::TapeError> {
    let (venue, mut setter) = venue(cfg);
    let mut core = Core::replaying(cfg, venue, Arc::new(Mutex::new(Vec::new())));
    for (seq, key, input) in recorded {
        setter
            .set(key.t)
            .map_err(|_| xynthex_tape::TapeError::Corrupt {
                file: "inputs",
                offset: *seq,
                reason: "the book clock refused the input's time",
            })?;
        for (index, o) in core.apply(*seq, key.t, input).iter().enumerate() {
            visit(*seq, index, &o.0);
        }
        after(*seq, key.t, &core.venue);
    }
    Ok(Visited {
        zero_sum_checks: core.cycles.zero_sum_checks,
        zero_sum_broken: core.cycles.zero_sum_broken,
        venue: core.venue,
    })
}

/// What [`replay_visiting`] gives.
pub struct Visited {
    /// The venue after the last input.
    pub venue: Venue,
    /// Zero sum checks made: one per input.
    pub zero_sum_checks: u64,
    /// The first input after which the ledger did not sum to zero.
    pub zero_sum_broken: Option<u64>,
}

/// The outputs of each recorded input of an R-FULL run, from a replay on
/// a fresh venue, and the venue after the last input: what `outputs.xt`
/// holds, as values, for `xynthex-metrics` (XM5-09b; DES-METRICS 9.1).
///
/// # Errors
///
/// The book clock refusing an input's time.
pub fn replay_outputs(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
) -> Result<(Vec<Vec<VenueOutput>>, Venue), String> {
    let (venue, mut setter) = venue(cfg);
    let journal = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core::replaying(cfg, venue, Arc::clone(&journal));
    let mut all = Vec::with_capacity(recorded.len());
    for (seq, key, input) in recorded {
        setter
            .set(key.t)
            .map_err(|_| format!("input {seq}: the book clock refused its time"))?;
        all.push(
            core.apply(*seq, key.t, input)
                .into_iter()
                .map(|o| o.0)
                .collect(),
        );
        journal_lock(&journal).clear();
    }
    Ok((all, core.venue))
}

/// Replays recorded inputs on a fresh venue of `cfg` into `writer`, the
/// inputs, outputs and journal frames as a live run writes them, and
/// returns the venue after the last input; the writer stays unsealed.
///
/// # Errors
///
/// A [`xynthex_tape::TapeError`] if the tape refuses a record.
pub fn replay_into<S: Sink>(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
    writer: &mut TapeWriter<S>,
) -> Result<Venue, xynthex_tape::TapeError> {
    let (venue, mut setter) = venue(cfg);
    let journal = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core::replaying(cfg, venue, Arc::clone(&journal));
    let mut tape = Tape {
        writer,
        recorded: None,
        sealed: None,
        journal,
        spool: None,
    };
    for (seq, key, input) in recorded {
        setter
            .set(key.t)
            .map_err(|_| xynthex_tape::TapeError::Corrupt {
                file: "inputs",
                offset: *seq,
                reason: "the book clock refused the input's time",
            })?;
        tape.append_input(*seq, *key, input)?;
        let out = core.apply(*seq, key.t, input);
        tape.append_outputs(*seq, &out)?;
    }
    Ok(core.venue)
}

/// The venue of `checkpoint` for `cfg` (XM9 M2; `docs/design/checkpoint.md`): a venue built from the
/// configuration as [`fresh_venue`] builds it, with the checkpoint's state
/// installed over it, and its book clock at the checkpoint's `t_end`.
///
/// # Errors
///
/// The restore's refusal, or a `t_end` the clock refuses.
pub fn restore_venue(
    cfg: &RFullConfig,
    checkpoint: &xynthex_core::checkpoint::Checkpoint,
) -> Result<(Venue, BookClockSetter), String> {
    let (venue, mut setter) = venue(cfg);
    // The clock first: the restored orders rest at `t_end`.
    setter
        .set(checkpoint.header.t_end)
        .map_err(|e| e.to_string())?;
    let venue = venue.restore(checkpoint).map_err(|e| e.to_string())?;
    Ok((venue, setter))
}

/// One cut of [`replay_split`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    /// The instant boundary: the last instant applied before the cut.
    pub t_end: SimTime,
    /// The last input applied.
    pub applied: u64,
    /// `state_digest` of the venue that wrote the checkpoint.
    pub before: [u8; 32],
    /// `state_digest` of the venue restored from its file.
    pub after: [u8; 32],
    /// The checkpoint file's length in bytes.
    pub bytes: usize,
    /// The checkpoint's hash.
    pub hash: [u8; 32],
}

/// [`replay_into`] cut at instant boundaries (XM9 M2, split anywhere):
/// at the first boundary at or after each of `cuts`, the venue writes
/// `checkpoint.xc`, a venue is restored from the file's bytes over a
/// fresh venue of `cfg`, and the replay continues on the restored one.
/// The ledger's journal is also taken after every third input, so the
/// host's journal cursor is exercised across takes and restores. Returns
/// the final venue and every cut.
///
/// # Errors
///
/// A tape refusal, or a checkpoint that does not write, read or restore.
pub fn replay_split<S: Sink>(
    cfg: &RFullConfig,
    recorded: &[(u64, OrderKey, VenueInput)],
    cuts: &[SimTime],
    writer: &mut TapeWriter<S>,
) -> Result<(Venue, Vec<Cut>), String> {
    let mut cuts: Vec<SimTime> = cuts.to_vec();
    cuts.sort_unstable();
    cuts.dedup();
    let mut cuts = cuts.into_iter().peekable();
    let (venue, mut setter) = venue(cfg);
    let journal = Arc::new(Mutex::new(Vec::new()));
    let mut core = Core::replaying(cfg, venue, Arc::clone(&journal));
    let mut tape = Tape {
        writer,
        recorded: None,
        sealed: None,
        journal,
        spool: None,
    };
    let mut done = Vec::new();
    let mut last: Option<(u64, SimTime)> = None;
    for (seq, key, input) in recorded {
        if let Some((applied, t_end)) = last
            && key.t > t_end
            && cuts.peek().is_some_and(|c| *c <= t_end)
        {
            while cuts.peek().is_some_and(|c| *c <= t_end) {
                cuts.next();
            }
            let meta = xynthex_core::checkpoint::SegmentMeta {
                t_end,
                segment: done.len() as u64,
                ..xynthex_core::checkpoint::SegmentMeta::default()
            };
            let written = core.venue.checkpoint(meta).map_err(|e| e.to_string())?;
            let before = written.state_digest().map_err(|e| e.to_string())?;
            let (file, hash) = written.to_file().map_err(|e| e.to_string())?;
            let (read, read_hash) = xynthex_core::checkpoint::Checkpoint::from_file(&file)
                .map_err(|e| e.to_string())?;
            if read_hash != hash {
                return Err("the checkpoint hash changed on reading".to_owned());
            }
            let (restored, restored_setter) = restore_venue(cfg, &read)?;
            let after =
                xynthex_core::checkpoint::state_digest(&restored).map_err(|e| e.to_string())?;
            core.venue = restored;
            core.journal_seen = core.venue.exchange().ledger().journal_end();
            setter = restored_setter;
            done.push(Cut {
                t_end,
                applied,
                before,
                after,
                bytes: file.len(),
                hash,
            });
        }
        setter.set(key.t).map_err(|e| e.to_string())?;
        tape.append_input(*seq, *key, input)
            .map_err(|e| e.to_string())?;
        let out = core.apply(*seq, key.t, input);
        tape.append_outputs(*seq, &out).map_err(|e| e.to_string())?;
        // Drain the ledger's journal after every third input, as a host
        // bounding its memory would: the host's cursor must still stream
        // every entry once, which the tape's hashes check.
        if seq % 3 == 0 {
            core.venue.take_journal();
        }
        last = Some((*seq, key.t));
    }
    Ok((core.venue, done))
}

/// The grid every run's start must be on: the least common multiple of the
/// system step (1 s), the index, mark and option mark intervals.
#[must_use]
pub fn mark_grid() -> SimDuration {
    let r = constants().reference;
    SimDuration(
        [r.index_interval, r.mark_interval, r.option_mark_interval]
            .iter()
            .fold(SEC.0, |g, d| lcm(g, d.0)),
    )
}

/// The least common multiple of two positive durations in nanoseconds.
const fn lcm(a: u64, b: u64) -> u64 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    a / x * b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The options and the marks they are listed at are the venue's.
    #[test]
    fn the_initial_options_are_the_listed_ones() {
        let cfg = RFullConfig::hosted_market(7, 60);
        let (mut venue, mut clock) = venue(&cfg);
        clock.set(cfg.start).expect("the start");
        let out = venue.apply(Seq(1), cfg.start, &VenueInput::Step(VenueStep::GridListing));
        let marks: Vec<MarkEvent> = out
            .into_iter()
            .filter_map(|o| match o {
                VenueOutput::Mark(m) if linear_book(m.instrument).is_none() => Some(m),
                _ => None,
            })
            .collect();
        let options = initial_options(&cfg);
        assert!(options.len() > 600);
        assert!(options.iter().all(|(s, m)| s.spec().id == m.instrument));
        assert_eq!(
            options.into_iter().map(|(_, m)| m).collect::<Vec<_>>(),
            marks
        );
    }

    /// A chain that is not gated is not checked; a gated one is refused
    /// when `q_min` is below one package (DES-METRICS 6).
    #[test]
    fn only_a_gated_chain_is_checked() {
        let (mut gate, strikes, _) = crate::rm2::parity_chain(&crate::rm2::Rm2Config::short(7));
        gate.q_min_option = Lots(1);
        assert!(checked_if_gated(false, gate.clone(), &strikes).is_ok());
        assert!(checked_if_gated(true, gate, &strikes).is_err());
    }
}
