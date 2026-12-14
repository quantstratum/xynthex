//! The scenario library driven by the fundamental (XM5-10,
//! `docs/design/scenarios.md` sections 3, 6.2, 7.1 and 7.2): the jump crash
//! and the vol spike, each a variant of R-M3 with a declared fundamental
//! schedule, a scenario block (schema id 7) and an occurrence block (schema
//! id 8) in the manifest's library extension.
//!
//! The occurrence condition is read back from a sealed run directory: the
//! outputs of `outputs.xt`, timed by the inputs of `inputs.xt` they follow.

use crate::rfull::{
    LEVERED, LMM_FIRST, Levered, NOISE_FIRST, NoiseFocus, OMM_FIRST, PERP, RFullConfig,
};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use xynthex_agents::market_maker::Ladder;
use xynthex_kernels::fundamental::{Pull, Regime, Regimes};
use xynthex_tape::manifest::Tier;
use xynthex_tape::reader::{InputReader, OutputReader};
use xynthex_tape::run;
use xynthex_types::xenc::{Decode, Decoder};
use xynthex_types::{SimDuration, SimTime};

/// The library scenario of a run (DES-SCEN 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// The scenario name (`jump-crash`, `vol-spike`).
    pub name: String,
    /// Raised when any field changes meaning.
    pub version: u16,
    /// The fundamental schedule.
    pub regimes: Regimes,
    /// The agent windows (DES-SCEN 4), ascending by agent id then `from`.
    /// Empty in the scenarios driven by the fundamental (block version 1).
    pub windows: Vec<AgentWindow>,
    /// The declared run tier.
    pub tier: Tier,
    /// The occurrence condition; not part of the scenario hash.
    pub occurrence: Occurrence,
}

/// A named behaviour of an agent (DES-SCEN 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Behaviour {
    /// A noise trader's arrivals in the window follow the run's
    /// [`crate::rfull::NoiseFocus`].
    Focus,
    /// A maker cancels every resting order at `from` and stops quoting; it
    /// quotes again at its next requote after `to`.
    Withdraw,
}

/// An agent window `[from, to)` (DES-SCEN 4): the instants are offsets from
/// the run's start (`start`, not `measured_from`), as the occurrence
/// instants are, and lie inside the run, `warm_up + measured`. The host
/// wakes the agent at both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AgentWindow {
    /// The agent id.
    pub agent: u32,
    /// The window's start, from the run's start.
    pub from: SimDuration,
    /// Its end, excluded.
    pub to: SimDuration,
    /// The behaviour on in the window.
    pub behaviour: Behaviour,
}

/// The most agent windows a scenario declares.
pub const MAX_WINDOWS: usize = 4096;

/// An occurrence condition (DES-SCEN 7), read from the output tape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Occurrence {
    /// 7.1: `I(t_0 + after) <= max_ratio * I(t_0 + before)`, and a
    /// `LiquidationDue` naming `account` in `[t_0 + due_from, t_0 +
    /// due_to]`.
    JumpCrash {
        /// The index instant before the jump.
        before: SimDuration,
        /// The index instant after the jump.
        after: SimDuration,
        /// The largest ratio.
        max_ratio: Decimal,
        /// The account the liquidation must name.
        account: u32,
        /// The due window, from the start.
        due_from: SimDuration,
        /// Its end, included.
        due_to: SimDuration,
    },
    /// 7.2: with `q_n = (S_n / S_{n-1} - 1)^2` rounded half to even to 18
    /// decimals, the sum over steps `high.0..=high.1` is at least
    /// `min_ratio` times the sum over `base.0..=base.1`, scaled by the step
    /// counts.
    VolSpike {
        /// First and last step of the high regime.
        high: (u64, u64),
        /// First and last step of the baseline.
        base: (u64, u64),
        /// The smallest ratio.
        min_ratio: Decimal,
    },
    /// 7.3: the funding records of `instrument` at `t_0 + at[i]` all have
    /// exactly `rate`.
    FundingSqueeze {
        /// The perpetual.
        instrument: u32,
        /// The gated funding instants, from the start, ascending.
        at: Vec<SimDuration>,
        /// The rate each must have: `+cap`.
        rate: Decimal,
    },
    /// 7.4: the expiry record at `t_0 + expiry` has `|A_T - strike| <=
    /// tolerance`, and its settlements hold the call and the put of
    /// `strike`.
    ExpiryPinning {
        /// The expiry instant, from the start.
        expiry: SimDuration,
        /// The pinned strike, in whole quote units.
        strike: u64,
        /// The largest distance of the settlement price from the strike.
        tolerance: Decimal,
    },
    /// 7.5: for each of `books`, the time weighted mean of the quantity at
    /// the best bid plus the best ask over `during` is at most `max_ratio`
    /// times the same mean over `base`; and in `empty` some instant has
    /// one side of one of the books empty. Spans are `[from, to)` from the
    /// start.
    LiquidityWithdrawal {
        /// The books read, ascending.
        books: Vec<u32>,
        /// The reference span.
        base: (SimDuration, SimDuration),
        /// The withdrawn span.
        during: (SimDuration, SimDuration),
        /// The largest ratio.
        max_ratio: Decimal,
        /// The span with an empty side.
        empty: (SimDuration, SimDuration),
    },
}

