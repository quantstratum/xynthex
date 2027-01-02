//! The fundamental source (CORE 8.4): runs the `xynthex-kernels` process on
//! its own stream and yields its class 1 updates. Exogenous mode (ADR 0006):
//! it reads nothing from the books. [`LiveFundamental`] is the live adapter
//! of ADR 0017 section 1: the same source, stepped on the simulated clock
//! with the committed outputs of each step's window at hand.

use std::collections::BTreeMap;

use xynthex_core::orders::Side;
use xynthex_core::outputs::Trade;
use xynthex_kernels::fundamental::{
    FundamentalError, GbmJump, GbmJumpParams, LinearImpact, Regimes,
};
use xynthex_types::{Decimal, InstrumentId, InstrumentKind, SimDuration, SimTime, ValidatedSpec};

/// One step of the process: the core input of class 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FundamentalUpdate {
    /// The instant.
    pub t: SimTime,
    /// `S_t`.
    pub value: Decimal,
}

/// Why the source stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// The kernel failed.
    #[error(transparent)]
    Kernel(#[from] FundamentalError),
    /// The step or the start is not a whole millisecond.
    #[error("the fundamental step and start must be whole milliseconds")]
    NotWholeMs,
    /// The clock overflowed.
    #[error("the fundamental clock overflowed")]
    ClockOverflow,
}

/// The source: the kernel and the instant of its next update.
#[derive(Debug, Clone)]
pub struct FundamentalSource {
    kernel: GbmJump,
    step: SimDuration,
    next: SimTime,
}

impl FundamentalSource {
    /// A source whose first step is at `start + step`.
    ///
    /// # Errors
    ///
    /// [`SourceError::NotWholeMs`], [`SourceError::ClockOverflow`], or the
    /// kernel's parameter errors.
    pub fn new(
        params: GbmJumpParams,
        start: SimTime,
        step: SimDuration,
        run_seed: u64,
        process: u32,
    ) -> Result<Self, SourceError> {
        Self::with_regimes(params, &Regimes::default(), start, step, run_seed, process)
    }

    /// [`FundamentalSource::new`] with regime changes (DES-SCEN 3).
    ///
    /// # Errors
    ///
    /// As [`FundamentalSource::new`].
    pub fn with_regimes(
        params: GbmJumpParams,
        regimes: &Regimes,
        start: SimTime,
        step: SimDuration,
        run_seed: u64,
        process: u32,
    ) -> Result<Self, SourceError> {
        if !start.is_whole_ms() || !step.is_whole_ms() {
            return Err(SourceError::NotWholeMs);
        }
        let step_ms = step.0 / 1_000_000;
        let next = start
            .checked_add(step)
            .map_err(|_| SourceError::ClockOverflow)?;
        Ok(Self {
            kernel: GbmJump::with_regimes(params, regimes, step_ms, run_seed, process)?,
            step,
            next,
        })
    }

    /// The instant of the next update, for `reserve_fundamental`.
    #[must_use]
    pub const fn next_time(&self) -> SimTime {
        self.next
    }

    /// Takes the next step.
    ///
    /// # Errors
    ///
    /// [`SourceError::Kernel`] or [`SourceError::ClockOverflow`].
    pub fn advance(&mut self) -> Result<FundamentalUpdate, SourceError> {
        self.advance_with(None)
    }

    /// [`FundamentalSource::advance`] with an extra log return term
    /// ([`GbmJump::step_with`]); `None` is [`FundamentalSource::advance`].
    ///
    /// # Errors
    ///
    /// As [`FundamentalSource::advance`].
    pub fn advance_with(&mut self, term: Option<f64>) -> Result<FundamentalUpdate, SourceError> {
        let value = self.kernel.step_with(term)?;
        let t = self.next;
        self.next = t
            .checked_add(self.step)
            .map_err(|_| SourceError::ClockOverflow)?;
        Ok(FundamentalUpdate { t, value })
    }
}

