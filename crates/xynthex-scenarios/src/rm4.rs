//! R-M4, the X-M4 gate scenario (`docs/plan/x-m4.md` section 6, XM4-20):
//! the X-M3 full set (the instruments and agents of R-FULL) on the real
//! ECON 3.6 calendar, shortened to the declared duration, with in-process
//! agents only, under `xynthex-scenario-pm/1` (XM4-00's acceptance holds),
//! plus one declared external account and the feed it reads.

use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_types::{AccountId, BaseQ, CashQ, FeedId, SimDuration};

use crate::rfull::RFullConfig;

/// The gate parameters of section 6, declared here and checked by the
/// gate tests (`tests/rm4.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rm4Gate {
    /// The pace of the scripted runs (simulated time per wall time).
    pub k_scripted: u64,
    /// The pace of the live loopback run: below what the host sustains for
    /// the gate variant (about 0.7 s of CPU per simulated minute in
    /// release, so at most about `k` 85), or the driver lags and the
    /// client's commands are admitted past the run's end.
    pub k_live: u64,
    /// The simulated duration, in minutes, of the live run of the gate
    /// variant: one it cannot reach in the gate, so the run ends only by
    /// the operator's stop after the client's script (its lag is reported,
    /// not gated).
    pub live_minutes: u64,
    /// The simulated duration, in minutes, of item 1 (c) on the full
    /// listing (the nightly `gate-rm4-full`).
    pub full_minutes: u64,
    /// The fewest messages each observer of item 4 receives.
    pub n_msg: usize,
    /// The simulated duration, in minutes, of the full listing (nightly).
    pub minutes: u64,
    /// The simulated duration, in minutes, of the gate variant
    /// [`RFullConfig::rm4_reduced`].
    pub reduced_minutes: u64,
    /// The fewest inputs owned by a session on the scripted tape.
    pub n_ext: usize,
    /// The fewest fills the external client receives.
    pub n_fill: usize,
    /// The largest lag of the scripted paced run, in nanoseconds of wall
    /// time (gated on the scripted wall only, never on the real clock).
    pub lag_max_ns: u64,
}

/// The declared gate (team lead, 2026-11-13).
pub const GATE: Rm4Gate = Rm4Gate {
    k_scripted: 60,
    k_live: 60,
    live_minutes: 7 * 24 * 60,
    n_msg: 1_000,
    full_minutes: 5,
    minutes: 30,
    reduced_minutes: 5,
    n_ext: 20,
    n_fill: 3,
    lag_max_ns: 50_000_000,
};

/// The external account of R-M4: not an agent's id.
pub const EXTERNAL: AccountId = AccountId(900);

/// Its feed.
pub const FEED: u32 = 1;

/// Its cash endowment, in USDC micro quanta: 1,000,000 USDC.
pub const EXTERNAL_CASH: i128 = 1_000_000_000_000;

/// Its XYZ endowment, in base quanta (0.001 XYZ): 1,000 XYZ.
pub const EXTERNAL_BASE: i128 = 1_000_000;

impl RFullConfig {
    /// R-M4 with `seed` over `minutes` simulated minutes of the real
    /// calendar (B4's start, no warm-up).
    #[must_use]
    pub fn rm4(seed: u64, minutes: u64) -> Self {
        Self {
            margin_rule: MarginRule::ScenarioPm(PmParams::default()),
            external: vec![ExternalAccount {
                account: EXTERNAL,
                cash: CashQ(EXTERNAL_CASH),
                base: BaseQ(EXTERNAL_BASE),
                inbound_latency_ns: 0,
                max_sessions: 1,
                cancel_on_disconnect: true,
                feed: FeedId(FEED),
            }],
            external_feeds: vec![ExternalFeedSpec {
                id: FEED,
                set: FeedSet::Listed,
                latency: LatencyModel::Fixed(SimDuration(0)),
                conflation: Conflation::EveryDelta,
            }],
            ..Self::short(seed, minutes)
        }
    }

    /// The gate variant of R-M4 (team lead, 2026-11-13): R-M4's rule and
    /// external account on a reduced listing (two strikes, ten noise
    /// traders, no parity arbitrageur, which does not roll), over `minutes`
    /// from 2027-01-05T07:58Z: the 08:00 expiry, its one minute fixing
    /// window and the roll's new listing fall inside the run. Named
    /// `rm4_gate_reduced` in the manifest.
    #[must_use]
    pub fn rm4_reduced(seed: u64, minutes: u64) -> Self {
        let day = u64::try_from(xynthex_core::calendar::days_from_civil(2027, 1, 5)).unwrap_or(0);
        let ns = 1_000_000_000_u64;
        Self {
            start: xynthex_types::SimTime(day * 86_400 * ns + (7 * 3_600 + 58 * 60) * ns),
            window: SimDuration(60 * ns),
            // The real calendar with a one minute listing lead, so the
            // 08:00 expiry two minutes ahead is in the initial grid.
            calendar: xynthex_core::calendar::Calendar::real(
                SimDuration(8 * 3_600 * ns),
                SimDuration(60 * ns),
            ),
            strikes: xynthex_core::calendar::StrikeParams {
                count: 2,
                ..xynthex_core::calendar::StrikeParams::default()
            },
            noise_traders: 10,
            arbitrageur: false,
            allow_roll: true,
            ..Self::rm4(seed, minutes)
        }
    }

    /// R-M4 as the gate declares it.
    #[must_use]
    pub fn rm4_gate(seed: u64) -> Self {
        Self::rm4(seed, GATE.minutes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rm4_is_a_valid_serve_scenario() {
        let cfg = RFullConfig::rm4_gate(7);
        assert_eq!(cfg.validate_serve(), Ok(()));
        assert!(cfg.margin_rule.pm().is_some(), "xynthex-scenario-pm/1");
        assert_eq!(cfg.measured, SimDuration(GATE.minutes * 60 * 1_000_000_000));
        let reduced = RFullConfig::rm4_reduced(7, 5);
        assert_eq!(reduced.validate_serve(), Ok(()));
        assert!(
            reduced.margin_rule.pm().is_some(),
            "the gate variant keeps pm/1"
        );
    }
}
