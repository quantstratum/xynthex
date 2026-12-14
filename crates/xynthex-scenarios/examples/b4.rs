//! B4 (CORE 14, XM3-18): R-FULL end to end, timed. Run with
//! `cargo run --release -p xynthex-scenarios --example b4 -- [options]`:
//!
//! - `--rounds N` (default 5), `--seed S` (default 7);
//! - `--minutes M` (or `--seconds S`): a shortened run of M measured
//!   minutes (S seconds), no warm-up;
//! - sweeps: `--requote-ms`, `--options-mms`, `--feeds` (feeds with a
//!   replica, the first included), `--latency-agents`;
//! - `--refresh 0|1`: `RFullConfig::requote_refresh` (XM3-16b; 0 in B4);
//! - `--ladder L` and `--ladder-step T`: the makers' resting depth, L
//!   levels a side T ticks apart (XM3-16b; 1 level in B4).
//!
//! Per round it prints simulated seconds per wall second, inputs and
//! outputs per wall second over the measured span, accepted and rejected
//! orders apart, fills at the options makers' floor, late noise orders,
//! tape bytes per simulated second and, on Linux, the peak RSS of the
//! process (on macOS, run it under `/usr/bin/time -l`), and the input
//! and output tape hashes of the round, equal on both targets, and the
//! M2 admission aggregates' counters (ADR 0018).

use std::time::Instant;
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_options};
use xynthex_types::SimDuration;

fn arg(args: &[String], name: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Peak resident set size in MiB from `/proc/self/status` (`VmHWM`) on
/// Linux; elsewhere `None`, and the run is measured under
/// `/usr/bin/time -l`, which reports it.
fn peak_rss_mib() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kib: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024.0)
}

/// Lower-case hex of a tape hash, for the cross-target comparison.
fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rounds = arg(&args, "--rounds").unwrap_or(5);
    let seed = arg(&args, "--seed").unwrap_or(7);
    let mut cfg = match (arg(&args, "--minutes"), arg(&args, "--seconds")) {
        (Some(m), _) => RFullConfig::short(seed, m),
        (None, Some(s)) => RFullConfig::seconds(seed, s),
        (None, None) => RFullConfig::b4(seed),
    };
    if let Some(ms) = arg(&args, "--requote-ms") {
        cfg.requote_interval = SimDuration(ms * 1_000_000);
    }
    if let Some(r) = arg(&args, "--refresh") {
        cfg.requote_refresh = r != 0;
    }
    if let Some(l) = arg(&args, "--ladder") {
        cfg.ladder.levels = u32::try_from(l).expect("ladder");
    }
    if let Some(t) = arg(&args, "--ladder-step") {
        cfg.ladder.step = t;
    }
    if let Some(n) = arg(&args, "--options-mms") {
        cfg.options_mms = u32::try_from(n).expect("options mms");
    }
    if let Some(n) = arg(&args, "--feeds") {
        cfg.extra_feeds = u32::try_from(n.max(1) - 1).expect("feeds");
    }
    if let Some(n) = arg(&args, "--latency-agents") {
        cfg.latency_agents = u32::try_from(n).expect("latency agents");
    }
    let sim = cfg.measured.0 as f64 / 1e9;
    let mut rates = Vec::new();
    for round in 0..rounds {
        let start = Instant::now();
        // The load figure: no per-input zero-sum check (HostOptions::BENCH).
        let run = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
        let end = Instant::now();
        let wall = end.duration_since(start).as_secs_f64();
        let c = run.counts;
        let w = run.warm;
        // The measured span starts at the first input at or after the
        // warm-up, timed by the core when it applies it.
        let measured_inputs = (c.inputs - w.inputs) as f64;
        let wall_measured = run
            .measured_wall
            .map_or(wall, |m| end.duration_since(m).as_secs_f64());
        let rate = sim / wall_measured;
        rates.push(rate);
        println!(
            "B4 round {round} input_hash {} output_hash {}",
            hex(&run.tape.input_hash),
            hex(&run.tape.output_hash)
        );
        let a = run.admission;
        println!(
            "B4 round {round} admission answered {} fallbacks {} deferred {} builds {}",
            a.answered, a.fallbacks, a.deferred, a.builds
        );
        println!(
            "B4 round {round} sim {sim:.0} s wall {wall:.1} s (measured {wall_measured:.1} s) N {rate:.3} \
             inputs/s {:.0} outputs/s {:.0} accepted {} rejected {} fills {} floor_fills {} \
             noise_sent {} late {} requotes {} tape_bytes_per_sim_s {:.0} peak_rss_mib {:?} end {:?}",
            measured_inputs / wall_measured,
            (c.outputs - w.outputs) as f64 / wall_measured,
            c.accepted - w.accepted,
            c.rejected - w.rejected,
            c.fills - w.fills,
            run.floor_fills,
            run.noise_sent,
            run.noise_late,
            run.requotes,
            (run.tape.input_bytes + run.tape.output_bytes) as f64
                / (sim + cfg.warm_up.0 as f64 / 1e9),
            peak_rss_mib().map(|m| m.round()),
            run.results.map(|r| r.end),
        );
    }
    rates.sort_by(f64::total_cmp);
    // Rank of the quantile over the sorted rounds: q in tenths.
    let p = |tenths: usize| rates[(rates.len() - 1) * tenths / 10];
    println!(
        "B4 config {cfg:?}\nB4 rounds {rounds} N median {:.3} p10 {:.3} p90 {:.3}",
        p(5),
        p(1),
        p(9)
    );
}
