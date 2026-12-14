//! The core implied volatility (CORE 8.5, ECON 6.7; XM3-09): a fixed
//! iteration on `libm`, so the whole path, not only its result, is the same
//! on every platform (ECON 8.3 requirement 2).
//!
//! It solves for the total standard deviation `v = sigma * sqrt(tau_eff)`
//! on the undiscounted price of one side, then returns
//! `sigma = v / sqrt(tau_eff)`:
//!
//! 1. `P(v)` is [`crate::b76::undiscounted`] at `sigma = v` and unit time,
//!    so `sigma * sqrt(1) = v` exactly; its slope is the `libm` vega
//!    `F' * phi(d1)`, `d1 = ln(F'/K') / v + v / 2`.
//! 2. If `P(v_max) <= c*`, the target is above the cap.
//! 3. The bracket is `(0, v_max)`; the seed is Brenner and Subrahmanyam on
//!    the geometric mean, `SQRT_2PI * c* / sqrt(F' K')`, or `v_max / 2` when
//!    that is outside the open bracket.
//! 4. Each step: `f = P(v) - c*`; `f == 0` returns `v`; the bracket shrinks
//!    on the sign of `f`; a Newton candidate inside the open bracket with a
//!    positive slope is taken, else the bracket's midpoint; the iteration
//!    returns when the step or the bracket is within `tol_v` of the value,
//!    and fails at `n_max` steps.
//!
//! The comparisons and their order are part of the algorithm: changing
//! either is a new solver version, and the golden test of the path fails.

use crate::b76::undiscounted;
use rust_decimal::Decimal;

/// `sqrt(2 pi)`, the `f64` nearest to it.
pub const SQRT_2PI: f64 = 2.506_628_274_631_000_2;

/// The side whose price is inverted: the out of the money one (ECON 6.6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    /// The call.
    Call,
    /// The put.
    Put,
}

/// The solver's declared parameters (manifest `book_vol`, ECON 6.6.6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IvParams {
    /// Relative tolerance on `v`. Default `1e-12`.
    pub tol_v: f64,
    /// Iteration cap. Default 200.
    pub n_max: u32,
}

impl Default for IvParams {
    fn default() -> Self {
        Self {
            tol_v: 1e-12,
            n_max: 200,
        }
    }
}

/// Why no volatility is returned (ECON 6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum IvError {
    /// An input outside its domain: the forward, the strike, the time or
    /// the cap not positive, or a target that is not finite and positive.
    #[error("invalid IV input: {0}")]
    InvalidInput(&'static str),
    /// The target is at least the price at `v_max`.
    #[error("the target is above the price at the volatility cap")]
    AboveCap,
    /// The iteration cap was reached.
    #[error("no convergence within the iteration cap")]
    NoConvergence,
    /// A value did not convert across the boundary.
    #[error("an IV value left the representable range")]
    OutOfRange,
}

/// How a step moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// The Newton candidate was taken.
    Newton,
    /// The bracket's midpoint was taken.
    Bisection,
    /// The residual was exactly zero: this point is the result.
    Root,
}

/// One step of the path: the point, its residual, the slope there, and how
/// the next point was chosen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    /// `v_n`.
    pub v: f64,
    /// `P(v_n) - c*`.
    pub f: f64,
    /// `P'(v_n)`.
    pub slope: f64,
    /// How `v_{n+1}` was chosen.
    pub kind: StepKind,
}

fn price(right: Right, f: f64, k: f64, v: f64) -> f64 {
    let (c, p) = undiscounted(f, k, v, 1.0);
    match right {
        Right::Call => c,
        Right::Put => p,
    }
}

fn vega(f: f64, k: f64, v: f64) -> f64 {
    let d1 = libm::log(f / k) / v + v / 2.0;
    f * libm::exp(-d1 * d1 / 2.0) / SQRT_2PI
}