/// The term the live adapter adds to a step (ADR 0017 section 2), from the
/// committed outputs of the step's window `[t_(n-1), t_n)`. `None` skips
/// the term.
pub trait LogTerm<T> {
    /// The term of the step at `t`, over `window`.
    ///
    /// # Errors
    ///
    /// A [`FundamentalError`] stops the run (ADR 0017 section 2 (c)).
    fn log_term(&mut self, t: SimTime, window: &[T]) -> Result<Option<f64>, FundamentalError>;
}

/// No term: the exogenous process (ADR 0006), whatever the window holds.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoTerm;

impl<T> LogTerm<T> for NoTerm {
    fn log_term(&mut self, _t: SimTime, _window: &[T]) -> Result<Option<f64>, FundamentalError> {
        Ok(None)
    }
}

/// The live adapter (ADR 0017 section 1; XM6-12): the internal kernel
/// stepped on the simulated clock from its `FUNDAMENTAL` stream, holding
/// the committed outputs `T` the host observes since the previous step.
///
/// The host calls [`LiveFundamental::observe`] with the outputs of each
/// committed input, and [`LiveFundamental::advance`] at the class 1 slot of
/// each step. Class 1 runs first in an instant (CORE 2), so the window of
/// the step at `t_n` holds exactly the outputs of `[t_(n-1), t_n)`. With
/// [`NoTerm`] the published path is that of [`FundamentalSource`].
#[derive(Debug, Clone)]
pub struct LiveFundamental<T, L> {
    source: FundamentalSource,
    term: L,
    window: Vec<T>,
    /// Outputs observed over the run.
    observed: u64,
    /// Each step's instant and window, when traced (tests).
    trace: Option<Vec<(SimTime, Vec<T>)>>,
}

impl<T, L: LogTerm<T>> LiveFundamental<T, L> {
    /// The adapter over `source`, adding `term`.
    #[must_use]
    pub const fn new(source: FundamentalSource, term: L) -> Self {
        Self {
            source,
            term,
            window: Vec::new(),
            observed: 0,
            trace: None,
        }
    }

    /// Keeps each step's instant and window from now on.
    pub fn trace(&mut self) {
        self.trace.get_or_insert_with(Vec::new);
    }

    /// The trace kept since [`LiveFundamental::trace`].
    pub fn take_trace(&mut self) -> Option<Vec<(SimTime, Vec<T>)>> {
        self.trace.take()
    }

    /// The instant of the next update.
    #[must_use]
    pub const fn next_time(&self) -> SimTime {
        self.source.next_time()
    }

    /// The outputs observed since the last step.
    #[must_use]
    pub fn window(&self) -> &[T] {
        &self.window
    }

    /// The term.
    #[must_use]
    pub const fn term(&self) -> &L {
        &self.term
    }

    /// The term, to register listings with it.
    pub const fn term_mut(&mut self) -> &mut L {
        &mut self.term
    }

    /// Outputs observed over the run.
    #[must_use]
    pub const fn observed(&self) -> u64 {
        self.observed
    }

    /// Adds committed outputs to the current window.
    pub fn observe(&mut self, outputs: impl IntoIterator<Item = T>) {
        let before = self.window.len();
        self.window.extend(outputs);
        self.observed += (self.window.len() - before) as u64;
    }

    /// Takes the next step with the window's term, then opens the next
    /// window.
    ///
    /// # Errors
    ///
    /// As [`FundamentalSource::advance`], and the term's error.
    pub fn advance(&mut self) -> Result<FundamentalUpdate, SourceError> {
        let t = self.source.next_time();
        let term = self.term.log_term(t, &self.window)?;
        match &mut self.trace {
            Some(trace) => trace.push((t, std::mem::take(&mut self.window))),
            None => self.window.clear(),
        }
        self.source.advance_with(term)
    }
}

/// The instrument kinds whose trades the feedback term counts (ADR 0017
/// section 2): bit 0 spot, bit 1 perpetual, bit 2 dated future. Options
/// are never counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FeedbackKinds(u8);

