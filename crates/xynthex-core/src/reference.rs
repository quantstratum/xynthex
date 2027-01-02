//! Reference prices (XM2-09): the index (ECON 4), the TWAP fixings (ECON 7),
//! the spot, futures and perpetual marks (ECON 5), the option marks (ECON 6,
//! XM2-10) and the seed mark at listing (ECON 5.1).
//!
//! Every value is computed in `Decimal` and rounded
//! once at publication, half to even (ECON 2.2 rule 3). Later steps read the
//! published index and fixings, never an unrounded intermediate.
//!
//! The caller runs the steps in the CORE 2.2 order at each instant:
//! [`ReferenceEngine::update_index`] (2.1), [`ReferenceEngine::fix`] (2.2),
//! [`ReferenceEngine::marks`] (2.3) and [`ReferenceEngine::list`] (2.7).

use crate::book_vol::{
    BookVolParams, Failure, Fallback, Node, StrikeVol, VolBranch, VolEvent, VolSource,
    check_calendar, check_strikes, nodes, observe, sigma_at,
};
use crate::orders::Side;
use crate::router::{Book, ImpactError, Router};
use rust_decimal::{MathematicalOps, RoundingStrategy};
use std::collections::BTreeMap;
use xynthex_kernels::b76;
use xynthex_types::{
    Decimal, Exact, Factor, InstrumentId, InstrumentKind, Lots, OptionRight, PublicationDecimals,
    PublishedValue, SimDuration, SimTime, Ticks, ValidatedSpec, publish_mean,
};

/// `ln 2`, to 27 decimals.
const LN_2: Decimal = Decimal::from_parts(0x2aa5_d6f9, 0xf365_5180, 0x023d_5b9f, false, 27);

/// Nanoseconds in a 365-day year (CORE 3.1).
const NS_PER_YEAR: u64 = 31_536_000_000_000_000;

/// Tolerance of the software `exp`, far below every published decimal.
const EXP_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 20);

/// Why a reference step failed. It halts the run (ECON 2.2 rule 5).
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ReferenceError {
    /// Checked arithmetic overflowed or a rounding helper failed.
    #[error("arithmetic failed in {0}")]
    Arithmetic(&'static str),
    /// A parameter is out of its domain.
    #[error("invalid reference parameter: {0}")]
    InvalidParam(&'static str),
    /// A sample instant had no fixing, or came twice.
    #[error("fixing {got} of expiry {expiry} out of order, expected {expected}")]
    FixingOrder {
        /// The expiry.
        expiry: SimTime,
        /// The sample number at this instant.
        got: u64,
        /// The next sample number.
        expected: u64,
    },
    /// A book query failed.
    #[error("the book of {0} refused a query")]
    Book(InstrumentId),
}

type Result<T> = std::result::Result<T, ReferenceError>;

/// Where the index comes from (ECON 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexSource {
    /// `I_t = S_t`.
    Fundamental,
    /// The spot book mid, stale when a side is missing or the spread is wide.
    SpotBook {
        /// The spot instrument.
        spot: InstrumentId,
        /// Widest spread, in bps of the previous index. Default 50.
        max_spread_bps: Decimal,
        /// Largest move per update, in bps of the previous index.
        max_move_bps: Option<Decimal>,
    },
}

/// The run parameters of reference prices (ECON 4, 5, 7, 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReferenceParams {
    /// Published decimals.
    pub decimals: PublicationDecimals,
    /// The index source.
    pub source: IndexSource,
    /// `S_0`, positive.
    pub initial_index: Decimal,
    /// Index update interval. Default 1 s.
    pub index_interval: SimDuration,
    /// Mark interval. Default 1 s.
    pub mark_interval: SimDuration,
    /// `option_mark_interval` (ECON 5): option marks are published at the
    /// mark events whose instant is a multiple of it on the simulated
    /// clock; between them the last option marks stand. A positive multiple
    /// of `mark_interval`. Default 1 s, equal to the mark interval.
    pub option_mark_interval: SimDuration,
    /// Fixing interval `delta`. Default 1 s.
    pub fixing_interval: SimDuration,
    /// USDC rate `r`.
    pub r: Decimal,
    /// Carry yield `q`.
    pub q: Decimal,
    /// Widest spread of a valid book, in bps of `I_t`. Default 100.
    pub mark_max_spread_bps: Decimal,
    /// Impact quantity. Default 10 lots.
    pub impact_qty: Lots,
    /// EMA half-life `h`. Default 5 min.
    pub half_life: SimDuration,
    /// Future basis clamp, as a fraction of `I_t`. Default 0.05.
    pub fut_max_basis: Decimal,
    /// Perpetual basis clamp, as a fraction of `I_t`. Default 0.03.
    pub perp_max_basis: Decimal,
    /// The mark volatility surface.
    pub vol: VolSurface,
    /// `option_mark.vol_source` (ECON 6.6): `fundamental` by default, or the
    /// `book` surface with its parameters (XM3-09).
    pub vol_source: VolSource,
}

/// The `fundamental` mark volatility (ECON 6.6):
/// `sigma_atm * clamp(1 + a * k + c * k^2, f_min, f_max)`, with
/// `k = ln(K / F_A)` and `sigma_atm = sigma_base * (tau / tau_ref)^beta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolSurface {
    /// The fundamental's volatility state, not negative.
    pub sigma_base: Decimal,
    /// Skew. Default -0.1.
    pub a: Decimal,
    /// Curvature. Default 0.5.
    pub c: Decimal,
    /// Lower factor. Default 0.5.
    pub f_min: Decimal,
    /// Upper factor. Default 3.
    pub f_max: Decimal,
    /// `tau_ref`, positive. Default 30 days.
    pub tau_ref: SimDuration,
    /// Term exponent. Default 0.
    pub beta: Decimal,
}

/// The branch a published mark took, recorded with it (ECON 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkBranch {
    /// Spot: the index.
    Index,
    /// No valid sample yet: the model forward, or the index for a perpetual.
    Model,
    /// The model value plus the smoothed basis.
    Basis,
    /// A future with no open sample: `A_T`.
    Settled,
    /// The seed at listing (ECON 5.1).
    Seed,
    /// An option with no open sample: the discounted payoff on `A_T`.
    OptionSettled,
    /// An option with `F' <= 0`: the zero-volatility limit on `F_A`.
    OptionNoForward,
    /// An option with `F' > 0` and `K' <= 0`: certainly in the money.
    OptionCertain,
    /// An option priced by Black-76.
    OptionBlack76,
}

/// Which rule gave an option's mark forward (ECON 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardRule {
    /// Rule 1: the same-expiry future's mark.
    SameExpiry,
    /// Rule 2: interpolation between listed futures.
    Interpolated {
        /// Open samples past the last knot, on the declared carry.
        fallback_samples: u64,
        /// Futures left out because their open-part forward is not positive.
        excluded: u64,
        /// `T_last`: the expiry of the future behind the last valid knot.
        t_last: SimTime,
    },
    /// Rule 3: the index plus the declared carry.
    Carry {
        /// Futures left out because their open-part forward is not positive.
        excluded: u64,
    },
}

/// The forward of an option mark, recorded with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkForward {
    /// The published `F_A`.
    pub value: Decimal,
    /// The rule.
    pub rule: ForwardRule,
}

/// One published mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkEvent {
    /// The instrument.
    pub instrument: InstrumentId,
    /// The instant.
    pub t: SimTime,
    /// The mark.
    pub value: Decimal,
    /// How it was computed.
    pub branch: MarkBranch,
    /// An option's forward.
    pub forward: Option<MarkForward>,
}

/// One published index update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexEvent {
    /// The instant.
    pub t: SimTime,
    /// `I_t`.
    pub value: Decimal,
    /// True if the spot book gave no usable mid and the value did not change.
    pub stale: bool,
    /// Stale updates so far.
    pub stale_count: u64,
}

/// One recorded fixing `(T, k, I(s_k))` (ECON 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fixing {
    /// The expiry.
    pub expiry: SimTime,
    /// The sample number, from 1.
    pub k: u64,
    /// The published index at `s_k`.
    pub value: Decimal,
}

fn dec(value: u64) -> Decimal {
    Decimal::from(value)
}

fn checked(value: Option<Decimal>, op: &'static str) -> Result<Decimal> {
    value.ok_or(ReferenceError::Arithmetic(op))
}

fn round(value: Decimal, dp: u32) -> Decimal {
    value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

/// A tick count as a `Decimal`; above its 96 bits it is an error, not a panic.
fn ticks_decimal(ticks: Ticks) -> Result<Decimal> {
    i128::try_from(ticks.0)
        .ok()
        .and_then(|value| Decimal::try_from_i128_with_scale(value, 0).ok())
        .ok_or(ReferenceError::Arithmetic("ticks"))
}

/// `tau(t, u)`: ACT/365F (CORE 3.1).
fn tau(t: SimTime, u: SimTime) -> Result<Decimal> {
    let ns = u
        .since(t)
        .ok_or(ReferenceError::Arithmetic("tau before t"))?;
    checked(dec(ns.0).checked_div(dec(NS_PER_YEAR)), "tau")
}

/// `exp`, in software `Decimal` arithmetic (ECON 2.3).
fn exp(x: Decimal) -> Result<Decimal> {
    checked(x.checked_exp_with_tolerance(EXP_TOLERANCE), "exp") // f64-gate: decimal
}

/// `alpha = 1 - 2^(-mark_interval / h)` (ECON 5), computed once at load.
fn ema_alpha(mark_interval: SimDuration, half_life: SimDuration) -> Result<Decimal> {
    if half_life.0 == 0 {
        return Err(ReferenceError::InvalidParam("half_life"));
    }
    let ratio = checked(dec(mark_interval.0).checked_div(dec(half_life.0)), "alpha")?;
    let power = exp(-checked(ratio.checked_mul(LN_2), "alpha")?)?;
    checked(Decimal::ONE.checked_sub(power), "alpha")
}

/// `y(u)`, piecewise linear from `(0, 0)` through `knots`, for `u` up to the
/// last knot.
fn interpolate(knots: &[Knot], u: Decimal) -> Result<Decimal> {
    let (mut u0, mut y0) = (Decimal::ZERO, Decimal::ZERO);
    for knot in knots {
        if u <= knot.u {
            let span = checked(knot.u.checked_sub(u0), "interpolation")?;
            if span.is_zero() {
                return Ok(knot.y);
            }
            let rise = checked(knot.y.checked_sub(y0), "interpolation")?;
            let over = checked(u.checked_sub(u0), "interpolation")?;
            return checked(
                rise.checked_mul(over)
                    .and_then(|v| v.checked_div(span))
                    .and_then(|v| y0.checked_add(v)),
                "interpolation",
            );
        }
        (u0, y0) = (knot.u, knot.y);
    }
    Err(ReferenceError::Arithmetic(
        "interpolation past the last knot",
    ))
}

/// The samples of a settlement window fixed by earlier runs (ADR 0025
/// addendum): a window that opened before the run's start keeps its full
/// extent, and the run starts it from what the runs before it fixed,
/// recorded in its manifest. `start + count * delta` is the run's start,
/// so the run fixes sample `count + 1` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CarriedFixings {
    /// The expiry `T`.
    pub expiry: SimTime,
    /// The window's start, `T - W`, or later when the first run that fixed
    /// it started inside it.
    pub start: SimTime,
    /// The samples fixed before the run, positive in a run's
    /// configuration.
    pub count: u64,
    /// Their exact sum.
    pub sum: Decimal,
}

