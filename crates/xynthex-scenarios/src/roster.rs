//! The stored roster of actors (ADR 0033 section 3): the extra makers, the
//! arbitrageurs, the retail traders and the other takers of the live market,
//! as an administrator leaves them for the next runs.
//!
//! `serve` owns the file, `<runs_dir>/roster.json`. A run starts with what
//! it holds ([`restore_roster`]); without it, or when it does not read or
//! does not validate, with the factory roster ([`factory`]): the population
//! of [`RFullConfig::live_market`], untouched. The base maker of each linear
//! book, the options maker and the base parity arbitrageur are not in it:
//! they stay in every run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use xynthex_agents::desk_mm::HedgeBook;
use xynthex_agents::limit_taker::LimitConfig;
use xynthex_agents::linear_mm::LinearBook;
use xynthex_agents::relation_arb::Relation;
use xynthex_agents::signal_taker::{Signal, SignalConfig};
use xynthex_agents::value_taker::ValueConfig;
use xynthex_driver::feed::LatencyModel;
use xynthex_driver::fundamental::Feedback;
use xynthex_types::{Decimal, InstrumentId, Lots, SimDuration};
use xynthex_ws::RosterRefused;
use xynthex_ws::venue_state::{Actor, VenueState};

use crate::desks::{
    DESK_FIRST, DeskBooks, DeskHedge, DeskLayout, DeskLinear, DeskOptions, MAX_DESKS,
};
use crate::live_actors::{ActorSpec, Ask, Change, LiveActors, Stage, Standing};
use crate::rfull::{
    LinearMakers, MAX_BOOK_MAKERS, MakerLayout, MakerSet, NOISE_FIRST, PERP, RFullConfig, Reserves,
    extra_makers, xyz_per_lot,
};
use crate::takers::{
    ArbLatency, KindWeights, LIMIT_FIRST, NoiseSpec, PARITY_FIRST, ParitySpec, RELATION_FIRST,
    RelationSpec, SIGNAL_FIRST, TakerProfile, VALUE_FIRST, ValueSpec,
};

/// The file name of the roster in the runs directory.
pub const ROSTER_FILE: &str = "roster.json";
/// Where the entrypoint sets aside a roster whose runs failed.
const SET_ASIDE_FILE: &str = "roster.json.bad";
/// The file name of the speed an administrator set.
pub const SPEED_FILE: &str = "speed.json";
/// The version of the file's format.
const VERSION: u64 = 1;
const MAX_BYTES: u64 = 1 << 20;

const SPOT: InstrumentId = InstrumentId(0);
const TICK: Decimal = Decimal::from_parts(1, 0, 0, false, 2);

/// The most retail traders of a roster, on or off.
pub const MAX_RETAIL: usize = 200;
/// The most actors of each other type but makers, on or off.
pub const MAX_OTHERS: usize = 30;
/// The most makers of a book beside its base one, off included.
pub const MAX_MAKERS: usize = 2 * MAX_BOOK_MAKERS;
/// The most market makers of several books, off included.
pub const MAX_ROSTER_DESKS: usize = 2 * MAX_DESKS;
/// The largest weight of a book kind: a trader's list of books repeats each
/// one by its weight.
const MAX_WEIGHT: u32 = 100;
/// The least time between two looks of an arbitrageur: 1 ms. At zero it
/// looks at every delivery of market data, and a few of them slow the run
/// below real time (QA P52).
const MIN_SCAN: u64 = 1_000_000;
/// The largest edge of a package, in USDC per XYZ.
const MAX_EDGE: i64 = 1_000_000;
/// The least mean time between two orders of one actor: 50 ms.
const MIN_GAP: u64 = 50_000_000;
/// The longest duration of a roster: one day.
const MAX_TIME: u64 = 86_400_000_000_000;
/// The largest order and position in lots.
const MAX_LOTS: u64 = 1_000_000;
const MAX_POSITION: u64 = 100_000_000;
/// The most orders a second of all the active actors together, by the
/// estimate of [`orders_a_second`]: past it a run falls behind the clock,
/// and its folder and its verifier outgrow the container (the measurements
/// are in ADR 0034).
pub const MAX_ORDERS: u64 = 7_300;
/// The quotes the market makers send for one order of a taker, about: they
/// put back the levels it took. Measured by what a run writes, an order of a
/// taker weighs as five quotes.
const MOVED_QUOTES: u64 = 4;
const NANOS: u64 = 1_000_000_000;
/// Futures listed at a time.
const FUTURES: u64 = 5;
/// Series of options listed at a time, about (a test counts them).
const OPTION_SERIES: u64 = 640;
/// What the quotes of a desk on the options that follow the mark of their own
/// series cost: this over the half spread, in millionths of the mark, is the
/// thousandths of an order a second. See [`options_of_desk`].
const OWN_MOVES: u64 = 1_300_000_000;
/// Seconds of a run of the hosted venue.
const RUN_SECONDS: u64 = 1_200;

/// `Decimal` as a string.
mod text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use xynthex_types::Decimal;

    pub(super) fn serialize<S: Serializer>(d: &Decimal, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&d.normalize())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
        let s = String::deserialize(d)?;
        // Short enough that no sum or product of a check overflows.
        if s.len() > 16 {
            return Err(D::Error::custom("a number too long"));
        }
        s.parse().map_err(|_| D::Error::custom("not a number"))
    }
}

/// The books a maker of the roster quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MakerBook {
    /// The spot book.
    Spot,
    /// Each of the five futures: five agents of the same parameters.
    Future,
    /// The perpetual.
    Perpetual,
}

/// A book of a market maker of several (ADR 0034).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeskBook {
    /// The spot book.
    Spot,
    /// The perpetual.
    Perpetual,
    /// Each of the five futures.
    Future,
    /// Every option.
    Option,
}

/// Where a market maker of several books hedges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HedgeIn {
    /// The spot book.
    Spot,
    /// The perpetual.
    Perpetual,
    /// The nearest future.
    Future,
    /// Nowhere.
    None,
}

/// The quoting of the linear books of a market maker of several, the same
/// on each ([`DeskLinear`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(
    missing_docs,
    reason = "each is the field of the agent's configuration"
)]
pub struct DeskLinearParams {
    pub levels: u32,
    pub step: u64,
    /// In XYZ.
    #[serde(with = "text")]
    pub size: Decimal,
    /// In XYZ, of each book.
    #[serde(with = "text")]
    pub limit: Decimal,
    #[serde(with = "text")]
    pub half_spread: Decimal,
    #[serde(with = "text")]
    pub skew: Decimal,
    #[serde(with = "text")]
    pub requote_move: Decimal,
    pub refill_ns: u64,
}

/// The quoting of the options of a market maker of several books
/// ([`DeskOptions`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(
    missing_docs,
    reason = "each is the field of the agent's configuration"
)]
pub struct DeskOptionsParams {
    pub size: u64,
    #[serde(with = "text")]
    pub half_spread: Decimal,
    #[serde(with = "text")]
    pub skew: Decimal,
    /// Lots of a series.
    pub limit: u64,
    #[serde(with = "text")]
    pub requote_move: Decimal,
    pub requote_ns: u64,
}

/// The net delta of a market maker of several books ([`DeskHedge`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(
    missing_docs,
    reason = "each is the field of the agent's configuration"
)]
pub struct DeskHedgeParams {
    pub book: HedgeIn,
    /// In XYZ.
    #[serde(with = "text")]
    pub band: Decimal,
    /// In XYZ.
    #[serde(with = "text")]
    pub limit: Decimal,
    pub gap_ns: u64,
}

/// The book of a taker of one instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TakerBook {
    /// The spot book.
    Spot,
    /// The perpetual.
    Perpetual,
}

impl TakerBook {
    const fn id(self) -> InstrumentId {
        match self {
            Self::Spot => SPOT,
            Self::Perpetual => PERP,
        }
    }

    fn of(id: InstrumentId) -> Self {
        if id == PERP {
            Self::Perpetual
        } else {
            Self::Spot
        }
    }
}

/// A relation between linear books.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LinearRelation {
    /// Spot against a future.
    CashAndCarry,
    /// Spot against the perpetual.
    PerpBasis,
    /// A future against a later one.
    Calendar,
}

/// A latency: `floorNs` and, when `meanNs` is not zero, an exponential
/// draw of that mean on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delay {
    /// Its least value.
    pub floor_ns: u64,
    /// The mean of its random part; zero for none.
    pub mean_ns: u64,
}

impl Delay {
    const fn model(self) -> LatencyModel {
        if self.mean_ns == 0 {
            LatencyModel::Fixed(SimDuration(self.floor_ns))
        } else {
            LatencyModel::Exponential {
                floor: SimDuration(self.floor_ns),
                mean: SimDuration(self.mean_ns),
            }
        }
    }

    const fn of(m: LatencyModel) -> Self {
        match m {
            LatencyModel::Fixed(d) => Self {
                floor_ns: d.0,
                mean_ns: 0,
            },
            LatencyModel::Exponential { floor, mean } => Self {
                floor_ns: floor.0,
                mean_ns: mean.0,
            },
        }
    }
}

/// The parameters of a momentum or mean reverting taker
/// ([`SignalConfig`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[expect(
    missing_docs,
    reason = "each is the field of the agent's configuration"
)]
pub struct SignalParams {
    pub book: TakerBook,
    pub lookback: u32,
    pub threshold_bps: u32,
    pub cooldown_ns: u64,
    pub min_lots: u64,
    pub max_lots: u64,
    pub max_position: u64,
}

