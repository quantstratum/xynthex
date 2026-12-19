//! The market activity factor (feat/volume-activity): one number per
//! instant, around 1, that scales the order rate of every Poisson taker of
//! the live market, so the traded volume varies over time instead of
//! averaging out to a constant.
//!
//! The factor at `t` is the product of three terms, over a normaliser,
//! held in `[floor, cap]`:
//!
//! - **Regime**: `exp(x - sd^2 / 2)`, with `x` an Ornstein-Uhlenbeck
//!   process in log space, mean 0 and stationary standard deviation `sd`,
//!   stepped on a fixed grid of `step` from the origin by its exact
//!   discretisation `x' = phi x + sd sqrt(1 - phi^2) z`, `phi =
//!   2^(-step / half_life)`, `z` a standard normal; `x` starts at a
//!   stationary draw. The term has mean 1; with `sd` 0.55 it spends about
//!   95 % of the time between 0.3 and 2.5.
//! - **Season**: the hour of day in UTC, a table of 24 values in
//!   thousandths whose mean is 1000, linear between the whole hours (so
//!   its mean over a day is exactly 1).
//! - **Excitation** (Hawkes like): `1 + e`, where `e` jumps by what
//!   [`Activity::excite`] adds (a large price move or a large trade, as
//!   the host decides) up to `excite_cap`, and decays with half life
//!   `excite_half_life` between jumps.
//!
//! The normaliser is the mean of `1 + e` over a long run, so the mean
//! factor, and the average volume, stay about those of the population
//! without it.
//!
//! **Determinism.** All draws are on the one stream the host gives,
//! exactly one standard normal at the start and one per grid step up to
//! the instant asked, whatever the instants asked: the regime at `t` does
//! not depend on how often or when the factor was read before. The
//! excitation depends only on the jumps and their instants. Every
//! transcendental is `libm`'s; the factor leaves the kernel as an integer
//! in thousandths. Instants must not go back: an earlier instant reads the
//! regime of the latest one.

use crate::rng::Stream;

/// One in thousandths.
pub const PER_MILLE: u32 = 1_000;
/// Nanoseconds in an hour.
const HOUR_NS: u64 = 3_600_000_000_000;
/// The hours of a day.
const HOURS: u64 = 24;
/// The most a factor, a cap or a jump may be, in thousandths (100 times).
const MAX_MILLE: u32 = 100_000;

/// The parameters of an activity process, in integers so a manifest
/// records them exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivityParams {
    /// The regime's grid step, in ns.
    pub step_ns: u64,
    /// The regime's half life (mean reversion), in ns.
    pub half_life_ns: u64,
    /// The regime's stationary standard deviation of `x`, in thousandths.
    pub sd_milli: u32,
    /// The excitation's half life, in ns.
    pub excite_half_life_ns: u64,
    /// The most excitation, in thousandths (1000 doubles the factor).
    pub excite_cap_milli: u32,
    /// The normaliser, the mean of `1 + e`, in thousandths, at least 1000.
    pub norm_milli: u32,
    /// The least factor, in thousandths, at least 1.
    pub floor_milli: u32,
    /// The largest factor, in thousandths, at least the floor.
    pub cap_milli: u32,
    /// The season at each whole UTC hour, in thousandths, each at least 1;
    /// their sum is 24,000 (mean 1).
    pub hourly_milli: [u16; 24],
}

