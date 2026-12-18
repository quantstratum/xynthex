//! The full listing at `t_0` (ECON 3.1, 3.5, 3.6 and 3.9; XM3-06), for
//! `lifecycle.listing = grid`.
//!
//! [`grid_specs`] turns the grid of [`crate::calendar`] into instrument
//! specs in the ECON 3.1 order: spot, futures by expiry, the perpetual,
//! then options by (expiry, strike, call before put). Each chain's strikes
//! come from the integer generator around its rule 3 forward
//! `F_model(t_0, T)`, which the caller supplies, so the plan reads no book.

use std::collections::BTreeMap;

use crate::calendar::{
    Calendar, CalendarError, Grid, NS_PER_DAY, StrikeParams, grid_at, initial_grid, window,
};
use crate::ledger::fees::FeeSchedule;
use xynthex_types::{
    AssetCode, CashQuantum, DatedTerms, Decimal, FeeScheduleId, InstrumentId, InstrumentKind,
    InstrumentSpec, Lots, OptionRight, SimDuration, SimTime, Ticks, TypesError, ValidatedSpec,
};

/// Why the listing plan failed. It is a validation error before the run,
/// or a halt at `t_0`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ListingPlanError {
    /// The calendar, the grid or the strike lattice.
    #[error(transparent)]
    Calendar(#[from] CalendarError),
    /// A spec failed validation.
    #[error(transparent)]
    Spec(#[from] TypesError),
    /// The strike centre could not be computed.
    #[error("strike centre of expiry {0}: {1}")]
    Centre(SimTime, String),
    /// `E_fut` is not a subset of `E_opt` (ADR 0004); it cannot happen by
    /// construction and is still checked.
    #[error("a futures expiry has no option chain")]
    FuturesNotInOptions,
    /// More instruments than `u32` ids.
    #[error("instrument ids exhausted")]
    Ids,
}

/// The per-kind terms of a listed instrument, without its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// Contract size `M`.
    pub contract_size: Decimal,
    /// Tick.
    pub tick: Decimal,
    /// Lot.
    pub lot: Decimal,
    /// Smallest order, in lots.
    pub min_qty: Lots,
    /// Largest order, in lots.
    pub max_qty: Lots,
    /// Fee schedule.
    pub fee_schedule: FeeScheduleId,
    /// Market order collar.
    pub collar: Ticks,
    /// Fee schedule values the ledger applies (ECON 10.4).
    pub fees: FeeSchedule,
}

/// The parameters of a `grid` listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridListing {
    /// The run calendar.
    pub calendar: Calendar,
    /// The strike generator.
    pub strikes: StrikeParams,
    /// `lifecycle.futures_second_weekly`.
    pub second_weekly: bool,
    /// Settlement window `W` of every dated instrument.
    pub window: SimDuration,
    /// The listing at `t_0` has no lead (ADR 0025): every expiry after
    /// `t_0` is listed, not only those past `t_0 + min_listing_lead`, so a
    /// run continued from another holds the expiries that run listed and
    /// settles them. An expiry whose window `(T - W, T]` opens before `t_0`
    /// keeps the window carried from the runs before
    /// ([`GridListing::window_starts`]), or else is listed with its window
    /// cut to `(t_0, T]` ([`GridListing::window_at`]). `false` keeps the
    /// ECON 3.6 lead.
    pub near_at_start: bool,
    /// The windows that opened in earlier runs (ADR 0025 addendum), by
    /// expiry: their start. Such an expiry listed at `t_0` keeps the
    /// window `(start, T]`, `start` its true start `T - W` unless the first
    /// run that fixed it started inside it; the reference engine starts it
    /// from the samples those runs fixed. Empty everywhere else.
    pub window_starts: BTreeMap<SimTime, SimTime>,
    /// Underlying (`XYZ`).
    pub underlying: AssetCode,
    /// Quote and settlement currency (`USDC`).
    pub quote: AssetCode,
    /// Spot terms.
    pub spot: Template,
    /// Futures terms.
    pub future: Template,
    /// Perpetual terms.
    pub perpetual: Template,
    /// Option terms.
    pub option: Template,
    /// The cash quantum the specs are validated against.
    pub cash_quantum: CashQuantum,
}

