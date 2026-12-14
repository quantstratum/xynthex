//! `xynthex-bench`: runs BENCH-1 workloads and prints Markdown tables.
//!
//! Usage: `xynthex-bench [all|b1|b2|b3] [--rounds N] [--quick] [--seed S]`.

use std::process::ExitCode;
use xynthex_bench::{DEFAULT_SEED, b1, b2, b3, stats};

struct Args {
    which: String,
    rounds: usize,
    quick: bool,
    seed: u64,
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        which: "all".into(),
        rounds: 5,
        quick: false,
        seed: DEFAULT_SEED,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--rounds" => {
                a.rounds = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|r| *r > 0)
                    .ok_or("--rounds needs a positive integer")?;
            }
            "--seed" => {
                a.seed = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--seed needs an integer")?;
            }
            "--quick" => a.quick = true,
            "all" | "b1" | "b2" | "b3" => a.which = arg,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(a)
}

fn system() {
    println!("## System\n");
    println!(
        "- target: {}-{}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    println!(
        "- timer overhead (Instant pair, p50): {} ns",
        stats::timer_overhead_ns(100_000)
    );
    println!();
}

fn bench_b1(a: &Args) -> Result<(), String> {
    let steps = if a.quick { 50_000 } else { 1_000_000 };
    println!("## B1: router plus books ({} books)\n", b1::BOOKS);
    println!(
        "Batch: ns per step, no per-op timer, median [p10, p90] over {} rounds. Steps per round: {steps}.\n",
        a.rounds
    );
    println!(
        "| variant | depth | ns/step median | p10 | p90 | book calls/step | errors | trades/round |"
    );
    println!("|---|---|---|---|---|---|---|---|");
    let mut runs = Vec::new();
    for v in b1::Variant::ALL {
        let depths: &[usize] = if matches!(v, b1::Variant::Raw | b1::Variant::LeafCaptureL2) {
            &[5, 10, 20]
        } else {
            &[10]
        };
        for &depth in depths {
            let r = b1::run(b1::Params {
                variant: v,
                depth,
                steps,
                rounds: a.rounds,
                seed: a.seed,
                inject_errors: 0,
            })?;
            println!(
                "| {} | {} | {:.0} | {:.0} | {:.0} | {:.3} | {} | {} |",
                v.label(),
                depth,
                r.ns_per_step.median,
                r.ns_per_step.p10,
                r.ns_per_step.p90,
                r.ops_per_step,
                r.errors,
                r.trades
            );
            runs.push(r);
        }
    }
    println!(
        "\nPer-op latency, ns, timer overhead included (HDR p50 / p99 / mean, median over rounds):\n"
    );
    print!("| variant | depth |");
    for op in b1::Op::ALL {
        print!(" {} |", op.label());
    }
    println!();
    println!("|---|---|---|---|---|---|---|---|");
    for r in &runs {
        print!("| {} | {} |", r.params.variant.label(), r.params.depth);
        for s in &r.ops {
            print!(" {} / {} / {:.0} |", s.p50, s.p99, s.mean);
        }
        println!();
    }
    if let Some(r) = runs.first() {
        print!("\nOp counts per round (measured pass):");
        for op in b1::Op::ALL {
            print!(" {} {};", op.label(), r.ops[op as usize].count);
        }
        println!();
    }
    println!();
    Ok(())
}

fn bench_b2(a: &Args) {
    let steps = if a.quick { 200_000 } else { 5_000_000 };
    println!("## B2: scheduler (binary heap on (t, class, sub, ins))\n");
    println!(
        "One step = pop min + push; ns per step median [p10, p90] over {} rounds; per-step HDR p50/p99 include the timer.\n",
        a.rounds
    );
    println!("| pending | ns/step median | p10 | p90 | p50 | p99 |");
    println!("|---|---|---|---|---|---|");
    let sizes: &[usize] = if a.quick {
        &[1_000, 100_000]
    } else {
        &[1_000, 10_000, 100_000, 1_000_000]
    };
    for &pending in sizes {
        let r = b2::run(b2::Params {
            pending,
            steps,
            rounds: a.rounds,
            seed: a.seed,
        });
        println!(
            "| {} | {:.1} | {:.1} | {:.1} | {} | {} |",
            r.pending, r.ns_per_step.median, r.ns_per_step.p10, r.ns_per_step.p90, r.p50, r.p99
        );
    }
    println!();
}

fn bench_b3(a: &Args) -> Result<(), String> {
    let inputs = if a.quick { 200_000 } else { 5_000_000 };
    let dir = std::env::temp_dir().join(format!("xynthex-bench-b3-{}", std::process::id()));
    println!("## B3: tape (xenc/1 frames, CRC32C, BLAKE3, page-cache writes without fsync)\n");
    println!(
        "ns per input including its outputs, median [p10, p90] over {} rounds; {inputs} inputs per round; files in the system temp dir.\n",
        a.rounds
    );
    println!("| mode | ns/input median | p10 | p90 | input bytes/input | output bytes/input |");
    println!("|---|---|---|---|---|---|");
    let p = b3::Params {
        inputs,
        rounds: a.rounds,
        seed: a.seed,
        dir: dir.clone(),
    };
    let mut reports = Vec::new();
    for mode in b3::Mode::ALL {
        let r = b3::run(&p, mode).map_err(|e| format!("B3 {}: {e}", mode.label()))?;
        println!(
            "| {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |",
            mode.label(),
            r.ns_per_input.median,
            r.ns_per_input.p10,
            r.ns_per_input.p90,
            r.input_bytes,
            r.output_bytes
        );
        reports.push(r);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let (ih, oh) = b3::check_hashes(&reports)?;
    let checked: Vec<&str> = reports
        .iter()
        .filter(|r| r.persisted_bytes_checked)
        .map(|r| r.mode.label())
        .collect();
    println!("\nHashes, equal in every hashing mode and every round (checked by the runner):\n");
    println!("- input tape BLAKE3: `{ih}`");
    println!("- output tape BLAKE3: `{oh}`");
    println!(
        "- written files read back and matched: {}",
        checked.join("; ")
    );
    println!();
    Ok(())
}

fn main() -> ExitCode {
    let a = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    println!("# BENCH-1 raw output\n");
    println!(
        "rounds: {}, quick: {}, seed: {}\n",
        a.rounds, a.quick, a.seed
    );
    system();
    let all = a.which == "all";
    let mut result = Ok(());
    if all || a.which == "b1" {
        result = result.and_then(|()| bench_b1(&a));
    }
    if all || a.which == "b2" {
        bench_b2(&a);
    }
    if all || a.which == "b3" {
        result = result.and_then(|()| bench_b3(&a));
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
