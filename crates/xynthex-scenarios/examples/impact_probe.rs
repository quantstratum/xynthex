//! Order flow impact probe (feat/liquidation-impact): runs the `serve`
//! preset `seconds` as `serve` builds it (liquidation on, the live
//! transient impact on), as fast as possible, twice from the same seed: once
//! with one market buy of `--lots` perpetual lots at `--at` seconds by a
//! scripted account, once without it. It prints the index move the order
//! makes against the run without it at a few delays (the impact and its
//! decay), the run's index range and its largest one second move, the
//! liquidations, and what the takers did. `--impact 0` runs the preset
//! with an exogenous index (as before feat/liquidation-impact). Run with
//! `cargo run --release -p xynthex-scenarios --example impact_probe --
//! [--seed S] [--seconds L] [--lots N] [--at S] [--impact 0|1]
//! [--strikes K] [--orders N] [--every MS] [--cap 0|1]`. `--orders` chains
//! that many orders, `--every` milliseconds apart, and `--cap 0` drops the
//! bound of the impact level (QA N37); `--value 0` runs without the value
//! agents (ADR 0029); the furthest index, perpetual mark and
//! perpetual trade from the run without the orders are printed.

use std::time::Instant;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::fundamental::Feedback;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{
    HostOptions, Levered, MarketProfile, PERP, RFullConfig, RFullRun, run_with_hub,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::takers::TakerProfile;
use xynthex_types::{SimDuration, SimTime};

fn arg(args: &[String], name: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

/// Every published index, its instant and value, then the perpetual's marks
/// and trades.
#[derive(Default)]
struct Index(
    Vec<(SimTime, f64)>,
    Vec<(SimTime, f64)>,
    Vec<(SimTime, f64)>,
);

impl HubSink<Out> for Index {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            match o {
                VenueOutput::Index(i) => self.0.push((t, i.value.try_into().unwrap_or(0.0))),
                VenueOutput::Mark(m) if m.instrument == PERP => {
                    self.1.push((t, m.value.try_into().unwrap_or(0.0)));
                }
                VenueOutput::Core(CoreOutput::Trade(x)) if x.instrument == PERP => {
                    self.2.push((t, x.price.0 as f64 / 100.0));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Index {
    /// The last index at or before `t`.
    fn at(&self, t: SimTime) -> f64 {
        let k = self.0.partition_point(|(s, _)| *s <= t);
        k.checked_sub(1).map_or(f64::NAN, |k| self.0[k].1)
    }
}

fn run(cfg: &RFullConfig) -> (RFullRun, Index, f64) {
    let mut index = Index::default();
    let wall = Instant::now();
    let run = run_with_hub(cfg, &mut Afap, false, HostOptions::CHECKED, &mut index);
    (run, index, wall.elapsed().as_secs_f64())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = arg(&args, "--seed").unwrap_or(7);
    let seconds = arg(&args, "--seconds").unwrap_or(600);
    let lots = arg(&args, "--lots").unwrap_or(1_000);
    let at = arg(&args, "--at").unwrap_or(120);
    let impact = arg(&args, "--impact").unwrap_or(1) == 1;
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live())
        .with_live_liquidation()
        .with_live_impact();
    if arg(&args, "--value") != Some(0) && impact {
        cfg = cfg.with_value_agents();
    }
    if !impact {
        cfg.feedback = Feedback::Exogenous;
        cfg.impact_half_life = None;
        cfg.impact_level_cap = None;
    }
    if arg(&args, "--cap") == Some(0) {
        cfg.impact_level_cap = None;
    }
    let orders = arg(&args, "--orders").unwrap_or(1);
    let every = arg(&args, "--every").unwrap_or(1_000);
    if let Some(n) = arg(&args, "--strikes") {
        cfg.strikes.count = u32::try_from(n).unwrap_or(u32::MAX);
    }
    // `--crash R`: the liquidation scenario of the release test instead,
    // a 12,000 USDC account long 100 perpetual lots and a jump kernel of
    // rate R a year with mean log jump -0.25 (`--drop` in percent); print its
    // liquidations (`--buffer 0`: to maintenance with no cushion).
    if let Some(rate) = arg(&args, "--crash") {
        let mut c = cfg.clone();
        c.fundamental.jump_rate = xynthex_types::Decimal::from(rate);
        let drop = i64::try_from(arg(&args, "--drop").unwrap_or(25)).unwrap_or(25);
        c.fundamental.jump_mean = xynthex_types::Decimal::new(-drop, 2);
        c.fundamental.jump_std = xynthex_types::Decimal::new(if drop < 25 { 1 } else { 20 }, 3);
        if arg(&args, "--buffer") == Some(0)
            && let Some(l) = c.liquidation.as_mut()
        {
            l.target = xynthex_core::liquidation::Target::Maintenance;
        }
        c.levered = Some(Levered {
            endowment: 12_000_000_000,
            lots: 10,
            orders: 10,
            at: SimDuration(10_000_000_000),
            every: SimDuration(2_000_000_000),
        });
        let (r, i, wall) = run(&c);
        let v: Vec<f64> = i.0.iter().map(|(_, v)| *v).collect();
        let (lo, hi) = v
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
        println!(
            "crash seed={seed}: wall {wall:.1} s, index {lo:.2} to {hi:.2}, fatal {:?}",
            r.cycles.fatal
        );
        for l in &r.cycles.liquidations {
            println!("  {l:?}");
        }
        return;
    }
    let mut with = cfg.clone();
    with.levered = Some(Levered {
        endowment: if orders > 1 {
            1_000_000_000_000_000
        } else {
            10_000_000_000_000
        },
        lots,
        orders: u32::try_from(orders).unwrap_or(u32::MAX),
        at: SimDuration(at * 1_000_000_000),
        every: SimDuration(if orders > 1 { every * 1_000_000 } else { 0 }),
    });
    println!("seed={seed} seconds={seconds} lots={lots} at={at}s impact={impact}");
    let (base, plain, wall) = run(&cfg);
    println!("control run: wall {wall:.1} s");
    let (hit, shocked, wall) = run(&with);
    println!("injected run: wall {wall:.1} s");
    // The order's fill.
    let ledger = hit.venue.exchange().ledger();
    let pos = ledger.position(
        xynthex_types::AccountId(xynthex_scenarios::rfull::LEVERED),
        xynthex_scenarios::rfull::PERP,
    );
    println!("injected account's perpetual position: {} lots", pos.q);
    let t0 = cfg.start.0 + at * 1_000_000_000;
    let before = shocked.at(SimTime(t0 - 1));
    println!("index just before the order: {before:.4}");
    let far = |v: &[(SimTime, f64)]| {
        v.iter()
            .filter(|(t, _)| t.0 >= t0)
            .map(|(t, x)| (x / plain.at(*t) - 1.0) * 1e4)
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)))
    };
    for (name, v) in [
        ("index", &shocked.0),
        ("perpetual mark", &shocked.1),
        ("perpetual trade", &shocked.2),
    ] {
        let (lo, hi) = far(v);
        println!("{name} against the index without the orders: {lo:+.1} to {hi:+.1} bp");
    }
    let (lo, hi) = shocked
        .1
        .iter()
        .filter(|(t, _)| t.0 >= t0)
        .map(|(t, x)| (x / shocked.at(*t) - 1.0) * 1e4)
        .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(x), h.max(x)));
    println!("perpetual mark against the index of the same run: {lo:+.1} to {hi:+.1} bp");
    for ms in [
        100_u64, 500, 1_000, 5_000, 30_000, 60_000, 120_000, 180_000, 300_000,
    ] {
        let t = SimTime(t0 + ms * 1_000_000);
        if t.0 > cfg.end().0 {
            break;
        }
        let (a, b) = (shocked.at(t), plain.at(t));
        println!(
            "+{:>6.1} s: index {a:.4} vs {b:.4} without the order: {:+.1} bp",
            ms as f64 / 1_000.0,
            (a / b - 1.0) * 1e4
        );
    }
    for (name, r, i) in [("control", &base, &plain), ("injected", &hit, &shocked)] {
        let v: Vec<f64> = i.0.iter().map(|(_, v)| *v).collect();
        let (lo, hi) = v
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
        // The largest move over one second.
        let mut worst = 0.0_f64;
        let mut j = 0;
        for k in 0..i.0.len() {
            while i.0[k].0.0 - i.0[j].0.0 > 1_000_000_000 {
                j += 1;
            }
            worst = worst.max((i.0[k].1 / i.0[j].1 - 1.0).abs());
        }
        println!(
            "{name}: index {:.4} to {:.4} (range {:.1} bp, first {:.4}, last {:.4}); largest 1 s move {:.1} bp; fatal {:?}",
            lo,
            hi,
            (hi / lo - 1.0) * 1e4,
            v.first().copied().unwrap_or(f64::NAN),
            v.last().copied().unwrap_or(f64::NAN),
            worst * 1e4,
            r.cycles.fatal
        );
        let mut by = std::collections::BTreeMap::<String, usize>::new();
        for l in &r.cycles.liquidations {
            *by.entry(format!("{l:?}").chars().take(60).collect())
                .or_default() += 1;
        }
        println!(
            "{name}: {} liquidation records",
            r.cycles.liquidations.len()
        );
        for (k, n) in by.iter().take(20) {
            println!("  {n} x {k}");
        }
        if let Some(t) = &r.takers {
            println!("{name}: takers {t:?}");
        }
        r.venue
            .exchange()
            .ledger()
            .check_zero_sum()
            .expect("zero sum");
    }
}
