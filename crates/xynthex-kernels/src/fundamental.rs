//! The fundamental process (CORE 8.4, ADR 0006): a GBM with compound Poisson
//! jumps in the log price, on `libm` and one `FUNDAMENTAL` stream.
//!
//! # Step
//!
//! For a step of `dt` years (ACT/365F, CORE 3.1):
//!
//! ```text
//! S' = S * exp((mu - sigma^2 / 2 - lambda * kappa) * dt + sigma * sqrt(dt) * Z + J)
//! kappa = exp(m + v^2 / 2) - 1
//! ```
//!
//! `J` sums `m + v * Z_i` over the jumps in the step, and `kappa` makes the
//! jumps a martingale, so `E[S'] = S * exp(mu * dt)`.
//!
//! # Draw order
//!
//! Part of the replay identity. Each step draws `Z`, then, if `lambda > 0`,
//! exponential gaps at rate `lambda` until their sum reaches `dt`, with one
//! normal after each gap that falls inside the step.
//!
//! # Regimes (DES-SCEN 3)
//!
//! [`GbmJump::with_regimes`] adds a schedule of regimes (`sigma` and the
//! jump law, with an optional pull to a target price), a schedule of
//! deterministic log jumps, or a stochastic regime chain. Step `n` (from 1)
//! ends at `t_0 + n * step_ms`. With `r` the regime in force at step `n`:
//!
//! ```text
//! log_return = drift(r) + diffusion(r) * Z + Poisson jumps of r
//!            + scheduled log jump of step n + strength * (ln target - ln S)
//!            + term of step n
//! ```
//!
//! The last term is the seam of the live adapter (ADR 0017 section 1):
//! [`GbmJump::step_with`] adds it after the pull and before `exp`, with one
//! IEEE addition; [`GbmJump::step`] skips it.
//!
//! A scheduled jump and a pull draw nothing; the chain draws one uniform per
//! step, before the base draws, from its own stream `(FUNDAMENTAL, process,
//! 1)`. With an empty [`Regimes`] the step evaluates exactly the
//! expressions of [`GbmJump::new`]: absent terms are skipped, not added as
//! zero, so every existing path keeps its bits.
//!
//! # Number boundary
//!
//! Inputs are `Decimal` with at most 9 decimals, converted to the nearest
//! `f64`, ties to even. The output is the state's exact binary value
//! (`Decimal::from_f64_retain`, integer arithmetic on its bits) rounded half
//! to even to [`OUTPUT_DECIMALS`], so the `rust_decimal` version is part of
//! the core fingerprint (CORE 8.5). Only the output is rounded: the state
//! stays `f64`.

use crate::rng::{Domain, Rate, RngError, Stream, StreamKey, nearest_f64};
use rust_decimal::{Decimal, RoundingStrategy};

/// Decimals of a published value.
pub const OUTPUT_DECIMALS: u32 = 9;

/// Milliseconds in a 365-day year.
const MS_PER_YEAR: f64 = 31_536_000_000.0;

/// Most expected jumps in one step, which bounds the draws of a step.
const MAX_JUMPS_PER_STEP: f64 = 1000.0;

/// The process parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GbmJumpParams {
    /// Initial value, positive.
    pub s0: Decimal,
    /// Annual drift.
    pub mu: Decimal,
    /// Annual volatility, not negative.
    pub sigma: Decimal,
    /// Jumps per year, not negative; 0 is a plain GBM.
    pub jump_rate: Decimal,
    /// Mean log jump `m`.
    pub jump_mean: Decimal,
    /// Standard deviation of the log jump `v`, not negative.
    pub jump_std: Decimal,
}

/// Most entries in a schedule.
pub const MAX_SCHEDULE: usize = 64;

/// Most regimes in a chain.
pub const MAX_CHAIN: usize = 4;

/// Parts per million of a chain transition row.
pub const PPM: u32 = 1_000_000;

/// A pull of the log price toward `target`: each step closes `strength` of
/// the log distance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pull {
    /// Target price, positive.
    pub target: Decimal,
    /// Share of the log distance closed per step, in `[0, 1]`.
    pub strength: Decimal,
}

/// The volatility and jump law of a stretch of steps; `mu` and the state
/// never change with the regime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regime {
    /// Annual volatility, not negative.
    pub sigma: Decimal,
    /// Jumps per year, not negative.
    pub jump_rate: Decimal,
    /// Mean log jump.
    pub jump_mean: Decimal,
    /// Standard deviation of the log jump, not negative.
    pub jump_std: Decimal,
    /// Optional pull toward a price.
    pub pull: Option<Pull>,
}

