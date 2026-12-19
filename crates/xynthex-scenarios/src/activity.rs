//! The market activity of the live taker population
//! (feat/volume-activity): one factor that scales the order rate of every
//! Poisson taker (the noise traders and the limit order takers), so the
//! traded volume varies over time, in regimes, in bursts after large
//! moves and large trades, and over the day, instead of averaging out to
//! a near constant per bar.
//!
//! The factor is [`xynthex_kernels::activity::Activity`] (a log
//! Ornstein-Uhlenbeck regime, an hourly season and a Hawkes like
//! excitation, normalised so its mean is about 1). This module is its host
//! side: the profile's [`ActivitySpec`], what excites it, and the rate a
//! taker draws its next gap at.
//!
//! - **Excitation.** After each input the host reads its outputs: an
//!   index move over one index step of more than `move_threshold` adds
//!   `move_jump` for each threshold beyond it; an input that trades at
//!   least `perp_lots` lots of the perpetual or `spot_lots` lots of spot
//!   (the two books that never expire) adds `trade_jump` for each such
//!   threshold, over the factor at that instant: large trades come as
//!   often as the takers send orders, so without that division a busy
//!   regime would excite itself without bound; with it a large trade in a
//!   quiet market starts a larger burst. One trigger adds at most
//!   `max_jump`.
//! - **Rate.** At each wakeup (and at the start) the host sets the
//!   taker's rate to the factor at that instant
//!   ([`xynthex_agents::noise_trader::NoiseTrader::set_rate`]): its next
//!   gap is its draw scaled by `1 / factor`. The draws are unchanged in
//!   number and order.
//! - **Determinism.** The process draws on its own stream (domain
//!   `SCENARIO`, owner 0, index [`ACTIVITY_STREAM`]), a fixed number per
//!   grid step whatever the instants it is read at, and the excitation
//!   reads only the run's outputs, so a re-simulation gives the same
//!   inputs. Replays read the tape and never run it.
//! - **Record.** A profile with an activity is recorded in fundamental
//!   block version
//!   [`crate::run_files::RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY`]; a profile
//!   without one keeps version 15, byte for byte.

use crate::rfull::PERP;
use crate::rm2::Out;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_kernels::activity::{Activity, ActivityParams};
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_types::{Decimal, InstrumentId, SimTime};

/// The index of the activity's stream in domain `SCENARIO`, owner 0.
pub const ACTIVITY_STREAM: u32 = 1;
/// The spot book's id in the ECON 3.1 order.
const SPOT: InstrumentId = InstrumentId(0);
/// One index move in hundredths of a basis point: a millionth.
const MOVE_UNIT: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 0);
/// One second in ns.
const SEC: u64 = 1_000_000_000;

/// The activity of a taker profile: the process and what excites it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivitySpec {
    /// The process: its regime, season, excitation decay and bounds.
    pub process: ActivityParams,
    /// The index move over one index step from which a move excites, in
    /// hundredths of a basis point.
    pub move_threshold: u32,
    /// The excitation one threshold beyond it adds, in thousandths.
    pub move_jump: u32,
    /// The perpetual's lots one input trades from which it excites.
    pub perp_lots: u64,
    /// Spot's lots one input trades from which it excites.
    pub spot_lots: u64,
    /// The excitation each threshold of a large trade adds, in
    /// thousandths.
    pub trade_jump: u32,
    /// The most one trigger adds, in thousandths.
    pub max_jump: u32,
}

impl ActivitySpec {
    /// The live market's activity (the `serve` presets `seconds` and
    /// `short`, [`crate::takers::TakerProfile::live`]):
    ///
    /// - a regime with a 10 minute half life and a stationary standard
    ///   deviation of 0.55 in log space, stepped every second: the rate
    ///   spends most of its time between about 0.3 and 2.5 times the base;
    /// - a modest season by UTC hour, from 0.76 (03:00 and 04:00) to 1.25
    ///   (08:00, the settlement), 1.2 at 14:00 and 1.15 at 20:00 (the
    ///   open and the close of the day's busiest session), mean 1;
    /// - an excitation with a 60 s half life, up to 3: an index move of
    ///   more than 3.5 bp in one step adds 2 for each 3.5 bp beyond it; an
    ///   input that trades 25 lots (25 XYZ) of the perpetual or 450 lots
    ///   (0.45 XYZ) of spot adds 0.15 for each such size, over the factor at
    ///   that instant; one trigger adds at most 1.5;
    /// - a normaliser of 1.49, the mean of `1 + e` measured on the
    ///   live population, so the average volume an hour stays about that
    ///   without the activity; bounds 0.15 and 6.
    #[must_use]
    pub const fn live() -> Self {
        Self {
            process: ActivityParams {
                step_ns: SEC,
                half_life_ns: 600 * SEC,
                sd_milli: 550,
                excite_half_life_ns: 60 * SEC,
                excite_cap_milli: 3_000,
                norm_milli: 1_490,
                floor_milli: 150,
                cap_milli: 6_000,
                hourly_milli: [
                    900, 850, 800, 760, 760, 800, 880, 1000, 1250, 1150, 1050, 1040, 1020, 1100,
                    1200, 1150, 1100, 1050, 1000, 1040, 1150, 1050, 980, 920,
                ],
            },
            move_threshold: 350,
            move_jump: 2_000,
            perp_lots: 25,
            spot_lots: 450,
            trade_jump: 150,
            max_jump: 1_500,
        }
    }

    /// Checks the process and the triggers.
    ///
    /// # Errors
    ///
    /// `"takers.activity"` if any field is out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        const MAX: u32 = 100_000;
        if self.process.validate().is_err()
            || self.move_threshold == 0
            || self.perp_lots == 0
            || self.spot_lots == 0
            || [self.move_jump, self.trade_jump, self.max_jump]
                .iter()
                .any(|j| *j > MAX)
        {
            return Err("takers.activity");
        }
        Ok(())
    }
}