/// The TWAP window of one expiry and its fixed samples (ECON 6.1, 7).
#[derive(Debug, Clone)]
pub struct Fixings {
    expiry: SimTime,
    start: SimTime,
    delta: SimDuration,
    n: u64,
    fixed: Vec<Decimal>,
    /// The samples fixed by earlier runs, `(count, exact sum)`, before
    /// `fixed`: configuration (the run's [`CarriedFixings`]), so the
    /// checkpoint leaves them out and a restore sets them again.
    carried: (u64, Decimal),
}

impl Fixings {
    fn new(
        expiry: SimTime,
        window: SimDuration,
        delta: SimDuration,
        index: SimDuration,
    ) -> Result<Self> {
        if delta.0 == 0 || window.0 == 0 || !window.0.is_multiple_of(delta.0) {
            return Err(ReferenceError::InvalidParam("W / delta must be an integer"));
        }
        if index.0 == 0 || !delta.0.is_multiple_of(index.0) {
            return Err(ReferenceError::InvalidParam(
                "delta must be a multiple of the index interval",
            ));
        }
        let start = SimTime(
            expiry
                .0
                .checked_sub(window.0)
                .ok_or(ReferenceError::InvalidParam("window before the epoch"))?,
        );
        Ok(Self {
            expiry,
            start,
            delta,
            n: window.0 / delta.0,
            fixed: Vec::new(),
            carried: (0, Decimal::ZERO),
        })
    }

    /// Starts the window from the samples earlier runs fixed: `carried`
    /// must have this window's expiry and start, and leave at least one
    /// sample open.
    fn with_carried(mut self, carried: &CarriedFixings) -> Result<Self> {
        if carried.expiry != self.expiry
            || carried.start != self.start
            || carried.count == 0
            || carried.count >= self.n
            || !self.fixed.is_empty()
        {
            return Err(ReferenceError::InvalidParam("carried fixings"));
        }
        self.carried = (carried.count, carried.sum);
        Ok(self)
    }

    /// The fixed samples of this run, in order; the samples fixed by
    /// earlier runs are [`Fixings::carried`].
    #[must_use]
    pub fn fixed(&self) -> &[Decimal] {
        &self.fixed
    }

    /// The samples fixed by earlier runs (ADR 0025 addendum): their count
    /// and exact sum; `(0, 0)` for a window the run opened.
    #[must_use]
    pub const fn carried(&self) -> (u64, Decimal) {
        self.carried
    }

    /// The expiry `T`.
    #[must_use]
    pub const fn expiry(&self) -> SimTime {
        self.expiry
    }

    /// The window's start: `T - W`, the first sample one `delta` after it.
    #[must_use]
    pub const fn start(&self) -> SimTime {
        self.start
    }

    /// The exact sum of every fixed sample, carried ones included: what
    /// the next run carries (ADR 0025 addendum).
    ///
    /// # Errors
    ///
    /// [`ReferenceError::Arithmetic`] when no `Decimal` holds it exactly.
    pub fn exact_sum(&self) -> Result<Decimal> {
        self.exact()?
            .to_decimal("sum of fixings")
            .map_err(|_| ReferenceError::Arithmetic("sum of fixings"))
    }

    /// The exact sum of the fixed samples, the carried sum as one term.
    fn exact(&self) -> Result<Exact> {
        let mut terms: Vec<[Factor; 1]> = Vec::with_capacity(self.fixed.len() + 1);
        if self.carried.0 > 0 {
            terms.push([Factor::Dec(self.carried.1)]);
        }
        terms.extend(self.fixed.iter().map(|v| [Factor::Dec(*v)]));
        let refs: Vec<&[Factor]> = terms.iter().map(<[Factor; 1]>::as_slice).collect();
        Exact::sum_of_products(&refs, "A_T").map_err(|_| ReferenceError::Arithmetic("A_T"))
    }

    /// `N`.
    #[must_use]
    pub const fn samples(&self) -> u64 {
        self.n
    }

    /// `j`, the samples fixed so far, by this run and the runs before it.
    #[must_use]
    pub fn fixed_count(&self) -> u64 {
        u64::try_from(self.fixed.len())
            .unwrap_or(u64::MAX)
            .saturating_add(self.carried.0)
    }

    /// `m = N - j`.
    #[must_use]
    pub fn open_count(&self) -> u64 {
        self.n.saturating_sub(self.fixed_count())
    }

    /// The sample number at `t`, if `t` is a sample instant of `(T - W, T]`.
    fn sample_at(&self, t: SimTime) -> Option<u64> {
        let since = t.since(self.start)?;
        (since.0 > 0 && t <= self.expiry && since.0.is_multiple_of(self.delta.0))
            .then_some(since.0 / self.delta.0)
    }

    fn sum_fixed(&self) -> Result<Decimal> {
        self.fixed.iter().try_fold(self.carried.1, |sum, value| {
            checked(sum.checked_add(*value), "sum of fixings")
        })
    }

    /// `A_T`, once every sample is fixed: the exact sum over `N`, rounded once.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::Arithmetic`].
    pub fn settlement(&self, decimals: &PublicationDecimals) -> Result<Option<Decimal>> {
        if self.open_count() > 0 {
            return Ok(None);
        }
        let sum = self.exact()?;
        publish_mean(
            &sum,
            u128::from(self.n),
            PublishedValue::SettlementPrice,
            decimals,
        )
        .map(Some)
        .map_err(|_| ReferenceError::Arithmetic("A_T"))
    }

    /// `s_k`.
    fn sample_instant(&self, k: u64) -> Result<SimTime> {
        self.delta
            .0
            .checked_mul(k)
            .and_then(|offset| self.start.0.checked_add(offset))
            .map(SimTime)
            .ok_or(ReferenceError::Arithmetic("sample instant"))
    }

    /// `tau(t, s_k)` of the open samples, in ascending `k`.
    fn open_taus(&self, t: SimTime) -> Result<Vec<Decimal>> {
        ((self.fixed_count() + 1)..=self.n)
            .map(|k| tau(t, self.sample_instant(k)?))
            .collect()
    }

    /// `tau_eff = (1/m^2) * sum_{i,k} min(u_i, u_k)` (ECON 6.5). With the
    /// `u` ascending, `u_i` is the minimum of `2 * (m - i) + 1` ordered pairs
    /// (`i` from 1), so this needs one pass.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::Arithmetic`].
    pub fn tau_eff(&self, t: SimTime) -> Result<Decimal> {
        let taus = self.open_taus(t)?;
        let m = dec(u64::try_from(taus.len()).unwrap_or(u64::MAX));
        let mut sum = Decimal::ZERO;
        let mut pairs = checked(
            m.checked_mul(dec(2))
                .and_then(|v| v.checked_sub(Decimal::ONE)),
            "tau_eff",
        )?;
        for u in taus {
            sum = checked(
                u.checked_mul(pairs).and_then(|v| sum.checked_add(v)),
                "tau_eff",
            )?;
            pairs = checked(pairs.checked_sub(dec(2)), "tau_eff")?;
        }
        checked(
            m.checked_mul(m).and_then(|m2| sum.checked_div(m2)),
            "tau_eff",
        )
    }

    /// The open-part forward `(N * F - sum fixed) / m`, for `m > 0`.
    fn open_part(&self, value: Decimal) -> Result<Decimal> {
        let whole = checked(dec(self.n).checked_mul(value), "open part")?;
        let open = checked(whole.checked_sub(self.sum_fixed()?), "open part")?;
        checked(open.checked_div(dec(self.open_count())), "open part")
    }

    /// `F_model(t, T)` (ECON 6.4), unrounded: rule 3 with the fixings.
    fn f_model(&self, t: SimTime, index: Decimal, carry: Decimal) -> Result<Decimal> {
        self.f_model_from(t, index, carry, &mut Vec::new())
    }

    /// [`Self::f_model`], with the growths of the last call for this window
    /// at the same `carry`. `exp(carry * tau)` depends on the distance to
    /// the sample alone, and a step of one sample interval finds every
    /// distance but one where the last step had the next sample's: only the
    /// distances not in `growths` are computed. It leaves those of this call.
    fn f_model_from(
        &self,
        t: SimTime,
        index: Decimal,
        carry: Decimal,
        growths: &mut Vec<(u64, Decimal)>,
    ) -> Result<Decimal> {
        // Ascending distances, in the last call and in this one.
        let mut last = std::mem::take(growths).into_iter().peekable();
        let mut sum = self.sum_fixed()?;
        for k in (self.fixed_count() + 1)..=self.n {
            let offset = self
                .delta
                .0
                .checked_mul(k)
                .ok_or(ReferenceError::Arithmetic("sample instant"))?;
            let s_k = SimTime(
                self.start
                    .0
                    .checked_add(offset)
                    .ok_or(ReferenceError::Arithmetic("sample instant"))?,
            );
            let distance = s_k
                .since(t)
                .ok_or(ReferenceError::Arithmetic("tau before t"))?
                .0;
            while last.next_if(|(d, _)| *d < distance).is_some() {}
            let growth = match last.next_if(|(d, _)| *d == distance) {
                Some((_, kept)) => kept,
                None => exp(checked(carry.checked_mul(tau(t, s_k)?), "carry")?)?,
            };
            growths.push((distance, growth));
            let sample = checked(index.checked_mul(growth), "forward sample")?;
            sum = checked(sum.checked_add(sample), "forward sum")?;
        }
        checked(sum.checked_div(dec(self.n)), "forward mean")
    }
}