/// What an actor is, with the parameters of its type. Durations are in
/// nanoseconds, fractions and amounts are decimal strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[expect(
    missing_docs,
    reason = "each is the field of the agent's configuration"
)]
pub enum Kind {
    /// A linear maker beside the base one ([`MakerLayout`]).
    Maker {
        book: MakerBook,
        levels: u32,
        step: u64,
        size: u64,
        size_step: u64,
        #[serde(with = "text")]
        half_spread: Decimal,
        #[serde(with = "text")]
        skew: Decimal,
        limit: u64,
        #[serde(with = "text")]
        requote_move: Decimal,
        refill_ns: u64,
        /// Zero in a roster stored before ADR 0035: around the mark.
        #[serde(with = "text", default)]
        fair_weight: Decimal,
        /// Zero in a roster stored before ADR 0035: it stops at its limit.
        #[serde(default)]
        past_limit: u64,
    },
    /// A maker of several books, which hedges them together
    /// ([`DeskLayout`]).
    Desk {
        books: BTreeSet<DeskBook>,
        /// There exactly when a linear book is chosen.
        linear: Option<DeskLinearParams>,
        /// There exactly when the options are chosen.
        options: Option<DeskOptionsParams>,
        hedge: DeskHedgeParams,
    },
    /// A trader that sends market orders at random ([`NoiseSpec`]).
    Retail {
        mean_gap_ns: u64,
        min_lots: u64,
        max_lots: u64,
        buy_per_mille: u16,
        spot: u32,
        future: u32,
        perpetual: u32,
        option: u32,
    },
    /// Follows the price.
    Momentum(SignalParams),
    /// Trades against a move of the price.
    MeanReversion(SignalParams),
    /// Sends limit orders ([`LimitConfig`]).
    Limit {
        book: TakerBook,
        mean_gap_ns: u64,
        buy_per_mille: u16,
        min_lots: u64,
        max_lots: u64,
        gtc_per_mille: u16,
        improve_ticks: u64,
        timeout_ns: u64,
        max_outstanding: u32,
        max_position: u64,
        band_bps: u32,
    },
    /// Trades towards the value it sees ([`ValueSpec`]).
    Value {
        book: TakerBook,
        mean_gap_ns: u64,
        delay_ns: u64,
        noise_bps: u32,
        weight: u32,
        threshold_bps: u32,
        exit_bps: u32,
        min_lots: u64,
        max_lots: u64,
        max_position: u64,
    },
    /// Put call parity on the options of one future ([`ParitySpec`]).
    Parity {
        rank: u8,
        #[serde(with = "text")]
        tau: Decimal,
        #[serde(with = "text")]
        package: Decimal,
        deadline_ns: u64,
        scan_ns: u64,
        max_packages: u64,
        market_data: Delay,
        orders_ns: u64,
        reports: Delay,
    },
    /// Relations between the linear books ([`RelationSpec`]).
    Relation {
        relations: BTreeSet<LinearRelation>,
        #[serde(with = "text")]
        tau: Decimal,
        #[serde(with = "text")]
        package: Decimal,
        deadline_ns: u64,
        scan_ns: u64,
        slippage: u32,
        basis_intervals: u32,
        max_packages: u64,
        market_data: Delay,
        orders_ns: u64,
        reports: Delay,
    },
}

/// One actor of a roster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    /// Its id, stable while it is in the roster.
    pub id: String,
    /// Its name, unique in the roster.
    pub name: String,
    /// Off, it stays in the roster and no run has it.
    pub enabled: bool,
    /// What it is.
    pub actor: Kind,
}

const fn signal(signal: Signal, p: &SignalParams) -> SignalConfig {
    SignalConfig {
        signal,
        instrument: p.book.id(),
        lookback: p.lookback,
        threshold_bps: p.threshold_bps,
        cooldown: SimDuration(p.cooldown_ns),
        min_lots: Lots(p.min_lots),
        max_lots: Lots(p.max_lots),
        max_position: p.max_position,
    }
}

fn desk_layout(
    books: &BTreeSet<DeskBook>,
    linear: Option<DeskLinearParams>,
    options: Option<DeskOptionsParams>,
    hedge: DeskHedgeParams,
) -> DeskLayout {
    let has = |b| books.contains(&b);
    DeskLayout {
        books: DeskBooks {
            spot: has(DeskBook::Spot),
            perpetual: has(DeskBook::Perpetual),
            future: has(DeskBook::Future),
            option: has(DeskBook::Option),
        },
        linear: linear.map(|l| DeskLinear {
            levels: l.levels,
            step: l.step,
            size: l.size,
            limit: l.limit,
            half_spread: l.half_spread,
            skew: l.skew,
            requote_move: l.requote_move,
            refill: SimDuration(l.refill_ns),
        }),
        options: options.map(|o| DeskOptions {
            size: Lots(o.size),
            half_spread: o.half_spread,
            skew: o.skew,
            limit: o.limit,
            requote_move: o.requote_move,
            requote_interval: SimDuration(o.requote_ns),
            own_move: Some(crate::desks::OWN_MOVE),
            mark_inside: true,
        }),
        hedge: DeskHedge {
            book: match hedge.book {
                HedgeIn::Spot => Some(HedgeBook::Spot),
                HedgeIn::Perpetual => Some(HedgeBook::Perpetual),
                HedgeIn::Future => Some(HedgeBook::Future),
                HedgeIn::None => None,
            },
            band: hedge.band,
            limit: hedge.limit,
            gap: SimDuration(hedge.gap_ns),
        },
    }
}

fn desk_kind(d: &DeskLayout) -> Kind {
    let books = [
        (d.books.spot, DeskBook::Spot),
        (d.books.perpetual, DeskBook::Perpetual),
        (d.books.future, DeskBook::Future),
        (d.books.option, DeskBook::Option),
    ];
    Kind::Desk {
        books: books.iter().filter(|b| b.0).map(|b| b.1).collect(),
        linear: d.linear.map(|l| DeskLinearParams {
            levels: l.levels,
            step: l.step,
            size: l.size,
            limit: l.limit,
            half_spread: l.half_spread,
            skew: l.skew,
            requote_move: l.requote_move,
            refill_ns: l.refill.0,
        }),
        options: d.options.map(|o| DeskOptionsParams {
            size: o.size.0,
            half_spread: o.half_spread,
            skew: o.skew,
            limit: o.limit,
            requote_move: o.requote_move,
            requote_ns: o.requote_interval.0,
        }),
        hedge: DeskHedgeParams {
            book: match d.hedge.book {
                Some(HedgeBook::Spot) => HedgeIn::Spot,
                Some(HedgeBook::Perpetual) => HedgeIn::Perpetual,
                Some(HedgeBook::Future) => HedgeIn::Future,
                None => HedgeIn::None,
            },
            band: d.hedge.band,
            limit: d.hedge.limit,
            gap_ns: d.hedge.gap.0,
        },
    }
}

/// The population of some actors.
#[derive(Debug, Default)]
struct Population {
    desks: Vec<DeskLayout>,
    makers: BTreeMap<MakerBook, Vec<MakerLayout>>,
    noise: Vec<NoiseSpec>,
    signal: Vec<SignalConfig>,
    limit: Vec<LimitConfig>,
    parity: Vec<ParitySpec>,
    relation: Vec<RelationSpec>,
    value: Vec<ValueSpec>,
}

impl Population {
    fn add(&mut self, kind: &Kind) {
        match kind {
            Kind::Maker {
                book,
                levels,
                step,
                size,
                size_step,
                half_spread,
                skew,
                limit,
                requote_move,
                refill_ns,
                fair_weight,
                past_limit,
            } => self.makers.entry(*book).or_default().push(MakerLayout {
                levels: *levels,
                step: *step,
                size: Lots(*size),
                size_step: *size_step,
                half_spread: *half_spread,
                skew: *skew,
                limit: *limit,
                requote_move: *requote_move,
                refill: SimDuration(*refill_ns),
                fair_weight: *fair_weight,
                past_limit: *past_limit,
            }),
            Kind::Desk {
                books,
                linear,
                options,
                hedge,
            } => self
                .desks
                .push(desk_layout(books, *linear, *options, *hedge)),
            Kind::Retail {
                mean_gap_ns,
                min_lots,
                max_lots,
                buy_per_mille,
                spot,
                future,
                perpetual,
                option,
            } => self.noise.push(NoiseSpec {
                mean_gap: SimDuration(*mean_gap_ns),
                min_lots: *min_lots,
                max_lots: *max_lots,
                buy_per_mille: *buy_per_mille,
                weights: KindWeights {
                    spot: *spot,
                    future: *future,
                    perpetual: *perpetual,
                    option: *option,
                },
            }),
            Kind::Momentum(p) => self.signal.push(signal(Signal::Momentum, p)),
            Kind::MeanReversion(p) => self.signal.push(signal(Signal::MeanReversion, p)),
            Kind::Limit {
                book,
                mean_gap_ns,
                buy_per_mille,
                min_lots,
                max_lots,
                gtc_per_mille,
                improve_ticks,
                timeout_ns,
                max_outstanding,
                max_position,
                band_bps,
            } => self.limit.push(LimitConfig {
                instrument: book.id(),
                tick: TICK,
                mean_gap: SimDuration(*mean_gap_ns),
                buy_per_mille: *buy_per_mille,
                min_lots: Lots(*min_lots),
                max_lots: Lots(*max_lots),
                gtc_per_mille: *gtc_per_mille,
                improve_ticks: *improve_ticks,
                timeout: SimDuration(*timeout_ns),
                max_outstanding: *max_outstanding,
                max_position: *max_position,
                band_bps: *band_bps,
            }),
            Kind::Value {
                book,
                mean_gap_ns,
                delay_ns,
                noise_bps,
                weight,
                threshold_bps,
                exit_bps,
                min_lots,
                max_lots,
                max_position,
            } => self.value.push(ValueSpec {
                config: ValueConfig {
                    instrument: book.id(),
                    tick: TICK,
                    mean_gap: SimDuration(*mean_gap_ns),
                    noise_bps: *noise_bps,
                    weight: *weight,
                    threshold_bps: *threshold_bps,
                    exit_bps: *exit_bps,
                    min_lots: Lots(*min_lots),
                    max_lots: Lots(*max_lots),
                    max_position: *max_position,
                },
                delay: SimDuration(*delay_ns),
            }),
            Kind::Parity {
                rank,
                tau,
                package,
                deadline_ns,
                scan_ns,
                max_packages,
                market_data,
                orders_ns,
                reports,
            } => self.parity.push(ParitySpec {
                rank: *rank,
                tau: *tau,
                package: *package,
                deadline: SimDuration(*deadline_ns),
                latency: ArbLatency {
                    market_data: market_data.model(),
                    orders: SimDuration(*orders_ns),
                    reports: reports.model(),
                },
                scan: SimDuration(*scan_ns),
                max_packages: *max_packages,
            }),
            Kind::Relation {
                relations,
                tau,
                package,
                deadline_ns,
                scan_ns,
                slippage,
                basis_intervals,
                max_packages,
                market_data,
                orders_ns,
                reports,
            } => self.relation.push(RelationSpec {
                relations: relations
                    .iter()
                    .map(|r| match r {
                        LinearRelation::CashAndCarry => Relation::CashAndCarry,
                        LinearRelation::PerpBasis => Relation::PerpBasis,
                        LinearRelation::Calendar => Relation::Calendar,
                    })
                    .collect(),
                tau: *tau,
                package: *package,
                deadline: SimDuration(*deadline_ns),
                slippage: *slippage,
                latency: ArbLatency {
                    market_data: market_data.model(),
                    orders: SimDuration(*orders_ns),
                    reports: reports.model(),
                },
                scan: SimDuration(*scan_ns),
                basis_intervals: *basis_intervals,
                max_packages: *max_packages,
            }),
        }
    }