/// The jump crash golden seed (DES-SCEN 7.1).
pub const JUMP_CRASH_SEED: u64 = 51;
/// The vol spike golden seed (DES-SCEN 7.2).
pub const VOL_SPIKE_SEED: u64 = 52;
/// The funding squeeze golden seed (DES-SCEN 7.3).
pub const FUNDING_SQUEEZE_SEED: u64 = 53;
/// The expiry pinning golden seed (DES-SCEN 7.4).
pub const EXPIRY_PINNING_SEED: u64 = 54;
/// The liquidity withdrawal golden seed (DES-SCEN 7.5).
pub const LIQUIDITY_WITHDRAWAL_SEED: u64 = 55;

const SEC: u64 = 1_000_000_000;

fn base_regime(cfg: &RFullConfig) -> Regime {
    Regime {
        sigma: cfg.fundamental.sigma,
        jump_rate: cfg.fundamental.jump_rate,
        jump_mean: cfg.fundamental.jump_mean,
        jump_std: cfg.fundamental.jump_std,
        pull: None,
    }
}

impl RFullConfig {
    /// The jump crash (DES-SCEN 7.1): two compressed days of R-M3, the base
    /// fundamental with one scheduled log jump of -0.25 at step 105
    /// (`t_0 + 10.5 s`), liquidation on as the covered variant, and the
    /// leveraged account buying ten times 10 perpetual lots from `t_0 +
    /// 0.5 s`, 1 s apart.
    #[must_use]
    pub fn jump_crash(seed: u64) -> Self {
        let base = Self::rm3_days(seed, 2);
        Self {
            fundamental: base.fundamental,
            levered: Some(Levered {
                endowment: 12_000_000_000,
                lots: 10,
                orders: 10,
                at: SimDuration(SEC / 2),
                every: SimDuration(SEC),
            }),
            library: Some(Library {
                name: "jump-crash".to_owned(),
                version: 1,
                regimes: Regimes {
                    jumps: vec![(105, Decimal::new(-25, 2))],
                    ..Regimes::default()
                },
                windows: Vec::new(),
                tier: Tier::CrossPlatform,
                occurrence: Occurrence::JumpCrash {
                    before: SimDuration(10 * SEC),
                    after: SimDuration(11 * SEC),
                    max_ratio: Decimal::new(80, 2),
                    account: LEVERED,
                    due_from: SimDuration(10 * SEC + SEC / 2),
                    due_to: SimDuration(12 * SEC),
                },
            }),
            measured: base.measured,
            ..Self::rm3_liquidation(seed, true)
        }
    }

    /// The vol spike (DES-SCEN 7.2): two compressed days of R-M3, `sigma`
    /// 8.0 from step 45 (`t_0 + 4.5 s`) and back to 0.8 from step 135
    /// (`t_0 + 13.5 s`), jumps as the base.
    #[must_use]
    pub fn vol_spike(seed: u64) -> Self {
        let base = Self::rm3_days(seed, 2);
        let normal = base_regime(&base);
        let high = Regime {
            sigma: Decimal::new(8, 0),
            ..normal
        };
        Self {
            library: Some(Library {
                name: "vol-spike".to_owned(),
                version: 1,
                regimes: Regimes {
                    schedule: vec![(45, high), (135, normal)],
                    ..Regimes::default()
                },
                windows: Vec::new(),
                tier: Tier::CrossPlatform,
                occurrence: Occurrence::VolSpike {
                    high: (45, 134),
                    base: (2, 44),
                    min_ratio: Decimal::new(25, 0),
                },
            }),
            ..base
        }
    }
}

