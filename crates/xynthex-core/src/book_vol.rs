//! The `book` mark volatility (ECON 6.6.1 to 6.6.5; XM3-09): pure steps
//! in `Decimal`, with the core IV of `xynthex-kernels::iv` at the one
//! number boundary.
//!
//! [`crate::reference::ReferenceEngine`] drives them at each option mark
//! event: per strike an observation and its smoothing, per expiry a surface
//! in total variance, the static-arbitrage checks on the listed grid, and
//! the fallback to `fundamental` with its reason.

use rust_decimal::MathematicalOps;
use rust_decimal::RoundingStrategy;
use xynthex_kernels::b76;
use xynthex_kernels::iv::{self, IvError, Right};
use xynthex_types::{Decimal, Lots, SimDuration, SimTime};

/// The `book_vol` parameters (ECON 6.6.6), with the ECON defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BookVolParams {
    /// Least top-of-book size on each side, in lots. Default 1.
    pub min_qty: Lots,
    /// Widest spread as a fraction of the mid. Default 0.10.
    pub max_spread_rel: Decimal,
    /// Least time value as a fraction of `F'`. Default `1e-5`.
    pub min_time_value: Decimal,
    /// Half-life of the per-strike EMA. Default 60 s.
    pub half_life: SimDuration,
    /// Oldest usable observation. Default 30 s.
    pub max_age: SimDuration,
    /// Least usable strikes for a surface. Default 3.
    pub min_strikes: u32,
    /// Static-arbitrage tolerance, relative to `F'`. Default `1e-9`.
    pub arb_tol: Decimal,
    /// Volatility cap of the solver. Default 5.
    pub sigma_max: Decimal,
    /// Solver relative tolerance on `v`. Default `1e-12`.
    pub tol_v: Decimal,
    /// Solver iteration cap. Default 200.
    pub n_max: u32,
    /// Decimals of a published volatility. Default 8.
    pub iv_dp: u32,
    /// Decimals of an undiscounted target. Default 12.
    pub iv_price_dp: u32,
}

impl Default for BookVolParams {
    fn default() -> Self {
        Self {
            min_qty: Lots(1),
            max_spread_rel: Decimal::new(1, 1),
            min_time_value: Decimal::new(1, 5),
            half_life: SimDuration(60_000_000_000),
            max_age: SimDuration(30_000_000_000),
            min_strikes: 3,
            arb_tol: Decimal::new(1, 9),
            sigma_max: Decimal::from(5),
            tol_v: Decimal::new(1, 12),
            n_max: 200,
            iv_dp: 8,
            iv_price_dp: 12,
        }
    }
}

impl BookVolParams {
    /// The ECON 6.6.6 validation, with the option mark interval.
    ///
    /// # Errors
    ///
    /// The name of the first field out of its domain.
    pub fn validate(&self, option_mark_interval: SimDuration) -> Result<(), &'static str> {
        if self.min_qty.0 < 1 {
            return Err("book_vol.min_qty");
        }
        if self.max_spread_rel <= Decimal::ZERO {
            return Err("book_vol.max_spread_rel");
        }
        if self.min_time_value <= Decimal::ZERO {
            return Err("book_vol.min_time_value");
        }
        if self.half_life.0 == 0 {
            return Err("book_vol.half_life");
        }
        if self.max_age < option_mark_interval {
            return Err("book_vol.max_age");
        }
        if self.min_strikes < 2 {
            return Err("book_vol.min_strikes");
        }
        if self.arb_tol < Decimal::ZERO {
            return Err("book_vol.arb_tol");
        }
        if self.sigma_max <= Decimal::ZERO {
            return Err("book_vol.sigma_max");
        }
        if self.tol_v <= Decimal::ZERO || self.n_max == 0 {
            return Err("book_vol.solver");
        }
        Ok(())
    }
}

/// `option_mark.vol_source` (ECON 6.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VolSource {
    /// The declared parametric surface (the default, X-M2).
    #[default]
    Fundamental,
    /// The surface from option books.
    Book(BookVolParams),
}

/// Why a strike has no observation at a mark event (ECON 6.6.1, 6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Failure {
    /// The target is outside the bounds of ECON 6.6.1 item 4.
    Bounds,
    /// The target is at least the price at the cap.
    AboveCap,
    /// The solver hit its iteration cap.
    NoConvergence,
}

/// Why an expiry falls back to `fundamental` (ECON 6.6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// Too few usable strikes, or none on one side of `F_A`.
    Quorum,
    /// A slope outside `[-1 - eps, eps]`, at the pair from this listed
    /// strike index.
    Slope(u32),
    /// Slopes that decrease, at this pair index.
    Butterfly(u32),
    /// Total variance below the previous accepted expiry's, at this node.
    Calendar(u32),
    /// A surface value or a checked price did not compute (a `Decimal`
    /// overflow or a kernel error): the expiry falls back rather than mark
    /// from a partial surface.
    Arithmetic,
}