    /// `cfg` with this population in place of its own.
    fn onto(self, cfg: &RFullConfig) -> Result<RFullConfig, String> {
        let (Some(mut market), Some(takers)) = (cfg.market, cfg.takers.clone()) else {
            return Err("the scenario has no population to replace".to_owned());
        };
        if self.desks.len() > MAX_DESKS {
            return Err(format!(
                "more than {MAX_DESKS} active market makers on the options or on several books"
            ));
        }
        let set = |book: MakerBook| {
            MakerSet::try_of(self.makers.get(&book).map_or(&[][..], Vec::as_slice)).ok_or_else(
                || {
                    format!(
                        "more than {MAX_BOOK_MAKERS} active makers on one book beside its base one"
                    )
                },
            )
        };
        market.linear_makers = LinearMakers {
            spot: set(MakerBook::Spot)?,
            future: set(MakerBook::Future)?,
            perpetual: set(MakerBook::Perpetual)?,
        };
        let new = cfg.clone().with_market(market).with_takers(TakerProfile {
            noise: self.noise,
            signal: self.signal,
            limit: self.limit,
            parity: self.parity,
            relation: self.relation,
            value: self.value,
            ..takers
        });
        let mut new = new.with_desks(self.desks);
        // A mark that follows its book in seconds needs a maker that knows the
        // fair price: with none the makers quote around a mark that follows
        // them, and the book drifts (ADR 0035 section 6).
        let future = &market.linear_makers.future;
        if future.as_slice().iter().all(|m| m.fair_weight.is_zero()) {
            new.futures_basis = None;
        }
        // The books are others, so what an order may move is too.
        if matches!(new.feedback, Feedback::LinearImpact(p) if p.instruments.by_makers()) {
            new = crate::depth::priced(new);
        }
        new.validate_serve()
            .map_err(|field| match field {
                "takers.noise" => "no retail trader is active: at least one is needed".to_owned(),
                f => format!("the venue refused {f}"),
            })
            .map(|()| new)
    }
}

/// The enabled actors as a population.
fn population(actors: &[Entry]) -> Population {
    let mut p = Population::default();
    for e in actors.iter().filter(|e| e.enabled) {
        p.add(&e.actor);
    }
    p
}

/// The refusal of a field of an agent's configuration, in words.
fn out_of_range(field: &str) -> String {
    let what = match field {
        "exit_bps" => "the distance it closes at: below the threshold",
        "max_position" => "the largest position: not below the largest order",
        "lots" => "the order sizes: out of their range",
        f => return format!("{}: out of its range", f.replace('_', " ")),
    };
    what.to_owned()
}

/// Why the actor's own parameters are not valid.
fn check(kind: &Kind) -> Result<(), String> {
    let within = |name: &str, value: u64, max: u64| {
        if value > max {
            Err(format!("{name}: too large"))
        } else {
            Ok(())
        }
    };
    let gap = |ns: u64| {
        if (MIN_GAP..=MAX_TIME).contains(&ns) {
            Ok(())
        } else {
            Err("the time between orders: from 50 ms to one day".to_owned())
        }
    };
    let sizes = |min: u64, max: u64, position: u64| {
        if min == 0 || max < min {
            return Err(
                "the order sizes: from 1 lot, the largest not below the smallest".to_owned(),
            );
        }
        within("the largest order", max, MAX_LOTS)?;
        within("the largest position", position, MAX_POSITION)
    };
    match kind {
        Kind::Maker { fair_weight, .. } => {
            if *fair_weight < Decimal::ZERO || *fair_weight > Decimal::ONE {
                return Err("the weight of the fair price: from 0 to 1".to_owned());
            }
        }
        Kind::Desk {
            books,
            linear,
            options,
            hedge,
        } => desk_layout(books, *linear, *options, *hedge).check()?,
        Kind::Retail {
            mean_gap_ns,
            min_lots,
            max_lots,
            spot,
            future,
            perpetual,
            option,
            ..
        } => {
            gap(*mean_gap_ns)?;
            sizes(*min_lots, *max_lots, 0)?;
            for (name, w) in [
                ("the weight of spot", spot),
                ("the weight of the futures", future),
                ("the weight of the perpetual", perpetual),
                ("the weight of the options", option),
            ] {
                within(name, u64::from(*w), u64::from(MAX_WEIGHT))?;
            }
        }
        Kind::Momentum(p) | Kind::MeanReversion(p) => {
            within("the cooldown", p.cooldown_ns, MAX_TIME)?;
            sizes(p.min_lots, p.max_lots, p.max_position)?;
            let c = signal(Signal::Momentum, p);
            c.validate().map_err(|e| out_of_range(e.0))?;
        }
        Kind::Limit {
            mean_gap_ns,
            min_lots,
            max_lots,
            timeout_ns,
            max_position,
            ..
        } => {
            gap(*mean_gap_ns)?;
            within("the time an order rests", *timeout_ns, MAX_TIME)?;
            sizes(*min_lots, *max_lots, *max_position)?;
        }
        Kind::Value {
            mean_gap_ns,
            min_lots,
            max_lots,
            max_position,
            ..
        } => {
            gap(*mean_gap_ns)?;
            sizes(*min_lots, *max_lots, *max_position)?;
        }
        Kind::Parity {
            package,
            tau,
            scan_ns,
            ..
        }
        | Kind::Relation {
            package,
            tau,
            scan_ns,
            ..
        } => {
            if !(MIN_SCAN..=MAX_TIME).contains(scan_ns) {
                return Err("the time between looks: from 1 ms to one day".to_owned());
            }
            if *tau < Decimal::ZERO || *tau > Decimal::from(MAX_EDGE) {
                return Err("the edge: from 0 to 1,000,000 USDC".to_owned());
            }
            if *package <= Decimal::ZERO || *package > Decimal::ONE_HUNDRED {
                return Err("the package: above 0, at most 100 XYZ".to_owned());
            }
        }
    }
    let mut p = Population::default();
    p.add(kind);
    if let Some(l) = p.limit.first() {
        l.validate().map_err(|e| out_of_range(e.0))?;
    }
    if let Some(v) = p.value.first() {
        v.config.validate().map_err(|e| out_of_range(e.0))?;
    }
    for m in p.makers.values().flatten() {
        m.check(|lots| format!("{} lots", grouped(lots)))?;
    }
    // The rules of the profile, for this actor alone: the rest is live.
    let live = TakerProfile::live();
    let noise = if p.noise.is_empty() {
        live.noise
    } else {
        p.noise
    };
    TakerProfile {
        noise,
        signal: p.signal,
        limit: p.limit,
        parity: p.parity,
        relation: p.relation,
        value: p.value,
        activity: live.activity,
        arbitrage: live.arbitrage,
    }
    .validate()
    .map_err(|field| match field {
        "takers.noise.weights" => "the books: spot or the perpetual needs a weight".to_owned(),
        "takers.parity" | "takers.relation" => {
            "the edge, package, deadline, scan, packages or latencies: out of range".to_owned()
        }
        f => format!("the venue refused {f}"),
    })
}

/// Why an arbitrageur of relations would never trade one of those it is
/// given: a package is the same XYZ on both legs, in whole lots of each, so
/// a smaller step never gets a plan ([`Relation`]'s rule in the arbitrage
/// kernel). A calendar is between futures, or with the perpetual when the
/// package also fits it.
///
/// Not a rule of [`check`]: a roster stored before it runs as it is, with
/// a warning, and only a save refuses it.
fn idle(kind: &Kind) -> Option<String> {
    let Kind::Relation {
        relations, package, ..
    } = kind
    else {
        return None;
    };
    let future = LinearBook::Future { rank: 0 };
    relations.iter().find_map(|r| {
        let (name, legs) = match r {
            LinearRelation::CashAndCarry => ("Cash and carry", [LinearBook::Spot, future]),
            LinearRelation::PerpBasis => ("Perp basis", [LinearBook::Spot, LinearBook::Perpetual]),
            LinearRelation::Calendar => ("Calendar", [future, future]),
        };
        // The lots of the listing divide one another: the largest is the step.
        let step = legs.map(xyz_per_lot).into_iter().max()?;
        (!(*package % step).is_zero()).then(|| {
            format!("the package: {name} never trades it, it needs whole steps of {step} XYZ")
        })
    })
}

/// The enabled actors that would sit idle, each with why.
fn idle_ones(actors: &[Entry]) -> impl Iterator<Item = (&Entry, String)> {
    let on = actors.iter().filter(|e| e.enabled);
    on.filter_map(|e| Some((e, idle(&e.actor)?)))
}