impl RFullConfig {
    /// The funding squeeze (DES-SCEN 7.3): two compressed days of R-M3,
    /// every noise trader focused on the perpetual in `[t_0 + 1 s, t_0 +
    /// 13 s)`, 950 buys in 1000 of 1 lot, the perpetual's maker skewing 4 %
    /// at 120 lots for the whole run, three levels a side.
    #[must_use]
    pub fn funding_squeeze(seed: u64) -> Self {
        let base = Self::rm3_days(seed, 2);
        let cap = crate::rfull::funding_params(&base).cap;
        let windows = (0..base.noise_traders)
            .map(|n| AgentWindow {
                agent: NOISE_FIRST + n,
                from: SimDuration(SEC),
                to: SimDuration(13 * SEC),
                behaviour: Behaviour::Focus,
            })
            .collect();
        Self {
            noise_focus: Some(NoiseFocus {
                instrument: PERP,
                buy_per_mille: 950,
                max_lots: 1,
                maker_skew: Decimal::new(4, 2),
                maker_limit: 120,
            }),
            ladder: Ladder { levels: 3, step: 1 },
            library: Some(Library {
                name: "funding-squeeze".to_owned(),
                version: 1,
                regimes: Regimes::default(),
                windows,
                tier: Tier::CrossPlatform,
                occurrence: Occurrence::FundingSqueeze {
                    instrument: PERP.0,
                    at: vec![SimDuration(9 * SEC), SimDuration(12 * SEC)],
                    rate: cap,
                },
            }),
            ..base
        }
    }

    /// The expiry pinning (DES-SCEN 7.4): two compressed days of R-M3, from
    /// step 60 (`t_0 + 6 s`) `sigma` 0.8, no jumps and a pull of 0.1 a step
    /// to 1010, and the base again from step 121 (`t_0 + 12.1 s`), after
    /// the day 1 expiry at `t_0 + 12 s`.
    #[must_use]
    pub fn expiry_pinning(seed: u64) -> Self {
        let base = Self::rm3_days(seed, 2);
        let normal = base_regime(&base);
        let pinned = Regime {
            sigma: Decimal::new(8, 1),
            jump_rate: Decimal::ZERO,
            pull: Some(Pull {
                target: Decimal::from(PINNED_STRIKE),
                strength: Decimal::new(1, 1),
            }),
            ..normal
        };
        Self {
            library: Some(Library {
                name: "expiry-pinning".to_owned(),
                version: 1,
                regimes: Regimes {
                    schedule: vec![(60, pinned), (121, normal)],
                    ..Regimes::default()
                },
                windows: Vec::new(),
                tier: Tier::CrossPlatform,
                occurrence: Occurrence::ExpiryPinning {
                    expiry: SimDuration(12 * SEC),
                    strike: PINNED_STRIKE,
                    tolerance: Decimal::new(5, 1),
                },
            }),
            ..base
        }
    }

    /// The liquidity withdrawal (DES-SCEN 7.5): two compressed days of
    /// R-M3, every linear maker and every options maker withdrawn in
    /// `[t_0 + 4.5 s, t_0 + 7.5 s)`.
    #[must_use]
    pub fn liquidity_withdrawal(seed: u64) -> Self {
        let base = Self::rm3_days(seed, 2);
        let windows = (LMM_FIRST..LMM_FIRST + 7)
            .chain((0..base.options_mms).map(|n| OMM_FIRST + n))
            .map(|agent| AgentWindow {
                agent,
                from: SimDuration(4 * SEC + SEC / 2),
                to: SimDuration(7 * SEC + SEC / 2),
                behaviour: Behaviour::Withdraw,
            })
            .collect();
        Self {
            library: Some(Library {
                name: "liquidity-withdrawal".to_owned(),
                version: 1,
                regimes: Regimes::default(),
                windows,
                tier: Tier::CrossPlatform,
                occurrence: Occurrence::LiquidityWithdrawal {
                    books: vec![0, PERP.0],
                    base: (SimDuration(3 * SEC / 2), SimDuration(4 * SEC)),
                    during: (SimDuration(5 * SEC), SimDuration(7 * SEC + SEC / 2)),
                    max_ratio: Decimal::new(10, 2),
                    empty: (
                        SimDuration(4 * SEC + SEC / 2),
                        SimDuration(7 * SEC + SEC / 2),
                    ),
                },
            }),
            ..base
        }
    }
}

