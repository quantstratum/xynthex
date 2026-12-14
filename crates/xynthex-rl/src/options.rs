//! The in process options mapping (XM6-10a), which lives in
//! `xynthex_agents::options` so that an in process baseline agent and a
//! re-simulated run use the same code (XM6-17a), re-exported here with the
//! options gate configuration.

pub use xynthex_agents::options::*;

/// The options gate configuration (DES-MARL 4 and 5): `E_w = 2`,
/// `K_w = 5` (20 option slots and the hedge lane), the perpetual as the
/// hedge lane, one decision a second for `max_steps`, R-M3's 9 s day for
/// `tau`, and `sigma_delta = 0.5`. Offsets of 1, 2, 5 and 10 ticks from the
/// observed mid, sizes of 1, 2, 5 and 10 lots, at most 4 resting orders per
/// side and series. Divisors: strike distance 100, time to expiry
/// 20 000 ms, offsets 100 ticks, depth 100 lots, venue mark 1 000,
/// position 100 lots, equity 10 000, net delta 10; the hedge lane's are
/// those of [`crate::gate_profile`].
///
/// # Errors
///
/// [`OptionsConfigError`] if market-maker-rs refuses the profile.
pub fn options_gate_config(max_steps: u64) -> Result<OptionsMappingConfig, OptionsConfigError> {
    gate_config(
        max_steps,
        xynthex_scenarios::rfull::PERP,
        xynthex_scenarios::rfull::RM3_DAY.0,
    )
}
