//! Taker cost probe (feat/takers): runs the `serve` preset `seconds` as
//! `serve` builds it, as fast as possible, with the live taker population
//! (`--takers 1`, the default) or without it (`--takers 0`, the population
//! before: 50 identical noise traders and one parity arbitrageur), and
//! prints the inputs and outputs per simulated second, the tape bytes, the
//! wall time and the speed against real time, and what the takers did.
//! Run with `cargo run --release -p xynthex-scenarios --example
//! takers_probe -- [--seed S] [--seconds L] [--takers 0|1] [--signal N]
//! [--limit N] [--parity N] [--relation N]` (the last four keep at most
//! that many takers of the kind).

use std::time::Instant;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{MarketProfile, RFullConfig, run_with_mode};
use xynthex_scenarios::takers::TakerProfile;

fn arg(args: &[String], name: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = arg(&args, "--seed").unwrap_or(7);
    let seconds = arg(&args, "--seconds").unwrap_or(300);
    let takers = arg(&args, "--takers").unwrap_or(1) == 1;
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll();
    if takers {
        let mut p = TakerProfile::live();
        // Optional caps on each kind, to see what each costs.
        let cap = |name: &str, n: usize| {
            arg(&args, name).map_or(n, |c| n.min(usize::try_from(c).unwrap_or(usize::MAX)))
        };
        p.signal.truncate(cap("--signal", p.signal.len()));
        p.limit.truncate(cap("--limit", p.limit.len()));
        p.parity.truncate(cap("--parity", p.parity.len()));
        p.relation.truncate(cap("--relation", p.relation.len()));
        if arg(&args, "--options") == Some(0) {
            for n in &mut p.noise {
                n.weights.option = 0;
            }
        }
        cfg = cfg.with_takers(p);
    }
    let wall = Instant::now();
    let run = run_with_mode(&cfg, &mut Afap, false);
    let wall = wall.elapsed().as_secs_f64();
    let s = seconds as f64;
    let c = run.counts;
    println!("takers={takers} seed={seed} seconds={seconds}");
    println!(
        "inputs {} ({:.0}/s), outputs {} ({:.0}/s), accepted {}, rejected {}, fills {} ({:.1}/s)",
        c.inputs,
        c.inputs as f64 / s,
        c.outputs,
        c.outputs as f64 / s,
        c.accepted,
        c.rejected,
        c.fills,
        c.fills as f64 / s
    );
    println!(
        "tape: inputs {} B ({:.0} B/s), outputs {} B ({:.0} B/s)",
        run.tape.input_bytes,
        run.tape.input_bytes as f64 / s,
        run.tape.output_bytes,
        run.tape.output_bytes as f64 / s
    );
    println!(
        "wall {wall:.2} s: {:.1} x real time; noise sent {} late {}",
        s / wall,
        run.noise_sent,
        run.noise_late
    );
    if let Some(t) = run.takers {
        println!("takers {t:?}");
    }
}