impl FeedbackKinds {
    /// Spot.
    pub const SPOT: Self = Self(1);
    /// Perpetual.
    pub const PERPETUAL: Self = Self(2);
    /// Dated future.
    pub const FUTURE: Self = Self(4);
    /// The default: spot and perpetual.
    pub const DEFAULT: Self = Self(3);
    /// Not a kind but how the volume is read (ADR 0017 section 2.2): only
    /// what the market makers of the run take or give counts, and they quote
    /// ahead of the marks by it. A set of this alone counts nothing, so it is
    /// refused as the empty one.
    pub const MAKERS: Self = Self(8);
    /// Nor is this (ADR 0017 section 2.3): an option the market makers trade
    /// counts by its delta, and what a trend follower trades counts nothing.
    /// Only beside [`Self::MAKERS`].
    pub const OPTIONS: Self = Self(16);

    /// The set of `bits`.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::InvalidParam`] for an empty set or an unknown bit.
    pub const fn from_bits(bits: u8) -> Result<Self, FundamentalError> {
        let kinds = Self::DEFAULT.with(Self::FUTURE).0;
        let reads = Self::MAKERS.0 | Self::OPTIONS.0;
        if bits & kinds == 0 || bits & !(kinds | reads) != 0 || bits & reads == Self::OPTIONS.0 {
            return Err(FundamentalError::InvalidParam("feedback.instruments"));
        }
        Ok(Self(bits))
    }

    /// The bits, as the manifest records them.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The union.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// True with [`Self::MAKERS`].
    #[must_use]
    pub const fn by_makers(self) -> bool {
        self.0 & Self::MAKERS.0 != 0
    }

    /// True with [`Self::OPTIONS`].
    #[must_use]
    pub const fn by_delta(self) -> bool {
        self.0 & Self::OPTIONS.0 != 0
    }

    /// True if trades of `kind` count.
    #[must_use]
    pub const fn counts(self, kind: &InstrumentKind) -> bool {
        let bit = match kind {
            InstrumentKind::Spot => 1,
            InstrumentKind::Perpetual => 2,
            InstrumentKind::Future => 4,
            InstrumentKind::Option { .. } => 0,
        };
        self.0 & bit != 0
    }
}

/// The parameters of the `linear-impact` mode (ADR 0017 section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinearImpactParams {
    /// Log return per XYZ of signed volume; nonzero, at most 9 decimals.
    pub lambda: Decimal,
    /// The counted kinds.
    pub instruments: FeedbackKinds,
    /// The cap `c`, `0 < c <= 2`, at most 9 decimals.
    pub cap: Decimal,
}

/// The fundamental's feedback, a declared run parameter (ADR 0006, ADR
/// 0017 section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Feedback {
    /// No feedback: the process reads nothing from the books.
    #[default]
    Exogenous,
    /// Linear impact on signed traded volume.
    LinearImpact(LinearImpactParams),
}

impl Feedback {
    /// Checks the parameters.
    ///
    /// # Errors
    ///
    /// As [`LinearImpact::new`].
    pub fn validate(&self) -> Result<(), FundamentalError> {
        match self {
            Self::Exogenous => Ok(()),
            Self::LinearImpact(p) => LinearImpact::new(p.lambda, p.cap).map(|_| ()),
        }
    }

    /// The term of this mode: `None` for `exogenous`.
    ///
    /// # Errors
    ///
    /// As [`Feedback::validate`].
    pub fn term(&self) -> Result<Option<LinearImpactTerm>, FundamentalError> {
        match self {
            Self::Exogenous => Ok(None),
            Self::LinearImpact(p) => Ok(Some(LinearImpactTerm {
                impact: LinearImpact::new(p.lambda, p.cap)?,
                instruments: p.instruments,
                factors: BTreeMap::new(),
                fault: None,
                retain: None,
                level: 0.0,
                level_cap: None,
            })),
        }
    }
}