impl GridListing {
    /// Every ECON 3.7 rejection for a run that starts at `t0` with fixing
    /// interval `delta` and index interval `index_interval`, before the run: the calendar, the window, the
    /// alignment, the strike parameters and the refresh interval, and the
    /// initial grid within the years 1970 to 9999.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError::Calendar`] with the first failing rule.
    pub fn validate(
        &self,
        t0: SimTime,
        delta: SimDuration,
        index_interval: SimDuration,
    ) -> Result<(), ListingPlanError> {
        self.calendar
            .validate_run(t0, self.window, delta, index_interval)?;
        self.strikes.validate_with(&self.calendar)?;
        let grid = self.start_grid(t0)?;
        // A cut window is a positive multiple of the fixing interval too.
        let listed: Vec<SimTime> = grid
            .option_days()
            .iter()
            .map(|n| self.calendar.expiry(*n))
            .collect::<Result<_, _>>()?;
        for expiry in &listed {
            let w = self.window_at(*expiry, t0);
            if w.0 == 0 || !w.0.is_multiple_of(delta.0) {
                return Err(ListingPlanError::Calendar(CalendarError::Sampling(
                    "the window must be a positive multiple of the fixing interval",
                )));
            }
        }
        // A carried window opened before `t_0`, inside `W`, on a listed
        // expiry.
        for (expiry, start) in &self.window_starts {
            if !listed.contains(expiry)
                || *start >= t0
                || expiry.since(*start).is_none_or(|w| w > self.window)
            {
                return Err(ListingPlanError::Calendar(CalendarError::Sampling(
                    "a carried window must open before t_0, within W, on a listed expiry",
                )));
            }
        }
        Ok(())
    }

    /// The grid listed at `t0`: [`initial_grid`], or with
    /// [`GridListing::near_at_start`] every date after `t0`
    /// ([`grid_at`] at `t0`).
    ///
    /// # Errors
    ///
    /// As [`grid_at`].
    pub fn start_grid(&self, t0: SimTime) -> Result<Grid, CalendarError> {
        if self.near_at_start {
            grid_at(&self.calendar, t0, self.second_weekly)
        } else {
            initial_grid(&self.calendar, t0, self.second_weekly)
        }
    }

    /// The settlement window of expiry `expiry` listed at `t`:
    /// `min(W, T - t)`. It is `W` for every listing with the ECON 3.6 lead
    /// (`W <= min_listing_lead <= T - t`); only an expiry listed at `t_0`
    /// with [`GridListing::near_at_start`] inside its window gets the cut
    /// window `(t, T]`, unless the window opened in an earlier run
    /// ([`GridListing::window_starts`]): it keeps `(start, T]`.
    #[must_use]
    pub fn window_at(&self, expiry: SimTime, t: SimTime) -> SimDuration {
        if let Some(start) = self.window_starts.get(&expiry)
            && *start < t
        {
            return SimDuration(expiry.0.saturating_sub(start.0));
        }
        SimDuration(self.window.0.min(expiry.0.saturating_sub(t.0)))
    }
}

/// The listing key of day `n` (ECON 3.7): `None` on the real calendar,
/// where it is the expiry itself; otherwise the nominal instant
/// `n * 86 400 s + expiry_time_of_day`.
fn date_key(cal: &Calendar, n: i64) -> Result<Option<SimTime>, CalendarError> {
    if cal.is_real() {
        return Ok(None);
    }
    u64::try_from(n)
        .ok()
        .and_then(|d| d.checked_mul(NS_PER_DAY))
        .and_then(|v| v.checked_add(cal.expiry_time_of_day.0))
        .map(|v| Some(SimTime(v)))
        .ok_or(CalendarError::OutOfRange)
}

/// One listed instrument: its validated spec, collar and fee schedule.
pub type Listing = (ValidatedSpec, Ticks, FeeSchedule);

/// The strike lattice of a listed chain (ECON 3.9): spacing `d` fixed at
/// listing, and its current lowest and highest strike.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chain {
    /// Expiry instant.
    pub expiry: SimTime,
    /// Calendar day of the expiry.
    pub day: i64,
    /// Spacing.
    pub d: u64,
    /// Lowest strike.
    pub lo: u64,
    /// Highest strike.
    pub hi: u64,
    /// Listing instant.
    pub listed: SimTime,
    /// Option series (calls and puts) this chain gained by refresh.
    pub refresh_series: u64,
}