/// The host side of a run's activity.
#[derive(Debug)]
pub(crate) struct ActivityHost {
    spec: ActivitySpec,
    process: Activity,
    /// The last index value seen.
    index: Option<Decimal>,
    counts: ActivityCounts,
}

/// What a run's activity did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActivityCounts {
    /// Index moves that excited it.
    pub moves: u64,
    /// Inputs whose trades excited it.
    pub trades: u64,
    /// Rates read at the takers' wakeups.
    pub rates: u64,
    /// Their sum, in thousandths: `rate_sum / rates` is the mean rate an
    /// order saw.
    pub rate_sum: u64,
    /// The factor at each index update, one a second: their number.
    pub samples: u64,
    /// Their sum, in thousandths: `sample_sum / samples` is the mean
    /// factor over time.
    pub sample_sum: u64,
    /// The largest of them, in thousandths.
    pub sample_max: u32,
    /// The sum of `1 + e` (the excitation term) at the same instants, in
    /// thousandths: `excite_sum / samples` is its mean, which the
    /// normaliser should match.
    pub excite_sum: u64,
}

impl ActivityHost {
    /// The activity of `spec` in run `seed`, its grid from `start`;
    /// `None` if `spec` is not valid (a validated profile never is).
    pub(crate) fn new(spec: ActivitySpec, seed: u64, start: SimTime) -> Option<Self> {
        spec.validate().ok()?;
        let stream = Stream::new(seed, StreamKey::new(Domain::SCENARIO, 0, ACTIVITY_STREAM));
        let process = Activity::new(spec.process, stream, start.0).ok()?;
        Some(Self {
            spec,
            process,
            index: None,
            counts: ActivityCounts::default(),
        })
    }

    /// The rate at `t`, in thousandths of the base rate.
    pub(crate) fn rate(&mut self, t: SimTime) -> u32 {
        let r = self.process.per_mille(t.0);
        self.counts.rates += 1;
        self.counts.rate_sum += u64::from(r);
        r
    }

    /// Its counts.
    pub(crate) const fn counts(&self) -> ActivityCounts {
        self.counts
    }

    /// One input's outputs at `t`: an index move and the input's trades on
    /// the perpetual and spot.
    pub(crate) fn observe(&mut self, t: SimTime, outputs: &[Out]) {
        let (mut perp, mut spot) = (0_u64, 0_u64);
        let mut jump = 0_u32;
        for o in outputs {
            match &o.0 {
                VenueOutput::Core(CoreOutput::Trade(tr)) if tr.instrument == PERP => {
                    perp = perp.saturating_add(tr.qty.0);
                }
                VenueOutput::Core(CoreOutput::Trade(tr)) if tr.instrument == SPOT => {
                    spot = spot.saturating_add(tr.qty.0);
                }
                VenueOutput::Index(i) => {
                    let r = self.process.per_mille(t.0);
                    self.counts.samples += 1;
                    self.counts.sample_sum += u64::from(r);
                    self.counts.sample_max = self.counts.sample_max.max(r);
                    self.counts.excite_sum += 1_000 + u64::from(self.process.excitation_milli(t.0));
                    if let Some(before) = self.index.replace(i.value) {
                        let j = self.move_jump(before, i.value);
                        if j > 0 {
                            self.counts.moves += 1;
                            jump = jump.max(j);
                        }
                    }
                }
                _ => {}
            }
        }
        let trade = self
            .trade_jump(perp, self.spec.perp_lots)
            .max(self.trade_jump(spot, self.spec.spot_lots));
        let trade = if trade > 0 {
            self.counts.trades += 1;
            // Over the factor now: see the module docs.
            let now = u64::from(self.process.per_mille(t.0).max(1));
            u32::try_from(u64::from(trade) * 1_000 / now).unwrap_or(self.spec.max_jump)
        } else {
            0
        };
        let jump = jump.saturating_add(trade).min(self.spec.max_jump);
        self.process.excite(t.0, jump);
    }

    /// The excitation of an index move from `before` to `after`: the
    /// move in hundredths of a basis point, `move_jump` per threshold
    /// beyond the threshold, rounded down; 0 at or below it.
    fn move_jump(&self, before: Decimal, after: Decimal) -> u32 {
        let threshold = Decimal::from(self.spec.move_threshold);
        let units = after
            .checked_sub(before)
            .map(|d| d.abs())
            .and_then(|d| d.checked_mul(MOVE_UNIT))
            .and_then(|d| d.checked_div(before));
        let Some(units) = units.filter(|u| *u > threshold) else {
            return 0;
        };
        // (units - threshold) / threshold * move_jump, rounded down.
        units
            .checked_sub(threshold)
            .and_then(|e| e.checked_mul(Decimal::from(self.spec.move_jump)))
            .and_then(|e| e.checked_div(threshold))
            .map(|e| e.floor())
            .and_then(|e| u32::try_from(e).ok())
            .map_or(self.spec.max_jump, |j| j.min(self.spec.max_jump))
    }

    /// The excitation of `lots` traded at a threshold of `at` lots:
    /// `trade_jump` per threshold, rounded down; 0 below one.
    fn trade_jump(&self, lots: u64, at: u64) -> u32 {
        if lots < at || at == 0 {
            return 0;
        }
        let j = u128::from(lots) * u128::from(self.spec.trade_jump) / u128::from(at);
        u32::try_from(j).map_or(self.spec.max_jump, |j| j.min(self.spec.max_jump))
    }
}
