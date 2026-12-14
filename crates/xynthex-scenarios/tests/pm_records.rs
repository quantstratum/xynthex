//! The incremental scenario records' oracle (`docs/design/margin-incremental.md`
//! step 1a) on a live venue: a short R-FULL run under
//! `xynthex-scenario-pm/1`, in a debug build, with orders resting, fills,
//! marks moving and options marked. At every evaluation site the gate's
//! record of the account is asserted equal to a fresh read of the ledger,
//! the order table and the marks, and its legs to a fresh `legs()`; a
//! missed mutation point panics. The run seals and its tape is unchanged by
//! the records (the goldens and pinned hashes are the hash test).

use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_driver::scheduler::{Afap, RunEnd};
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};

#[test]
fn the_records_follow_every_write_of_a_scenario_rule_run() {
    let mut cfg = RFullConfig::seconds(7, 3);
    cfg.margin_rule = MarginRule::ScenarioPm(PmParams::default());
    cfg.strikes.count = 2;
    cfg.noise_traders = 4;
    let before = xynthex_core::scenario_incremental::oracle_checks();
    let live = run_with_mode(&cfg, &mut Afap, false);
    let results = live.results.expect("results");
    assert!(
        matches!(
            results.end,
            RunEnd::Completed { .. } | RunEnd::Stopped { .. }
        ),
        "{results:?}"
    );
    if cfg!(debug_assertions) {
        assert!(
            xynthex_core::scenario_incremental::oracle_checks() > before,
            "the oracle ran at the evaluation sites"
        );
        let (answered, fallbacks, outside) = xynthex_core::scenario_terms::oracle_counts();
        eprintln!("oracle: {answered} answered, {fallbacks} fallbacks, {outside} outside");
        assert!(
            answered > 0,
            "the record answered evaluations, each equal to today's"
        );
    }
}