/// How the mark of a future follows its book, when it is not as the perpetual
/// does (ADR 0035).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FuturesBasis {
    /// The half life of the average.
    pub half_life: SimDuration,
    /// The furthest the average goes from the model forward, as a fraction of
    /// the index.
    pub max: Decimal,
    /// The most it moves at one mark, as a fraction of the index.
    pub max_step: Decimal,
}

/// A smoothed basis: an EMA over valid samples (ECON 5).
#[derive(Debug, Clone, Copy, Default)]
struct Basis {
    value: Decimal,
    sampled: bool,
}

impl Basis {
    /// One step, of at most `max_step * index` if there is one, then the clamp
    /// to `max_basis * index`. An invalid sample
    /// (`None`) leaves it unchanged.
    fn update(
        &mut self,
        x: Option<Decimal>,
        alpha: Decimal,
        max_basis: Decimal,
        max_step: Option<Decimal>,
        index: Decimal,
    ) -> Result<()> {
        let Some(x) = x else {
            return Ok(());
        };
        let away = checked(x.checked_sub(self.value), "basis")?;
        let mut step = checked(alpha.checked_mul(away), "basis")?;
        if let Some(most) = max_step {
            let most = checked(most.checked_mul(index), "basis step")?;
            step = step.max(-most).min(most);
        }
        let next = checked(self.value.checked_add(step), "basis")?;
        let bound = checked(max_basis.checked_mul(index), "basis clamp")?;
        self.value = next.max(-bound).min(bound);
        self.sampled = true;
        Ok(())
    }
}

/// The impact mid of a valid book (ECON 5), in price units, or `None`.
fn impact_mid(
    book: &Book,
    spec: &ValidatedSpec,
    index: Decimal,
    params: &ReferenceParams,
    id: InstrumentId,
) -> Result<Option<Decimal>> {
    let (Some(bid), Some(ask)) = (book.best_bid(), book.best_ask()) else {
        return Ok(None);
    };
    let tick = spec.spec().tick;
    let to_price = |ticks: Decimal| checked(ticks.checked_mul(tick), "tick price");
    let (bid, ask) = (
        to_price(ticks_decimal(bid)?)?,
        to_price(ticks_decimal(ask)?)?,
    );
    let spread = checked(ask.checked_sub(bid), "spread")?;
    let scaled = checked(spread.checked_mul(dec(10_000)), "spread")?;
    let limit = checked(params.mark_max_spread_bps.checked_mul(index), "spread")?;
    if scaled > limit {
        return Ok(None);
    }
    let impact = |side| {
        book.impact_ticks(side, params.impact_qty)
            .map_err(|error| match error {
                ImpactError::Book(_) => ReferenceError::Book(id),
                ImpactError::Overflow => ReferenceError::Arithmetic("impact price"),
            })
    };
    // A market sell hits the bids (IBP), a market buy the asks (IAP).
    let (Some(ibp), Some(iap)) = (impact(Side::Sell)?, impact(Side::Buy)?) else {
        return Ok(None);
    };
    let sum = checked(ibp.checked_add(iap), "impact mid")?;
    let mid = checked(sum.checked_div(dec(2)), "impact mid")?;
    to_price(mid).map(Some)
}

#[derive(Debug, Clone)]
struct FutureState {
    expiry: SimTime,
    basis: Basis,
}

/// The reference state of a run.
#[derive(Debug, Clone)]
pub struct ReferenceEngine {
    params: ReferenceParams,
    alpha: Decimal,
    /// The weight of a sample in the basis average of a future, its clamp and
    /// its largest step.
    alpha_futures: Decimal,
    futures_max: Decimal,
    futures_step: Option<Decimal>,
    index: Decimal,
    stale_count: u64,
    fixings: BTreeMap<SimTime, Fixings>,
    spot: Vec<InstrumentId>,
    futures: BTreeMap<InstrumentId, FutureState>,
    perps: BTreeMap<InstrumentId, Basis>,
    /// The last published mark of each future.
    future_marks: BTreeMap<InstrumentId, Decimal>,
    options: BTreeMap<InstrumentId, OptionState>,
    /// The forwards of the last mark event, by ascending expiry.
    forwards: Vec<(SimTime, MarkForward)>,
    /// Under `book`: the smoothing state per `(expiry, strike)`.
    strike_vols: BTreeMap<(SimTime, Decimal), StrikeVol>,
    /// Under `book`: the marked volatility per strike of every expiry whose
    /// surface passed at the last option mark event.
    book_sigmas: BTreeMap<(SimTime, Decimal), Decimal>,
    /// Under `book`: the records of the last option mark event.
    vol_events: Vec<VolEvent>,
    /// `alpha_v` (ECON 6.6.2), at load.
    alpha_v: Decimal,
    /// The samples earlier runs fixed, by expiry (ADR 0025 addendum):
    /// configuration, set before the listing of `t_0`.
    carried: BTreeMap<SimTime, CarriedFixings>,
    /// The growths of each future's last mark ([`Fixings::f_model_from`]):
    /// derived, so a checkpoint leaves them out.
    growths: BTreeMap<InstrumentId, Vec<(u64, Decimal)>>,
}

#[derive(Debug, Clone, Copy)]
struct OptionState {
    expiry: SimTime,
    strike: Decimal,
    right: OptionRight,
}

/// A knot of the carry curve (ECON 6.3 rule 2).
#[derive(Debug, Clone, Copy)]
struct Knot {
    u: Decimal,
    y: Decimal,
    expiry: SimTime,
}

// The carried samples are configuration: left out, as before they existed,
// and set again from the engine's carried fixings on a restore.
impl crate::checkpoint::codec::Ck for Fixings {
    fn put(&self, out: &mut Vec<u8>) -> crate::checkpoint::codec::R<()> {
        self.expiry.put(out)?;
        self.start.put(out)?;
        self.delta.put(out)?;
        self.n.put(out)?;
        self.fixed.put(out)
    }
    fn get(d: &mut xynthex_types::xenc::Decoder<'_>) -> crate::checkpoint::codec::R<Self> {
        use crate::checkpoint::codec::Ck;
        Ok(Self {
            expiry: Ck::get(d)?,
            start: Ck::get(d)?,
            delta: Ck::get(d)?,
            n: Ck::get(d)?,
            fixed: Ck::get(d)?,
            carried: (0, Decimal::ZERO),
        })
    }
}
crate::checkpoint::codec::ck_struct!(Basis { value, sampled });
crate::checkpoint::codec::ck_struct!(FutureState { expiry, basis });
crate::checkpoint::codec::ck_struct!(OptionState {
    expiry,
    strike,
    right
});