/// A stochastic regime chain (DES-SCEN 5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegimeChain {
    /// Up to [`MAX_CHAIN`] regimes.
    pub regimes: Vec<Regime>,
    /// Index of the regime in force before step 1.
    pub start: usize,
    /// `transitions[i][j]`: parts per million of moving from `i` to `j` at
    /// the start of a step; each row sums to [`PPM`].
    pub transitions: Vec<Vec<u32>>,
}

/// The regime changes of a process (DES-SCEN 3.1). The default is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Regimes {
    /// `(step, regime)`, strictly ascending, step at least 1.
    pub schedule: Vec<(u64, Regime)>,
    /// `(step, log_jump)`, strictly ascending, step at least 1, `log_jump`
    /// in `[-2, 2]` with at most 9 decimals.
    pub jumps: Vec<(u64, Decimal)>,
    /// A stochastic chain; exclusive with `schedule`.
    pub chain: Option<RegimeChain>,
}

impl Regimes {
    /// No regime change: the process of [`GbmJump::new`].
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.schedule.is_empty() && self.jumps.is_empty() && self.chain.is_none()
    }
}

/// Why the process cannot be built or advanced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FundamentalError {
    /// A parameter is out of its domain.
    #[error("invalid fundamental parameter: {0}")]
    InvalidParam(&'static str),
    /// The jump rate is not a valid stream rate.
    #[error(transparent)]
    Rate(#[from] RngError),
    /// The live adapter's term of a step is not finite; the run stops.
    #[error("the fundamental's log term is not finite")]
    NonFiniteTerm,
    /// The value left the positive finite range that a `Decimal` holds.
    #[error("the fundamental left the representable range")]
    OutOfRange,
}

/// What a cold restart carries of a process (XM9-M4): no stream state, so
/// a leaked checkpoint does not reveal the future path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeState {
    /// The last published value, positive, at most 9 decimals.
    pub value: Decimal,
    /// The chain's regime in force, `None` without a chain.
    pub regime: Option<usize>,
    /// Steps taken.
    pub steps: u64,
}

/// The process state: its stream and the current value.
#[derive(Debug, Clone)]
pub struct GbmJump {
    stream: Stream,
    value: f64,
    dt: f64,
    /// The regime in force.
    current: Law,
    /// Scheduled regimes not yet in force, ascending.
    schedule: Vec<(u64, Law)>,
    next_regime: usize,
    /// Scheduled log jumps, ascending.
    jumps: Vec<(u64, f64)>,
    next_jump: usize,
    chain: Option<Chain>,
    /// Index of the last step taken; 0 before the first.
    steps: u64,
}

/// A regime compiled to the `f64` terms of the step.
#[derive(Debug, Clone, Copy)]
struct Law {
    /// `(mu - sigma^2 / 2 - lambda * kappa) * dt`.
    drift: f64,
    /// `sigma * sqrt(dt)`.
    diffusion: f64,
    jump_rate: Option<Rate>,
    jump_mean: f64,
    jump_std: f64,
    /// `(ln target, strength)`.
    pull: Option<(f64, f64)>,
}

#[derive(Debug, Clone)]
struct Chain {
    stream: Stream,
    laws: Vec<Law>,
    /// Cumulative rows.
    cumulative: Vec<Vec<u32>>,
    state: usize,
}

/// Checks and compiles the regime terms with today's expressions.
fn law(mu: f64, regime: &Regime, dt: f64) -> Result<Law, FundamentalError> {
    let sigma = param(regime.sigma, "sigma")?;
    let lambda = param(regime.jump_rate, "jump_rate")?;
    let m = param(regime.jump_mean, "jump_mean")?;
    let v = param(regime.jump_std, "jump_std")?;
    if sigma < 0.0 {
        return Err(FundamentalError::InvalidParam("sigma"));
    }
    if lambda < 0.0 {
        return Err(FundamentalError::InvalidParam("jump_rate"));
    }
    if v < 0.0 {
        return Err(FundamentalError::InvalidParam("jump_std"));
    }
    if lambda * dt > MAX_JUMPS_PER_STEP {
        return Err(FundamentalError::InvalidParam("jump_rate"));
    }
    let jump_rate = if lambda > 0.0 {
        Some(Rate::new(regime.jump_rate)?)
    } else {
        None
    };
    let kappa = if lambda > 0.0 {
        libm::expm1(m + 0.5 * v * v)
    } else {
        0.0
    };
    let pull = match regime.pull {
        None => None,
        Some(pull) => {
            let target = param(pull.target, "pull.target")?;
            let strength = param(pull.strength, "pull.strength")?;
            if target <= 0.0 {
                return Err(FundamentalError::InvalidParam("pull.target"));
            }
            if !(0.0..=1.0).contains(&strength) {
                return Err(FundamentalError::InvalidParam("pull.strength"));
            }
            Some((libm::log(target), strength))
        }
    };
    Ok(Law {
        drift: (mu - 0.5 * sigma * sigma - lambda * kappa) * dt,
        diffusion: sigma * dt.sqrt(),
        jump_rate,
        jump_mean: m,
        jump_std: v,
        pull,
    })
}