/// `lot * contract_size` of a counted instrument, normalised, or `None`
/// if it overflows or has more than 9 decimals (ADR 0017 section 2 (c)):
/// validation refuses such a kind, and a listing of one stops the run.
#[must_use]
pub fn feedback_factor(lot: Decimal, contract_size: Decimal) -> Option<Decimal> {
    lot.checked_mul(contract_size)
        .map(|f| f.normalize())
        .filter(|f| f.scale() <= 9)
}

/// The `linear-impact` term over `Trade` outputs (ADR 0017 section 2):
/// `V_n` is exact in `Decimal`, `+1` for a taker buy and `-1` for a sell,
/// times `lots * lot * contract_size` of a counted instrument; the
/// multiplication by `lambda` and the clamp are
/// [`LinearImpact::term`]'s.
#[derive(Debug, Clone)]
pub struct LinearImpactTerm {
    impact: LinearImpact,
    instruments: FeedbackKinds,
    /// `lot * contract_size` of each listed instrument of a counted kind.
    factors: BTreeMap<InstrumentId, Decimal>,
    /// A listing the term cannot count.
    fault: Option<FundamentalError>,
    /// The share of the impact level kept per step, `2^(-1/h)` for a half
    /// life of `h` steps ([`LinearImpactTerm::with_half_life`]); `None`
    /// keeps every step's impact for good (ADR 0017 section 2).
    retain: Option<f64>,
    /// The impact level: the sum of the steps' clamped terms, each decayed
    /// by `retain` per step since. Only with `retain`.
    level: f64,
    /// The largest `|level|` ([`LinearImpactTerm::with_level_cap`]). Only
    /// with `retain`.
    level_cap: Option<f64>,
}

/// The smallest impact level kept: below it a decaying level is zero, so a
/// quiet market stops adding terms (the term is skipped again).
const MIN_IMPACT_LEVEL: f64 = 1e-12;

impl LinearImpactTerm {
    /// This term with a transient impact (ADR 0017 amendment,
    /// feat/liquidation-impact): each step's clamped term `x_n` moves an
    /// impact level `L_n = L_(n-1) * r + x_n`, `r = 2^(-1 / half_life)`
    /// with `half_life` in fundamental steps, and the step adds
    /// `L_n - L_(n-1)` to its log return. A trade moves the value at once
    /// by its term, and the move decays geometrically, half of it in
    /// `half_life` steps; the process's own path is unchanged. A step whose
    /// difference is exactly zero is skipped (a quiet market with no level).
    /// `r` is `libm::exp2` of an exact `f64` quotient
    /// ([`xynthex_kernels::fundamental::impact_retain`]), so the run stays
    /// `CrossPlatform`.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::InvalidParam`] for a zero half life.
    pub fn with_half_life(self, half_life: u32) -> Result<Self, FundamentalError> {
        let retain = xynthex_kernels::fundamental::impact_retain(half_life)
            .ok_or(FundamentalError::InvalidParam("feedback.half_life"))?;
        Ok(Self {
            retain: Some(retain),
            ..self
        })
    }

    /// This transient term with its level held within `cap` either way (ADR
    /// 0017 section 2.1, QA N37): `L_n = clamp(L_(n-1) * r + x_n, -cap,
    /// cap)`, so chained trades move the value at most `cap` (log units)
    /// from the process's own path.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::InvalidParam`] for a cap outside `(0, 2]` or with
    /// more than 9 decimals, or a term without a half life.
    pub fn with_level_cap(self, cap: Decimal) -> Result<Self, FundamentalError> {
        let level_cap = xynthex_kernels::fundamental::impact_level_cap(cap)
            .filter(|_| self.retain.is_some())
            .ok_or(FundamentalError::InvalidParam("feedback.level_cap"))?;
        Ok(Self {
            level_cap: Some(level_cap),
            ..self
        })
    }

    /// The impact level (log units); zero without a half life.
    #[must_use]
    pub const fn level(&self) -> f64 {
        self.level
    }