/// [`ActivityParams`] that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("activity parameter {0} is out of range")]
pub struct ActivityError(pub &'static str);

impl ActivityParams {
    /// A flat season: 1000 at every hour.
    pub const FLAT: [u16; 24] = [1_000; 24];

    /// Checks every field.
    ///
    /// # Errors
    ///
    /// The first field out of range, in field order.
    pub fn validate(&self) -> Result<(), ActivityError> {
        // Below 2^53 ns, so a duration converts to f64 exactly.
        let ns = |d: u64| (1..(1_u64 << 53)).contains(&d);
        if !ns(self.step_ns) {
            return Err(ActivityError("step"));
        }
        if !ns(self.half_life_ns) {
            return Err(ActivityError("half_life"));
        }
        if self.sd_milli > 3 * PER_MILLE {
            return Err(ActivityError("sd"));
        }
        if !ns(self.excite_half_life_ns) {
            return Err(ActivityError("excite_half_life"));
        }
        if self.excite_cap_milli > MAX_MILLE {
            return Err(ActivityError("excite_cap"));
        }
        if !(PER_MILLE..=MAX_MILLE).contains(&self.norm_milli) {
            return Err(ActivityError("norm"));
        }
        if self.floor_milli == 0 || self.cap_milli < self.floor_milli || self.cap_milli > MAX_MILLE
        {
            return Err(ActivityError("floor_cap"));
        }
        let sum: u32 = self.hourly_milli.iter().map(|h| u32::from(*h)).sum();
        if self.hourly_milli.contains(&0) || sum != 24 * PER_MILLE {
            return Err(ActivityError("hourly"));
        }
        Ok(())
    }
}

/// An activity process: see the [module docs](self).
#[derive(Debug, Clone)]
pub struct Activity {
    params: ActivityParams,
    stream: Stream,
    /// Grid point 0 of the regime.
    origin: u64,
    /// Grid steps taken.
    steps: u64,
    /// The regime's log value.
    x: f64,
    /// `phi` and the step's shock scale `sd sqrt(1 - phi^2)`.
    phi: f64,
    shock: f64,
    /// `sd^2 / 2`.
    half_var: f64,
    /// The excitation at `excited_at`.
    excitation: f64,
    excited_at: u64,
}

/// A duration below `2^53` ns (validated) as an `f64`.
#[expect(
    clippy::cast_precision_loss,
    reason = "validated durations are below 2^53 ns and convert exactly"
)]
const fn exact(ns: u64) -> f64 {
    ns as f64
}

/// A gap of a Poisson taker at rate `per_mille` thousandths of its base
/// rate: `gap * 1000 / per_mille`, rounded half up; `None` for a zero
/// rate or a gap that does not fit. A rate of 1000 keeps the gap.
#[must_use]
pub fn scaled_gap(gap_ns: u64, per_mille: u32) -> Option<u64> {
    let r = u128::from(per_mille);
    if r == 0 {
        return None;
    }
    let scaled = (u128::from(gap_ns) * u128::from(PER_MILLE) + r / 2) / r;
    u64::try_from(scaled).ok()
}

impl Activity {
    /// The process of `params` on `stream`, its grid from `origin` (ns):
    /// draws the regime's stationary start.
    ///
    /// # Errors
    ///
    /// [`ActivityError`] if `params` is not valid.
    pub fn new(
        params: ActivityParams,
        mut stream: Stream,
        origin: u64,
    ) -> Result<Self, ActivityError> {
        params.validate()?;
        let sd = f64::from(params.sd_milli) / f64::from(PER_MILLE);
        let phi = libm::exp2(-exact(params.step_ns) / exact(params.half_life_ns));
        let shock = sd * (1.0 - phi * phi).sqrt();
        let x = sd * stream.standard_normal();
        Ok(Self {
            params,
            stream,
            origin,
            steps: 0,
            x,
            phi,
            shock,
            half_var: sd * sd / 2.0,
            excitation: 0.0,
            excited_at: origin,
        })
    }

    /// Its parameters.
    #[must_use]
    pub const fn params(&self) -> &ActivityParams {
        &self.params
    }

    /// Steps the regime to the last grid point at or before `t`.
    fn advance(&mut self, t: u64) {
        let due = t.saturating_sub(self.origin) / self.params.step_ns;
        while self.steps < due {
            self.x = self.phi * self.x + self.shock * self.stream.standard_normal();
            self.steps += 1;
        }
    }

    /// The excitation at `t`, decayed from its last jump.
    fn excitation_at(&self, t: u64) -> f64 {
        let dt = t.saturating_sub(self.excited_at);
        if dt == 0 || self.excitation <= 0.0 {
            return self.excitation;
        }
        // Past 2^53 ns (about 104 days) it is gone.
        if dt >= 1_u64 << 53 {
            return 0.0;
        }
        self.excitation * libm::exp2(-exact(dt) / exact(self.params.excite_half_life_ns))
    }