/// Checks that the steps are at least 1, strictly ascending and at most
/// [`MAX_SCHEDULE`].
fn check_steps(
    steps: impl ExactSizeIterator<Item = u64>,
    name: &'static str,
) -> Result<(), FundamentalError> {
    if steps.len() > MAX_SCHEDULE {
        return Err(FundamentalError::InvalidParam(name));
    }
    let mut last = 0;
    for step in steps {
        if step <= last {
            return Err(FundamentalError::InvalidParam(name));
        }
        last = step;
    }
    Ok(())
}

/// The nearest `f64` of a parameter with at most 9 decimals.
fn param(value: Decimal, name: &'static str) -> Result<f64, FundamentalError> {
    let value = value.normalize();
    if value.is_zero() {
        return Ok(0.0);
    }
    if value.scale() > 9 {
        return Err(FundamentalError::InvalidParam(name));
    }
    let mantissa =
        u64::try_from(value.mantissa().abs()).map_err(|_| FundamentalError::InvalidParam(name))?;
    let magnitude = nearest_f64(mantissa, value.scale());
    Ok(if value.is_sign_negative() {
        -magnitude
    } else {
        magnitude
    })
}

impl GbmJump {
    /// A process `process` with a step of `step_ms` whole milliseconds,
    /// on the `FUNDAMENTAL` stream of `run_seed`.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::InvalidParam`] for a parameter out of its domain,
    /// with more than 9 decimals, or a mantissa above `u64`, and for more
    /// than 1000 expected jumps per step. [`FundamentalError::Rate`] for a
    /// jump rate that is not a stream rate.
    pub fn new(
        params: GbmJumpParams,
        step_ms: u64,
        run_seed: u64,
        process: u32,
    ) -> Result<Self, FundamentalError> {
        Self::with_regimes(params, &Regimes::default(), step_ms, run_seed, process)
    }