/// The total standard deviation `v` that prices the `right` side at
/// `target`, for `f > 0`, `k > 0` and `v_max > 0`, recording each step in
/// `path` when given.
///
/// # Errors
///
/// [`IvError`].
pub fn solve_v(
    right: Right,
    f: f64,
    k: f64,
    target: f64,
    v_max: f64,
    params: IvParams,
    mut path: Option<&mut Vec<Step>>,
) -> Result<f64, IvError> {
    let positive = |x: f64| x.is_finite() && x > 0.0;
    if !(positive(f) && positive(k) && positive(v_max)) {
        return Err(IvError::InvalidInput("forward, strike or cap"));
    }
    if !positive(target) {
        return Err(IvError::InvalidInput("target"));
    }
    if price(right, f, k, v_max) <= target {
        return Err(IvError::AboveCap);
    }
    let (mut lo, mut hi) = (0.0_f64, v_max);
    let seed = SQRT_2PI * target / (f * k).sqrt();
    let mut v = if lo < seed && seed < hi {
        seed
    } else {
        hi / 2.0
    };
    for n in 0..params.n_max {
        let residual = price(right, f, k, v) - target;
        let slope = vega(f, k, v);
        if residual == 0.0 {
            if let Some(p) = path.as_deref_mut() {
                p.push(Step {
                    v,
                    f: residual,
                    slope,
                    kind: StepKind::Root,
                });
            }
            return Ok(v);
        }
        if residual > 0.0 {
            hi = v;
        } else {
            lo = v;
        }
        let newton = v - residual / slope;
        let (x, kind) = if slope > 0.0 && newton.is_finite() && lo < newton && newton < hi {
            (newton, StepKind::Newton)
        } else {
            (lo + (hi - lo) / 2.0, StepKind::Bisection)
        };
        if let Some(p) = path.as_deref_mut() {
            p.push(Step {
                v,
                f: residual,
                slope,
                kind,
            });
        }
        if (x - v).abs() <= params.tol_v * x || hi - lo <= params.tol_v * hi {
            return Ok(x);
        }
        if n + 1 == params.n_max {
            return Err(IvError::NoConvergence);
        }
        v = x;
    }
    Err(IvError::NoConvergence)
}

fn to_f64(value: Decimal, name: &'static str) -> Result<f64, IvError> {
    value
        .to_string()
        .parse::<f64>()
        .map_err(|_| IvError::InvalidInput(name))
}

/// The core IV across the `Decimal` boundary (the same conversions as
/// [`crate::b76::prices`]): `sigma = v / sqrt(tau_eff)` for the undiscounted
/// target `c*` of the `right` side, with the cap `v_max = sigma_max *
/// sqrt(tau_eff)`. The caller rounds the result to `decimals.iv`.
///
/// # Errors
///
/// [`IvError`].
pub fn implied(
    right: Right,
    f: Decimal,
    k: Decimal,
    tau_eff: Decimal,
    target: Decimal,
    sigma_max: Decimal,
    params: IvParams,
) -> Result<Decimal, IvError> {
    if tau_eff <= Decimal::ZERO {
        return Err(IvError::InvalidInput("tau_eff"));
    }
    let root = to_f64(tau_eff, "tau_eff")?.sqrt();
    let v_max = to_f64(sigma_max, "sigma_max")? * root;
    let v = solve_v(
        right,
        to_f64(f, "forward")?,
        to_f64(k, "strike")?,
        to_f64(target, "target")?,
        v_max,
        params,
        None,
    )?;
    Decimal::from_f64_retain(v / root).ok_or(IvError::OutOfRange)
}

/// One inversion in published values: the side, `F'`, `K'`, `tau_eff`, the
/// undiscounted target and the volatility cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IvQuery {
    /// The side.
    pub right: Right,
    /// `F'`.
    pub forward: Decimal,
    /// `K'`.
    pub strike: Decimal,
    /// `tau_eff`.
    pub tau_eff: Decimal,
    /// The undiscounted target `c*`.
    pub target: Decimal,
    /// `book_vol.sigma_max`.
    pub sigma_max: Decimal,
}

/// [`implied`] with the solver parameters as published values: `tol_v` in
/// `Decimal`, converted at this boundary, for the float free core.
///
/// # Errors
///
/// [`IvError`].
pub fn implied_with(q: &IvQuery, tol_v: Decimal, n_max: u32) -> Result<Decimal, IvError> {
    let params = IvParams {
        tol_v: to_f64(tol_v, "tol_v")?,
        n_max,
    };
    implied(
        q.right,
        q.forward,
        q.strike,
        q.tau_eff,
        q.target,
        q.sigma_max,
        params,
    )
}