/// The volatility branch of one expiry at one mark event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolBranch {
    /// The surface passed: its strikes are marked from it.
    Book,
    /// The expiry is marked with `fundamental`.
    Fallback(Fallback),
}

/// The record of one expiry at one mark event under `book` (ECON 6.6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolEvent {
    /// The mark event.
    pub t: SimTime,
    /// The expiry.
    pub expiry: SimTime,
    /// Its branch.
    pub branch: VolBranch,
    /// Strikes observed at this event.
    pub observations: u32,
    /// Strikes usable at this event.
    pub usable: u32,
    /// Strikes without observation, by reason: bounds, above the cap, no
    /// convergence.
    pub failures: [u32; 3],
    /// The calendar check was skipped (a window open on either side).
    pub calendar_skipped: bool,
}

fn round(v: Decimal, dp: u32) -> Decimal {
    v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

/// The undiscounted target and its observation (ECON 6.6.1 items 3 to 5):
/// `c* = mid / scale` rounded to `iv_price_dp`, the bounds, then the core
/// IV rounded to `iv_dp`. `call` is the observed side: the call when
/// `K >= F_A`.
///
/// # Errors
///
/// The [`Failure`] that leaves the strike without observation.
#[allow(clippy::too_many_arguments)]
pub fn observe(
    p: &BookVolParams,
    call: bool,
    mid: Decimal,
    scale: Decimal,
    f_open: Decimal,
    k_open: Decimal,
    tau_eff: Decimal,
) -> Result<Decimal, Failure> {
    let target = mid
        .checked_div(scale)
        .map(|v| round(v, p.iv_price_dp))
        .ok_or(Failure::Bounds)?;
    let (intrinsic, upper) = if call {
        ((f_open - k_open).max(Decimal::ZERO), f_open)
    } else {
        ((k_open - f_open).max(Decimal::ZERO), k_open)
    };
    let floor = p
        .min_time_value
        .checked_mul(f_open)
        .ok_or(Failure::Bounds)?;
    if target - intrinsic < floor || target >= upper {
        return Err(Failure::Bounds);
    }
    let right = if call { Right::Call } else { Right::Put };
    let query = iv::IvQuery {
        right,
        forward: f_open,
        strike: k_open,
        tau_eff,
        target,
        sigma_max: p.sigma_max,
    };
    match iv::implied_with(&query, p.tol_v, p.n_max) {
        Ok(sigma) => Ok(round(sigma, p.iv_dp)),
        Err(IvError::AboveCap) => Err(Failure::AboveCap),
        Err(IvError::NoConvergence) => Err(Failure::NoConvergence),
        // InvalidInput and OutOfRange: a target or a value the solver
        // cannot take, which the bounds above should have excluded; it is
        // counted with them, as an observation the strike does not get.
        Err(_) => Err(Failure::Bounds),
    }
}

/// The smoothing state of one strike (ECON 6.6.2): empty at listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrikeVol {
    /// The smoothed volatility, if any observation came.
    pub s: Option<Decimal>,
    /// The instant of the last observation.
    pub t_last: SimTime,
}

impl Default for StrikeVol {
    fn default() -> Self {
        Self {
            s: None,
            t_last: SimTime(0),
        }
    }
}

impl StrikeVol {
    /// Takes an observation at `t`: the first as is, then the EMA with
    /// `alpha`, rounded to `dp` after each update.
    pub fn update(&mut self, obs: Decimal, t: SimTime, alpha: Decimal, dp: u32) {
        let next = match self.s {
            None => obs,
            Some(s) => s + alpha * (obs - s),
        };
        self.s = Some(round(next, dp));
        self.t_last = t;
    }

    /// The smoothed value if usable at `t`.
    #[must_use]
    pub fn usable(&self, t: SimTime, max_age: SimDuration) -> Option<Decimal> {
        let s = self.s?;
        let age = t.since(self.t_last)?;
        (age <= max_age).then_some(s)
    }
}

/// One node of a surface: `k = ln(K / F_A)` and `w = S^2 * tau_eff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    /// Log-moneyness.
    pub k: Decimal,
    /// Total variance.
    pub w: Decimal,
}

/// `ln` in `Decimal`, as the `fundamental` source takes it.
fn ln(x: Decimal) -> Option<Decimal> {
    x.checked_ln() // f64-gate: decimal
}