fn named(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The books a maker quotes, each with its half spread there.
fn spreads(kind: &Kind) -> Vec<(DeskBook, Decimal)> {
    match kind {
        Kind::Maker {
            book, half_spread, ..
        } => {
            let book = match book {
                MakerBook::Spot => DeskBook::Spot,
                MakerBook::Future => DeskBook::Future,
                MakerBook::Perpetual => DeskBook::Perpetual,
            };
            vec![(book, *half_spread)]
        }
        Kind::Desk {
            books,
            linear,
            options,
            ..
        } => books
            .iter()
            .filter_map(|b| {
                let half_spread = match b {
                    DeskBook::Option => options.as_ref()?.half_spread,
                    _ => linear.as_ref()?.half_spread,
                };
                Some((*b, half_spread))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Two makers of one book never have the same half spread: they would quote
/// the same prices. Gives the later one and why.
fn same_spread<'a>(actors: &'a [Entry], base: &RFullConfig) -> Option<(&'a Entry, String)> {
    let market = base.market.as_ref()?;
    let mut taken: Vec<(DeskBook, Decimal, &str)> = Vec::new();
    for e in actors.iter().filter(|e| e.enabled) {
        for (book, half_spread) in spreads(&e.actor) {
            let bps = (half_spread * Decimal::from(10_000)).normalize();
            let (name, every_run) = match book {
                DeskBook::Spot => ("spot", market.linear_half_spread),
                DeskBook::Future => ("the futures", market.linear_half_spread),
                DeskBook::Perpetual => ("the perpetual", market.linear_half_spread),
                DeskBook::Option => ("the options", market.options_half_spread),
            };
            if half_spread == every_run {
                return Some((
                    e,
                    format!(
                        "the half spread: {bps} bps is the one of the market maker every run \
                         has on {name}"
                    ),
                ));
            }
            if let Some((_, _, other)) = taken
                .iter()
                .find(|(b, s, _)| *b == book && *s == half_spread)
            {
                return Some((
                    e,
                    format!("the half spread: {other} has the same one on {name}, {bps} bps"),
                ));
            }
            taken.push((book, half_spread, &e.name));
        }
    }
    None
}

/// `orders` every `gap_ns`, in thousandths of an order a second.
fn every(orders: u64, gap_ns: u64) -> u64 {
    orders
        .saturating_mul(1_000 * NANOS)
        .checked_div(gap_ns)
        .unwrap_or(u64::MAX)
}

/// The orders a second of a ladder of `levels` a side on `books` books, in
/// thousandths: each moves with the price, which steps once a second.
fn ladder(levels: u32, books: u64) -> u64 {
    every(u64::from(levels).saturating_mul(2 * books), NANOS)
}

/// The orders a second of the options of a desk, in thousandths: every series
/// at its interval, and those whose mark moved by a part of the half spread
/// ([`crate::desks::OWN_MOVE`]) in between, more the tighter it is. Measured
/// from above (ADR 0034); never more than every series at every mark.
fn options_of_desk(requote_ns: u64, half_spread: Decimal) -> u64 {
    // Whole parts of a million, as the form works it out.
    let parts = half_spread
        .checked_mul(Decimal::from(1_000_000))
        .and_then(|x| u64::try_from(x.floor()).ok())
        .unwrap_or(0)
        .max(1);
    every(2 * OPTION_SERIES, requote_ns)
        .saturating_add(OWN_MOVES / parts)
        .min(every(2 * OPTION_SERIES, NANOS))
}

/// `n` orders of a taker every `gap_ns`, with what each makes the market
/// makers send ([`MOVED_QUOTES`]).
fn taken(n: u64, gap_ns: u64) -> u64 {
    every(n.saturating_mul(1 + MOVED_QUOTES), gap_ns)
}

/// The most orders a second `kind` causes for long, in thousandths. A quote
/// moved is an order. What a requote move saves is not taken off.
fn orders_of(kind: &Kind) -> u64 {
    // The packages of a run are bounded, and each leg may need a second
    // order to close it.
    let packages = |legs: u64, scan: u64, most: u64| {
        taken(legs, scan).min(taken(
            most.saturating_mul(2).saturating_mul(legs),
            RUN_SECONDS * NANOS,
        ))
    };
    match kind {
        Kind::Maker { book, levels, .. } => {
            let futures = matches!(book, MakerBook::Future);
            ladder(*levels, if futures { FUTURES } else { 1 })
        }
        Kind::Desk {
            books,
            linear,
            options,
            ..
        } => {
            let of = |b: &DeskBook| match b {
                DeskBook::Spot | DeskBook::Perpetual => 1,
                DeskBook::Future => FUTURES,
                DeskBook::Option => 0,
            };
            let linear = linear
                .as_ref()
                .map_or(0, |l| ladder(l.levels, books.iter().map(of).sum()));
            let options = options
                .as_ref()
                .map_or(0, |o| options_of_desk(o.requote_ns, o.half_spread));
            linear.saturating_add(options)
        }
        Kind::Retail { mean_gap_ns, .. } | Kind::Value { mean_gap_ns, .. } => {
            taken(1, *mean_gap_ns)
        }
        // The order and its cancel.
        Kind::Limit { mean_gap_ns, .. } => taken(2, *mean_gap_ns),
        // It looks at the price once a second.
        Kind::Momentum(p) | Kind::MeanReversion(p) => taken(1, p.cooldown_ns.max(NANOS)),
        Kind::Parity {
            scan_ns,
            max_packages,
            ..
        } => packages(3, *scan_ns, *max_packages),
        Kind::Relation {
            scan_ns,
            max_packages,
            ..
        } => packages(2, *scan_ns, *max_packages),
    }
}

/// The orders a second of the market makers every run of `cfg` has.
fn orders_of_base(cfg: &RFullConfig) -> u64 {
    let levels = cfg.market.map_or(0, |m| m.linear_ladder.levels);
    ladder(levels, 2 + FUTURES)
        .saturating_add(every(2 * OPTION_SERIES, cfg.requote_interval.0))
        .div_ceil(1_000)
}

/// The orders a second of all the active actors together, those every run
/// has included: an estimate from above, to compare with [`MAX_ORDERS`].
#[must_use]
pub fn orders_a_second(actors: &[Entry], base: &RFullConfig) -> u64 {
    actors
        .iter()
        .filter(|e| e.enabled)
        .fold(0_u64, |n, e| n.saturating_add(orders_of(&e.actor)))
        .div_ceil(1_000)
        .saturating_add(orders_of_base(base))
}

/// How to send `over` orders a second less, for the end of the message about
/// [`MAX_ORDERS`]: what to change of the active actor that sends most, when
/// it alone sends that many.
fn relief(actors: &[Entry], over: u64) -> String {
    // From the end: of several alike, the first.
    let active = actors.iter().rev().filter(|e| e.enabled);
    let Some(e) = active.max_by_key(|e| orders_of(&e.actor)) else {
        return String::new();
    };
    let sends = orders_of(&e.actor).div_ceil(1_000);
    if sends < over {
        return ". None alone sends what is too much: deactivate several".to_owned();
    }
    let change = match &e.actor {
        Kind::Maker { .. } => "lower its levels",
        // As the form: the part that sends more.
        Kind::Desk { options, .. } => {
            let options = options
                .as_ref()
                .map_or(0, |o| options_of_desk(o.requote_ns, o.half_spread));
            if orders_of(&e.actor).saturating_sub(options) > options {
                "lower its levels"
            } else {
                "make its options requote less often"
            }
        }
        _ => "make it trade less often",
    };
    format!(
        ". {} sends the most, about {}: {change}, or deactivate some",
        e.name,
        grouped(sends)
    )
}

/// `n` with a comma every three digits.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (left, c) in (1..=digits.len()).rev().zip(digits.chars()) {
        out.push(c);
        if left > 1 && left % 3 == 1 {
            out.push(',');
        }
    }
    out
}

/// Checks a roster and gives the scenario it makes of `base`.
///
/// # Errors
///
/// [`RosterRefused::Invalid`] with the actor and what is wrong with it.
pub fn apply(actors: &[Entry], base: &RFullConfig) -> Result<RFullConfig, RosterRefused> {
    let invalid = |actor: Option<&Entry>, reason: String| RosterRefused::Invalid {
        actor: actor.map(|e| e.id.clone()),
        reason,
    };
    // Before the rules of each actor: the base maker's half spread also
    // breaks the one of the requote move, whose message would not say why.
    if let Some((e, reason)) = same_spread(actors, base) {
        return Err(invalid(Some(e), reason));
    }
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for e in actors {
        if !named(&e.id) || !ids.insert(e.id.as_str()) {
            return Err(invalid(Some(e), "id: repeated or not a name".to_owned()));
        }
        if !named(&e.name) {
            let rule = "name: 1 to 40 letters, digits, hyphens, dots or underscores";
            return Err(invalid(Some(e), rule.to_owned()));
        }
        if !names.insert(e.name.as_str()) {
            return Err(invalid(Some(e), "name: another actor has it".to_owned()));
        }
        let (of, most) = match &e.actor {
            Kind::Maker { book, .. } => (format!("makers {book:?}"), MAX_MAKERS),
            Kind::Desk { .. } => ("desk".to_owned(), MAX_ROSTER_DESKS),
            Kind::Retail { .. } => ("retail".to_owned(), MAX_RETAIL),
            Kind::Momentum(_) | Kind::MeanReversion(_) => ("signal".to_owned(), MAX_OTHERS),
            Kind::Limit { .. } => ("limit".to_owned(), MAX_OTHERS),
            Kind::Value { .. } => ("value".to_owned(), MAX_OTHERS),
            Kind::Parity { .. } => ("parity".to_owned(), MAX_OTHERS),
            Kind::Relation { .. } => ("relation".to_owned(), MAX_OTHERS),
        };
        let n = counts.entry(of).or_default();
        *n += 1;
        if *n > most {
            return Err(invalid(
                Some(e),
                format!("at most {most} actors of its type"),
            ));
        }
        check(&e.actor).map_err(|reason| invalid(Some(e), reason))?;
    }
    let orders = orders_a_second(actors, base);
    if orders > MAX_ORDERS {
        let relief = relief(actors, orders - MAX_ORDERS);
        let (orders, most) = (grouped(orders), grouped(MAX_ORDERS));
        return Err(invalid(
            None,
            format!(
                "all active actors together would send about {orders} orders a second: \
                 the most is {most}{relief}"
            ),
        ));
    }
    population(actors)
        .onto(base)
        .map_err(|reason| invalid(None, reason))
}

/// The roster of the build: the population of the live market.
#[must_use]
pub fn factory() -> Vec<Entry> {
    of(&RFullConfig::hosted_market(0, 60))
}

/// The population of `cfg` as a roster, named as the board names it.
#[must_use]
pub fn of(cfg: &RFullConfig) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut add = |name: String, actor: Kind| {
        all.push(Entry {
            id: name.clone(),
            name,
            enabled: true,
            actor,
        });
    };
    if let Some(m) = &cfg.market {
        let sets = [
            ("spot", MakerBook::Spot, &m.linear_makers.spot),
            ("fut", MakerBook::Future, &m.linear_makers.future),
            ("perp", MakerBook::Perpetual, &m.linear_makers.perpetual),
        ];
        for (short, book, set) in sets {
            // The base maker is the first of its book.
            for (n, l) in (2..).zip(set.as_slice()) {
                let actor = Kind::Maker {
                    book,
                    levels: l.levels,
                    step: l.step,
                    size: l.size.0,
                    size_step: l.size_step,
                    half_spread: l.half_spread,
                    skew: l.skew,
                    limit: l.limit,
                    requote_move: l.requote_move,
                    refill_ns: l.refill.0,
                    fair_weight: l.fair_weight,
                    past_limit: l.past_limit,
                };
                add(format!("mm-{short}-{n}"), actor);
            }
        }
    }
    let names = crate::desks::desk_names(&cfg.desks, cfg.options_mms);
    for (name, d) in names.into_iter().zip(&cfg.desks) {
        add(name, desk_kind(d));
    }
    let Some(t) = &cfg.takers else {
        return all;
    };
    for (n, p) in (1..).zip(&t.parity) {
        let actor = Kind::Parity {
            rank: p.rank,
            tau: p.tau,
            package: p.package,
            deadline_ns: p.deadline.0,
            scan_ns: p.scan.0,
            max_packages: p.max_packages,
            market_data: Delay::of(p.latency.market_data),
            orders_ns: p.latency.orders.0,
            reports: Delay::of(p.latency.reports),
        };
        add(format!("arb-parity-{n}"), actor);
    }
    for (n, r) in (1..).zip(&t.relation) {
        let relations = r.relations.iter().filter_map(|x| match x {
            Relation::CashAndCarry => Some(LinearRelation::CashAndCarry),
            Relation::PerpBasis => Some(LinearRelation::PerpBasis),
            Relation::Calendar => Some(LinearRelation::Calendar),
            // No profile has an option relation.
            Relation::Synthetic | Relation::Box => None,
        });
        let actor = Kind::Relation {
            relations: relations.collect(),
            tau: r.tau,
            package: r.package,
            deadline_ns: r.deadline.0,
            scan_ns: r.scan.0,
            slippage: r.slippage,
            basis_intervals: r.basis_intervals,
            max_packages: r.max_packages,
            market_data: Delay::of(r.latency.market_data),
            orders_ns: r.latency.orders.0,
            reports: Delay::of(r.latency.reports),
        };
        add(format!("arb-relation-{n}"), actor);
    }
    for (n, s) in (1..).zip(&t.noise) {
        let actor = Kind::Retail {
            mean_gap_ns: s.mean_gap.0,
            min_lots: s.min_lots,
            max_lots: s.max_lots,
            buy_per_mille: s.buy_per_mille,
            spot: s.weights.spot,
            future: s.weights.future,
            perpetual: s.weights.perpetual,
            option: s.weights.option,
        };
        add(format!("retail-{n}"), actor);
    }
    for (n, s) in (1..).zip(&t.signal) {
        let p = SignalParams {
            book: TakerBook::of(s.instrument),
            lookback: s.lookback,
            threshold_bps: s.threshold_bps,
            cooldown_ns: s.cooldown.0,
            min_lots: s.min_lots.0,
            max_lots: s.max_lots.0,
            max_position: s.max_position,
        };
        match s.signal {
            Signal::Momentum => add(format!("momentum-{n}"), Kind::Momentum(p)),
            Signal::MeanReversion => add(format!("reversion-{n}"), Kind::MeanReversion(p)),
        }
    }
    for (n, l) in (1..).zip(&t.limit) {
        let actor = Kind::Limit {
            book: TakerBook::of(l.instrument),
            mean_gap_ns: l.mean_gap.0,
            buy_per_mille: l.buy_per_mille,
            min_lots: l.min_lots.0,
            max_lots: l.max_lots.0,
            gtc_per_mille: l.gtc_per_mille,
            improve_ticks: l.improve_ticks,
            timeout_ns: l.timeout.0,
            max_outstanding: l.max_outstanding,
            max_position: l.max_position,
            band_bps: l.band_bps,
        };
        add(format!("limit-{n}"), actor);
    }
    for (n, v) in (1..).zip(&t.value) {
        let c = &v.config;
        let actor = Kind::Value {
            book: TakerBook::of(c.instrument),
            mean_gap_ns: c.mean_gap.0,
            delay_ns: v.delay.0,
            noise_bps: c.noise_bps,
            weight: c.weight,
            threshold_bps: c.threshold_bps,
            exit_bps: c.exit_bps,
            min_lots: c.min_lots.0,
            max_lots: c.max_lots.0,
            max_position: c.max_position,
        };
        add(format!("value-{n}"), actor);
    }
    all
}

/// The agent ids of the enabled actors in a run of `cfg`, each with its
/// entry and, for a maker of the futures, the rank of its future.
fn agents<'a>(actors: &'a [Entry], cfg: &RFullConfig) -> BTreeMap<u32, (&'a Entry, Option<usize>)> {
    let on = |of: fn(&Kind) -> bool| {
        actors
            .iter()
            .filter(move |e| e.enabled && of(&e.actor))
            .collect::<Vec<_>>()
    };
    let mut all = BTreeMap::new();
    let blocks: [(u32, Vec<&Entry>); 7] = [
        (DESK_FIRST, on(|k| matches!(k, Kind::Desk { .. }))),
        (NOISE_FIRST, on(|k| matches!(k, Kind::Retail { .. }))),
        (
            SIGNAL_FIRST,
            on(|k| matches!(k, Kind::Momentum(_) | Kind::MeanReversion(_))),
        ),
        (LIMIT_FIRST, on(|k| matches!(k, Kind::Limit { .. }))),
        (PARITY_FIRST, on(|k| matches!(k, Kind::Parity { .. }))),
        (RELATION_FIRST, on(|k| matches!(k, Kind::Relation { .. }))),
        (VALUE_FIRST, on(|k| matches!(k, Kind::Value { .. }))),
    ];
    for (first, entries) in blocks {
        all.extend((first..).zip(entries).map(|(id, e)| (id, (e, None))));
    }
    let mut seen: Vec<LinearBook> = Vec::new();
    for (id, book, _) in extra_makers(cfg) {
        let n = seen.iter().filter(|b| **b == book).count();
        seen.push(book);
        let (kind, rank) = match book {
            LinearBook::Spot => (MakerBook::Spot, None),
            LinearBook::Perpetual => (MakerBook::Perpetual, None),
            LinearBook::Future { rank } => (MakerBook::Future, Some(rank)),
        };
        let mut makers = actors
            .iter()
            .filter(|e| e.enabled && matches!(&e.actor, Kind::Maker { book, .. } if *book == kind));
        if let Some(e) = makers.nth(n) {
            all.insert(id, (e, rank));
        }
    }
    all
}

