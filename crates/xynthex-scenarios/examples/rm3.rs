//! R-M3 (plan section 6, XM3-20b), timed: the gate scenario end to end.
//! Run with `cargo run --release -p xynthex-scenarios --example rm3 --
//! [days] [pm]`; without an argument, the whole run. With `pm`, under
//! `xynthex-scenario-pm/1` with the default `pm.*` parameters.

use std::time::Instant;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{RFullConfig, RM3_DAYS, run_with_mode};

fn main() {
    let days: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(RM3_DAYS);
    let mut cfg = RFullConfig::rm3_days(7, days);
    if std::env::args().nth(2).as_deref() == Some("pm") {
        cfg.margin_rule = xynthex_core::scenario_margin::MarginRule::ScenarioPm(
            xynthex_core::scenario_margin::PmParams::default(),
        );
    }
    cfg.validate().expect("a valid R-M3");
    let simulated = cfg.measured.0 as f64 / 1e9;
    let start = Instant::now();
    let r = run_with_mode(&cfg, &mut Afap, false);
    let wall = start.elapsed().as_secs_f64();
    println!(
        "R-M3 days {days} sim {simulated:.0} s wall {wall:.1} s N {:.3} inputs {} outputs {} fills {} end {:?} input_hash {:02x?} output_hash {:02x?}",
        simulated / wall,
        r.counts.inputs,
        r.counts.outputs,
        r.counts.fills,
        r.results.as_ref().map(|x| &x.end),
        &r.tape.input_hash[..4],
        &r.tape.output_hash[..4],
    );
}