/// The nodes of the usable strikes, in increasing strike (ECON 6.6.3), or
/// `None` without a quorum.
#[must_use]
pub fn nodes(
    usable: &[(Decimal, Decimal)],
    f_a: Decimal,
    tau_eff: Decimal,
    min_strikes: u32,
) -> Option<Vec<Node>> {
    let below = usable.iter().any(|(k, _)| *k < f_a);
    let above = usable.iter().any(|(k, _)| *k >= f_a);
    if (usable.len() as u64) < u64::from(min_strikes) || !below || !above {
        return None;
    }
    usable
        .iter()
        .map(|(strike, s)| {
            Some(Node {
                k: ln(strike.checked_div(f_a)?)?,
                w: s.checked_mul(*s)?.checked_mul(tau_eff)?,
            })
        })
        .collect()
}

/// `w(k)`: linear between nodes, flat beyond the outermost ones.
#[must_use]
pub fn total_variance(nodes: &[Node], k: Decimal) -> Option<Decimal> {
    let first = nodes.first()?;
    let last = nodes.last()?;
    if k <= first.k {
        return Some(first.w);
    }
    if k >= last.k {
        return Some(last.w);
    }
    nodes.windows(2).find_map(|pair| {
        let (a, b) = (pair[0], pair[1]);
        (a.k <= k && k <= b.k).then(|| {
            let span = b.k - a.k;
            a.w + (b.w - a.w) * (k - a.k) / span
        })
    })
}

/// `sigma_mark(K) = sqrt(w(k) / tau_eff)`, rounded to `dp` (ECON 6.6.3).
#[must_use]
pub fn sigma_at(
    nodes: &[Node],
    strike: Decimal,
    f_a: Decimal,
    tau_eff: Decimal,
    dp: u32,
) -> Option<Decimal> {
    let k = ln(strike.checked_div(f_a)?)?;
    let w = total_variance(nodes, k)?;
    let ratio = w.checked_div(tau_eff)?;
    Some(round(ratio.sqrt()?, dp)) // f64-gate: decimal
}

/// The ECON 6.6.4 checks 1 to 3 on the listed grid: undiscounted calls by
/// the core `b76`, then slopes in `K'` and their order. `grid` is
/// `(K', sigma_mark)` in increasing strike.
///
/// # Errors
///
/// The first failing check.
pub fn check_strikes(
    f_open: Decimal,
    grid: &[(Decimal, Decimal)],
    tau_eff: Decimal,
    arb_tol: Decimal,
) -> Result<(), Fallback> {
    let eps = arb_tol * f_open;
    let calls: Vec<Decimal> = grid
        .iter()
        .map(|(k, s)| b76::prices(f_open, *k, *s, tau_eff).map(|(c, _)| c))
        .collect::<Result<_, _>>()
        .map_err(|_| Fallback::Arithmetic)?;
    let mut slopes = Vec::with_capacity(grid.len());
    for (l, pair) in grid.windows(2).enumerate() {
        let index = u32::try_from(l).unwrap_or(u32::MAX);
        let dk = pair[1].0 - pair[0].0;
        let s = (calls[l + 1] - calls[l])
            .checked_div(dk)
            .ok_or(Fallback::Slope(index))?;
        if s < -Decimal::ONE - eps || s > eps {
            return Err(Fallback::Slope(index));
        }
        slopes.push(s);
    }
    for (l, pair) in slopes.windows(2).enumerate() {
        if pair[0] > pair[1] + eps {
            return Err(Fallback::Butterfly(u32::try_from(l).unwrap_or(u32::MAX)));
        }
    }
    Ok(())
}

/// The ECON 6.6.4 calendar check between the previous accepted expiry's
/// nodes and these: at every node of either inside both ranges,
/// `w_T(k) >= w_Tp(k) - eps_w`.
///
/// # Errors
///
/// [`Fallback::Calendar`] with the index of the failing node.
pub fn check_calendar(previous: &[Node], this: &[Node], eps_w: Decimal) -> Result<(), Fallback> {
    let (Some(pf), Some(pl), Some(tf), Some(tl)) =
        (previous.first(), previous.last(), this.first(), this.last())
    else {
        return Ok(());
    };
    let lo = pf.k.max(tf.k);
    let hi = pl.k.min(tl.k);
    let mut ks: Vec<Decimal> = previous.iter().chain(this).map(|n| n.k).collect();
    ks.sort();
    ks.dedup();
    for (i, k) in ks.into_iter().filter(|k| lo <= *k && *k <= hi).enumerate() {
        let (Some(wp), Some(wt)) = (total_variance(previous, k), total_variance(this, k)) else {
            continue;
        };
        if wt < wp - eps_w {
            return Err(Fallback::Calendar(u32::try_from(i).unwrap_or(u32::MAX)));
        }
    }
    Ok(())
}