impl ReferenceEngine {
    /// Every instrument the engine follows (a restored engine is checked
    /// against the listing).
    pub(crate) fn instruments(&self) -> impl Iterator<Item = InstrumentId> + '_ {
        self.spot
            .iter()
            .copied()
            .chain(self.futures.keys().copied())
            .chain(self.perps.keys().copied())
            .chain(self.future_marks.keys().copied())
            .chain(self.options.keys().copied())
    }

    /// Appends the class A state (`docs/design/checkpoint.md`): the index and its stale count, the fixings, the listed
    /// instruments with their basis state, the future marks, the strike
    /// volatilities, and the records of the last mark event. The
    /// parameters, `alpha`, the basis rule of the futures and `alpha_v` are
    /// configuration.
    pub(crate) fn put_state(&self, out: &mut Vec<u8>) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::Ck;
        // Every field, named: a new one breaks the build here until it is
        // classed (`docs/design/checkpoint.md` 1).
        let Self {
            params: _,
            alpha: _,
            alpha_futures: _,
            futures_max: _,
            futures_step: _,
            index,
            stale_count,
            fixings,
            spot,
            futures,
            perps,
            future_marks,
            options,
            forwards,
            strike_vols,
            book_sigmas,
            vol_events,
            alpha_v: _,
            carried: _,
            // Class B: each growth is a function of its distance.
            growths: _,
        } = self;
        index.put(out)?;
        stale_count.put(out)?;
        fixings.put(out)?;
        spot.put(out)?;
        futures.put(out)?;
        perps.put(out)?;
        future_marks.put(out)?;
        options.put(out)?;
        forwards.put(out)?;
        strike_vols.put(out)?;
        book_sigmas.put(out)?;
        vol_events.put(out)
    }

    /// Restores [`Self::put_state`] over an engine built from the same
    /// parameters.
    pub(crate) fn get_state(
        &mut self,
        d: &mut xynthex_types::xenc::Decoder<'_>,
    ) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::Ck;
        self.index = Ck::get(d)?;
        self.stale_count = Ck::get(d)?;
        self.fixings = Ck::get(d)?;
        for (expiry, window) in &mut self.fixings {
            if let Some(c) = self.carried.get(expiry) {
                window.carried = (c.count, c.sum);
            }
        }
        self.spot = Ck::get(d)?;
        self.futures = Ck::get(d)?;
        self.perps = Ck::get(d)?;
        self.future_marks = Ck::get(d)?;
        self.options = Ck::get(d)?;
        self.forwards = Ck::get(d)?;
        self.strike_vols = Ck::get(d)?;
        self.book_sigmas = Ck::get(d)?;
        self.vol_events = Ck::get(d)?;
        Ok(())
    }

    /// An engine at `I_{t_0} = S_0`.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for a parameter out of its domain.
    pub fn new(params: ReferenceParams) -> Result<Self> {
        params
            .decimals
            .validate()
            .map_err(|_| ReferenceError::InvalidParam("decimals"))?;
        if params.initial_index <= Decimal::ZERO {
            return Err(ReferenceError::InvalidParam("initial_index"));
        }
        if params.impact_qty.0 == 0 {
            return Err(ReferenceError::InvalidParam("impact_qty"));
        }
        let vol = params.vol;
        if vol.sigma_base < Decimal::ZERO || vol.tau_ref.0 == 0 {
            return Err(ReferenceError::InvalidParam("vol surface"));
        }
        if vol.f_min <= Decimal::ZERO || vol.f_max < vol.f_min {
            return Err(ReferenceError::InvalidParam("vol factor bounds"));
        }
        if params.mark_interval.0 == 0 {
            return Err(ReferenceError::InvalidParam("mark_interval"));
        }
        if params.option_mark_interval.0 == 0
            || !params
                .option_mark_interval
                .0
                .is_multiple_of(params.mark_interval.0)
        {
            return Err(ReferenceError::InvalidParam("option_mark_interval"));
        }
        for value in [
            params.fut_max_basis,
            params.perp_max_basis,
            params.mark_max_spread_bps,
        ] {
            if value < Decimal::ZERO {
                return Err(ReferenceError::InvalidParam("a limit is negative"));
            }
        }
        let alpha_v = match params.vol_source {
            VolSource::Fundamental => Decimal::ZERO,
            VolSource::Book(b) => {
                b.validate(params.option_mark_interval)
                    .map_err(ReferenceError::InvalidParam)?;
                ema_alpha(params.option_mark_interval, b.half_life)?
            }
        };
        let alpha = ema_alpha(params.mark_interval, params.half_life)?;
        Ok(Self {
            params,
            alpha_v,
            strike_vols: BTreeMap::new(),
            book_sigmas: BTreeMap::new(),
            vol_events: Vec::new(),
            alpha,
            alpha_futures: alpha,
            futures_max: params.fut_max_basis,
            futures_step: None,
            index: round(params.initial_index, params.decimals.index),
            stale_count: 0,
            forwards: Vec::new(),
            fixings: BTreeMap::new(),
            spot: Vec::new(),
            futures: BTreeMap::new(),
            perps: BTreeMap::new(),
            future_marks: BTreeMap::new(),
            options: BTreeMap::new(),
            carried: BTreeMap::new(),
            growths: BTreeMap::new(),
        })
    }

    /// The same engine with its own basis rule for the futures; the perpetual
    /// keeps that of the parameters, which is also that of the futures without
    /// this. Configuration, set before any input.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for a half life of zero, or a limit
    /// that is not above zero.
    pub fn with_futures_basis(mut self, rule: FuturesBasis) -> Result<Self> {
        if rule.half_life.0 == 0 || rule.max <= Decimal::ZERO || rule.max_step <= Decimal::ZERO {
            return Err(ReferenceError::InvalidParam("futures basis"));
        }
        self.alpha_futures = ema_alpha(self.params.mark_interval, rule.half_life)?;
        self.futures_max = rule.max;
        self.futures_step = Some(rule.max_step);
        Ok(self)
    }

    /// The samples earlier runs fixed in the windows of expiries the run
    /// lists at `t_0` (ADR 0025 addendum): each window is listed with its
    /// start and starts from them. Configuration, set before any input.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for two entries of one expiry, a
    /// count of zero, or a start not before the expiry on the sample grid.
    pub fn with_carried_fixings(mut self, carried: &[CarriedFixings]) -> Result<Self> {
        for c in carried {
            let span = c.expiry.since(c.start).map_or(0, |d| d.0);
            let delta = self.params.fixing_interval.0;
            if c.count == 0
                || span == 0
                || delta == 0
                || !span.is_multiple_of(delta)
                || self.carried.insert(c.expiry, *c).is_some()
            {
                return Err(ReferenceError::InvalidParam("carried fixings"));
            }
        }
        Ok(self)
    }

    /// The window of `expiry` and width `w` as the run lists it: started
    /// from the carried samples when it has some.
    fn window_of(&self, expiry: SimTime, w: SimDuration) -> Result<Fixings> {
        let window = Fixings::new(
            expiry,
            w,
            self.params.fixing_interval,
            self.params.index_interval,
        )?;
        match self.carried.get(&expiry) {
            Some(c) => window.with_carried(c),
            None => Ok(window),
        }
    }

    /// Every open window, by expiry: what the next run carries (ADR 0025
    /// addendum).
    pub fn windows(&self) -> impl Iterator<Item = &Fixings> + '_ {
        self.fixings.values()
    }

    /// The published index.
    #[must_use]
    pub const fn index(&self) -> Decimal {
        self.index
    }

    /// Stale index updates so far.
    #[must_use]
    pub const fn stale_count(&self) -> u64 {
        self.stale_count
    }

    /// The window of an expiry.
    #[must_use]
    pub fn fixings(&self, expiry: SimTime) -> Option<&Fixings> {
        self.fixings.get(&expiry)
    }

    /// Sub-step 2.1: publishes the index at `t`. `fundamental` is `S_t`,
    /// used by the `fundamental` source.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for a fundamental source without a
    /// positive value, and [`ReferenceError::Arithmetic`].
    pub fn update_index(
        &mut self,
        t: SimTime,
        fundamental: Option<Decimal>,
        router: &Router,
    ) -> Result<IndexEvent> {
        let dp = self.params.decimals.index;
        let next = match self.params.source {
            IndexSource::Fundamental => {
                let value = fundamental
                    .filter(|v| *v > Decimal::ZERO)
                    .ok_or(ReferenceError::InvalidParam("fundamental value"))?;
                Some(value)
            }
            IndexSource::SpotBook {
                spot,
                max_spread_bps,
                max_move_bps,
            } => self.spot_mid(router, spot, max_spread_bps, max_move_bps)?,
        };
        let stale = next.is_none();
        if let Some(value) = next {
            self.index = round(value, dp);
        } else {
            self.stale_count = self
                .stale_count
                .checked_add(1)
                .ok_or(ReferenceError::Arithmetic("stale counter"))?;
        }
        Ok(IndexEvent {
            t,
            value: self.index,
            stale,
            stale_count: self.stale_count,
        })
    }

    fn spot_mid(
        &self,
        router: &Router,
        spot: InstrumentId,
        max_spread_bps: Decimal,
        max_move_bps: Option<Decimal>,
    ) -> Result<Option<Decimal>> {
        let slot = router.slot(spot).ok_or(ReferenceError::Book(spot))?;
        let (Some(bid), Some(ask)) = (slot.book.best_bid(), slot.book.best_ask()) else {
            return Ok(None);
        };
        let tick = slot.spec.spec().tick;
        let bid = checked(ticks_decimal(bid)?.checked_mul(tick), "spot price")?;
        let ask = checked(ticks_decimal(ask)?.checked_mul(tick), "spot price")?;
        let spread = checked(ask.checked_sub(bid), "spot spread")?;
        let scaled = checked(spread.checked_mul(dec(10_000)), "spot spread")?;
        if scaled > checked(max_spread_bps.checked_mul(self.index), "spot spread")? {
            return Ok(None);
        }
        let sum = checked(bid.checked_add(ask), "spot mid")?;
        let mid = checked(sum.checked_div(dec(2)), "spot mid")?;
        let Some(bps) = max_move_bps else {
            return Ok(Some(mid));
        };
        let band = checked(
            checked(self.index.checked_mul(bps), "index clamp")?.checked_div(dec(10_000)),
            "index clamp",
        )?;
        let low = checked(self.index.checked_sub(band), "index clamp")?;
        let high = checked(self.index.checked_add(band), "index clamp")?;
        Ok(Some(mid.max(low).min(high)))
    }

    /// Sub-step 2.2: records every fixing due at `t`, by expiry.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::FixingOrder`] if a sample was skipped.
    pub fn fix(&mut self, t: SimTime) -> Result<Vec<Fixing>> {
        let mut out = Vec::new();
        let index = self.index;
        for (expiry, window) in &mut self.fixings {
            let Some(k) = window.sample_at(t) else {
                continue;
            };
            let expected = window.fixed_count() + 1;
            if k != expected {
                return Err(ReferenceError::FixingOrder {
                    expiry: *expiry,
                    got: k,
                    expected,
                });
            }
            window.fixed.push(index);
            out.push(Fixing {
                expiry: *expiry,
                k,
                value: index,
            });
        }
        Ok(out)
    }

    /// The forward of every option expiry at the last mark event, in
    /// ascending expiry order, with its rule (ECON 6.3).
    #[must_use]
    pub fn forwards(&self) -> &[(SimTime, MarkForward)] {
        &self.forwards
    }

    /// Drops the reference state of the instruments of a settled expiry
    /// (ECON 3.10): their marks, the basis EMA of a future, and the fixing
    /// window of `expiry`. Run after the settlement record is written; no
    /// mark is published for them afterwards.
    pub fn release(&mut self, expiry: SimTime, ids: &[InstrumentId]) {
        for id in ids {
            self.futures.remove(id);
            self.future_marks.remove(id);
            self.options.remove(id);
        }
        self.fixings.remove(&expiry);
        self.strike_vols.retain(|(e, _), _| *e != expiry);
        self.book_sigmas.retain(|(e, _), _| *e != expiry);
    }

    /// Under `book`, the records of the last option mark event, one per
    /// expiry in ascending order (ECON 6.6.5).
    #[must_use]
    pub fn vol_events(&self) -> &[VolEvent] {
        &self.vol_events
    }

    /// The `book` step of an option mark event (ECON 6.6.1 to 6.6.4): per
    /// expiry in ascending order, the observations of the out of the money
    /// side, the smoothing, the surface and its checks. An expiry whose
    /// surface passes is marked from it; any other falls back.
    fn book_surfaces(&mut self, t: SimTime, router: &Router, p: &BookVolParams) -> Result<()> {
        self.vol_events.clear();
        self.book_sigmas.clear();
        let mut chains: BTreeMap<SimTime, BTreeMap<Decimal, [Option<InstrumentId>; 2]>> =
            BTreeMap::new();
        for (id, o) in &self.options {
            let entry = chains
                .entry(o.expiry)
                .or_default()
                .entry(o.strike)
                .or_default();
            match o.right {
                OptionRight::Call => entry[0] = Some(*id),
                OptionRight::Put => entry[1] = Some(*id),
            }
        }
        // The last expiry whose surface passed with no open window.
        let mut previous: Option<(Vec<Node>, bool)> = None;
        let forwards = self.forwards.clone();
        for (expiry, forward) in forwards {
            let Some(strikes) = chains.get(&expiry) else {
                continue;
            };
            let window = self
                .fixings
                .get(&expiry)
                .ok_or(ReferenceError::InvalidParam("an expiry with no window"))?;
            let (m, n) = (window.open_count(), window.samples());
            let f_a = forward.value;
            if m == 0 {
                continue;
            }
            let f_open = window.open_part(f_a)?;
            if f_open <= Decimal::ZERO {
                continue;
            }
            let tau_eff = window.tau_eff(t)?;
            let window_open = window.fixed_count() > 0;
            let r_tau = checked(self.params.r.checked_mul(tau(t, expiry)?), "discount")?;
            let scale = checked(
                exp(-r_tau)?
                    .checked_mul(dec(m))
                    .and_then(|v| v.checked_div(dec(n))),
                "book scale",
            )?;
            let mut event = VolEvent {
                t,
                expiry,
                branch: VolBranch::Fallback(Fallback::Quorum),
                observations: 0,
                usable: 0,
                failures: [0; 3],
                calendar_skipped: false,
            };
            let mut usable = Vec::new();
            let mut grid = Vec::new();
            for (strike, ids) in strikes {
                let k_open = window.open_part(*strike)?;
                if k_open <= Decimal::ZERO {
                    continue;
                }
                grid.push((*strike, k_open));
                let call = *strike >= f_a;
                let id = if call { ids[0] } else { ids[1] };
                if let Some(mid) = id.and_then(|id| valid_mid(router, id, p)) {
                    match observe(p, call, mid, scale, f_open, k_open, tau_eff) {
                        Ok(sigma) => {
                            event.observations += 1;
                            self.strike_vols
                                .entry((expiry, *strike))
                                .or_default()
                                .update(sigma, t, self.alpha_v, p.iv_dp);
                        }
                        Err(f) => {
                            let slot = match f {
                                Failure::Bounds => 0,
                                Failure::AboveCap => 1,
                                Failure::NoConvergence => 2,
                            };
                            event.failures[slot] += 1;
                        }
                    }
                }
                if let Some(s) = self
                    .strike_vols
                    .get(&(expiry, *strike))
                    .and_then(|v| v.usable(t, p.max_age))
                {
                    usable.push((*strike, s));
                }
            }
            event.usable = u32::try_from(usable.len()).unwrap_or(u32::MAX);
            let result = (|| {
                let nodes = nodes(&usable, f_a, tau_eff, p.min_strikes).ok_or(Fallback::Quorum)?;
                let mut marked = Vec::new();
                for (strike, k_open) in &grid {
                    let s = sigma_at(&nodes, *strike, f_a, tau_eff, p.iv_dp)
                        .ok_or(Fallback::Arithmetic)?;
                    marked.push((*strike, *k_open, s));
                }
                let pairs: Vec<(Decimal, Decimal)> =
                    marked.iter().map(|(_, k, s)| (*k, *s)).collect();
                check_strikes(f_open, &pairs, tau_eff, p.arb_tol)?;
                Ok((nodes, marked))
            })();
            match result {
                Err(fallback) => event.branch = VolBranch::Fallback(fallback),
                Ok((nodes, marked)) => {
                    let calendar = match &previous {
                        Some((prev, prev_open)) if !*prev_open && !window_open => {
                            check_calendar(prev, &nodes, p.arb_tol)
                        }
                        Some(_) => {
                            event.calendar_skipped = true;
                            Ok(())
                        }
                        None => Ok(()),
                    };
                    match calendar {
                        Err(fallback) => event.branch = VolBranch::Fallback(fallback),
                        Ok(()) => {
                            event.branch = VolBranch::Book;
                            for (strike, _, s) in marked {
                                self.book_sigmas.insert((expiry, strike), s);
                            }
                            previous = Some((nodes, window_open));
                        }
                    }
                }
            }
            self.vol_events.push(event);
        }
        Ok(())
    }

    /// The strike centre of a chain listed at `t` (ECON 3.9):
    /// `F_model(t, T)` for an expiry with window `w`, published at the
    /// forward decimals. It reads the index and the declared carry, never a
    /// book, and needs no listed window.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for a window that does not fit the
    /// intervals, and [`ReferenceError::Arithmetic`].
    pub fn listing_centre(&self, t: SimTime, expiry: SimTime, w: SimDuration) -> Result<Decimal> {
        let window = self.window_of(expiry, w)?;
        let value = window.f_model(t, self.index, self.carry()?)?;
        Ok(round(value, self.params.decimals.forward))
    }

    /// Rule 3 for expiry `expiry`, published.
    fn carry_forward(&self, t: SimTime, expiry: SimTime, excluded: u64) -> Result<MarkForward> {
        let window = self
            .fixings
            .get(&expiry)
            .ok_or(ReferenceError::InvalidParam("an expiry with no window"))?;
        let value = window.f_model(t, self.index, self.carry()?)?;
        Ok(MarkForward {
            value: round(value, self.params.decimals.forward),
            rule: ForwardRule::Carry { excluded },
        })
    }

    /// The valid knots of the carry curve at `t`, by ascending `u`, and how
    /// many futures were excluded for `F' <= 0`.
    fn knots(&self, t: SimTime) -> Result<(Vec<Knot>, u64)> {
        let mut knots = Vec::new();
        let mut excluded = 0_u64;
        for (id, state) in &self.futures {
            let window = self
                .fixings
                .get(&state.expiry)
                .ok_or(ReferenceError::Book(*id))?;
            let m = window.open_count();
            if m == 0 {
                continue;
            }
            let mark = *self.future_marks.get(id).ok_or(ReferenceError::Book(*id))?;
            let open = window.open_part(mark)?;
            if open <= Decimal::ZERO {
                excluded = excluded
                    .checked_add(1)
                    .ok_or(ReferenceError::Arithmetic("excluded knots"))?;
                continue;
            }
            let ratio = checked(open.checked_div(self.index), "knot")?;
            let y = checked(ratio.checked_ln(), "knot ln")?; // f64-gate: decimal
            let sum = window
                .open_taus(t)?
                .into_iter()
                .try_fold(Decimal::ZERO, |a, u| {
                    checked(a.checked_add(u), "knot abscissa")
                })?;
            let u = checked(sum.checked_div(dec(m)), "knot abscissa")?;
            knots.push(Knot {
                u,
                y,
                expiry: state.expiry,
            });
        }
        knots.sort_by_key(|knot| (knot.u, knot.expiry));
        Ok((knots, excluded))
    }

    /// `F_A(t, T)`, published, by the rule order of ECON 6.3.
    /// The mark forward of expiry `expiry` (ECON 6.3), on the knots of
    /// this mark event.
    fn mark_forward_on(
        &self,
        t: SimTime,
        expiry: SimTime,
        knots: &(Vec<Knot>, u64),
    ) -> Result<MarkForward> {
        let dp = self.params.decimals.forward;
        for (id, state) in &self.futures {
            if state.expiry == expiry {
                let mark = *self.future_marks.get(id).ok_or(ReferenceError::Book(*id))?;
                return Ok(MarkForward {
                    value: round(mark, dp),
                    rule: ForwardRule::SameExpiry,
                });
            }
        }
        let (knots, excluded) = (&knots.0, knots.1);
        let Some(last) = knots.last().copied() else {
            return self.carry_forward(t, expiry, excluded);
        };
        if expiry >= last.expiry {
            return self.carry_forward(t, expiry, excluded);
        }
        let window = self
            .fixings
            .get(&expiry)
            .ok_or(ReferenceError::InvalidParam("an expiry with no window"))?;
        let carry = self.carry()?;
        let mut sum = window.sum_fixed()?;
        let mut fallback = 0_u64;
        for u in window.open_taus(t)? {
            let y = if u <= last.u {
                interpolate(knots, u)?
            } else {
                fallback = fallback
                    .checked_add(1)
                    .ok_or(ReferenceError::Arithmetic("fallback samples"))?;
                let over = checked(u.checked_sub(last.u), "carry extension")?;
                checked(
                    carry.checked_mul(over).and_then(|v| last.y.checked_add(v)),
                    "carry extension",
                )?
            };
            let sample = checked(self.index.checked_mul(exp(y)?), "forward sample")?;
            sum = checked(sum.checked_add(sample), "forward sum")?;
        }
        Ok(MarkForward {
            value: round(
                checked(sum.checked_div(dec(window.samples())), "forward")?,
                dp,
            ),
            rule: ForwardRule::Interpolated {
                fallback_samples: fallback,
                excluded,
                t_last: last.expiry,
            },
        })
    }

    /// `sigma_mark(K, T, t)` (ECON 6.6).
    fn sigma_mark(
        &self,
        t: SimTime,
        expiry: SimTime,
        strike: Decimal,
        forward: Decimal,
        cache: Option<&mut TauCache>,
    ) -> Result<Decimal> {
        let vol = self.params.vol;
        let ratio = checked(strike.checked_div(forward), "moneyness")?;
        let k = checked(ratio.checked_ln(), "moneyness ln")?; // f64-gate: decimal
        let linear = checked(vol.a.checked_mul(k), "vol factor")?;
        let square = checked(
            k.checked_mul(k).and_then(|v| vol.c.checked_mul(v)),
            "vol factor",
        )?;
        let factor = checked(
            Decimal::ONE
                .checked_add(linear)
                .and_then(|v| v.checked_add(square)),
            "vol factor",
        )?;
        let factor = factor.max(vol.f_min).min(vol.f_max);
        let term = if vol.beta.is_zero() {
            Decimal::ONE
        } else {
            once(cache.map(|c| &mut c.terms), (expiry, t), || {
                let tau_ref = checked(dec(vol.tau_ref.0).checked_div(dec(NS_PER_YEAR)), "tau_ref")?;
                let ratio = checked(tau(t, expiry)?.checked_div(tau_ref), "term")?;
                let log = checked(ratio.checked_ln(), "term ln")?; // f64-gate: decimal
                exp(checked(vol.beta.checked_mul(log), "term")?)
            })?
        };
        checked(
            vol.sigma_base
                .checked_mul(term)
                .and_then(|v| v.checked_mul(factor)),
            "sigma mark",
        )
    }

    /// [`Self::sigma_mark`] of `option`: once for the call and the put of a
    /// strike, and for every scenario of them, on one forward.
    fn shared_sigma(
        &self,
        t: SimTime,
        option: &OptionState,
        forward: Decimal,
        cache: Option<&mut TauCache>,
    ) -> Result<Decimal> {
        let (expiry, strike) = (option.expiry, option.strike);
        let Some(cache) = cache else {
            return self.sigma_mark(t, expiry, strike, forward, None);
        };
        let key = (expiry, t, [strike.serialize(), forward.serialize()]);
        if let Some(sigma) = cache.sigmas.get(&key) {
            return Ok(*sigma);
        }
        let sigma = self.sigma_mark(t, expiry, strike, forward, Some(&mut *cache))?;
        cache.sigmas.insert(key, sigma);
        Ok(sigma)
    }

    /// The mark of an option on `forward` (ECON 6.5). `seed` overrides the
    /// recorded branch.
    fn option_mark(
        &self,
        id: InstrumentId,
        option: &OptionState,
        t: SimTime,
        forward: MarkForward,
        seed: Option<MarkBranch>,
        taus: Option<&mut TauCache>,
    ) -> Result<MarkEvent> {
        let (value, branch) =
            self.option_value(id, option, t, forward.value, seed.is_some(), None, taus)?;
        Ok(MarkEvent {
            instrument: id,
            t,
            value: round(value, self.params.decimals.mark),
            branch: seed.unwrap_or(branch),
            forward: Some(forward),
        })
    }

    /// The unrounded value of an option on the forward `forward` (ECON
    /// 6.5): the mark's computation. `seed` takes `sigma_mark` over a book
    /// sigma, as a seed mark does. `shock`, for a scenario of the margin
    /// rule (ADR 0014 section 6), is `(1 + x, 1 + v)`: the forward is
    /// multiplied by the first and the mark's `sigma` (taken at the
    /// unshocked forward) by the second.
    #[expect(
        clippy::too_many_arguments,
        reason = "the kernel's inputs and the batch's tau cache"
    )]
    fn option_value(
        &self,
        id: InstrumentId,
        option: &OptionState,
        t: SimTime,
        forward: Decimal,
        seed: bool,
        shock: Option<(Decimal, Decimal)>,
        mut taus: Option<&mut TauCache>,
    ) -> Result<(Decimal, MarkBranch)> {
        let window = self
            .fixings
            .get(&option.expiry)
            .ok_or(ReferenceError::Book(id))?;
        let r_tau = checked(
            self.params.r.checked_mul(tau(t, option.expiry)?),
            "discount",
        )?;
        let discounts = taus.as_deref_mut().map(|c| &mut c.discounts);
        let discount = once(discounts, (option.expiry, t), || exp(-r_tau))?;
        let is_call = option.right == OptionRight::Call;
        let intrinsic = |f: Decimal| -> Result<Decimal> {
            let diff = checked(
                if is_call {
                    f.checked_sub(option.strike)
                } else {
                    option.strike.checked_sub(f)
                },
                "intrinsic",
            )?;
            checked(discount.checked_mul(diff.max(Decimal::ZERO)), "intrinsic")
        };
        let unshocked = forward;
        let forward = match shock {
            Some((fx, _)) => checked(forward.checked_mul(fx), "scenario forward")?,
            None => forward,
        };
        Ok(
            if let Some(settled) = window.settlement(&self.params.decimals)? {
                (intrinsic(settled)?, MarkBranch::OptionSettled)
            } else {
                let open_forward = window.open_part(forward)?;
                let open_strike = window.open_part(option.strike)?;
                if open_forward <= Decimal::ZERO {
                    (intrinsic(forward)?, MarkBranch::OptionNoForward)
                } else if open_strike <= Decimal::ZERO {
                    (intrinsic(forward)?, MarkBranch::OptionCertain)
                } else {
                    let sigma = match self.book_sigmas.get(&(option.expiry, option.strike)) {
                        Some(s) if !seed => *s,
                        _ => self.shared_sigma(t, option, unshocked, taus.as_deref_mut())?,
                    };
                    let sigma = match shock {
                        Some((_, fv)) => checked(sigma.checked_mul(fv), "scenario sigma")?,
                        None => sigma,
                    };
                    let tau_eff = match taus.as_deref_mut() {
                        Some(cache) => cache.tau_eff(window, t)?,
                        None => window.tau_eff(t)?,
                    };
                    // A call and the put of its strike share one kernel.
                    let inputs = [open_forward, open_strike, sigma, tau_eff];
                    let pairs = taus.map(|c| &mut c.pairs);
                    let (call, put) = once(pairs, inputs.map(|x| x.serialize()), || {
                        b76::prices(open_forward, open_strike, sigma, tau_eff)
                            .map_err(|_| ReferenceError::Arithmetic("b76"))
                    })?;
                    let price = if is_call { call } else { put };
                    let scaled = checked(
                        dec(window.open_count())
                            .checked_mul(discount)
                            .and_then(|v| v.checked_mul(price))
                            .and_then(|v| v.checked_div(dec(window.samples()))),
                        "option mark",
                    )?;
                    (scaled, MarkBranch::OptionBlack76)
                }
            },
        )
    }

    /// The scenario values of option `id` for the margin rule (ADR 0014
    /// section 6): for each `(x, v)` of `moves`, the option repriced by the
    /// ECON 6.8 kernel with its mark's forward times `1 + x` and its mark's
    /// `sigma` times `1 + v`, rounded half to even to the mark decimals.
    /// `mark` is the option's last mark event, whose forward and branch
    /// fix the inputs. These values are never published and replace no
    /// mark.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::Book`] for an instrument that is not a listed
    /// option or a mark with no forward, and [`ReferenceError::Arithmetic`].
    pub fn scenario_values(
        &self,
        mark: &MarkEvent,
        moves: &[(Decimal, Decimal)],
    ) -> Result<Vec<Decimal>> {
        self.scenario_values_with(mark, moves, &mut TauCache::new())
    }

    /// [`Self::scenario_values`] with a [`TauCache`] shared by a batch of
    /// marks: the same values, bit for bit, with `tau_eff` computed once
    /// per window and instant instead of once per option and point.
    ///
    /// # Errors
    ///
    /// As [`Self::scenario_values`].
    pub fn scenario_values_with(
        &self,
        mark: &MarkEvent,
        moves: &[(Decimal, Decimal)],
        taus: &mut TauCache,
    ) -> Result<Vec<Decimal>> {
        let id = mark.instrument;
        let option = *self.options.get(&id).ok_or(ReferenceError::Book(id))?;
        let forward = mark.forward.ok_or(ReferenceError::Book(id))?;
        let seed = mark.branch == MarkBranch::Seed;
        moves
            .iter()
            .map(|(x, v)| {
                let fx = checked(Decimal::ONE.checked_add(*x), "scenario move")?;
                let fv = checked(Decimal::ONE.checked_add(*v), "scenario move")?;
                let (value, _) = self.option_value(
                    id,
                    &option,
                    mark.t,
                    forward.value,
                    seed,
                    Some((fx, fv)),
                    Some(&mut *taus),
                )?;
                Ok(round(value, self.params.decimals.mark))
            })
            .collect()
    }

    fn carry(&self) -> Result<Decimal> {
        checked(self.params.r.checked_sub(self.params.q), "carry")
    }

    fn future_mark(&mut self, id: InstrumentId, t: SimTime, router: &Router) -> Result<MarkEvent> {
        let index = self.index;
        let decimals = self.params.decimals;
        let carry = self.carry()?;
        let state = self.futures.get(&id).ok_or(ReferenceError::Book(id))?;
        let window = self
            .fixings
            .get(&state.expiry)
            .ok_or(ReferenceError::Book(id))?;
        if let Some(settled) = window.settlement(&decimals)? {
            let value = round(settled, decimals.mark);
            self.growths.remove(&id);
            self.future_marks.insert(id, value);
            return Ok(MarkEvent {
                instrument: id,
                t,
                value,
                branch: MarkBranch::Settled,
                forward: None,
            });
        }
        let growths = self.growths.entry(id).or_default();
        let f_model = window.f_model_from(t, index, carry, growths)?;
        let (m, n) = (dec(window.open_count()), dec(window.samples()));
        let slot = router.slot(id).ok_or(ReferenceError::Book(id))?;
        let sample = impact_mid(&slot.book, &slot.spec, index, &self.params, id)?
            .map(|mid| {
                let diff = checked(mid.checked_sub(f_model), "basis sample")?;
                checked(
                    checked(n.checked_mul(diff), "basis sample")?.checked_div(m),
                    "basis sample",
                )
            })
            .transpose()?;
        let (alpha, max_basis, max_step) =
            (self.alpha_futures, self.futures_max, self.futures_step);
        let state = self.futures.get_mut(&id).ok_or(ReferenceError::Book(id))?;
        state
            .basis
            .update(sample, alpha, max_basis, max_step, index)?;
        let scaled = checked(
            checked(m.checked_mul(state.basis.value), "future mark")?.checked_div(n),
            "future mark",
        )?;
        let branch = if state.basis.sampled {
            MarkBranch::Basis
        } else {
            MarkBranch::Model
        };
        let value = round(
            checked(f_model.checked_add(scaled), "future mark")?,
            decimals.mark,
        );
        self.future_marks.insert(id, value);
        Ok(MarkEvent {
            instrument: id,
            t,
            value,
            branch,
            forward: None,
        })
    }

    fn perp_mark(&mut self, id: InstrumentId, t: SimTime, router: &Router) -> Result<MarkEvent> {
        let index = self.index;
        let slot = router.slot(id).ok_or(ReferenceError::Book(id))?;
        let sample = impact_mid(&slot.book, &slot.spec, index, &self.params, id)?
            .map(|mid| checked(mid.checked_sub(index), "basis sample"))
            .transpose()?;
        let (alpha, max_basis, dp) = (
            self.alpha,
            self.params.perp_max_basis,
            self.params.decimals.mark,
        );
        let basis = self.perps.get_mut(&id).ok_or(ReferenceError::Book(id))?;
        basis.update(sample, alpha, max_basis, None, index)?;
        Ok(MarkEvent {
            instrument: id,
            t,
            value: round(checked(index.checked_add(basis.value), "perp mark")?, dp),
            branch: if basis.sampled {
                MarkBranch::Basis
            } else {
                MarkBranch::Model
            },
            forward: None,
        })
    }

    /// Sub-step 2.3: the marks at `t`: spot, then futures, then perpetuals,
    /// then options, each by `InstrumentId` (CORE 2.2 rule 5). An option past
    /// its expiry has no mark.
    ///
    /// # Errors
    ///
    /// [`ReferenceError`], which halts the run.
    pub fn marks(&mut self, t: SimTime, router: &Router) -> Result<Vec<MarkEvent>> {
        let mut out = Vec::new();
        for id in &self.spot {
            out.push(MarkEvent {
                instrument: *id,
                t,
                value: round(self.index, self.params.decimals.mark),
                branch: MarkBranch::Index,
                forward: None,
            });
        }
        let futures: Vec<InstrumentId> = self.futures.keys().copied().collect();
        for id in futures {
            out.push(self.future_mark(id, t, router)?);
        }
        let perps: Vec<InstrumentId> = self.perps.keys().copied().collect();
        for id in perps {
            out.push(self.perp_mark(id, t, router)?);
        }
        // The forward of every option expiry, once per mark event, in
        // ascending expiry order, after the futures and perp marks (ECON 6.3
        // "Rules under rolls"). Option marks then run in id order.
        let options: Vec<(InstrumentId, OptionState)> =
            self.options.iter().map(|(id, o)| (*id, *o)).collect();
        // Option marks only at the instants of the option mark interval.
        self.forwards.clear();
        if !t.0.is_multiple_of(self.params.option_mark_interval.0) {
            return Ok(out);
        }
        let expiries: std::collections::BTreeSet<SimTime> = options
            .iter()
            .map(|(_, o)| o.expiry)
            .filter(|e| t <= *e)
            .collect();
        if !expiries.is_empty() {
            let knots = self.knots(t)?;
            for expiry in expiries {
                let f = self.mark_forward_on(t, expiry, &knots)?;
                self.forwards.push((expiry, f));
            }
        }
        if let VolSource::Book(p) = self.params.vol_source {
            self.book_surfaces(t, router, &p)?;
        }
        // `tau_eff` once per expiry, not per option: with 640 options it was
        // most of the event, and commands waited for it (QA N116).
        let mut taus = TauCache::new();
        for (id, option) in options {
            if t > option.expiry {
                continue;
            }
            let forward = self
                .forwards
                .iter()
                .find(|(e, _)| *e == option.expiry)
                .map(|(_, f)| *f)
                .ok_or(ReferenceError::Arithmetic("forward"))?;
            out.push(self.option_mark(id, &option, t, forward, None, Some(&mut taus))?);
        }
        Ok(out)
    }

    /// Sub-step 2.7: registers a listed instrument and publishes its seed
    /// mark at `t` (ECON 5.1). An option's seed is the core kernel on the
    /// rule 3 forward.
    ///
    /// # Errors
    ///
    /// [`ReferenceError::InvalidParam`] for a window that does not fit
    /// `delta`, and [`ReferenceError::Arithmetic`].
    pub fn list(&mut self, spec: &ValidatedSpec, t: SimTime) -> Result<Option<MarkEvent>> {
        self.list_with(spec, t, None)
    }

    /// [`Self::list`], with what the options of one batch share kept in
    /// `taus`: the same marks, without the time of each.
    ///
    /// # Errors
    ///
    /// As [`Self::list`].
    pub fn list_with(
        &mut self,
        spec: &ValidatedSpec,
        t: SimTime,
        mut taus: Option<&mut TauCache>,
    ) -> Result<Option<MarkEvent>> {
        let id = spec.spec().id;
        let dp = self.params.decimals.mark;
        if let Some(dated) = spec.spec().dated
            && !self.fixings.contains_key(&dated.expiry)
        {
            let window = self.window_of(dated.expiry, dated.settlement_window)?;
            // A carried window goes on at `t`: its next sample is the
            // run's first.
            if window.carried.0 > 0 && window.sample_instant(window.carried.0)? != t {
                return Err(ReferenceError::InvalidParam(
                    "carried fixings end before the listing",
                ));
            }
            self.fixings.insert(dated.expiry, window);
        }
        let event = |value, branch| MarkEvent {
            instrument: id,
            t,
            value,
            branch,
            forward: None,
        };
        match spec.spec().kind {
            InstrumentKind::Spot => {
                self.spot.push(id);
                Ok(Some(event(round(self.index, dp), MarkBranch::Seed)))
            }
            InstrumentKind::Perpetual => {
                self.perps.insert(id, Basis::default());
                Ok(Some(event(round(self.index, dp), MarkBranch::Seed)))
            }
            InstrumentKind::Option { strike, right } => {
                let dated = spec
                    .spec()
                    .dated
                    .ok_or(ReferenceError::InvalidParam("an option without an expiry"))?;
                let option = OptionState {
                    expiry: dated.expiry,
                    strike: dec(strike),
                    right,
                };
                self.options.insert(id, option);
                let forward = once(
                    taus.as_mut().map(|c| &mut c.forwards),
                    (dated.expiry, t, self.index),
                    || self.carry_forward(t, dated.expiry, 0),
                )?;
                self.option_mark(id, &option, t, forward, Some(MarkBranch::Seed), taus)
                    .map(Some)
            }
            InstrumentKind::Future => {
                let dated = spec
                    .spec()
                    .dated
                    .ok_or(ReferenceError::InvalidParam("a future without an expiry"))?;
                let carry = self.carry()?;
                let window = self
                    .fixings
                    .get(&dated.expiry)
                    .ok_or(ReferenceError::Book(id))?;
                let f_model = window.f_model(t, self.index, carry)?;
                self.future_marks.insert(id, round(f_model, dp));
                self.futures.insert(
                    id,
                    FutureState {
                        expiry: dated.expiry,
                        basis: Basis::default(),
                    },
                );
                Ok(Some(event(round(f_model, dp), MarkBranch::Seed)))
            }
        }
    }
}