impl Chain {
    /// The strikes a refresh at centre `c` adds (ECON 3.9), ascending: every
    /// multiple of `d` in `[min(lo, lo'), lo)` and in `(hi, max(hi, hi'))`,
    /// with `(lo', hi')` the window of the listing rule for `c` and this
    /// chain's `d`. The chain's bounds widen to cover them.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Strikes`] for a centre out of range.
    pub fn refresh(&mut self, c: Decimal, count: u32) -> Result<Vec<u64>, CalendarError> {
        let (lo2, hi2) = window(c, self.d, count)?;
        let mut added = Vec::new();
        let mut k = lo2.min(self.lo);
        while k < self.lo {
            added.push(k);
            k += self.d;
        }
        let mut k = self.hi + self.d;
        while k <= hi2.max(self.hi) {
            added.push(k);
            k += self.d;
        }
        self.lo = self.lo.min(lo2);
        self.hi = self.hi.max(hi2);
        self.refresh_series += 2 * added.len() as u64;
        Ok(added)
    }
}

/// Builds specs with consecutive ids from `first`, listed at `t`.
pub struct Builder<'a> {
    params: &'a GridListing,
    t: SimTime,
    first: usize,
    out: Vec<Listing>,
}

impl<'a> Builder<'a> {
    /// A builder for listings at `t` whose first id is `first`.
    #[must_use]
    pub const fn new(params: &'a GridListing, t: SimTime, first: usize) -> Self {
        Self {
            params,
            t,
            first,
            out: Vec::new(),
        }
    }

    /// The listings built so far, in id order.
    #[must_use]
    pub fn finish(self) -> Vec<Listing> {
        self.out
    }

    fn push(
        &mut self,
        kind: InstrumentKind,
        template: &Template,
        dated: Option<DatedTerms>,
    ) -> Result<(), ListingPlanError> {
        let n = self
            .first
            .checked_add(self.out.len())
            .ok_or(ListingPlanError::Ids)?;
        let id = InstrumentId(u32::try_from(n).map_err(|_| ListingPlanError::Ids)?);
        let p = self.params;
        let mut spec = InstrumentSpec {
            id,
            symbol: String::new(),
            kind,
            underlying: p.underlying,
            quote: p.quote,
            settlement: p.quote,
            contract_size: template.contract_size,
            tick: template.tick,
            lot: template.lot,
            min_qty: template.min_qty,
            max_qty: template.max_qty,
            fee_schedule: template.fee_schedule,
            dated,
        };
        spec.symbol = spec.canonical_symbol()?;
        self.out.push((
            spec.validate(p.cash_quantum)?,
            template.collar,
            template.fees,
        ));
        Ok(())
    }

    /// The dated terms of day `n`, listed at `t`.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError::Calendar`].
    pub fn terms(&self, n: i64) -> Result<DatedTerms, ListingPlanError> {
        let cal = &self.params.calendar;
        let expiry = cal.expiry(n)?;
        // A window that opened in an earlier run (ADR 0025 addendum) was
        // listed by then: the listing time is its start, so the window
        // fits between listing and expiry.
        let listing_time = self
            .params
            .window_starts
            .get(&expiry)
            .map_or(self.t, |start| self.t.min(*start));
        Ok(DatedTerms {
            expiry,
            listing_time,
            settlement_window: self.params.window_at(expiry, self.t),
            date_key: date_key(cal, n)?,
        })
    }

