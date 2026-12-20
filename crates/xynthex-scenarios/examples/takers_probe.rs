//! Taker cost and volume probe (feat/takers, feat/volume-activity): runs
//! the `serve` preset `seconds` as `serve` builds it, as fast as
//! possible, with the live taker population (`--takers 1`, the default) or
//! without it (`--takers 0`, the population before: 50 identical noise
//! traders and one parity arbitrageur), and prints the inputs and outputs
//! per simulated second, the tape bytes, the wall time and the speed
//! against real time, what the takers did, and the traded volume per 1
//! minute and per 15 minute bar: its mean per hour and its coefficient of
//! variation (standard deviation over mean) on the perpetual, spot, the
//! futures and all the linear books. `--activity 0` runs the live
//! population without its activity factor (the flat volume before
//! feat/volume-activity), and `--arbitrage 0` its arbitrageurs without the
//! desks' terms (as before feat/arb-packages). Run with `cargo run
//! --release -p xynthex-scenarios --example takers_probe -- [--seed S]
//! [--seconds L] [--strikes K] [--takers 0|1] [--activity 0|1]
//! [--arbitrage 0|1] [--signal N] [--limit N] [--parity N] [--relation N]`
//! (`--strikes` sets the strikes a chain; the last four keep at most that
//! many takers of the kind).

use std::collections::BTreeMap;
use std::time::Instant;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{HostOptions, MarketProfile, PERP, RFullConfig, run_with_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::takers::TakerProfile;
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{InstrumentId, SimTime};

fn arg(args: &[String], name: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Every trade of the run: its instant, instrument and lots; the lots of
/// the perpetual and of spot each input traded, and each index move in
/// hundredths of a basis point.
#[derive(Default)]
struct Trades {
    trades: Vec<(SimTime, InstrumentId, u64)>,
    inputs: Vec<(u64, u64)>,
    moves: Vec<f64>,
    index: Option<f64>,
}

impl HubSink<Out> for Trades {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        let (mut perp, mut spot) = (0, 0);
        for Out(o) in outputs {
            match o {
                VenueOutput::Core(CoreOutput::Trade(tr)) => {
                    self.trades.push((t, tr.instrument, tr.qty.0));
                    if tr.instrument == PERP {
                        perp += tr.qty.0;
                    } else if tr.instrument == InstrumentId(0) {
                        spot += tr.qty.0;
                    }
                }
                VenueOutput::Index(i) => {
                    let v: f64 = i.value.try_into().unwrap_or(0.0);
                    if let Some(b) = self.index.replace(v) {
                        self.moves.push(((v - b) / b).abs() * 1e6);
                    }
                }
                _ => {}
            }
        }
        if perp + spot > 0 {
            self.inputs.push((perp, spot));
        }
        Ok(())
    }
}

/// The mean and the coefficient of variation of `bars`.
fn stats(bars: &[f64]) -> (f64, f64) {
    let n = bars.len() as f64;
    let mean = bars.iter().sum::<f64>() / n;
    let var = bars.iter().map(|b| (b - mean) * (b - mean)).sum::<f64>() / n;
    (mean, if mean > 0.0 { var.sqrt() / mean } else { 0.0 })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = arg(&args, "--seed").unwrap_or(7);
    let seconds = arg(&args, "--seconds").unwrap_or(300);
    let takers = arg(&args, "--takers").unwrap_or(1) == 1;
    let activity = arg(&args, "--activity").unwrap_or(1) == 1;
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll();
    if let Some(n) = arg(&args, "--strikes") {
        cfg.strikes.count = u32::try_from(n).unwrap_or(u32::MAX);
    }
    if takers {
        let mut p = TakerProfile::live();
        // The desks' terms are recorded with the activity (version 17).
        if !activity || arg(&args, "--arbitrage") == Some(0) {
            p.arbitrage = None;
        }
        if !activity {
            p.activity = None;
        }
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
    let mut trades = Trades::default();
    let wall = Instant::now();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::CHECKED, &mut trades);
    let wall = wall.elapsed().as_secs_f64();
    let s = seconds as f64;
    let c = run.counts;
    println!("takers={takers} activity={activity} seed={seed} seconds={seconds}");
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
    if let Some(a) = run.activity {
        println!(
            "activity {a:?}: mean rate per order {:.3}, over time {:.3}, max {:.3}, mean 1 + e {:.3}",
            a.rate_sum as f64 / a.rates.max(1) as f64 / 1_000.0,
            a.sample_sum as f64 / a.samples.max(1) as f64 / 1_000.0,
            f64::from(a.sample_max) / 1_000.0,
            a.excite_sum as f64 / a.samples.max(1) as f64 / 1_000.0
        );
    }
    // What would excite the activity: per hour, the inputs that trade at
    // least so many lots of the perpetual or of spot, and the index moves
    // of at least so many bp in one step.
    let h = s / 3_600.0;
    for at in [5, 10, 20, 30, 50, 100] {
        let n = trades.inputs.iter().filter(|(p, _)| *p >= at).count();
        println!("inputs perp >= {at} lots: {:.1}/h", n as f64 / h);
    }
    for at in [100, 200, 300, 500, 1_000, 2_000] {
        let n = trades.inputs.iter().filter(|(_, q)| *q >= at).count();
        println!("inputs spot >= {at} lots: {:.1}/h", n as f64 / h);
    }
    for at in [1.0, 2.0, 3.0, 4.0, 5.0, 7.0, 10.0] {
        let n = trades.moves.iter().filter(|m| **m >= at * 100.0).count();
        println!("index moves >= {at} bp: {:.1}/h", n as f64 / h);
    }
    // Volume per bar, in XYZ: a lot is 0.001 XYZ on spot, 0.01 XYZ on a
    // future, 1 XYZ on the perpetual and 0.1 XYZ on an option.
    let ledger = run.venue.exchange().ledger();
    let start = cfg.start.0;
    let mut kinds = BTreeMap::new();
    for (bar, name) in [(60_u64, "1m"), (900, "15m")] {
        let n = usize::try_from(seconds / bar).unwrap_or(0);
        if n < 2 {
            continue;
        }
        // perpetual, spot, futures, linear, options, trades
        let mut v = vec![[0.0_f64; 6]; n];
        for (t, id, qty) in &trades.trades {
            let k = usize::try_from((t.0 - start) / (bar * 1_000_000_000)).unwrap_or(usize::MAX);
            let Some(row) = v.get_mut(k) else {
                continue;
            };
            let kind = *kinds
                .entry(*id)
                .or_insert_with(|| ledger.instrument_spec(*id).map(|s| s.spec().kind));
            let q = *qty as f64;
            match kind {
                Some(InstrumentKind::Perpetual) => {
                    row[0] += q;
                    row[3] += q;
                }
                Some(InstrumentKind::Spot) => {
                    row[1] += q * 0.001;
                    row[3] += q * 0.001;
                }
                Some(InstrumentKind::Future) => {
                    row[2] += q * 0.01;
                    row[3] += q * 0.01;
                }
                _ => row[4] += q * 0.1,
            }
            row[5] += 1.0;
        }
        let per_hour = 3_600.0 / bar as f64;
        for (i, what) in ["perp", "spot", "futures", "linear", "options", "trades"]
            .iter()
            .enumerate()
        {
            let col: Vec<f64> = v.iter().map(|r| r[i]).collect();
            let (mean, cv) = stats(&col);
            let unit = if *what == "trades" { "trades" } else { "XYZ" };
            println!(
                "volume {name} {what}: {} bars, {:.1} {unit}/h, cv {cv:.3}",
                n,
                mean * per_hour
            );
        }
    }
}