    /// [`GbmJump::new`] with regime changes (DES-SCEN 3). An empty
    /// [`Regimes`] gives the process of `new`, bit for bit.
    ///
    /// # Errors
    ///
    /// As [`GbmJump::new`], and [`FundamentalError::InvalidParam`] for an
    /// entry at step 0, steps not strictly ascending, more than
    /// [`MAX_SCHEDULE`] entries in a list, a regime that fails the checks
    /// of `new`, a pull with `target <= 0` or `strength` outside `[0, 1]`,
    /// a `log_jump` outside `[-2, 2]`, a chain with a schedule, more than
    /// [`MAX_CHAIN`] regimes, a start out of range or a row that does not
    /// sum to [`PPM`].
    pub fn with_regimes(
        params: GbmJumpParams,
        regimes: &Regimes,
        step_ms: u64,
        run_seed: u64,
        process: u32,
    ) -> Result<Self, FundamentalError> {
        if step_ms == 0 {
            return Err(FundamentalError::InvalidParam("step_ms"));
        }
        let s0 = param(params.s0, "s0")?;
        let mu = param(params.mu, "mu")?;
        if s0 <= 0.0 {
            return Err(FundamentalError::InvalidParam("s0"));
        }
        // Exact below 2^53 ms, about 285,000 years.
        let dt = (step_ms as f64) / MS_PER_YEAR;
        let base = Regime {
            sigma: params.sigma,
            jump_rate: params.jump_rate,
            jump_mean: params.jump_mean,
            jump_std: params.jump_std,
            pull: None,
        };
        let current = law(mu, &base, dt)?;
        check_steps(regimes.schedule.iter().map(|(n, _)| *n), "schedule")?;
        check_steps(regimes.jumps.iter().map(|(n, _)| *n), "jumps")?;
        let schedule = regimes
            .schedule
            .iter()
            .map(|(n, r)| Ok((*n, law(mu, r, dt)?)))
            .collect::<Result<Vec<_>, FundamentalError>>()?;
        let two = Decimal::TWO;
        let jumps = regimes
            .jumps
            .iter()
            .map(|(n, j)| {
                if *j < -two || *j > two {
                    return Err(FundamentalError::InvalidParam("log_jump"));
                }
                Ok((*n, param(*j, "log_jump")?))
            })
            .collect::<Result<Vec<_>, FundamentalError>>()?;
        let (current, chain) = match &regimes.chain {
            None => (current, None),
            Some(chain) => {
                if !regimes.schedule.is_empty() {
                    return Err(FundamentalError::InvalidParam("chain"));
                }
                let k = chain.regimes.len();
                if k == 0 || k > MAX_CHAIN || chain.start >= k || chain.transitions.len() != k {
                    return Err(FundamentalError::InvalidParam("chain"));
                }
                let laws = chain
                    .regimes
                    .iter()
                    .map(|r| law(mu, r, dt))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut cumulative = Vec::with_capacity(k);
                for row in &chain.transitions {
                    if row.len() != k {
                        return Err(FundamentalError::InvalidParam("chain"));
                    }
                    let mut sum = 0u32;
                    let mut cum = Vec::with_capacity(k);
                    for p in row {
                        sum = sum
                            .checked_add(*p)
                            .ok_or(FundamentalError::InvalidParam("chain"))?;
                        cum.push(sum);
                    }
                    if sum != PPM {
                        return Err(FundamentalError::InvalidParam("chain"));
                    }
                    cumulative.push(cum);
                }
                let start = laws[chain.start];
                (
                    start,
                    Some(Chain {
                        stream: Stream::new(
                            run_seed,
                            StreamKey::new(Domain::FUNDAMENTAL, process, 1),
                        ),
                        laws,
                        cumulative,
                        state: chain.start,
                    }),
                )
            }
        };
        Ok(Self {
            stream: Stream::new(run_seed, StreamKey::new(Domain::FUNDAMENTAL, process, 0)),
            value: s0,
            dt,
            current,
            schedule,
            next_regime: 0,
            jumps,
            next_jump: 0,
            chain,
            steps: 0,
        })
    }

    /// A process continued from a state (XM9-M4; continuous market design
    /// 5.1, cold restart): the value `state.value` after `state.steps`
    /// steps, with the chain (if any) in regime `state.regime`, on fresh
    /// streams of `run_seed`. Scheduled regimes and jumps at or before
    /// `state.steps` are taken as done: the regime in force is the last of
    /// them. The process is Markov in `(S, regime)`, so this continues it
    /// in law, not in bits.
    ///
    /// # Errors
    ///
    /// As [`GbmJump::with_regimes`] (with `state.value` as `s0`), and
    /// [`FundamentalError::InvalidParam`] for a regime index outside the
    /// chain, or one given with no chain.
    pub fn resume(
        params: GbmJumpParams,
        regimes: &Regimes,
        step_ms: u64,
        run_seed: u64,
        process: u32,
        state: ResumeState,
    ) -> Result<Self, FundamentalError> {
        let mut p = Self::with_regimes(
            GbmJumpParams {
                s0: state.value,
                ..params
            },
            regimes,
            step_ms,
            run_seed,
            process,
        )?;
        while let Some((n, law)) = p.schedule.get(p.next_regime).copied() {
            if n > state.steps {
                break;
            }
            p.current = law;
            p.next_regime += 1;
        }
        while p
            .jumps
            .get(p.next_jump)
            .is_some_and(|(n, _)| *n <= state.steps)
        {
            p.next_jump += 1;
        }
        match (&mut p.chain, state.regime) {
            (_, None) => {}
            (Some(chain), Some(r)) if r < chain.laws.len() => {
                chain.state = r;
                p.current = chain.laws[r];
            }
            _ => return Err(FundamentalError::InvalidParam("regime")),
        }
        p.steps = state.steps;
        Ok(p)
    }

    /// The state [`GbmJump::resume`] continues from: the value rounded as
    /// published, the chain's regime and the steps taken.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::OutOfRange`] if the value is not a positive
    /// `Decimal`.
    pub fn state(&self) -> Result<ResumeState, FundamentalError> {
        Ok(ResumeState {
            value: published(self.value)?,
            regime: self.chain.as_ref().map(|c| c.state),
            steps: self.steps,
        })
    }

    /// The current value, in `f64`.
    #[must_use]
    pub const fn value(&self) -> f64 {
        self.value
    }