/// The mid of a valid option book (ECON 6.6.1 item 2): both sides with at
/// least `min_qty` lots at the touch and a spread of at most
/// `max_spread_rel` of the mid, in price units.
fn valid_mid(router: &Router, id: InstrumentId, p: &BookVolParams) -> Option<Decimal> {
    let slot = router.slot(id)?;
    let (bid, ask) = (slot.book.best_bid()?, slot.book.best_ask()?);
    let bid_qty = slot.book.level(crate::orders::Side::Buy, bid);
    let ask_qty = slot.book.level(crate::orders::Side::Sell, ask);
    if bid_qty < p.min_qty || ask_qty < p.min_qty || ask.0 <= bid.0 {
        return None;
    }
    let tick = slot.spec.spec().tick;
    let to_price =
        |x: u128| Decimal::from_i128_with_scale(i128::try_from(x).ok()?, 0).checked_mul(tick);
    let (b, a) = (to_price(bid.0)?, to_price(ask.0)?);
    let mid = (b + a).checked_div(Decimal::TWO)?;
    let spread = a - b;
    (spread <= p.max_spread_rel.checked_mul(mid)?).then_some(mid)
}

/// `tau_eff` values for one batch of marks (XM4 R-M4 profile): `tau_eff`
/// depends only on the window and `t`, but the scenario values of a mark
/// batch ask it once per option and scenario point, each an `O(m)` sum over
/// the open samples. The cache answers each `(expiry, fixed samples, t)`
/// once, with the same computation, so every value is bit for bit the one
/// [`Fixings::tau_eff`] gives. The key is every input of `tau_eff`: the
/// window's expiry, start, sample interval and sample count, the fixed
/// count and `t`. The fixed count keeps a fixing recorded
/// between two asks from returning a stale value; the window's shape keeps
/// two windows of one expiry apart, which a run never builds today.
///
/// It keeps what else the options of a batch share, for one engine: the
/// discount and the term factor of an expiry at `t`, the `sigma_mark` of a
/// strike, and the prices of the
/// call and the put of one set of kernel inputs, under the bytes of those
/// inputs, scale included.
#[derive(Debug, Default)]
pub struct TauCache {
    values: BTreeMap<TauKey, Decimal>,
    discounts: BTreeMap<(SimTime, SimTime), Decimal>,
    /// The rule 3 forward of a listing, by expiry, `t` and index.
    forwards: BTreeMap<(SimTime, SimTime, Decimal), MarkForward>,
    terms: BTreeMap<(SimTime, SimTime), Decimal>,
    /// By expiry, `t`, strike and forward.
    sigmas: BTreeMap<(SimTime, SimTime, [[u8; 16]; 2]), Decimal>,
    pairs: BTreeMap<[[u8; 16]; 4], (Decimal, Decimal)>,
}