    /// Spot.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn spot(&mut self) -> Result<(), ListingPlanError> {
        let t = self.params.spot.clone();
        self.push(InstrumentKind::Spot, &t, None)
    }

    /// The perpetual.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn perpetual(&mut self) -> Result<(), ListingPlanError> {
        let t = self.params.perpetual.clone();
        self.push(InstrumentKind::Perpetual, &t, None)
    }

    /// The future of day `n`.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn future(&mut self, n: i64) -> Result<(), ListingPlanError> {
        let dated = self.terms(n)?;
        let t = self.params.future.clone();
        self.push(InstrumentKind::Future, &t, Some(dated))
    }

    /// Calls and puts at `strikes`, ascending, call before put.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn strikes(&mut self, n: i64, strikes: &[u64]) -> Result<(), ListingPlanError> {
        let dated = self.terms(n)?;
        let t = self.params.option.clone();
        for strike in strikes {
            for right in [OptionRight::Call, OptionRight::Put] {
                self.push(
                    InstrumentKind::Option {
                        strike: *strike,
                        right,
                    },
                    &t,
                    Some(dated),
                )?;
            }
        }
        Ok(())
    }

    /// A new chain of day `n` around the centre `c` (ECON 3.9): its spacing
    /// from the calendar days to expiry at `t`, and its listing grid.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn chain(&mut self, n: i64, c: Decimal) -> Result<Chain, ListingPlanError> {
        self.chain_keeping(n, c, &[])
    }

    /// [`Self::chain`] that also lists the strikes `keep` (ADR 0026: the
    /// strikes of carried option positions), ascending with the listing
    /// grid. The chain's lattice (`d`, `lo`, `hi`) is the listing grid's
    /// alone: a kept strike outside it, or off it, is listed but does not
    /// widen it.
    ///
    /// # Errors
    ///
    /// [`ListingPlanError`].
    pub fn chain_keeping(
        &mut self,
        n: i64,
        c: Decimal,
        keep: &[u64],
    ) -> Result<Chain, ListingPlanError> {
        let cal = &self.params.calendar;
        let days = n
            .checked_sub(cal.day_of(self.t)?)
            .ok_or(ListingPlanError::Calendar(CalendarError::OutOfRange))?;
        let d = self.params.strikes.spacing(days)?;
        let grid = self.params.strikes.listing_grid(c, d)?;
        if keep.iter().all(|k| grid.contains(k)) {
            self.strikes(n, &grid)?;
        } else {
            let all: std::collections::BTreeSet<u64> = grid.iter().chain(keep).copied().collect();
            self.strikes(n, &all.into_iter().collect::<Vec<_>>())?;
        }
        Ok(Chain {
            expiry: cal.expiry(n)?,
            day: n,
            d,
            lo: grid.first().copied().unwrap_or(d),
            hi: grid.last().copied().unwrap_or(d),
            listed: self.t,
            refresh_series: 0,
        })
    }
}

/// The specs of the full listing at `t_0`, validated, with their collars
/// and fee schedules, in the ECON 3.1 order, and the chains listed.
/// `centre(T)` is `F_model(t_0, T)` published at the forward decimals.
/// Ids start at `first`, the number of instruments already listed.
/// `keep` are the symbols of carried positions (ADR 0026): an option
/// symbol of a listed expiry has its strike listed in its chain (call and
/// put) even when the chain, centred anew, leaves it out.
///
/// # Errors
///
/// [`ListingPlanError`].
pub fn grid_specs<F>(
    params: &GridListing,
    t0: SimTime,
    first: usize,
    keep: &[String],
    mut centre: F,
) -> Result<(Vec<Listing>, Vec<Chain>), ListingPlanError>
where
    F: FnMut(SimTime) -> Result<Decimal, String>,
{
    let cal = &params.calendar;
    cal.validate()?;
    params.strikes.validate_with(cal)?;
    let grid = params.start_grid(t0)?;
    let options = grid.option_days();
    let futures = grid.future_days();
    if futures.iter().any(|d| !options.contains(d)) {
        return Err(ListingPlanError::FuturesNotInOptions);
    }
    let mut b = Builder::new(params, t0, first);
    b.spot()?;
    for n in &futures {
        b.future(*n)?;
    }
    b.perpetual()?;
    let mut chains = Vec::new();
    for n in &options {
        let expiry = cal.expiry(*n)?;
        let c = centre(expiry).map_err(|e| ListingPlanError::Centre(expiry, e))?;
        let kept = kept_strikes(params, &b.terms(*n)?, keep);
        chains.push(b.chain_keeping(*n, c, &kept)?);
    }
    Ok((b.finish(), chains))
}

/// The strikes of the option symbols in `keep` (ECON 3.1
/// `XYZ-YYYYMMDD-STRIKE-C|P`) of the expiry `terms`, ascending, without
/// repeats. A symbol is matched only in its canonical form: the strike in
/// decimal digits with no leading zero, so the instrument listed for it
/// has the same symbol.
fn kept_strikes(params: &GridListing, terms: &DatedTerms, keep: &[String]) -> Vec<u64> {
    if keep.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{}-{}-", params.underlying, terms.key().yyyymmdd());
    let strikes: std::collections::BTreeSet<u64> = keep
        .iter()
        .filter_map(|s| {
            let rest = s.strip_prefix(&prefix)?;
            let k = rest
                .strip_suffix("-C")
                .or_else(|| rest.strip_suffix("-P"))?;
            let strike: u64 = k.parse().ok()?;
            (strike > 0 && strike.to_string() == k).then_some(strike)
        })
        .collect();
    strikes.into_iter().collect()
}