    /// The impact level once `window`, the trades since the last step, is in
    /// it: where the next step takes the value. `None` without a half life.
    ///
    /// # Errors
    ///
    /// As [`Self::volume`].
    pub fn level_with<'a>(
        &self,
        window: impl IntoIterator<Item = &'a Trade>,
    ) -> Result<Option<f64>, FundamentalError> {
        if self.retain.is_none() {
            return Ok(None);
        }
        let term = self.impact.term(self.volume(window)?)?;
        Ok(Some(self.within(self.level + term.unwrap_or(0.0))))
    }

    /// `level` within the bound.
    fn within(&self, level: f64) -> f64 {
        self.level_cap.map_or(level, |cap| level.clamp(-cap, cap))
    }

    /// True if trades of `instrument` count: it is listed and of a counted
    /// kind.
    #[must_use]
    pub fn counts(&self, instrument: InstrumentId) -> bool {
        self.factors.contains_key(&instrument)
    }

    /// Registers a listed instrument; one of an uncounted kind is ignored.
    /// A counted instrument whose `lot * contract_size` overflows or has
    /// more than 9 decimals (section 2 (c)) is a fault: the next step
    /// fails with [`FundamentalError::InvalidParam`] and the run stops.
    pub fn list(&mut self, spec: &ValidatedSpec) {
        let s = spec.spec();
        if !self.instruments.counts(&s.kind) {
            return;
        }
        match feedback_factor(s.lot, s.contract_size) {
            Some(factor) => {
                self.factors.insert(s.id, factor);
            }
            None => self.fault = Some(FundamentalError::InvalidParam("feedback.instruments")),
        }
    }

    /// `V_n` over `window`.
    ///
    /// # Errors
    ///
    /// [`FundamentalError::OutOfRange`] on overflow.
    pub fn volume<'a>(
        &self,
        window: impl IntoIterator<Item = &'a Trade>,
    ) -> Result<Decimal, FundamentalError> {
        let mut v = Decimal::ZERO;
        for trade in window {
            let Some(factor) = self.factors.get(&trade.instrument) else {
                continue;
            };
            let x = Decimal::from(trade.qty.0)
                .checked_mul(*factor)
                .ok_or(FundamentalError::OutOfRange)?;
            v = match trade.taker_side {
                Side::Buy => v.checked_add(x),
                Side::Sell => v.checked_sub(x),
            }
            .ok_or(FundamentalError::OutOfRange)?;
        }
        Ok(v)
    }
}

impl LogTerm<Trade> for LinearImpactTerm {
    fn log_term(&mut self, _t: SimTime, window: &[Trade]) -> Result<Option<f64>, FundamentalError> {
        self.log_term_of(window.iter())
    }
}

/// Over trades timed by the instant of the input that committed them.
impl LogTerm<(SimTime, Trade)> for LinearImpactTerm {
    fn log_term(
        &mut self,
        _t: SimTime,
        window: &[(SimTime, Trade)],
    ) -> Result<Option<f64>, FundamentalError> {
        self.log_term_of(window.iter().map(|(_, trade)| trade))
    }
}

impl LinearImpactTerm {
    fn log_term_of<'a>(
        &mut self,
        window: impl Iterator<Item = &'a Trade>,
    ) -> Result<Option<f64>, FundamentalError> {
        if let Some(e) = self.fault {
            return Err(e);
        }
        let term = self.impact.term(self.volume(window)?)?;
        let Some(retain) = self.retain else {
            return Ok(term);
        };
        if term.is_none() && self.level == 0.0 {
            return Ok(None);
        }
        let mut level = self.within(self.level * retain + term.unwrap_or(0.0));
        if level.abs() < MIN_IMPACT_LEVEL {
            level = 0.0;
        }
        let delta = level - self.level;
        self.level = level;
        Ok((delta != 0.0).then_some(delta))
    }
}

impl<T, L: LogTerm<T>> LogTerm<T> for Option<L> {
    fn log_term(&mut self, t: SimTime, window: &[T]) -> Result<Option<f64>, FundamentalError> {
        match self {
            Some(term) => term.log_term(t, window),
            None => Ok(None),
        }
    }
}
