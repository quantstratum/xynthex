//! The run calendar, the expiry grid and the strike generator (ECON 3.6,
//! 3.7 and 3.9; XM3-06).
//!
//! Everything here is a pure function of declared parameters and an
//! instant, in integer arithmetic (and `Decimal` for the strike centre):
//! no clock, no state. The lifecycle lists from these functions at `t_0`
//! and, from XM3-07, at every roll.

use xynthex_types::{Decimal, SimDuration, SimTime};

/// Nanoseconds in one real day.
pub const NS_PER_DAY: u64 = 86_400_000_000_000;
const NS_PER_MS: u64 = 1_000_000;
/// Day number of 10000-01-01: listed dates must be before it (ECON 3.7).
const DAY_YEAR_10000: i64 = 2_932_897;

/// Why a calendar, a grid or a strike lattice is refused. Each is a typed
/// rejection at validation, or a halt during the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CalendarError {
    /// A duration or instant is not a whole millisecond.
    #[error("calendar parameter `{0}` must be a whole millisecond")]
    NotWholeMs(&'static str),
    /// `calendar.day` is zero.
    #[error("calendar.day must be positive")]
    ZeroDay,
    /// `expiry_time_of_day >= calendar.day`.
    #[error("expiry_time_of_day must be shorter than calendar.day")]
    TimeOfDay,
    /// A real-length day with an anchor other than the epoch.
    #[error("calendar.day of 86 400 s requires the default anchor")]
    RealDayAnchor,
    /// `t_0` before the anchor instant.
    #[error("t_0 is before calendar.anchor_instant")]
    StartBeforeAnchor,
    /// The settlement window does not fit a listing.
    #[error("settlement window W must be at most {0}")]
    WindowTooLong(&'static str),
    /// The window is not a multiple of the fixing interval, or the fixing
    /// interval not a multiple of the index interval (ECON 7).
    #[error("sampling: {0}")]
    Sampling(&'static str),
    /// An expiry instant is not aligned to the fixing interval (ECON 7).
    #[error("expiry instants must be multiples of the sampling interval")]
    Alignment,
    /// A date outside the years 1970 to 9999, or an instant past `u64`.
    #[error("calendar date out of range")]
    OutOfRange,
    /// A strike parameter is out of its domain.
    #[error("invalid strike parameter: {0}")]
    Strikes(&'static str),
}

/// The run calendar (ECON 3.7). `anchor_day` is the day number `n_a` of
/// `calendar.anchor_date` (days since 1970-01-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Calendar {
    /// Length of one calendar day on the simulated clock.
    pub day: SimDuration,
    /// The instant at which the anchor date starts.
    pub anchor_instant: SimTime,
    /// Day number of the anchor date.
    pub anchor_day: i64,
    /// Offset of the expiry instant from the start of its day.
    pub expiry_time_of_day: SimDuration,
    /// Cut-off lead of the initial grid.
    pub min_listing_lead: SimDuration,
}

impl Calendar {
    /// The real UTC calendar with expiries at `expiry_time_of_day`.
    #[must_use]
    pub const fn real(expiry_time_of_day: SimDuration, min_listing_lead: SimDuration) -> Self {
        Self {
            day: SimDuration(NS_PER_DAY),
            anchor_instant: SimTime(0),
            anchor_day: 0,
            expiry_time_of_day,
            min_listing_lead,
        }
    }

    /// True for the real calendar (one day of 86 400 s at the epoch).
    #[must_use]
    pub const fn is_real(&self) -> bool {
        self.day.0 == NS_PER_DAY && self.anchor_instant.0 == 0 && self.anchor_day == 0
    }

    /// The checks of ECON 3.7 that do not depend on the run: whole ms,
    /// a positive day, the time of day inside it and the real-day anchor.
    ///
    /// # Errors
    ///
    /// The first failing check as a [`CalendarError`].
    pub fn validate(&self) -> Result<(), CalendarError> {
        for (name, ns) in [
            ("calendar.day", self.day.0),
            ("calendar.anchor_instant", self.anchor_instant.0),
            ("expiry_time_of_day", self.expiry_time_of_day.0),
            ("min_listing_lead", self.min_listing_lead.0),
        ] {
            if ns % NS_PER_MS != 0 {
                return Err(CalendarError::NotWholeMs(name));
            }
        }
        if self.day.0 == 0 {
            return Err(CalendarError::ZeroDay);
        }
        if self.expiry_time_of_day.0 >= self.day.0 {
            return Err(CalendarError::TimeOfDay);
        }
        if self.day.0 == NS_PER_DAY && (self.anchor_instant.0 != 0 || self.anchor_day != 0) {
            return Err(CalendarError::RealDayAnchor);
        }
        if !(0..DAY_YEAR_10000).contains(&self.anchor_day) {
            return Err(CalendarError::OutOfRange);
        }
        Ok(())
    }

    /// The checks of ECON 3.7 that involve the run: `t_0` not before the
    /// anchor, the window `w` within the listing lead and two days, `w` a
    /// multiple of `delta` and `delta` of `index_interval` (ECON 7), and
    /// every expiry instant a multiple of `delta`.
    ///
    /// # Errors
    ///
    /// The first failing check as a [`CalendarError`].
    pub fn validate_run(
        &self,
        t0: SimTime,
        w: SimDuration,
        delta: SimDuration,
        index_interval: SimDuration,
    ) -> Result<(), CalendarError> {
        self.validate()?;
        if delta.0 == 0 || w.0 == 0 || !w.0.is_multiple_of(delta.0) {
            return Err(CalendarError::Sampling(
                "the window must be a positive multiple of the fixing interval",
            ));
        }
        if index_interval.0 == 0 || !delta.0.is_multiple_of(index_interval.0) {
            return Err(CalendarError::Sampling(
                "the fixing interval must be a multiple of the index interval",
            ));
        }
        if t0 < self.anchor_instant {
            return Err(CalendarError::StartBeforeAnchor);
        }
        if w > self.min_listing_lead {
            return Err(CalendarError::WindowTooLong("min_listing_lead"));
        }
        let two_days = self.day.0.checked_mul(2).ok_or(CalendarError::OutOfRange)?;
        if w.0 > two_days {
            return Err(CalendarError::WindowTooLong("2 * calendar.day"));
        }
        // T(n) = a + k * day + tod: aligned for every k iff a + tod and day are.
        let first = self
            .anchor_instant
            .0
            .checked_add(self.expiry_time_of_day.0)
            .ok_or(CalendarError::OutOfRange)?;
        if delta.0 == 0 || first % delta.0 != 0 || !self.day.0.is_multiple_of(delta.0) {
            return Err(CalendarError::Alignment);
        }
        Ok(())
    }

    /// The day number `n(t)` of an instant `t >= a`.
    ///
    /// # Errors
    ///
    /// [`CalendarError::StartBeforeAnchor`] for `t < a`.
    pub fn day_of(&self, t: SimTime) -> Result<i64, CalendarError> {
        let since =
            t.0.checked_sub(self.anchor_instant.0)
                .ok_or(CalendarError::StartBeforeAnchor)?;
        let days = i64::try_from(since / self.day.0).map_err(|_| CalendarError::OutOfRange)?;
        self.anchor_day
            .checked_add(days)
            .ok_or(CalendarError::OutOfRange)
    }

    /// The expiry instant `T(n)` of day `n >= n_a`.
    ///
    /// # Errors
    ///
    /// [`CalendarError::OutOfRange`] before the anchor, from year 10000 on,
    /// or past `u64` nanoseconds.
    pub fn expiry(&self, n: i64) -> Result<SimTime, CalendarError> {
        if n >= DAY_YEAR_10000 {
            return Err(CalendarError::OutOfRange);
        }
        let k = u64::try_from(n - self.anchor_day).map_err(|_| CalendarError::OutOfRange)?;
        k.checked_mul(self.day.0)
            .and_then(|v| v.checked_add(self.anchor_instant.0))
            .and_then(|v| v.checked_add(self.expiry_time_of_day.0))
            .map(SimTime)
            .ok_or(CalendarError::OutOfRange)
    }

    /// The first day in play at the cut-off `u`: the least `n` with
    /// `T(n) > u`.
    fn first_in_play(&self, u: SimTime) -> Result<i64, CalendarError> {
        let n = self.day_of(u)?;
        Ok(if self.expiry(n)? > u { n } else { n + 1 })
    }
}

/// The civil date `(year, month, day)` of a day number (proleptic
/// Gregorian, day 0 = 1970-01-01).
#[must_use]
pub fn civil(n: i64) -> (i64, u32, u32) {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    // 1 <= m <= 12 and 1 <= d <= 31 by construction.
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// The day number of a civil date.
#[must_use]
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYYMMDD` of a day number, as in instrument symbols (ECON 3.1).
#[must_use]
pub fn yyyymmdd(n: i64) -> String {
    let (y, m, d) = civil(n);
    format!("{y:04}{m:02}{d:02}")
}

/// 0 for Monday to 6 for Sunday; day 0 was a Thursday.
fn weekday(n: i64) -> i64 {
    (n + 3).rem_euclid(7)
}

fn is_friday(n: i64) -> bool {
    weekday(n) == 4
}

/// True if `n` is the last Friday of its month.
fn is_last_friday(n: i64) -> bool {
    is_friday(n) && civil(n + 7).1 != civil(n).1
}

/// An expiry rule (ECON 3.6), in the fixed order `D, W, M, Q`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// Every date.
    Daily,
    /// Every Friday.
    Weekly,
    /// The last Friday of every month.
    Monthly,
    /// The last Friday of March, June, September and December.
    Quarterly,
}

impl Rule {
    /// The four rules in their order.
    pub const ALL: [Self; 4] = [Self::Daily, Self::Weekly, Self::Monthly, Self::Quarterly];

    /// True if day `n` matches the rule.
    #[must_use]
    pub fn matches(self, n: i64) -> bool {
        match self {
            Self::Daily => true,
            Self::Weekly => is_friday(n),
            Self::Monthly => is_last_friday(n),
            Self::Quarterly => is_last_friday(n) && civil(n).1.is_multiple_of(3),
        }
    }

    /// The class of a date: the last rule in the order that it matches.
    #[must_use]
    pub fn class_of(n: i64) -> Self {
        Self::ALL
            .into_iter()
            .rev()
            .find(|r| r.matches(n))
            .unwrap_or(Self::Daily)
    }
}

/// One listed expiry date and the rule that owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owned {
    /// Day number.
    pub day: i64,
    /// Owning rule.
    pub rule: Rule,
}

/// The grid at a cut-off (ECON 3.6): option and futures expiries, each in
/// the order the rules took them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    /// `E_opt(u)`: 8 dates, two per rule, in rule order.
    pub options: Vec<Owned>,
    /// `E_fut(u)`: 5 dates (4 without the second weekly), in rule order.
    pub futures: Vec<Owned>,
}

impl Grid {
    /// The option expiry days, ascending.
    #[must_use]
    pub fn option_days(&self) -> Vec<i64> {
        sorted_days(&self.options)
    }

    /// The futures expiry days, ascending.
    #[must_use]
    pub fn future_days(&self) -> Vec<i64> {
        sorted_days(&self.futures)
    }
}

fn sorted_days(v: &[Owned]) -> Vec<i64> {
    let mut d: Vec<i64> = v.iter().map(|o| o.day).collect();
    d.sort_unstable();
    d
}

/// Takes, for each `(rule, count)` in order, the next `count` dates in play
/// from `first` that no earlier rule has taken.
fn take(first: i64, plan: &[(Rule, usize)]) -> Result<Vec<Owned>, CalendarError> {
    let mut out: Vec<Owned> = Vec::new();
    for &(rule, count) in plan {
        let mut picked = 0;
        let mut n = first;
        while picked < count {
            if n >= DAY_YEAR_10000 {
                return Err(CalendarError::OutOfRange);
            }
            if rule.matches(n) && !out.iter().any(|o| o.day == n) {
                out.push(Owned { day: n, rule });
                picked += 1;
            }
            n += 1;
        }
    }
    Ok(out)
}

/// `E_opt(u)` and `E_fut(u)` (ECON 3.6): the dates in play are those with
/// `T(n) > u`; option rules `D, W, M, Q` take two each, futures rules
/// `W` (two, or one without the second weekly), `M` (one) and `Q` (two),
/// each skipping dates an earlier rule of its own set took.
///
/// # Errors
///
/// [`CalendarError`] for a cut-off before the anchor or a date beyond
/// year 9999.
pub fn grid_at(cal: &Calendar, u: SimTime, second_weekly: bool) -> Result<Grid, CalendarError> {
    let first = cal.first_in_play(u)?;
    let options = take(
        first,
        &[
            (Rule::Daily, 2),
            (Rule::Weekly, 2),
            (Rule::Monthly, 2),
            (Rule::Quarterly, 2),
        ],
    )?;
    let weekly = if second_weekly { 2 } else { 1 };
    let futures = take(
        first,
        &[
            (Rule::Weekly, weekly),
            (Rule::Monthly, 1),
            (Rule::Quarterly, 2),
        ],
    )?;
    for o in options.iter().chain(&futures) {
        cal.expiry(o.day)?;
    }
    Ok(Grid { options, futures })
}

/// The initial grid: the cut-off is `t_0 + min_listing_lead`.
///
/// # Errors
///
/// As [`grid_at`].
pub fn initial_grid(
    cal: &Calendar,
    t0: SimTime,
    second_weekly: bool,
) -> Result<Grid, CalendarError> {
    let u =
        t0.0.checked_add(cal.min_listing_lead.0)
            .map(SimTime)
            .ok_or(CalendarError::OutOfRange)?;
    grid_at(cal, u, second_weekly)
}

/// Strike generator parameters (ECON 3.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrikeParams {
    /// Reference level `S_0` in USDC.
    pub s0: Decimal,
    /// `n_K`: even, at least 2.
    pub count: u32,
    /// Spacing per bucket, in basis points of `S_0`; one more than the
    /// bounds.
    pub spacing_bps: Vec<u32>,
    /// Upper bounds, in calendar days to expiry at listing, ascending.
    pub spacing_days: Vec<i64>,
    /// `strikes.refresh_interval`; `None` is `off` (ECON 3.9). Its default
    /// is `calendar.day`, so [`Default`] holds the real day and a
    /// compressed calendar sets its own. Refresh itself is XM3-07; the
    /// value is validated with the calendar here.
    pub refresh_interval: Option<SimDuration>,
}

impl Default for StrikeParams {
    fn default() -> Self {
        Self {
            s0: Decimal::ONE_THOUSAND,
            count: 40,
            spacing_bps: vec![100, 250, 500],
            spacing_days: vec![7, 35],
            refresh_interval: Some(SimDuration(NS_PER_DAY)),
        }
    }
}

/// The round step nearest `raw` (ECON 3.7): the steps are 1, 2 and 5, then
/// `{1, 2, 2.5, 5} * 10^k` for `k >= 1` (10, 20, 25, 50, 100, 200, 250,
/// 500, ...), whole USDC; `raw` at most 1 is 1. Nearest in ratio: between
/// two consecutive steps `a < b`, `raw` takes `b` when `raw^2 > a * b`
/// (above their geometric mean) and `a` otherwise, so a tie goes down
/// (no step pair has a whole geometric mean, so none occurs). Exact
/// decimal arithmetic, no floats. `None` if the step or `raw^2` overflows.
#[must_use]
pub fn nice_spacing(raw: Decimal) -> Option<u64> {
    if raw <= Decimal::ONE {
        return Some(1);
    }
    let mut below: u64 = 1;
    let mut scale: u64 = 1;
    loop {
        let steps = if scale == 1 {
            vec![2, 5, 10]
        } else {
            vec![
                scale.checked_mul(2)?,
                scale.checked_mul(5)? / 2,
                scale.checked_mul(5)?,
                scale.checked_mul(10)?,
            ]
        };
        for step in steps {
            if Decimal::from(step) >= raw {
                let square = raw.checked_mul(raw)?;
                let mean = Decimal::from(below).checked_mul(Decimal::from(step))?;
                return Some(if square > mean { step } else { below });
            }
            below = step;
        }
        scale = scale.checked_mul(10)?;
    }
}

impl StrikeParams {
    /// The checks of ECON 3.7 and 3.9 on the strike parameters.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Strikes`] naming the rule.
    pub fn validate(&self) -> Result<(), CalendarError> {
        if self.s0 <= Decimal::ZERO {
            return Err(CalendarError::Strikes("S_0 must be positive"));
        }
        if self.count < 2 || !self.count.is_multiple_of(2) {
            return Err(CalendarError::Strikes(
                "strikes.count must be even and at least 2",
            ));
        }
        if self.spacing_bps.len() != self.spacing_days.len() + 1 {
            return Err(CalendarError::Strikes(
                "strikes.spacing_bps needs one more value than strikes.spacing_days",
            ));
        }
        if self.spacing_bps.contains(&0) {
            return Err(CalendarError::Strikes(
                "strikes.spacing_bps must be positive",
            ));
        }
        if self.spacing_days.windows(2).any(|w| w[0] >= w[1])
            || self.spacing_days.first().is_some_and(|d| *d < 0)
        {
            return Err(CalendarError::Strikes(
                "strikes.spacing_days must be ascending and not negative",
            ));
        }
        Ok(())
    }

    /// [`Self::validate`] plus the refresh interval against the calendar:
    /// `off`, or a positive whole number of ms that divides
    /// `calendar.day`.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Strikes`] naming the rule.
    pub fn validate_with(&self, cal: &Calendar) -> Result<(), CalendarError> {
        self.validate()?;
        if let Some(r) = self.refresh_interval
            && (r.0 == 0 || !r.0.is_multiple_of(NS_PER_MS) || !cal.day.0.is_multiple_of(r.0))
        {
            return Err(CalendarError::Strikes(
                "strikes.refresh_interval must be off or whole ms dividing calendar.day",
            ));
        }
        Ok(())
    }

    /// The spacing `d` of a chain listed `days` calendar days before its
    /// expiry: `S_0 * bps / 10 000` snapped to the nearest round step
    /// (ECON 3.7, [`nice_spacing`]), so a chain listed at any `S_0` has
    /// round strikes.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Strikes`] if `d` does not fit `u64`.
    pub fn spacing(&self, days: i64) -> Result<u64, CalendarError> {
        let bucket = self
            .spacing_days
            .iter()
            .position(|bound| days <= *bound)
            .unwrap_or(self.spacing_days.len());
        let bps = self
            .spacing_bps
            .get(bucket)
            .copied()
            .ok_or(CalendarError::Strikes("spacing bucket"))?;
        let raw = self
            .s0
            .checked_mul(Decimal::from(bps))
            .and_then(|v| v.checked_div(Decimal::from(10_000_u32)))
            .ok_or(CalendarError::Strikes("spacing overflow"))?;
        nice_spacing(raw).ok_or(CalendarError::Strikes("spacing overflow"))
    }

    /// The listing grid of a chain with spacing `d` around the centre `c`
    /// (ECON 3.9): `n_K` multiples of `d` from
    /// `max(d, d * floor(c / d) - (n_K / 2 - 1) * d)`.
    ///
    /// # Errors
    ///
    /// [`CalendarError::Strikes`] for a negative centre, `d = 0` or an
    /// overflow of `u64`.
    pub fn listing_grid(&self, c: Decimal, d: u64) -> Result<Vec<u64>, CalendarError> {
        let (lo, hi) = window(c, d, self.count)?;
        Ok((0..u64::from(self.count))
            .map(|i| lo + i * d)
            .take_while(|k| *k <= hi)
            .collect())
    }
}

/// `(lo, hi)` of the strike window of ECON 3.9.
///
/// # Errors
///
/// [`CalendarError::Strikes`] for a negative centre, `d = 0`, a count
/// below 2 or an overflow of `u64`.
pub fn window(c: Decimal, d: u64, count: u32) -> Result<(u64, u64), CalendarError> {
    if d == 0 {
        return Err(CalendarError::Strikes("spacing must be positive"));
    }
    if count < 2 {
        return Err(CalendarError::Strikes("strikes.count must be at least 2"));
    }
    if c < Decimal::ZERO {
        return Err(CalendarError::Strikes("centre must not be negative"));
    }
    let overflow = CalendarError::Strikes("strike overflows u64");
    // floor(c / d) = floor(floor(c) / d) for c >= 0 and an integer d.
    let whole = u64::try_from(c.floor()).map_err(|_| overflow)?;
    let k_lo = (whole / d).checked_mul(d).ok_or(overflow)?;
    let below = u64::from(count / 2 - 1).checked_mul(d).ok_or(overflow)?;
    let lo = k_lo.saturating_sub(below).max(d);
    let hi = u64::from(count - 1)
        .checked_mul(d)
        .and_then(|span| lo.checked_add(span))
        .ok_or(overflow)?;
    Ok((lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip_and_weekday() {
        for n in [0, 59, 365, 11_016, 20_819, 2_932_896] {
            let (y, m, d) = civil(n);
            assert_eq!(days_from_civil(y, m, d), n);
        }
        // 2027-01-01 is a Friday.
        let n = days_from_civil(2027, 1, 1);
        assert!(is_friday(n));
        assert_eq!(yyyymmdd(n), "20270101");
        assert_eq!(civil(DAY_YEAR_10000), (10_000, 1, 1));
    }

    #[test]
    fn classes() {
        assert_eq!(
            Rule::class_of(days_from_civil(2027, 3, 26)),
            Rule::Quarterly
        );
        assert_eq!(Rule::class_of(days_from_civil(2027, 1, 29)), Rule::Monthly);
        assert_eq!(Rule::class_of(days_from_civil(2027, 1, 22)), Rule::Weekly);
        assert_eq!(Rule::class_of(days_from_civil(2027, 1, 13)), Rule::Daily);
    }
}