/// `make()`, or what it gave before for `key` in `kept`. An error is not
/// kept.
fn once<K: Ord, V: Copy>(
    kept: Option<&mut BTreeMap<K, V>>,
    key: K,
    make: impl FnOnce() -> Result<V>,
) -> Result<V> {
    let Some(kept) = kept else {
        return make();
    };
    if let Some(v) = kept.get(&key) {
        return Ok(*v);
    }
    let v = make()?;
    kept.insert(key, v);
    Ok(v)
}

/// `(expiry, start, delta, n, fixed count, t)`: every input of `tau_eff`.
type TauKey = (SimTime, SimTime, SimDuration, u64, u64, SimTime);

impl TauCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `window.tau_eff(t)`, computed once per key.
    ///
    /// # Errors
    ///
    /// As [`Fixings::tau_eff`].
    pub fn tau_eff(&mut self, window: &Fixings, t: SimTime) -> Result<Decimal> {
        let key = (
            window.expiry,
            window.start,
            window.delta,
            window.n,
            window.fixed_count(),
            t,
        );
        if let Some(v) = self.values.get(&key) {
            return Ok(*v);
        }
        let v = window.tau_eff(t)?;
        self.values.insert(key, v);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cache gives the uncached `tau_eff` exactly, over a sweep of `t`
    /// before, across and at the end of the window, with fixings recorded
    /// between asks (the key's fixed count keeps it fresh).
    #[test]
    fn the_tau_cache_equals_tau_eff_over_a_sweep() {
        let second = SimDuration::from_millis(1_000).unwrap();
        let window = SimDuration::from_millis(60_000).unwrap();
        let expiry = SimTime::from_millis(120_000).unwrap();
        let mut fixings = Fixings::new(expiry, window, second, second).unwrap();
        let mut cache = TauCache::new();
        for ms in (0..120_000).step_by(250) {
            let t = SimTime::from_millis(ms).unwrap();
            // Fixings recorded as the window passes, between two asks.
            while fixings.fixed_count() < fixings.samples()
                && fixings.sample_instant(fixings.fixed_count() + 1).unwrap() <= t
            {
                fixings.fixed.push(Decimal::ONE);
            }
            if fixings.open_count() == 0 {
                break;
            }
            let direct = fixings.tau_eff(t).unwrap();
            assert_eq!(cache.tau_eff(&fixings, t).unwrap(), direct, "t = {ms} ms");
            // Asked again: the cached value, the same bits.
            assert_eq!(cache.tau_eff(&fixings, t).unwrap(), direct, "t = {ms} ms");
        }
    }

    /// Two windows of one expiry with different shapes (sample interval,
    /// hence count and start) are kept apart by the key: each asks gives its
    /// own `tau_eff`.
    #[test]
    fn the_tau_cache_keeps_two_windows_of_one_expiry_apart() {
        let second = SimDuration::from_millis(1_000).unwrap();
        let expiry = SimTime::from_millis(120_000).unwrap();
        let a = Fixings::new(
            expiry,
            SimDuration::from_millis(60_000).unwrap(),
            second,
            second,
        )
        .unwrap();
        let b = Fixings::new(
            expiry,
            SimDuration::from_millis(30_000).unwrap(),
            SimDuration::from_millis(2_000).unwrap(),
            second,
        )
        .unwrap();
        let t = SimTime::from_millis(10_000).unwrap();
        let (da, db) = (a.tau_eff(t).unwrap(), b.tau_eff(t).unwrap());
        assert_ne!(da, db, "the two windows differ");
        let mut cache = TauCache::new();
        assert_eq!(cache.tau_eff(&a, t).unwrap(), da);
        assert_eq!(cache.tau_eff(&b, t).unwrap(), db);
        assert_eq!(cache.tau_eff(&a, t).unwrap(), da);
    }

    /// Before the window, ECON 6.5's closed form:
    /// `tau(t, T - W) + W * (N + 1)(2N + 1) / (6 N^2)`.
    #[test]
    fn tau_eff_matches_the_closed_form_before_the_window() {
        let second = SimDuration::from_millis(1_000).unwrap();
        let window = SimDuration::from_millis(1_800_000).unwrap();
        let expiry = SimTime::from_millis(86_400_000).unwrap();
        let fixings = Fixings::new(expiry, window, second, second).unwrap();
        let t = SimTime::from_millis(0).unwrap();
        let n = dec(1_800);
        let before = tau(t, SimTime(expiry.0 - window.0)).unwrap();
        let w = dec(window.0) / dec(NS_PER_YEAR);
        let closed = before + w * (n + dec(1)) * (dec(2) * n + dec(1)) / (dec(6) * n * n);
        let diff = (fixings.tau_eff(t).unwrap() - closed).abs();
        assert!(diff < Decimal::new(1, 20), "{diff}");
    }

    /// Inside the window, against the double sum of the definition.
    #[test]
    fn tau_eff_matches_the_definition_with_fixed_samples() {
        let second = SimDuration::from_millis(1_000).unwrap();
        let window = SimDuration::from_millis(5_000).unwrap();
        let expiry = SimTime::from_millis(10_000).unwrap();
        let mut fixings = Fixings::new(expiry, window, second, second).unwrap();
        fixings.fixed.push(Decimal::ONE);
        let t = SimTime::from_millis(6_000).unwrap();
        let taus = fixings.open_taus(t).unwrap();
        let mut sum = Decimal::ZERO;
        for a in &taus {
            for b in &taus {
                sum += (*a).min(*b);
            }
        }
        let direct = sum / dec(16);
        let diff = (fixings.tau_eff(t).unwrap() - direct).abs();
        assert!(diff < Decimal::new(1, 24), "{diff}");
    }

    #[test]
    fn ln_2_is_the_constant() {
        assert_eq!(LN_2.to_string(), "0.693147180559945309417232121");
    }

    #[test]
    fn alpha_of_one_half_life_is_one_half() {
        let second = SimDuration::from_millis(1_000).unwrap();
        let alpha = ema_alpha(second, second).unwrap();
        assert_eq!(round(alpha, 15).to_string(), "0.500000000000000");
    }

    /// A window started from carried samples (ADR 0025 addendum) is the
    /// window that fixed them: the same `j`, sum, `tau_eff`, open part,
    /// forward and `A_T`; and its checkpoint bytes are those of a window
    /// without them (the carried samples are configuration).
    #[test]
    fn carried_samples_stand_for_the_fixings_they_sum() {
        use crate::checkpoint::codec::Ck;
        let second = SimDuration(1_000_000_000);
        let expiry = SimTime(100 * second.0);
        let window = SimDuration(10 * second.0);
        let values: Vec<Decimal> = (1..=10_i64)
            .map(|k| Decimal::new(1_000_000_000 + k * 123_457, 6))
            .collect();
        let carried = CarriedFixings {
            expiry,
            start: SimTime(90 * second.0),
            count: 4,
            sum: values[..4].iter().copied().sum(),
        };
        let mut full = Fixings::new(expiry, window, second, second).unwrap();
        full.fixed.extend_from_slice(&values[..4]);
        let mut split = Fixings::new(expiry, window, second, second)
            .unwrap()
            .with_carried(&carried)
            .unwrap();
        assert_eq!(split.carried(), (4, carried.sum));
        let (index, carry) = (Decimal::new(10_015, 1), Decimal::new(5, 2));
        for ms in [94_000, 94_500, 95_000] {
            let t = SimTime(ms * 1_000_000);
            assert_eq!(split.fixed_count(), full.fixed_count());
            assert_eq!(split.open_count(), full.open_count());
            assert_eq!(split.tau_eff(t).unwrap(), full.tau_eff(t).unwrap());
            assert_eq!(
                split.f_model(t, index, carry).unwrap(),
                full.f_model(t, index, carry).unwrap()
            );
            assert_eq!(
                split.open_part(index).unwrap(),
                full.open_part(index).unwrap()
            );
        }
        assert_eq!(split.exact_sum().unwrap(), full.exact_sum().unwrap());
        // The next sample is `j + 1`, one `delta` after the carried ones.
        assert_eq!(split.sample_at(SimTime(95 * second.0)), Some(5));
        assert_eq!(split.sample_instant(4).unwrap(), SimTime(94 * second.0));
        full.fixed.extend_from_slice(&values[4..]);
        split.fixed.extend_from_slice(&values[4..]);
        let decimals = PublicationDecimals::default();
        let a_t = full.settlement(&decimals).unwrap();
        assert!(a_t.is_some());
        assert_eq!(split.settlement(&decimals).unwrap(), a_t);
        assert_eq!(split.fixed(), &values[4..]);

        // The checkpoint leaves the carried samples out.
        let mut plain = Fixings::new(expiry, window, second, second).unwrap();
        plain.fixed = split.fixed.clone();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        split.put(&mut a).unwrap();
        plain.put(&mut b).unwrap();
        assert_eq!(a, b);
        let back = Fixings::get(&mut xynthex_types::xenc::Decoder::new(&a)).unwrap();
        assert_eq!(back.carried(), (0, Decimal::ZERO));
        assert_eq!(back.fixed(), split.fixed());
    }

    /// The growths one call leaves to the next never change a forward:
    /// whole steps, which find all but one, parts of a step and jumps, which
    /// find none or few, and a step back.
    #[test]
    fn the_kept_growths_give_the_same_forward() {
        let second = SimDuration(1_000_000_000);
        let window = SimDuration::from_millis(60_000).unwrap();
        let expiry = SimTime::from_millis(180_000).unwrap();
        let mut w = Fixings::new(expiry, window, second, second).unwrap();
        let carry = Decimal::new(5, 2);
        let mut kept = Vec::new();
        for ms in [
            1_000, 2_000, 3_000, 3_250, 4_250, 4_000, 90_000, 125_000, 126_000, 127_000, 140_500,
        ] {
            let t = SimTime(ms * 1_000_000);
            while w.sample_instant(w.fixed_count() + 1).unwrap() <= t {
                w.fixed.push(Decimal::new(10_015, 1));
            }
            let index = Decimal::from(1_000 + ms % 7_000);
            assert_eq!(
                w.f_model_from(t, index, carry, &mut kept).unwrap(),
                w.f_model(t, index, carry).unwrap(),
                "{ms}"
            );
            assert_eq!(u64::try_from(kept.len()).unwrap(), w.open_count());
        }
    }

    /// Carried samples must belong to the window and leave one open.
    #[test]
    fn carried_samples_must_fit_their_window() {
        let second = SimDuration(1_000_000_000);
        let expiry = SimTime(100 * second.0);
        let window = SimDuration(10 * second.0);
        let fresh = || Fixings::new(expiry, window, second, second).unwrap();
        let good = CarriedFixings {
            expiry,
            start: SimTime(90 * second.0),
            count: 3,
            sum: Decimal::from(300),
        };
        assert!(fresh().with_carried(&good).is_ok());
        for bad in [
            CarriedFixings { count: 0, ..good },
            CarriedFixings { count: 10, ..good },
            CarriedFixings {
                start: SimTime(91 * second.0),
                ..good
            },
            CarriedFixings {
                expiry: SimTime(101 * second.0),
                ..good
            },
        ] {
            assert!(fresh().with_carried(&bad).is_err(), "{bad:?}");
        }
    }
}