/// The roster as its file keeps it.
#[derive(Debug, Default, Clone)]
struct Stored {
    revision: u64,
    /// `None` is the factory roster.
    actors: Option<Vec<Entry>>,
}

fn read(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read as _;
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("it cannot be read ({})", e.kind())),
    };
    let mut text = String::new();
    f.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("it cannot be read ({})", e.kind()))?;
    if text.len() as u64 > MAX_BYTES {
        return Err("it is too large".to_owned());
    }
    Ok(Some(text))
}

fn stored(path: &Path) -> Result<Stored, String> {
    let Some(text) = read(path)? else {
        let aside = path.with_file_name(SET_ASIDE_FILE);
        return if aside.exists() {
            Err("its runs failed, and it was set aside".to_owned())
        } else {
            Ok(Stored::default())
        };
    };
    let v: Value = serde_json::from_str(&text).map_err(|_| "it is damaged".to_owned())?;
    if v["version"].as_u64() != Some(VERSION) {
        return Err("another version wrote it".to_owned());
    }
    let revision = v["revision"].as_u64().ok_or("it is damaged")?;
    let actors = match &v["actors"] {
        Value::Null => None,
        a => Some(Vec::deserialize(a).map_err(|e| format!("it is damaged: {e}"))?),
    };
    Ok(Stored { revision, actors })
}

/// Writes `text` to `path` whole: a temporary file beside it, synced, then
/// renamed over it.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if let Some(Ok(d)) = path.parent().map(std::fs::File::open) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// The reason of a refusal in one line.
fn reason(r: &RosterRefused) -> String {
    match r {
        RosterRefused::Invalid {
            actor: Some(a),
            reason,
        } => format!("{a}: {reason}"),
        RosterRefused::Invalid { reason, .. } => reason.clone(),
        other => format!("{other:?}"),
    }
}

/// What [`stored`] says of the file, as a sentence for the panel.
fn of_file(why: &str) -> String {
    match why.strip_prefix("it ") {
        Some(rest) => format!("the file of the saved actors {rest}"),
        None if why.starts_with("its runs") => {
            "the runs with the saved actors failed, and their file was set aside".to_owned()
        }
        None => why.replace(" it", " the file of the saved actors"),
    }
}

/// The refusal `r` of `actors` in a run of `running`
/// ([`RosterStore::problem`]).
fn problem_of(r: &RosterRefused, actors: &[Entry], running: &[Entry]) -> Value {
    let RosterRefused::Invalid {
        actor: Some(id),
        reason,
    } = r
    else {
        return json!({ "reason": reason(r) });
    };
    let name = |list: &[Entry]| list.iter().find(|e| e.id == *id).map(|e| e.name.clone());
    json!({
        "reason": reason,
        "actor": { "id": id, "name": name(actors), "running": name(running) },
    })
}

/// True when the scenario has the population of the live market, the only
/// one a roster replaces.
fn is_live(cfg: &RFullConfig) -> bool {
    let live = RFullConfig::hosted_market(0, 60);
    cfg.market == live.market && cfg.takers == live.takers && cfg.desks == live.desks
}

/// Starts the run of `cfg` with the stored roster of `runs`, when its
/// preset is the live market, and with the reserve accounts of the actors
/// added while it goes on, whichever roster it has. A roster that cannot be
/// used leaves the population as it was. Returns what to log.
pub fn restore_roster(cfg: &mut RFullConfig, runs: &Path) -> Option<String> {
    if !is_live(cfg) {
        return None;
    }
    cfg.reserves = Reserves::LIVE;
    let actors = match stored(&runs.join(ROSTER_FILE)) {
        Ok(Stored { actors: None, .. }) => return None,
        Ok(Stored {
            actors: Some(a),
            revision,
        }) => (a, revision),
        Err(why) => return Some(format!("WARNING: the factory roster: {ROSTER_FILE}: {why}")),
    };
    match apply(&actors.0, cfg) {
        Ok(new) => {
            *cfg = new;
            let mut said = format!("roster of revision {}", actors.1);
            for (e, why) in idle_ones(&actors.0) {
                said.push_str(&format!("; WARNING: {}: {why}", e.name));
            }
            Some(said)
        }
        Err(e) => Some(format!(
            "WARNING: the factory roster: {ROSTER_FILE}: {}",
            reason(&e)
        )),
    }
}

/// The speed an administrator left for every run, if any.
///
/// # Errors
///
/// Why the file is there and cannot be used.
pub fn stored_speed(runs: &Path) -> Result<Option<Decimal>, String> {
    let Some(text) = read(&runs.join(SPEED_FILE))? else {
        return Ok(None);
    };
    let v: Value = serde_json::from_str(&text).map_err(|_| "it is damaged")?;
    if v["version"].as_u64() != Some(VERSION) {
        return Err("another version wrote it".to_owned());
    }
    let k: Decimal = v["k"]
        .as_str()
        .and_then(|k| k.parse().ok())
        .ok_or("it is damaged")?;
    if keeps(k) {
        Ok(Some(k))
    } else {
        Err(format!("a speed of {k} is out of its range, 0.1 to 10"))
    }
}

/// Speeds worth keeping: a run at any other is an experiment.
fn keeps(k: Decimal) -> bool {
    k >= Decimal::new(1, 1) && k <= Decimal::TEN
}

/// Keeps `k` for the next runs of `runs`.
pub fn keep_speed(runs: &Path, k: Decimal) {
    if !keeps(k) {
        return;
    }
    let text = json!({ "version": VERSION, "k": k.normalize().to_string() }).to_string() + "\n";
    if let Err(e) = write(&runs.join(SPEED_FILE), &text) {
        eprintln!("serve: the speed was not kept: {e}");
    }
}

/// The agents of `kind`, each with its parameters: five for a maker of the
/// futures, by the rank of its future, and one for any other.
fn specs(kind: &Kind) -> Vec<ActorSpec> {
    let mut p = Population::default();
    p.add(kind);
    let of = |book: LinearBook| match book {
        LinearBook::Spot => MakerBook::Spot,
        LinearBook::Perpetual => MakerBook::Perpetual,
        LinearBook::Future { .. } => MakerBook::Future,
    };
    let makers = crate::rfull::linear_books().into_iter().filter_map(|b| {
        let layout = p.makers.get(&of(b))?.first()?;
        Some(ActorSpec::Maker(b, *layout))
    });
    makers
        .chain(p.desks.into_iter().map(ActorSpec::Desk))
        .chain(p.noise.into_iter().map(ActorSpec::Noise))
        .chain(p.signal.into_iter().map(ActorSpec::Signal))
        .chain(p.limit.into_iter().map(ActorSpec::Limit))
        .chain(p.value.into_iter().map(ActorSpec::Value))
        .chain(p.parity.into_iter().map(ActorSpec::Parity))
        .chain(p.relation.into_iter().map(ActorSpec::Relation))
        .collect()
}