    /// Advances one step and returns the published value.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::OutOfRange`] if the value is no longer a positive
    /// `Decimal` after rounding. The state has advanced by then, and the
    /// run must stop.
    pub fn step(&mut self) -> Result<Decimal, FundamentalError> {
        self.step_with(None)
    }

    /// [`GbmJump::step`] with an extra log return term (ADR 0017 section
    /// 1: the seam of the live adapter). `None` skips the term, so the
    /// step is [`GbmJump::step`] bit for bit; `Some(x)` adds `x` to the
    /// log return after the pull term and before `exp`, with one IEEE
    /// addition and no FMA.
    ///
    /// # Errors
    ///
    /// As [`GbmJump::step`], and [`FundamentalError::NonFiniteTerm`] for a
    /// term that is not finite, before the state advances.
    pub fn step_with(&mut self, term: Option<f64>) -> Result<Decimal, FundamentalError> {
        if term.is_some_and(|x| !x.is_finite()) {
            return Err(FundamentalError::NonFiniteTerm);
        }
        self.steps += 1;
        let n = self.steps;
        if let Some((at, law)) = self.schedule.get(self.next_regime)
            && *at == n
        {
            self.current = *law;
            self.next_regime += 1;
        }
        if let Some(chain) = &mut self.chain {
            // An exact integer draw in [0, PPM).
            let x = u128::from(chain.stream.next_u64() >> 11);
            let ppm = u32::try_from((x * u128::from(PPM)) >> 53).unwrap_or(PPM - 1);
            let row = &chain.cumulative[chain.state];
            chain.state = row.iter().position(|c| ppm < *c).unwrap_or(row.len() - 1);
            self.current = chain.laws[chain.state];
        }
        let law = self.current;
        let z = self.stream.standard_normal();
        let mut log_return = law.drift + law.diffusion * z;
        if let Some(rate) = law.jump_rate {
            let mut elapsed = self.stream.poisson_gap(rate);
            while elapsed < self.dt {
                log_return += law.jump_mean + law.jump_std * self.stream.standard_normal();
                elapsed += self.stream.poisson_gap(rate);
            }
        }
        if let Some((at, jump)) = self.jumps.get(self.next_jump)
            && *at == n
        {
            log_return += *jump;
            self.next_jump += 1;
        }
        if let Some((log_target, strength)) = law.pull {
            log_return += strength * (log_target - libm::log(self.value));
        }
        if let Some(x) = term {
            log_return += x;
        }
        self.value *= libm::exp(log_return);
        published(self.value)
    }
}

/// `value` as published: its exact binary value rounded half to even to
/// [`OUTPUT_DECIMALS`], positive.
fn published(value: f64) -> Result<Decimal, FundamentalError> {
    let published = Decimal::from_f64_retain(value)
        .ok_or(FundamentalError::OutOfRange)?
        .round_dp_with_strategy(OUTPUT_DECIMALS, RoundingStrategy::MidpointNearestEven);
    if published <= Decimal::ZERO {
        return Err(FundamentalError::OutOfRange);
    }
    Ok(published)
}

/// The largest feedback cap `c` (ADR 0017 section 2 (d)), as the bound of
/// a declared log jump.
pub const MAX_FEEDBACK_CAP: Decimal = Decimal::TWO;

/// The linear impact term of ADR 0017 section 2 (D6): `clamp(lambda * V_n,
/// -c, c)`, added to the log return of step `n` by
/// [`GbmJump::step_with`]. Its parameters are `Decimal`s of at most 9
/// decimals converted to the nearest `f64` (ties to even); the term is one
/// IEEE multiplication and the clamp, with no FMA.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinearImpact {
    lambda: f64,
    cap: f64,
}

/// The share of a transient impact level kept per step for a half life of
/// `half_life` steps, `2^(-1 / half_life)` on `libm` (ADR 0017 amendment,
/// feat/liquidation-impact); `None` for a zero half life.
#[must_use]
pub fn impact_retain(half_life: u32) -> Option<f64> {
    (half_life > 0).then(|| libm::exp2(-1.0 / f64::from(half_life)))
}

/// `value` without a transient impact of `level` log units, `value *
/// exp(-level)` on `libm`, rounded as a published value (ADR 0029);
/// `value` itself at a zero level. `None` for a value with more than 9
/// decimals or a result out of range.
#[must_use]
pub fn without_impact(value: Decimal, level: f64) -> Option<Decimal> {
    if level == 0.0 {
        return Some(value);
    }
    let v = param(value, "value").ok()?;
    published(v * libm::exp(-level)).ok()
}