/// The pinned strike of the expiry pinning, in USDC (DES-SCEN 7.4).
pub const PINNED_STRIKE: u64 = 1010;

/// What an occurrence check read, for the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceReport {
    /// True when the condition holds.
    pub holds: bool,
    /// The figure compared with the threshold: the index ratio or the
    /// scaled variance ratio.
    pub figure: Decimal,
    /// For the jump crash: the instant of the first `LiquidationDue` naming
    /// the account in the window.
    pub due_at: Option<SimTime>,
    /// What else the check reports, not gated: the funding squeeze's every
    /// funding record of the perpetual (instant, rate), the expiry
    /// pinning's settlement price, the liquidity withdrawal's ratio per
    /// book (book id as the instant).
    pub detail: Vec<(SimTime, Decimal)>,
}

/// Why an occurrence check could not be evaluated.
#[derive(Debug, thiserror::Error)]
pub enum OccurrenceError {
    /// A tape error.
    #[error(transparent)]
    Tape(#[from] xynthex_tape::TapeError),
    /// I/O.
    #[error("{0}")]
    Io(String),
    /// An output the check needs is missing or malformed.
    #[error("occurrence: {0}")]
    Missing(&'static str),
    /// A threshold or instant out of its domain, or an arithmetic overflow.
    #[error("occurrence out of bounds: {0}")]
    Bounds(&'static str),
}

/// One venue output the checks read, with the instant of its input.
enum Seen {
    Fundamental(Decimal),
    Index(SimTime, Decimal),
    Due(Vec<u32>),
    /// A funding record: instrument, instant, rate.
    Funding(u32, SimTime, Decimal),
    /// An expiry record: the expiry, `A_T`, the settled instruments.
    Expiry(SimTime, Decimal, Vec<u32>),
    /// A listed option: id, strike, put.
    Option(u32, u64, bool),
    /// A level: instrument, ask, price, quantity resting now.
    Level(u32, bool, u128, u64),
}

/// Decodes the outputs the checks need from one output line (the `Stable`
/// encoding: a tag byte, then the fields).
fn seen(body: &[u8]) -> Result<Option<Seen>, OccurrenceError> {
    let bad = |_| OccurrenceError::Missing("output line");
    let mut d = Decoder::new(body);
    let tag = u8::decode(&mut d).map_err(bad)?;
    Ok(match tag {
        0 => Some(Seen::Fundamental(Decimal::decode(&mut d).map_err(bad)?)),
        1 => {
            let t = SimTime::decode(&mut d).map_err(bad)?;
            Some(Seen::Index(t, Decimal::decode(&mut d).map_err(bad)?))
        }
        4 => {
            let instrument = u32::decode(&mut d).map_err(bad)?;
            let t = SimTime::decode(&mut d).map_err(bad)?;
            let _premium = Decimal::decode(&mut d).map_err(bad)?;
            let _valid = u64::decode(&mut d).map_err(bad)?;
            let _interest = Decimal::decode(&mut d).map_err(bad)?;
            let rate = Decimal::decode(&mut d).map_err(bad)?;
            Some(Seen::Funding(instrument, t, rate))
        }
        5 => {
            let expiry = SimTime::decode(&mut d).map_err(bad)?;
            let price = Decimal::decode(&mut d).map_err(bad)?;
            let _samples = u64::decode(&mut d).map_err(bad)?;
            let _fixings = Vec::<Decimal>::decode(&mut d).map_err(bad)?;
            let _stale = u64::decode(&mut d).map_err(bad)?;
            let n = u64::decode(&mut d).map_err(bad)?;
            let mut settled = Vec::new();
            for _ in 0..n {
                let _seq = u64::decode(&mut d).map_err(bad)?;
                let _t = SimTime::decode(&mut d).map_err(bad)?;
                settled.push(u32::decode(&mut d).map_err(bad)?);
                let _expiry = SimTime::decode(&mut d).map_err(bad)?;
                let _price = Decimal::decode(&mut d).map_err(bad)?;
                let rows = u64::decode(&mut d).map_err(bad)?;
                for _ in 0..rows {
                    let _account = u32::decode(&mut d).map_err(bad)?;
                    let _q = i64::decode(&mut d).map_err(bad)?;
                    for _ in 0..3 {
                        let _ = i128::decode(&mut d).map_err(bad)?;
                    }
                }
            }
            Some(Seen::Expiry(expiry, price, settled))
        }
        7 => {
            if u8::decode(&mut d).map_err(bad)? != 9 {
                return Ok(None);
            }
            let instrument = u32::decode(&mut d).map_err(bad)?;
            let ask = u8::decode(&mut d).map_err(bad)? == 1;
            let price = u128::decode(&mut d).map_err(bad)?;
            let qty = u64::decode(&mut d).map_err(bad)?;
            Some(Seen::Level(instrument, ask, price, qty))
        }
        9 => {
            let id = u32::decode(&mut d).map_err(bad)?;
            let _symbol = String::decode(&mut d).map_err(bad)?;
            if u8::decode(&mut d).map_err(bad)? != 3 {
                return Ok(None);
            }
            let strike = u64::decode(&mut d).map_err(bad)?;
            let put = u8::decode(&mut d).map_err(bad)? == 1;
            Some(Seen::Option(id, strike, put))
        }
        13 => {
            if u8::decode(&mut d).map_err(bad)? != 0 {
                return Ok(None);
            }
            let n = u64::decode(&mut d).map_err(bad)?;
            let mut accounts = Vec::new();
            for _ in 0..n {
                accounts.push(u32::decode(&mut d).map_err(bad)?);
            }
            Some(Seen::Due(accounts))
        }
        _ => None,
    })
}

/// The outputs of a sealed run directory that the checks read, each with
/// the instant of the input it follows.
fn read_outputs(dir: &Path) -> Result<Vec<(SimTime, Seen)>, OccurrenceError> {
    let open = |name| File::open(dir.join(name)).map_err(|e| OccurrenceError::Io(e.to_string()));
    let mut times = BTreeMap::new();
    let mut inputs = InputReader::new(BufReader::new(open(run::INPUTS)?));
    while let Some(rec) = inputs.next_input()? {
        times.insert(rec.header.seq.0, rec.header.t);
    }
    let mut outputs = OutputReader::new(BufReader::new(open(run::OUTPUTS)?));
    let mut out = Vec::new();
    while let Some(rec) = outputs.next_output()? {
        if rec.kind != crate::rfull::KIND_OUTPUT_LINE {
            continue;
        }
        if let Some(s) = seen(&rec.body)? {
            let t = *times
                .get(&rec.header.seq.0)
                .ok_or(OccurrenceError::Missing("the input of an output"))?;
            out.push((t, s));
        }
    }
    Ok(out)
}

/// Evaluates `occurrence` on the sealed run directory `dir` of a run that
/// started at `start` (DES-SCEN 7). It reads only the output tape and the
/// input instants, so it is the same on both CI targets.
///
/// # Errors
///
/// [`OccurrenceError`] when the tape cannot be read or lacks an output the
/// condition needs.
pub fn check(
    dir: &Path,
    start: SimTime,
    occurrence: &Occurrence,
) -> Result<OccurrenceReport, OccurrenceError> {
    let outputs = read_outputs(dir)?;
    let at = |d: SimDuration| {
        start
            .checked_add(d)
            .map_err(|_| OccurrenceError::Bounds("instant"))
    };
    let arith = || OccurrenceError::Bounds("arithmetic");
    match occurrence {
        Occurrence::JumpCrash {
            before,
            after,
            max_ratio,
            account,
            due_from,
            due_to,
        } => {
            let index = |t: SimTime| {
                outputs
                    .iter()
                    .find_map(|(_, s)| match s {
                        Seen::Index(at, v) if *at == t => Some(*v),
                        _ => None,
                    })
                    .ok_or(OccurrenceError::Missing("index update"))
            };
            let i0 = index(at(*before)?)?;
            let i1 = index(at(*after)?)?;
            if i0 <= Decimal::ZERO {
                return Err(OccurrenceError::Missing("positive index"));
            }
            let figure = i1.checked_div(i0).ok_or_else(arith)?;
            let bound = max_ratio.checked_mul(i0).ok_or_else(arith)?;
            let (from, to) = (at(*due_from)?, at(*due_to)?);
            let due_at = outputs.iter().find_map(|(t, s)| match s {
                Seen::Due(accounts) if accounts.contains(account) && *t >= from && *t <= to => {
                    Some(*t)
                }
                _ => None,
            });
            Ok(OccurrenceReport {
                holds: i1 <= bound && due_at.is_some(),
                figure,
                due_at,
                detail: Vec::new(),
            })
        }
        Occurrence::VolSpike {
            high,
            base,
            min_ratio,
        } => {
            // S_n, n from 1: the fundamental outputs in order.
            let s: Vec<Decimal> = outputs
                .iter()
                .filter_map(|(_, o)| match o {
                    Seen::Fundamental(v) => Some(*v),
                    _ => None,
                })
                .collect();
            let sum = |(from, to): (u64, u64)| -> Result<Decimal, OccurrenceError> {
                if from < 2 || from > to {
                    return Err(OccurrenceError::Bounds("step range"));
                }
                let mut total = Decimal::ZERO;
                for n in from..=to {
                    let i = usize::try_from(n).map_err(|_| OccurrenceError::Bounds("step"))?;
                    if i > s.len() {
                        return Err(OccurrenceError::Missing("fundamental output"));
                    }
                    let r = s[i - 1]
                        .checked_div(s[i - 2])
                        .and_then(|q| q.checked_sub(Decimal::ONE))
                        .ok_or_else(arith)?;
                    let q = r
                        .checked_mul(r)
                        .ok_or_else(arith)?
                        .round_dp_with_strategy(18, RoundingStrategy::MidpointNearestEven);
                    total = total.checked_add(q).ok_or_else(arith)?;
                }
                Ok(total)
            };
            let sh = sum(*high)?;
            let sb = sum(*base)?;
            // Both ranges are checked by `sum`: from <= to.
            let count = |(from, to): (u64, u64)| Decimal::from(to - from + 1);
            // sh / count(high) >= min_ratio * sb / count(base).
            let lhs = sh.checked_mul(count(*base)).ok_or_else(arith)?;
            let scaled = sb.checked_mul(count(*high)).ok_or_else(arith)?;
            let rhs = min_ratio.checked_mul(scaled).ok_or_else(arith)?;
            let figure = if scaled.is_zero() {
                Decimal::MAX
            } else {
                lhs.checked_div(scaled).ok_or_else(arith)?
            };
            Ok(OccurrenceReport {
                holds: lhs >= rhs && !sh.is_zero(),
                figure,
                due_at: None,
                detail: Vec::new(),
            })
        }
        Occurrence::FundingSqueeze {
            instrument,
            at: gated,
            rate,
        } => {
            let detail: Vec<(SimTime, Decimal)> = outputs
                .iter()
                .filter_map(|(_, o)| match o {
                    Seen::Funding(i, t, r) if i == instrument => Some((*t, *r)),
                    _ => None,
                })
                .collect();
            let mut holds = !gated.is_empty();
            let mut figure = Decimal::MAX;
            for g in gated {
                let t = at(*g)?;
                match detail.iter().find(|(u, _)| *u == t) {
                    Some((_, r)) => {
                        figure = figure.min(*r);
                        holds &= r == rate;
                    }
                    None => {
                        figure = Decimal::MIN;
                        holds = false;
                    }
                }
            }
            Ok(OccurrenceReport {
                holds,
                figure,
                due_at: None,
                detail,
            })
        }
        Occurrence::ExpiryPinning {
            expiry,
            strike,
            tolerance,
        } => {
            let t = at(*expiry)?;
            let (price, settled) = outputs
                .iter()
                .find_map(|(_, o)| match o {
                    Seen::Expiry(e, p, ids) if *e == t => Some((*p, ids)),
                    _ => None,
                })
                .ok_or(OccurrenceError::Missing("expiry record"))?;
            let k = Decimal::from(*strike);
            let figure = price.checked_sub(k).ok_or_else(arith)?.abs();
            let settles = |put: bool| {
                outputs.iter().any(|(_, o)| {
                    matches!(o, Seen::Option(id, s, p) if s == strike && *p == put && settled.contains(id))
                })
            };
            Ok(OccurrenceReport {
                holds: figure <= *tolerance && settles(false) && settles(true),
                figure,
                due_at: None,
                detail: vec![(t, price)],
            })
        }
        Occurrence::LiquidityWithdrawal {
            books,
            base,
            during,
            max_ratio,
            empty,
        } => {
            let span = |(a, b): (SimDuration, SimDuration)| -> Result<(SimTime, SimTime), OccurrenceError> {
                Ok((at(a)?, at(b)?))
            };
            let (base, during, empty) = (span(*base)?, span(*during)?, span(*empty)?);
            let mut holds = true;
            let mut any_empty = false;
            let mut figure = Decimal::ZERO;
            let mut detail = Vec::new();
            for book in books {
                let d = depth(&outputs, *book, base, during, empty)?;
                any_empty |= d.empty_side;
                // mean(during) <= max_ratio * mean(base), as integrals
                // over spans of their own lengths.
                let len = |(a, b): (SimTime, SimTime)| Decimal::from(b.0.saturating_sub(a.0));
                let dec = |v: u128| {
                    <Decimal as rust_decimal::prelude::FromPrimitive>::from_u128(v)
                        .ok_or_else(arith)
                };
                let lhs = dec(d.during)?.checked_mul(len(base)).ok_or_else(arith)?;
                let rhs = dec(d.base)?.checked_mul(len(during)).ok_or_else(arith)?;
                if rhs.is_zero() {
                    return Err(OccurrenceError::Missing("depth over the base span"));
                }
                let ratio = lhs.checked_div(rhs).ok_or_else(arith)?;
                holds &= ratio <= *max_ratio;
                figure = figure.max(ratio);
                detail.push((SimTime(u64::from(*book)), ratio));
            }
            Ok(OccurrenceReport {
                holds: holds && any_empty && !books.is_empty(),
                figure,
                due_at: None,
                detail,
            })
        }
    }
}

/// The resting quantity at the best bid plus the best ask of one book,
/// integrated over two spans, and whether a side was empty for a positive
/// time in a third.
struct Depth {
    base: u128,
    during: u128,
    empty_side: bool,
}

fn overlap(a: SimTime, b: SimTime, (from, to): (SimTime, SimTime)) -> u64 {
    let lo = a.0.max(from.0);
    let hi = b.0.min(to.0);
    hi.saturating_sub(lo)
}

/// Rebuilds the levels of `book` from its level outputs, in tape order, and
/// integrates the top quantity as a step function of the input instants.
fn depth(
    outputs: &[(SimTime, Seen)],
    book: u32,
    base: (SimTime, SimTime),
    during: (SimTime, SimTime),
    empty: (SimTime, SimTime),
) -> Result<Depth, OccurrenceError> {
    let mut bids: BTreeMap<u128, u64> = BTreeMap::new();
    let mut asks: BTreeMap<u128, u64> = BTreeMap::new();
    let mut d = Depth {
        base: 0,
        during: 0,
        empty_side: false,
    };
    let mut prev: Option<SimTime> = None;
    let end = base.1.max(during.1).max(empty.1);
    let step = |t: SimTime,
                prev: &mut Option<SimTime>,
                bids: &BTreeMap<u128, u64>,
                asks: &BTreeMap<u128, u64>,
                d: &mut Depth|
     -> Result<(), OccurrenceError> {
        let arith = || OccurrenceError::Bounds("arithmetic");
        if let Some(p) = *prev
            && t > p
        {
            let bid = bids.last_key_value().map_or(0, |(_, q)| *q);
            let ask = asks.first_key_value().map_or(0, |(_, q)| *q);
            let top = u128::from(bid)
                .checked_add(u128::from(ask))
                .ok_or_else(arith)?;
            let add = |acc: u128, span| {
                top.checked_mul(u128::from(overlap(p, t, span)))
                    .and_then(|v| acc.checked_add(v))
                    .ok_or_else(arith)
            };
            d.base = add(d.base, base)?;
            d.during = add(d.during, during)?;
            if (bid == 0 || ask == 0) && overlap(p, t, empty) > 0 {
                d.empty_side = true;
            }
        }
        *prev = Some(t);
        Ok(())
    };
    for (t, o) in outputs {
        if let Seen::Level(i, ask, price, qty) = o
            && *i == book
        {
            step(*t, &mut prev, &bids, &asks, &mut d)?;
            let side = if *ask { &mut asks } else { &mut bids };
            if *qty == 0 {
                side.remove(price);
            } else {
                side.insert(*price, *qty);
            }
        }
    }
    if prev.is_none() {
        return Err(OccurrenceError::Missing("level output"));
    }
    step(end, &mut prev, &bids, &asks, &mut d)?;
    Ok(d)
}

impl Occurrence {
    /// Checks the condition against a run of `measured` with fundamental
    /// steps of `step` (DES-SCEN 7): step ranges with `2 <= from <= to`
    /// inside the run, instants inside the measured span with `before <
    /// after` and `due_from <= due_to`, `max_ratio` in `(0, 1]` and
    /// `min_ratio` in `[1, 10000]`.
    ///
    /// # Errors
    ///
    /// The name of the field out of its domain.
    pub fn validate(&self, measured: SimDuration, step: SimDuration) -> Result<(), &'static str> {
        match self {
            Self::JumpCrash {
                before,
                after,
                max_ratio,
                due_from,
                due_to,
                ..
            } => {
                if before >= after || after.0 > measured.0 {
                    return Err("occurrence.index_instants");
                }
                if due_from > due_to || due_to.0 > measured.0 {
                    return Err("occurrence.due_window");
                }
                if *max_ratio <= Decimal::ZERO || *max_ratio > Decimal::ONE {
                    return Err("occurrence.max_ratio");
                }
            }
            Self::VolSpike {
                high,
                base,
                min_ratio,
            } => {
                if step.0 == 0 {
                    return Err("occurrence.step");
                }
                let steps = measured.0 / step.0;
                for (from, to) in [high, base] {
                    if *from < 2 || from > to || *to > steps {
                        return Err("occurrence.steps");
                    }
                }
                if *min_ratio < Decimal::ONE || *min_ratio > Decimal::from(10_000) {
                    return Err("occurrence.min_ratio");
                }
            }
            Self::FundingSqueeze { at, rate, .. } => {
                if at.is_empty()
                    || at.len() > 64
                    || at.windows(2).any(|w| w[0] >= w[1])
                    || at.iter().any(|t| t.0 > measured.0)
                {
                    return Err("occurrence.funding_instants");
                }
                if rate.abs() > Decimal::ONE {
                    return Err("occurrence.rate");
                }
            }
            Self::ExpiryPinning {
                expiry,
                strike,
                tolerance,
            } => {
                if expiry.0 == 0 || expiry.0 > measured.0 {
                    return Err("occurrence.expiry");
                }
                if *strike == 0 {
                    return Err("occurrence.strike");
                }
                if *tolerance < Decimal::ZERO || *tolerance > Decimal::from(*strike) {
                    return Err("occurrence.tolerance");
                }
            }
            Self::LiquidityWithdrawal {
                books,
                base,
                during,
                max_ratio,
                empty,
            } => {
                if books.is_empty() || books.len() > 64 || books.windows(2).any(|w| w[0] >= w[1]) {
                    return Err("occurrence.books");
                }
                for (from, to) in [base, during, empty] {
                    if from >= to || to.0 > measured.0 {
                        return Err("occurrence.spans");
                    }
                }
                if *max_ratio <= Decimal::ZERO || *max_ratio > Decimal::ONE {
                    return Err("occurrence.max_ratio");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Seen, seen};
    use crate::stable::Stable;
    use xynthex_core::liquidation::LiquidationRecord;
    use xynthex_core::reference::IndexEvent;
    use xynthex_core::venue::VenueOutput;
    use xynthex_types::xenc::to_bytes;
    use xynthex_types::{AccountId, Decimal, SimTime};

    /// The `Stable` tags the checks read: 0 fundamental, 1 index, 13 with
    /// sub tag 0 the due list.
    #[test]
    fn seen_reads_the_stable_tags() {
        let line = |o: &VenueOutput| to_bytes(&Stable(o)).unwrap();
        let f = line(&VenueOutput::Fundamental(Decimal::new(12345, 2)));
        assert_eq!(f[0], 0);
        assert!(
            matches!(seen(&f).unwrap(), Some(Seen::Fundamental(v)) if v == Decimal::new(12345, 2))
        );
        let i = line(&VenueOutput::Index(IndexEvent {
            t: SimTime(7),
            value: Decimal::new(999, 0),
            stale: false,
            stale_count: 0,
        }));
        assert_eq!(i[0], 1);
        assert!(
            matches!(seen(&i).unwrap(), Some(Seen::Index(SimTime(7), v)) if v == Decimal::new(999, 0))
        );
        let d = line(&VenueOutput::Liquidation(LiquidationRecord::Due(vec![
            AccountId(3),
            AccountId(33),
        ])));
        assert_eq!(d[..2], [13, 0]);
        assert!(matches!(seen(&d).unwrap(), Some(Seen::Due(a)) if a == vec![3, 33]));
        assert!(
            seen(&line(&VenueOutput::SpeedChanged(Decimal::ONE)))
                .unwrap()
                .is_none()
        );
    }
}