/// Which of the reserve accounts an actor of `kind` takes
/// ([`Reserves::ids`]).
const fn reserve_of(kind: &Kind) -> usize {
    match kind {
        Kind::Maker { .. } => 0,
        Kind::Parity { .. } | Kind::Relation { .. } => 2,
        Kind::Desk { .. } => 3,
        _ => 1,
    }
}

/// Whether the agents of an actor of `old` can go on with `new`: the same
/// type and, for one that keeps a position in a book, the same books.
fn same_seat(old: &Kind, new: &Kind) -> bool {
    match (old, new) {
        (Kind::Maker { book: a, .. }, Kind::Maker { book: b, .. }) => a == b,
        (Kind::Desk { books: a, .. }, Kind::Desk { books: b, .. }) => a == b,
        (Kind::Retail { .. }, Kind::Retail { .. })
        | (Kind::Relation { .. }, Kind::Relation { .. }) => true,
        (
            Kind::Momentum(a) | Kind::MeanReversion(a),
            Kind::Momentum(b) | Kind::MeanReversion(b),
        ) => a.book == b.book && core::mem::discriminant(old) == core::mem::discriminant(new),
        (Kind::Limit { book: a, .. }, Kind::Limit { book: b, .. })
        | (Kind::Value { book: a, .. }, Kind::Value { book: b, .. }) => a == b,
        (Kind::Parity { rank: a, .. }, Kind::Parity { rank: b, .. }) => a == b,
        _ => false,
    }
}

/// The agents an actor has in the run under way.
#[derive(Debug, Clone)]
struct Seated {
    /// As it was first there: a change keeps its type and its books.
    kind: Kind,
    name: String,
    agents: Vec<u32>,
}

/// The run under way, as its changes leave it (ADR 0033 section 4).
#[derive(Debug)]
struct Live {
    changes: Arc<LiveActors>,
    venue: Arc<VenueState>,
    /// The roster it runs now.
    running: Vec<Entry>,
    /// Every actor it had, by entry.
    seats: BTreeMap<String, Seated>,
    /// The reserve accounts nobody took.
    free: [Vec<u32>; 4],
    reserves: Reserves,
    /// Changes that were asked for now and wait for the next run, each with
    /// why.
    waiting: BTreeMap<String, String>,
    /// How many asks the run had.
    asks: u64,
    /// The asks of the arbitrageurs, which the run may refuse: each with its
    /// number, its entry and what ran before it.
    before: Vec<(u64, String, Option<Entry>)>,
}

fn entry<'a>(list: &'a [Entry], id: &str) -> Option<&'a Entry> {
    list.iter().find(|e| e.id == id)
}

/// `list` with `id` as it is in `next`.
fn with_one(list: &[Entry], next: &[Entry], id: &str) -> Vec<Entry> {
    let mut out = list.to_vec();
    match (out.iter().position(|e| e.id == id), entry(next, id)) {
        (Some(n), Some(e)) => out[n] = e.clone(),
        (Some(n), None) => {
            out.remove(n);
        }
        (None, Some(e)) => out.push(e.clone()),
        (None, None) => {}
    }
    out
}

const NO_RESERVE: &str = "this run has no account left for another actor of its type";
const OTHER_SEAT: &str = "another type or another book: only a new run can change it";
const TOO_DEEP: &str = "With it the books would be too deep for this run's price impact, which is \
                        fixed when the run starts. The next run sets its own.";
const RUN_OVER: &str = "the run ended before it";
const HOLDS: &str = "it has packages open or closing, and would lose track of them";

impl Live {
    /// Takes back what the run refused: an arbitrageur that began a package
    /// between the ask and the run's next second.
    fn settle(&mut self, base: &RFullConfig) {
        let refused = self.changes.refused();
        for number in &refused {
            let Some(n) = self.before.iter().position(|b| b.0 == *number) else {
                continue;
            };
            let (_, id, was) = self.before.remove(n);
            // Asked for again since, it is as it was asked then.
            if let Some(later) = self.before[n..].iter_mut().find(|b| b.1 == id) {
                later.2 = was;
                continue;
            }
            self.running = with_one(&self.running, was.as_slice(), &id);
            self.waiting.insert(id, HOLDS.to_owned());
        }
        if !refused.is_empty() {
            self.name_rows(base);
        }
    }

    /// The agents that were stopped in this run and have nothing left.
    fn off(&self) -> Vec<u32> {
        let agents = self.seats.values().flat_map(|s| &s.agents).copied();
        let off = |a: &u32| {
            self.changes
                .standing(*a)
                .is_some_and(|s| s.stage == Stage::Off)
        };
        agents.filter(off).collect()
    }

    /// Makes the actors of `ids` what they are in `next`, those that can be;
    /// the others wait, with why.
    fn take(&mut self, ids: &[String], next: &[Entry], base: &RFullConfig) {
        let on = |list: &[Entry], id: &str| entry(list, id).is_some_and(|e| e.enabled);
        // First what frees room for the rest.
        let mut ids: Vec<&String> = ids.iter().collect::<BTreeSet<_>>().into_iter().collect();
        ids.sort_by_key(|id| on(next, id));
        for id in &ids {
            self.waiting.remove(*id);
        }
        let all = |running: &[Entry]| {
            ids.iter()
                .fold(running.to_vec(), |list, id| with_one(&list, next, id))
        };
        let fits = |running: &[Entry]| {
            let new = apply(running, base).map_err(|e| reason(&e))?;
            // The impact of the run is fixed when it starts.
            if crate::depth::allows(&new, base) {
                Ok(())
            } else {
                Err(TOO_DEEP.to_owned())
            }
        };
        // Together when they fit together: two may trade places.
        let together = fits(&all(&self.running)).is_ok();
        let mut changes = Vec::new();
        for id in ids {
            let running = with_one(&self.running, next, id);
            let taken = if together { Ok(()) } else { fits(&running) };
            let asked = taken.and_then(|()| self.asked(id, next));
            match asked {
                Ok(more) => {
                    let arbitrageur = |s: &Seated| reserve_of(&s.kind) == 2;
                    if !more.is_empty() && self.seats.get(id).is_some_and(arbitrageur) {
                        let was = entry(&self.running, id).cloned();
                        self.before.push((self.asks, id.clone(), was));
                    }
                    self.running = running;
                    changes.extend(more);
                }
                Err(why) => {
                    self.waiting.insert(id.clone(), why);
                }
            }
        }
        if !changes.is_empty() {
            let asked: BTreeSet<String> = changes.iter().map(|c| c.entry.clone()).collect();
            if !self.changes.ask(changes) {
                for id in asked {
                    self.waiting.insert(id, RUN_OVER.to_owned());
                }
            }
        }
        self.name_rows(base);
    }

    /// What the run is asked for `id` to be as in `next`; nothing when it is
    /// so already.
    fn asked(&mut self, id: &str, next: &[Entry]) -> Result<Vec<Change>, String> {
        if self.changes.is_over() {
            return Err(RUN_OVER.to_owned());
        }
        self.asks = self.asks.saturating_add(1);
        let number = self.asks;
        let old = entry(&self.running, id).filter(|e| e.enabled);
        let new = entry(next, id).filter(|e| e.enabled);
        let change = |agent: u32, ask: Ask| Change {
            agent,
            entry: id.to_owned(),
            number,
            ask,
        };
        let Some(new) = new else {
            let seat = self.seats.get(id).filter(|_| old.is_some());
            let agents = seat.map_or(&[][..], |s| s.agents.as_slice());
            return Ok(agents.iter().map(|a| change(*a, Ask::Stop)).collect());
        };
        let specs = specs(&new.actor);
        let agents = match self.seats.get_mut(id) {
            Some(s) if !same_seat(&s.kind, &new.actor) => return Err(OTHER_SEAT.to_owned()),
            Some(s) => {
                s.name.clone_from(&new.name);
                if old.is_some_and(|o| o.actor == new.actor) {
                    // Another name at most.
                    return Ok(Vec::new());
                }
                if s.agents.iter().any(|a| self.changes.is_holding(*a)) {
                    return Err(HOLDS.to_owned());
                }
                s.agents.clone()
            }
            None => {
                let free = &mut self.free[reserve_of(&new.actor)];
                if free.len() < specs.len() {
                    return Err(NO_RESERVE.to_owned());
                }
                let agents: Vec<u32> = free.drain(..specs.len()).collect();
                let seat = Seated {
                    kind: new.actor.clone(),
                    name: new.name.clone(),
                    agents: agents.clone(),
                };
                self.seats.insert(id.to_owned(), seat);
                agents
            }
        };
        let run = |spec| Ask::Run(Box::new(spec));
        let each = agents.into_iter().zip(specs);
        Ok(each.map(|(a, spec)| change(a, run(spec))).collect())
    }

    /// The rows of the board after a change: each actor that runs as it runs
    /// now, and those that stopped as they were.
    fn name_rows(&self, base: &RFullConfig) {
        // What closes shares the limit with what runs.
        let runs = orders_a_second(&self.running, base);
        self.changes.set_room(MAX_ORDERS.saturating_sub(runs));
        let Ok(cfg) = apply(&self.running, base) else {
            return;
        };
        let known = agents(&self.running, &cfg);
        let mut rows: BTreeMap<u32, Actor> = self
            .venue
            .actors()
            .iter()
            .map(|a| (a.id, a.clone()))
            .collect();
        for mut a in crate::board::actors(&cfg) {
            let Some((e, rank)) = known.get(&a.id) else {
                continue;
            };
            let seat = self.seats.get(&e.id);
            let Some(id) = seat.and_then(|s| s.agents.get(rank.unwrap_or(0))) else {
                continue;
            };
            a.id = *id;
            name_row(&mut a, e, *rank);
            rows.insert(*id, a);
        }
        self.venue.set_actors(rows.into_values().collect());
    }

    /// How the actor of `id` stands, its agents together; `None` when no
    /// change touched it.
    fn standing(&self, id: &str) -> Option<Standing> {
        let agents = &self.seats.get(id)?.agents;
        let each = agents.iter().filter_map(|a| self.changes.standing(*a));
        each.reduce(|a, b| Standing {
            stage: a.stage.max(b.stage),
            left: a.left + b.left,
            of: a.of + b.of,
            at_once: a.at_once || b.at_once,
        })
    }