/// The bound of a transient impact level (ADR 0017 section 2.1, QA N37), the
/// nearest `f64` of `cap`; `None` outside `(0, 2]` or with more than 9
/// decimals, the domain of the term's own cap.
#[must_use]
pub fn impact_level_cap(cap: Decimal) -> Option<f64> {
    if cap <= Decimal::ZERO || cap > MAX_FEEDBACK_CAP {
        return None;
    }
    param(cap, "feedback.level_cap").ok()
}

impl LinearImpact {
    /// The term with `lambda` (log return per XYZ, nonzero, either sign)
    /// and cap `c` (`0 < c <= 2`).
    ///
    /// # Errors
    ///
    /// [`FundamentalError::InvalidParam`] for a zero `lambda`, a cap out of
    /// `(0, 2]`, or more than 9 decimals in either.
    pub fn new(lambda: Decimal, cap: Decimal) -> Result<Self, FundamentalError> {
        if lambda.is_zero() {
            return Err(FundamentalError::InvalidParam("feedback.lambda"));
        }
        if cap <= Decimal::ZERO || cap > MAX_FEEDBACK_CAP {
            return Err(FundamentalError::InvalidParam("feedback.cap"));
        }
        Ok(Self {
            lambda: param(lambda, "feedback.lambda")?,
            cap: param(cap, "feedback.cap")?,
        })
    }

    /// The term of a step whose window traded the signed volume `volume`
    /// (XYZ). `None` for a zero volume: the term is skipped, not added as
    /// zero (ADR 0017 section 2 (a)).
    ///
    /// # Errors
    ///
    /// [`FundamentalError::OutOfRange`] for a volume of more than 9
    /// decimals or whose mantissa is `2^64` or more (section 2 (c)): the
    /// run stops.
    pub fn term(&self, volume: Decimal) -> Result<Option<f64>, FundamentalError> {
        let volume = volume.normalize();
        if volume.is_zero() {
            return Ok(None);
        }
        if volume.scale() > 9 {
            return Err(FundamentalError::OutOfRange);
        }
        let mantissa =
            u64::try_from(volume.mantissa().abs()).map_err(|_| FundamentalError::OutOfRange)?;
        let magnitude = nearest_f64(mantissa, volume.scale());
        let v = if volume.is_sign_negative() {
            -magnitude
        } else {
            magnitude
        };
        Ok(Some((self.lambda * v).clamp(-self.cap, self.cap)))
    }
}

#[cfg(test)]
mod linear_impact_tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn a_value_is_read_without_its_impact() {
        assert_eq!(without_impact(d("1000"), 0.0), Some(d("1000")));
        let v = without_impact(d("1003.004504504"), 0.003).expect("a value");
        assert!((v - d("1000")).abs() < d("0.00000001"), "{v}");
        assert_eq!(without_impact(d("0"), 0.1), None);
    }

    #[test]
    fn parameters_are_validated() {
        assert!(LinearImpact::new(d("0"), d("1")).is_err());
        assert!(LinearImpact::new(d("0.1"), d("0")).is_err());
        assert!(LinearImpact::new(d("0.1"), d("-1")).is_err());
        assert!(LinearImpact::new(d("0.1"), d("2.000000001")).is_err());
        assert!(LinearImpact::new(d("0.0000000001"), d("1")).is_err());
        assert!(LinearImpact::new(d("-0.1"), d("2")).is_ok());
    }

    #[test]
    fn term_is_product_clamped_and_skipped_at_zero() {
        let k = LinearImpact::new(d("0.001"), d("0.5")).unwrap();
        assert_eq!(k.term(Decimal::ZERO).unwrap(), None);
        assert_eq!(k.term(d("10")).unwrap(), Some(0.001 * 10.0));
        assert_eq!(k.term(d("-10")).unwrap(), Some(0.001 * -10.0));
        assert_eq!(k.term(d("1000")).unwrap(), Some(0.5));
        assert_eq!(k.term(d("-1000")).unwrap(), Some(-0.5));
        let neg = LinearImpact::new(d("-0.001"), d("0.5")).unwrap();
        assert_eq!(neg.term(d("10")).unwrap(), Some(-0.001 * 10.0));
        assert_eq!(k.term(d("0.0000000001")), Err(FundamentalError::OutOfRange));
        assert_eq!(
            k.term(d("18446744073709551616")),
            Err(FundamentalError::OutOfRange)
        );
    }
}
