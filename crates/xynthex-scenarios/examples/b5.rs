//! B5 (CORE 14, plan XM2-19): the R-M2 run end to end, timed. Run with
//! `cargo run --release -p xynthex-scenarios --example b5 -- [rounds]`.

use std::time::Instant;
use xynthex_scenarios::rm2::{Rm2Config, run};

fn main() {
    let rounds: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(5);
    let cfg = Rm2Config::short(7);
    let simulated = cfg.duration.0 as f64 / 1e9;
    let mut walls = Vec::new();
    let mut inputs = 0;
    for _ in 0..rounds {
        let start = Instant::now();
        let r = run(&cfg);
        walls.push(start.elapsed().as_secs_f64());
        inputs = r.tape.inputs.len();
    }
    walls.sort_by(f64::total_cmp);
    let median = walls[walls.len() / 2];
    println!(
        "B5 rounds {rounds} inputs {inputs} simulated {simulated:.0} s wall median {median:.3} s min {:.3} s max {:.3} s N {:.1} inputs/s {:.0}",
        walls[0],
        walls[walls.len() - 1],
        simulated / median,
        inputs as f64 / median
    );
}