    fn show(&self, kept: &[Entry], base: &RFullConfig) -> Value {
        let actors: Vec<Value> = self
            .seats
            .iter()
            .filter_map(|(id, seat)| {
                let s = self.standing(id)?;
                Some(json!({
                    "id": id,
                    "name": seat.name,
                    "state": s.stage.name(),
                    "left": s.left.normalize().to_string(),
                    "of": s.of.normalize().to_string(),
                    "atOnce": s.at_once,
                }))
            })
            .collect();
        // One that was changed back since waits for nothing.
        let waiting: Vec<Value> = self
            .waiting
            .iter()
            .filter(|(id, _)| entry(kept, id) != entry(&self.running, id))
            .map(|(id, why)| {
                let of = entry(kept, id).or_else(|| entry(&self.running, id));
                json!({ "id": id, "name": of.map(|e| &e.name), "reason": why })
            })
            .collect();
        let all = [
            self.reserves.makers,
            self.reserves.takers,
            self.reserves.arbitrageurs,
            self.reserves.desks,
        ];
        let reserve = |n: usize| json!({ "free": self.free[n].len(), "all": all[n] });
        json!({
            "over": self.changes.is_over(),
            "changes": self.changes.taken().len(),
            "actors": actors,
            "waiting": waiting,
            "ordersPerSecond": orders_a_second(&self.running, base),
            "reserves": {
                "makers": reserve(0),
                "takers": reserve(1),
                "arbitrageurs": reserve(2),
                "desks": reserve(3),
            },
        })
    }
}

/// Names a row of the board after its entry.
fn name_row(a: &mut Actor, e: &Entry, rank: Option<usize>) {
    a.entry = Some(e.id.clone());
    a.name = match rank {
        Some(r) => format!("{}.f{}", e.name, r + 1),
        None => e.name.clone(),
    };
}

/// The roster of `serve`: its file, what the run under way started with and
/// what it runs now.
#[derive(Debug)]
pub struct RosterStore {
    path: PathBuf,
    /// The live scenario the population is checked on.
    base: RFullConfig,
    factory: Vec<Entry>,
    kept: Mutex<Stored>,
    /// Why this run did not use the stored roster, and no later one will:
    /// none once another one is kept. Locked after `kept`, never before.
    problem: Mutex<Option<Value>>,
    /// What the run started with.
    running: Stored,
    /// What it runs now; `None` for a run that takes no change. Locked after
    /// `kept`, never before.
    live: Option<Mutex<Live>>,
}

impl RosterStore {
    /// The roster in `runs` beside a run of `cfg`, which
    /// [`restore_roster`] prepared; `None` for a run of another population,
    /// which no roster replaces.
    #[must_use]
    pub fn open(cfg: &RFullConfig, runs: &Path) -> Option<Self> {
        let path = runs.join(ROSTER_FILE);
        let live = RFullConfig::hosted_market(0, 60);
        let mut base = cfg.clone();
        base.market = live.market;
        base.desks = live.desks;
        base = base.with_takers(live.takers?);
        // The population is checked, not the accounts from outside: what they
        // bring from the run before goes with them, or a carried position
        // would refuse every roster (QA N205).
        base.external.clear();
        base.desks.clear();
        base.carried.clear();
        base.carry_settled.clear();
        base.hedged.clear();
        base.carried_legs.clear();
        let (kept, mut problem) = match stored(&path) {
            Ok(s) => (s, None),
            Err(why) => (
                Stored::default(),
                Some(json!({ "reason": of_file(&why), "file": true })),
            ),
        };
        let factory = factory();
        let same = |c: &RFullConfig| {
            c.market == cfg.market && c.takers == cfg.takers && c.desks == cfg.desks
        };
        let running = match kept.actors.as_deref().map(|a| apply(a, &base)) {
            Some(Ok(c)) if same(&c) => kept.clone(),
            of if !is_live(cfg) => {
                if let Some(Err(e)) = of {
                    eprintln!(
                        "serve: WARNING: this run's roster cannot be changed: {}",
                        reason(&e)
                    );
                }
                return None;
            }
            Some(Err(e)) => {
                let actors = kept.actors.as_deref().unwrap_or_default();
                problem = Some(problem_of(&e, actors, &factory));
                Stored::default()
            }
            _ => Stored {
                revision: kept.revision,
                actors: None,
            },
        };
        Some(Self {
            path,
            base,
            factory,
            kept: Mutex::new(kept),
            problem: Mutex::new(problem),
            running,
            live: None,
        })
    }

    /// Lets the run of `cfg` take changes while it goes on: through
    /// `changes`, which its host reads, with the rows of its actors in
    /// `venue`.
    pub fn attach(&mut self, cfg: &RFullConfig, changes: Arc<LiveActors>, venue: Arc<VenueState>) {
        let running = self.running.actors.as_deref().unwrap_or(&self.factory);
        let mut of: BTreeMap<&str, Vec<(Option<usize>, u32)>> = BTreeMap::new();
        for (agent, (e, rank)) in agents(running, cfg) {
            of.entry(&e.id).or_default().push((rank, agent));
        }
        let seats = running
            .iter()
            .filter_map(|e| {
                let mut agents = of.remove(e.id.as_str())?;
                agents.sort_unstable();
                let seat = Seated {
                    kind: e.actor.clone(),
                    name: e.name.clone(),
                    agents: agents.into_iter().map(|(_, a)| a).collect(),
                };
                Some((e.id.clone(), seat))
            })
            .collect();
        self.live = Some(Mutex::new(Live {
            changes,
            venue,
            running: running.to_vec(),
            seats,
            free: cfg.reserves.ids().map(Iterator::collect),
            reserves: cfg.reserves,
            waiting: BTreeMap::new(),
            asks: 0,
            before: Vec::new(),
        }));
    }