    /// The season at `t`: linear between the whole UTC hours.
    fn season(&self, t: u64) -> f64 {
        let in_day = t % (HOURS * HOUR_NS);
        let hour = in_day / HOUR_NS;
        let frac = exact(in_day % HOUR_NS) / exact(HOUR_NS);
        let at = |h: u64| {
            usize::try_from(h % HOURS)
                .ok()
                .and_then(|h| self.params.hourly_milli.get(h))
                .map_or(1.0, |v| f64::from(*v) / f64::from(PER_MILLE))
        };
        let (a, b) = (at(hour), at(hour + 1));
        a + (b - a) * frac
    }

    /// The excitation `e` at `t`, in thousandths, rounded down (a
    /// diagnostic: the factor reads it unrounded).
    #[must_use]
    pub fn excitation_milli(&self, t: u64) -> u32 {
        let e = libm::floor(self.excitation_at(t.max(self.excited_at)) * f64::from(PER_MILLE));
        if !e.is_finite() || e <= 0.0 {
            return 0;
        }
        if e >= f64::from(MAX_MILLE) {
            return MAX_MILLE;
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole value in (0, MAX_MILLE)"
        )]
        let v = e as u32;
        v
    }

    /// Adds `jump_milli` thousandths to the excitation at `t`, up to its
    /// cap.
    pub fn excite(&mut self, t: u64, jump_milli: u32) {
        if jump_milli == 0 {
            return;
        }
        let t = t.max(self.excited_at);
        let cap = f64::from(self.params.excite_cap_milli) / f64::from(PER_MILLE);
        let e = self.excitation_at(t) + f64::from(jump_milli) / f64::from(PER_MILLE);
        self.excitation = e.min(cap);
        self.excited_at = t;
    }

    /// The factor at `t`, in thousandths, in `[floor, cap]`.
    pub fn per_mille(&mut self, t: u64) -> u32 {
        self.advance(t);
        let regime = libm::exp(self.x - self.half_var);
        let excitation = 1.0 + self.excitation_at(t.max(self.excited_at));
        let norm = f64::from(self.params.norm_milli) / f64::from(PER_MILLE);
        let level = libm::round(regime * self.season(t) * excitation / norm * f64::from(PER_MILLE));
        let (floor, cap) = (self.params.floor_milli, self.params.cap_milli);
        if !level.is_finite() || level >= f64::from(cap) {
            return cap;
        }
        if level <= f64::from(floor) {
            return floor;
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole value strictly between floor and cap, both u32"
        )]
        let v = level as u32;
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::{Domain, StreamKey};

    const SEC: u64 = 1_000_000_000;

    fn params() -> ActivityParams {
        ActivityParams {
            step_ns: SEC,
            half_life_ns: 600 * SEC,
            sd_milli: 550,
            excite_half_life_ns: 60 * SEC,
            excite_cap_milli: 3_000,
            norm_milli: 1_000,
            floor_milli: 1,
            cap_milli: 100_000,
            hourly_milli: ActivityParams::FLAT,
        }
    }

    fn process(p: ActivityParams, seed: u64) -> Activity {
        let stream = Stream::new(seed, StreamKey::new(Domain::SCENARIO, 0, 1));
        Activity::new(p, stream, 0).unwrap()
    }

    /// A gap at 1000 thousandths is the gap; twice the rate halves it,
    /// rounded half up; a zero rate is none.
    #[test]
    fn a_gap_scales_by_the_inverse_rate() {
        assert_eq!(scaled_gap(1_234_567, 1_000), Some(1_234_567));
        assert_eq!(scaled_gap(1_001, 2_000), Some(501));
        assert_eq!(scaled_gap(1_000, 500), Some(2_000));
        assert_eq!(scaled_gap(u64::MAX, 1), None);
        assert_eq!(scaled_gap(5, 0), None);
    }

    /// Every field out of range is refused by name.
    #[test]
    fn bad_parameters_are_refused() {
        assert_eq!(params().validate(), Ok(()));
        type Alter = fn(&mut ActivityParams);
        let bad: [(Alter, &str); 8] = [
            (|p| p.step_ns = 0, "step"),
            (|p| p.half_life_ns = 0, "half_life"),
            (|p| p.sd_milli = 3_001, "sd"),
            (|p| p.excite_half_life_ns = 1 << 53, "excite_half_life"),
            (|p| p.norm_milli = 999, "norm"),
            (|p| p.floor_milli = 0, "floor_cap"),
            (|p| p.hourly_milli[3] = 1_001, "hourly"),
            (|p| p.hourly_milli[3] = 0, "hourly"),
        ];
        for (alter, field) in bad {
            let mut p = params();
            alter(&mut p);
            assert_eq!(p.validate(), Err(ActivityError(field)));
        }
    }

    /// The regime at an instant does not depend on the instants read
    /// before: one process read every 250 ms and one read once give the
    /// same factor at every grid point.
    #[test]
    fn the_regime_does_not_depend_on_the_reads() {
        let mut often = process(params(), 7);
        let mut once = process(params(), 7);
        let mut at_end = 0;
        for k in 0..4_000 {
            at_end = often.per_mille(k * 250_000_000);
        }
        assert_eq!(once.per_mille(3_999 * 250_000_000), at_end);
        assert_eq!(once.per_mille(3_999 * 250_000_000), at_end);
    }

    /// The regime's mean is about 1 over many half lives, its spread about
    /// the declared one, and it ranges about 0.3 to 3.
    #[test]
    fn the_regime_has_mean_one() {
        let mut a = process(params(), 11);
        let days = 20;
        let n = days * 86_400;
        let (mut sum, mut low, mut high) = (0_u64, 0, 0);
        for k in 0..n {
            let r = a.per_mille(k * SEC);
            sum += u64::from(r);
            low += u64::from(r < 300);
            high += u64::from(r > 3_000);
        }
        let mean = sum as f64 / n as f64 / 1_000.0;
        assert!((0.9..1.1).contains(&mean), "{mean}");
        let (low, high) = (low as f64 / n as f64, high as f64 / n as f64);
        assert!((0.005..0.06).contains(&low), "{low}");
        assert!((0.005..0.06).contains(&high), "{high}");
    }

    /// The season is linear between the whole hours and has mean 1.
    #[test]
    fn the_season_follows_the_hour() {
        let mut p = params();
        p.sd_milli = 0;
        p.hourly_milli = ActivityParams::FLAT;
        p.hourly_milli[8] = 1_500;
        p.hourly_milli[9] = 500;
        let mut a = process(p, 3);
        const H: u64 = 3_600 * SEC;
        assert_eq!(a.per_mille(7 * H), 1_000);
        assert_eq!(a.per_mille(7 * H + H / 2), 1_250);
        assert_eq!(a.per_mille(8 * H), 1_500);
        assert_eq!(a.per_mille(8 * H + H / 2), 1_000);
        assert_eq!(a.per_mille(9 * H), 500);
        assert_eq!(a.per_mille(24 * H + 8 * H), 1_500);
    }

    /// A jump doubles the factor, halves in one half life, adds up to the
    /// cap; the factor stays in its bounds.
    #[test]
    fn the_excitation_jumps_and_decays() {
        let mut p = params();
        p.sd_milli = 0;
        p.excite_cap_milli = 2_500;
        p.cap_milli = 3_000;
        let mut a = process(p, 5);
        assert_eq!(a.per_mille(10 * SEC), 1_000);
        a.excite(10 * SEC, 1_000);
        assert_eq!(a.per_mille(10 * SEC), 2_000);
        assert_eq!(a.per_mille(70 * SEC), 1_500);
        assert_eq!(a.per_mille(130 * SEC), 1_250);
        a.excite(130 * SEC, 5_000);
        assert_eq!(a.per_mille(130 * SEC), 3_000, "the cap");
        assert_eq!(a.per_mille(190 * SEC), 2_250, "2.5 halved");
        p.norm_milli = 2_000;
        p.floor_milli = 600;
        let mut b = process(p, 5);
        assert_eq!(b.per_mille(0), 600, "the floor");
    }

    /// The factor's first values for one seed (CORE 2.4 rule 5: a golden
    /// of the libm kernel on every target).
    #[test]
    fn golden_values() {
        let mut a = process(params(), 2026);
        let got: Vec<u32> = (0..6).map(|k| a.per_mille(k * 600 * SEC)).collect();
        a.excite(3_600 * SEC, 700);
        let excited = a.per_mille(3_630 * SEC);
        assert_eq!((got, excited), (GOLDEN.to_vec(), GOLDEN_EXCITED));
    }

    const GOLDEN: [u32; 6] = [977, 1_326, 1_103, 1_868, 1_631, 2_243];
    const GOLDEN_EXCITED: u32 = 2_861;
}