    fn live(&self) -> Option<MutexGuard<'_, Live>> {
        let live = self.live.as_ref()?;
        let mut live = live.lock().unwrap_or_else(PoisonError::into_inner);
        live.settle(&self.base);
        Some(live)
    }

    /// The agents that were stopped in this run and have nothing left: the
    /// operator does not count them as running.
    #[must_use]
    pub fn off(&self) -> Vec<u32> {
        self.live().map_or_else(Vec::new, |l| l.off())
    }

    /// Names the actors of the board after the roster the run started with,
    /// and links each with its entry.
    pub fn name(&self, actors: &mut [Actor], cfg: &RFullConfig) {
        let entries = self.running.actors.as_deref().unwrap_or(&self.factory);
        let known = agents(entries, cfg);
        for a in actors {
            if let Some((e, rank)) = known.get(&a.id) {
                name_row(a, e, *rank);
            }
        }
    }

    fn document(&self, kept: &Stored) -> Value {
        let next = kept.actors.as_deref().unwrap_or(&self.factory);
        let started = self.running.actors.as_deref().unwrap_or(&self.factory);
        let live = self.live();
        json!({
            "revision": kept.revision.to_string(),
            "source": if kept.actors.is_some() { "stored" } else { "factory" },
            "actors": next,
            "factory": self.factory,
            "running": {
                "revision": self.running.revision.to_string(),
                "source": if self.running.actors.is_some() { "stored" } else { "factory" },
                "actors": live.as_ref().map_or(started, |l| &l.running),
            },
            // What changed while the run goes on; null for one that takes no
            // change.
            "live": live.as_ref().map(|l| l.show(next, &self.base)),
            "problem": self.problem(),
            "limits": {
                "activeMakersPerBook": MAX_BOOK_MAKERS,
                "makersPerBook": MAX_MAKERS,
                "activeDesks": MAX_DESKS,
                "desks": MAX_ROSTER_DESKS,
                "retail": MAX_RETAIL,
                "others": MAX_OTHERS,
                "ordersPerSecond": MAX_ORDERS,
            },
            // An estimate, of the next run; `base` is the part of the
            // makers every run has.
            "ordersPerSecond": {
                "all": orders_a_second(next, &self.base),
                "base": orders_of_base(&self.base),
            },
        })
    }

    /// Why no run uses the stored roster until another one is kept, if so:
    /// the `reason`, and `file` when the file did not read or the `actor`
    /// at fault when it is one, by its `id`, its `name` and the one it has
    /// `running` (null when this run does not have it).
    #[must_use]
    pub fn problem(&self) -> Option<Value> {
        let problem = self.problem.lock();
        problem.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The roster of the next run, the factory one and what this run has.
    #[must_use]
    pub fn show(&self) -> Value {
        self.document(&self.kept.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Keeps `actors` for the next run, or the factory roster for `None`,
    /// when `revision` is still the one kept.
    ///
    /// # Errors
    ///
    /// Another revision, an invalid roster, or a file that was not written.
    pub fn keep(&self, revision: u64, actors: Option<Value>) -> Result<Value, RosterRefused> {
        self.keep_and_take(revision, actors, &[])
    }

    /// Closes at once what is left of the position of `actor`, which closes
    /// it little by little.
    ///
    /// # Errors
    ///
    /// Another revision, or an actor that is not closing.
    pub fn close(&self, revision: u64, actor: &str) -> Result<Value, RosterRefused> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.revision != revision {
            return Err(RosterRefused::Stale);
        }
        let live = self.live().ok_or(RosterRefused::Unsupported)?;
        let off = entry(&live.running, actor).is_none_or(|e| !e.enabled);
        let going = live.standing(actor).is_some_and(|s| s.stage > Stage::Off);
        let asked = off && going && {
            let agents = live.seats.get(actor).map_or(&[][..], |s| &s.agents);
            let changes = agents.iter().map(|a| Change {
                agent: *a,
                entry: actor.to_owned(),
                number: live.asks,
                ask: Ask::CloseNow,
            });
            live.changes.ask(changes.collect())
        };
        drop(live);
        if asked {
            Ok(self.document(&kept))
        } else {
            Err(RosterRefused::Invalid {
                actor: Some(actor.to_owned()),
                reason: "it is not closing a position in this run".to_owned(),
            })
        }
    }

    /// As [`RosterStore::keep`], and the actors whose ids `now` names change
    /// in the run under way too, those that can: why any other waits for the
    /// next run is in the roster returned.
    ///
    /// # Errors
    ///
    /// As [`RosterStore::keep`], and an id in `now` that is of no actor.
    /// Nothing changed then.
    pub fn keep_and_take(
        &self,
        revision: u64,
        actors: Option<Value>,
        now: &[String],
    ) -> Result<Value, RosterRefused> {
        let actors = match actors {
            None => None,
            Some(v) => {
                let a = Vec::<Entry>::deserialize(v).map_err(|e| RosterRefused::Invalid {
                    actor: None,
                    reason: e.to_string(),
                })?;
                apply(&a, &self.base)?;
                Some(a)
            }
        };
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.revision != revision {
            return Err(RosterRefused::Stale);
        }
        // One that was kept before the rule does not hold the others back:
        // it is refused when it is changed.
        let before = kept.actors.as_deref().unwrap_or_default();
        let mut new = idle_ones(actors.as_deref().unwrap_or_default());
        if let Some((e, reason)) = new.find(|(e, _)| !before.contains(e)) {
            return Err(RosterRefused::Invalid {
                actor: Some(e.id.clone()),
                reason,
            });
        }
        drop(new);
        {
            let live = self.live();
            let running = live.as_ref().map_or(&[][..], |l| &l.running);
            let next = actors.as_deref().unwrap_or(&self.factory);
            let lists = [
                next,
                running,
                kept.actors.as_deref().unwrap_or(&self.factory),
            ];
            // One that is only saved leaves the list; the run has nothing of
            // it to change.
            let gone = |id: &&String| lists.iter().all(|l| entry(l, id).is_none());
            if let Some(id) = now.iter().find(gone) {
                return Err(RosterRefused::Invalid {
                    actor: Some(id.clone()),
                    reason: "no such actor".to_owned(),
                });
            }
        }
        let next = Stored {
            revision: revision.saturating_add(1),
            actors,
        };
        let text = json!({
            "version": VERSION, "revision": next.revision, "actors": next.actors,
        });
        write(&self.path, &(text.to_string() + "\n")).map_err(|e| {
            eprintln!("serve: the roster was not written: {e}");
            RosterRefused::NotSaved
        })?;
        *kept = next;
        // It passed the rules of a run: the next one takes it.
        *self.problem.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // Kept first: what the run does now is what every later one does.
        if !now.is_empty()
            && let Some(mut live) = self.live()
        {
            let next = kept.actors.as_deref().unwrap_or(&self.factory);
            live.take(now, next, &self.base);
        }
        Ok(self.document(&kept))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_types::SimTime;

    const ID: &str = "arb-relation-1";

    struct Run {
        store: RosterStore,
        changes: Arc<LiveActors>,
        agent: u32,
        runs: PathBuf,
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.runs);
        }
    }

    impl Run {
        fn new(name: &str) -> Self {
            let runs = std::env::temp_dir().join(format!("xynthex-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&runs);
            std::fs::create_dir_all(&runs).expect("runs");
            let cfg = RFullConfig::hosted_market(7, 60);
            let mut store = RosterStore::open(&cfg, &runs).expect("the live market");
            let mut rows = crate::board::actors(&cfg);
            store.name(&mut rows, &cfg);
            let agent = rows.iter().find(|a| a.entry.as_deref() == Some(ID));
            let agent = agent.expect("its row").id;
            let changes = Arc::new(LiveActors::default());
            store.attach(&cfg, Arc::clone(&changes), Arc::new(VenueState::new(rows)));
            Self {
                store,
                changes,
                agent,
                runs,
            }
        }

        /// Asks for the arbitrageur as `f` leaves it, now.
        fn ask(&self, f: impl FnOnce(&mut Value)) -> Value {
            let doc = self.store.show();
            let revision = doc["revision"].as_str().and_then(|r| r.parse().ok());
            let mut actors = doc["actors"].clone();
            let list = actors.as_array_mut().expect("a list");
            f(list.iter_mut().find(|a| a["id"] == ID).expect("it"));
            self.store
                .keep_and_take(revision.expect("a number"), Some(actors), &[ID.to_owned()])
                .expect("kept")
        }

        fn tau(&self, tau: &str) -> Value {
            self.ask(|a| a["actor"]["tau"] = json!(tau))
        }

        /// The run's next second, which refuses to start it again as long as
        /// `refuses` says so of the number of the ask.
        fn second(&self, refuses: impl Fn(u64) -> bool) {
            self.changes.take(SimTime(0), |c| {
                !matches!(c.ask, Ask::Run(_)) || !refuses(c.number)
            });
        }

        /// What runs now, and why the rest waits.
        fn now(&self) -> (Value, Value) {
            let doc = self.store.show();
            let of = doc["running"]["actors"].as_array().expect("a list");
            let runs = of.iter().find(|a| a["id"] == ID).expect("it").clone();
            (runs, doc["live"]["waiting"].clone())
        }
    }

    /// An arbitrageur that holds packages keeps them: new parameters wait
    /// for the next run and say why, and stopping it does not.
    #[test]
    fn an_arbitrageur_that_holds_packages_waits() {
        let run = Run::new("arb-holds");
        let (was, _) = run.now();
        run.changes.publish([], BTreeSet::from([run.agent]));
        let doc = run.tau("0.017");
        assert_eq!(doc["live"]["waiting"][0]["reason"], HOLDS);
        assert_eq!(run.now().0, was);
        run.second(|_| false);
        assert_eq!(run.store.show()["live"]["changes"], 0);
        // Another name alone forgets nothing.
        let doc = run.ask(|a| {
            a["actor"] = was["actor"].clone();
            a["name"] = json!("carry");
        });
        assert_eq!(doc["live"]["waiting"], json!([]));
        let doc = run.ask(|a| a["enabled"] = json!(false));
        assert_eq!(doc["live"]["waiting"], json!([]));
        assert_eq!(doc["live"]["actors"][0]["state"], "changing");
        assert_eq!(run.store.off(), Vec::<u32>::new());
        let off = Standing {
            stage: Stage::Off,
            left: Decimal::ZERO,
            of: Decimal::ZERO,
            at_once: false,
        };
        run.second(|_| false);
        run.changes.publish([(run.agent, off)], BTreeSet::new());
        assert_eq!(run.store.off(), [run.agent]);
    }

    /// Makers that would make the books deeper than the impact of the run
    /// allows wait for the next one, which has an impact of its own (P75);
    /// what the run started with and less goes in.
    #[test]
    fn a_maker_too_deep_for_the_run_waits() {
        let run = Run::new("too-deep");
        let put = |size: u64| {
            let doc = run.store.show();
            let revision = doc["revision"].as_str().and_then(|r| r.parse().ok());
            let mut actors = doc["actors"].clone();
            let of = actors.as_array_mut().expect("a list").iter_mut();
            let maker = of
                .filter(|a| a["actor"]["type"] == "maker" && a["actor"]["book"] == "perpetual")
                .max_by_key(|a| a["actor"]["size"].as_u64())
                .expect("one");
            maker["actor"]["size"] = json!(size);
            maker["actor"]["limit"] = json!(100_000);
            let id = maker["id"].as_str().expect("an id").to_owned();
            let doc = run
                .store
                .keep_and_take(
                    revision.expect("a number"),
                    Some(actors),
                    std::slice::from_ref(&id),
                )
                .expect("kept");
            (id, doc["live"]["waiting"].clone())
        };
        let (id, waiting) = put(900);
        assert_eq!(waiting[0]["id"], id.as_str());
        assert_eq!(waiting[0]["reason"], TOO_DEEP);
        let (_, waiting) = put(20);
        assert_eq!(waiting, json!([]));
        // The next run takes it, with less impact.
        put(900);
        let mut next = RFullConfig::hosted_market(7, 60);
        let lambda = |c: &RFullConfig| match c.feedback {
            Feedback::LinearImpact(p) => p.lambda,
            Feedback::Exogenous => Decimal::ZERO,
        };
        let factory = lambda(&next);
        restore_roster(&mut next, &run.runs).expect("restored");
        assert!(lambda(&next) < factory && lambda(&next) > Decimal::ZERO);
    }

    /// Several removed now go together: those the run has, one that is only
    /// saved and one that waits (P65). One that is nowhere refuses them all.
    #[test]
    fn several_are_removed_at_once() {
        let run = Run::new("remove-several");
        let put = |f: &dyn Fn(&mut Vec<Value>), now: &[&str]| {
            let doc = run.store.show();
            let revision = doc["revision"].as_str().and_then(|r| r.parse().ok());
            let mut actors = doc["actors"].clone();
            f(actors.as_array_mut().expect("a list"));
            let now: Vec<String> = now.iter().map(|s| (*s).to_owned()).collect();
            let revision = revision.expect("a number");
            run.store.keep_and_take(revision, Some(actors), &now)
        };
        let add = |id: &'static str| {
            move |all: &mut Vec<Value>| {
                let mut e = all
                    .iter()
                    .find(|a| a["id"] == "retail-1")
                    .expect("it")
                    .clone();
                (e["id"], e["name"]) = (json!(id), json!(id));
                e["actor"]["buyPerMille"] = json!(480);
                all.push(e);
            }
        };
        put(&add("saved"), &[]).expect("kept");
        // No account is left for this one.
        run.store.live().expect("live").free = [const { Vec::new() }; 4];
        let doc = put(&add("waits"), &["waits"]).expect("kept");
        assert_eq!(doc["live"]["waiting"][0]["id"], "waits");

        let gone = ["saved", "waits", "retail-1", "retail-2"];
        let remove = |all: &mut Vec<Value>| {
            all.retain(|a| !gone.iter().any(|id| a["id"] == *id));
        };
        let before = run.store.show();
        let refused = put(&remove, &["saved", "retail-1", "nobody"]);
        let nobody = RosterRefused::Invalid {
            actor: Some("nobody".to_owned()),
            reason: "no such actor".to_owned(),
        };
        assert_eq!(refused, Err(nobody));
        assert_eq!(run.store.show(), before, "nothing was kept");

        let doc = put(&remove, &gone).expect("all of them");
        assert_eq!(doc["live"]["waiting"], json!([]));
        let has = |list: &Value, id: &str| {
            let all = list.as_array().expect("a list");
            all.iter().any(|a| a["id"] == id)
        };
        for id in gone {
            assert!(!has(&doc["actors"], id) && !has(&doc["running"]["actors"], id));
            assert_eq!(has(&doc["live"]["actors"], id), id.starts_with("retail"));
        }
    }

    /// One that begins a package between the ask and the run's next second
    /// goes on as it was, however many times it was asked for meanwhile.
    #[test]
    fn what_the_run_refuses_is_taken_back() {
        let run = Run::new("arb-refused");
        let (was, _) = run.now();
        let first = run.tau("0.017");
        assert_eq!(first["live"]["waiting"], json!([]));
        run.tau("0.018");
        run.second(|_| true);
        let (now, waiting) = run.now();
        assert_eq!(now, was);
        assert_eq!(waiting[0]["id"], ID);
        assert_eq!(waiting[0]["reason"], HOLDS);
        let live = &run.store.show()["live"];
        assert_eq!((&live["changes"], &live["actors"]), (&json!(0), &json!([])));

        // The last one is taken, and the one before it is not missed.
        run.tau("0.019");
        run.tau("0.022");
        run.second(|n| n == 3);
        let (now, waiting) = run.now();
        assert_eq!(now["actor"]["tau"], "0.022");
        assert_eq!(waiting, json!([]));

        // Refused, and stopped before the roster heard of it.
        run.tau("0.021");
        run.ask(|a| a["enabled"] = json!(false));
        run.second(|_| true);
        let (now, waiting) = run.now();
        assert_eq!(now["enabled"], false);
        assert_eq!(waiting, json!([]));
        assert_eq!(run.store.show()["live"]["changes"], 2);
    }
}
