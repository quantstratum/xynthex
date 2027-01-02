//! Market realism probe (XM8-26): runs the preset `seconds` as fast as
//! possible and prints, at sampled instants, the perpetual's book (levels
//! and lots a side, the touch and its spread in bps), the realized
//! volatility of the fundamental so far, and the at the money implied
//! volatility of each option expiry with its 25 delta wings. Run with
//! `cargo run --release -p xynthex-scenarios --example market_probe --
//! [--seed S] [--seconds L] [--every E] [--b4 1] [--liquid 1] [--takers 0]
//! [--depth 1]`.
//!
//! By default the market is the `serve` presets' before ADR 0035 (`MarketProfile::LAYERED`
//! on the funding grid, with the expiries in the run, and the taker
//! population `TakerProfile::live`); `--liquid 1` runs
//! `MarketProfile::LIQUID`, one maker a book, as before the roster,
//! `--takers 0` B4's identical noise traders in place of the population,
//! and `--b4 1` the pinned B4 values. `--depth 1` prints one line a sample:
//! the perpetual's lots a side now and at their lowest since the last
//! sample, and the inputs, outputs and wall time per simulated second;
//! the run's tape sizes are printed at the end either way.
//!
//! The implied volatility is inverted here, in `f64`, from the published
//! option mark and its published forward, as the web client does; nothing
//! of it reaches the tape.

use std::collections::BTreeMap;
use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, Trace};
use xynthex_scenarios::rfull::{HostOptions, MarketProfile, PERP, RFullConfig, run_with_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_types::{Decimal, InstrumentId, InstrumentKind, OptionRight, SimTime};

const NS_PER_YEAR: f64 = 31_536_000_000_000_000.0;
const R: f64 = 0.04;

fn arg(args: &[String], name: &str) -> Option<u64> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
}

fn f(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(f64::NAN)
}

fn ncdf(x: f64) -> f64 {
    xynthex_kernels::b76::normal_cdf(x)
}

/// Undiscounted Black-76 call or put.
fn b76(call: bool, fw: f64, k: f64, s: f64, tau: f64) -> f64 {
    let v = s * tau.sqrt();
    let d1 = ((fw / k).ln() + 0.5 * v * v) / v;
    let d2 = d1 - v;
    if call {
        fw * ncdf(d1) - k * ncdf(d2)
    } else {
        k * ncdf(-d2) - fw * ncdf(-d1)
    }
}

fn implied(call: bool, fw: f64, k: f64, price: f64, tau: f64) -> Option<f64> {
    let (mut lo, mut hi) = (1e-4, 8.0);
    if price <= b76(call, fw, k, lo, tau) || price >= b76(call, fw, k, hi, tau) {
        return None;
    }
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if b76(call, fw, k, mid, tau) < price {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(0.5 * (lo + hi))
}

struct Opt {
    expiry: SimTime,
    strike: f64,
    call: bool,
}

#[derive(Default)]
struct Probe {
    every: u64,
    next: u64,
    start: u64,
    tick: BTreeMap<InstrumentId, f64>,
    options: BTreeMap<InstrumentId, Opt>,
    marks: BTreeMap<InstrumentId, (f64, Option<f64>)>,
    perp: BTreeMap<(u8, u128), u64>,
    fundamental: Vec<f64>,
    last_fund_s: u64,
    /// Trades per instrument since the last sample.
    trades: BTreeMap<InstrumentId, u64>,
    last_sample: u64,
    wall: Option<std::time::Instant>,
    /// One line a sample.
    depth_only: bool,
    /// The perpetual's lots a side, bids then asks.
    lots: [u64; 2],
    /// Their lowest since the last sample, once the book has both sides.
    low: [Option<u64>; 2],
    /// Inputs and outputs since the last sample.
    inputs: u64,
    outputs: u64,
    /// Rejections by reason, and fill legs by book, account kind and
    /// liquidity, over the run.
    tally: BTreeMap<String, u64>,
}

/// The kind of the agent of account `id` (the ids of `rfull.rs`).
fn account_kind(id: u32) -> &'static str {
    match id {
        11..=17 => "base maker",
        21..=30 => "options maker",
        31 | 32 => "arbitrageur",
        1_001..=3_000 => "noise",
        4_001..=4_100 => "signal taker",
        4_101..=4_200 => "limit taker",
        4_201..=4_300 => "parity arb",
        4_301..=4_400 => "relation arb",
        10_001..=10_056 => "extra maker",
        11_001..=11_008 => "desk",
        _ => "other",
    }
}

impl Probe {
    /// One line: the perpetual's depth and the load since the last sample.
    fn depth_line(&mut self, t: SimTime) {
        let span = t.0.saturating_sub(self.last_sample.max(self.start)) as f64 / 1e9;
        let wall = std::time::Instant::now();
        let per = |n: u64| if span > 0.0 { n as f64 / span } else { 0.0 };
        let ws = self.wall.map_or(f64::NAN, |w| {
            if span > 0.0 {
                (wall - w).as_secs_f64() / span
            } else {
                f64::NAN
            }
        });
        let levels = |side: u8| {
            self.perp
                .iter()
                .filter(|((s, _), q)| *s == side && **q > 0)
                .count()
        };
        println!(
            "t={}s perp lots {}b/{}a levels {}b/{}a lowest {}b/{}a inputs/s {:.0} outputs/s {:.0} wall {:.3} s per sim s",
            (t.0 - self.start) / 1_000_000_000,
            self.lots[0],
            self.lots[1],
            levels(0),
            levels(1),
            self.low[0].unwrap_or(0),
            self.low[1].unwrap_or(0),
            per(self.inputs),
            per(self.outputs),
            ws
        );
        self.low = [None, None];
        self.inputs = 0;
        self.outputs = 0;
        self.last_sample = t.0;
        self.wall = Some(wall);
    }

    fn sample(&self, t: SimTime) {
        let tick = self.tick.get(&PERP).copied().unwrap_or(0.01);
        let bids: Vec<(f64, u64)> = self
            .perp
            .iter()
            .rev()
            .filter(|((s, _), q)| *s == 0 && **q > 0)
            .map(|((_, p), q)| (*p as f64 * tick, *q))
            .collect();
        let asks: Vec<(f64, u64)> = self
            .perp
            .iter()
            .filter(|((s, _), q)| *s == 1 && **q > 0)
            .map(|((_, p), q)| (*p as f64 * tick, *q))
            .collect();
        let (bb, ba) = (bids.first().map(|b| b.0), asks.first().map(|a| a.0));
        let spread = match (bb, ba) {
            (Some(b), Some(a)) => format!("{:.1}", (a - b) / ((a + b) / 2.0) * 1e4),
            _ => "-".into(),
        };
        let lots = |v: &[(f64, u64)]| v.iter().map(|x| x.1).sum::<u64>();
        let top: Vec<String> = bids
            .iter()
            .take(5)
            .map(|b| format!("{:.2}x{}", b.0, b.1))
            .collect();
        let topa: Vec<String> = asks
            .iter()
            .take(5)
            .map(|a| format!("{:.2}x{}", a.0, a.1))
            .collect();
        // Realized vol of the fundamental from one-second returns.
        let r: Vec<f64> = self
            .fundamental
            .windows(2)
            .filter(|w| w[0] > 0.0 && w[1] > 0.0)
            .map(|w| (w[1] / w[0]).ln())
            .collect();
        let rv = if r.len() > 1 {
            let m = r.iter().sum::<f64>() / r.len() as f64;
            let var = r.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (r.len() - 1) as f64;
            (var * NS_PER_YEAR / 1e9).sqrt()
        } else {
            f64::NAN
        };
        println!(
            "t={}s perp levels {}b/{}a lots {}b/{}a touch {:?}/{:?} spread {} bps rv {:.1}%",
            (t.0 - self.start) / 1_000_000_000,
            bids.len(),
            asks.len(),
            lots(&bids),
            lots(&asks),
            bb,
            ba,
            spread,
            rv * 100.0
        );
        println!("  bids {}", top.join(" "));
        println!("  asks {}", topa.join(" "));
        // Per expiry: ATM IV, 25 delta put and call IVs (from OTM options).
        let mut by_exp: BTreeMap<SimTime, Vec<(f64, bool, f64, f64)>> = BTreeMap::new();
        for (id, o) in &self.options {
            if o.expiry <= t {
                continue;
            }
            let Some(&(mark, Some(fw))) = self.marks.get(id) else {
                continue;
            };
            let tau = (o.expiry.0 - t.0) as f64 / NS_PER_YEAR;
            let und = mark * (R * tau).exp();
            if let Some(iv) = implied(o.call, fw, o.strike, und, tau) {
                by_exp
                    .entry(o.expiry)
                    .or_default()
                    .push((o.strike, o.call, iv, fw));
            }
        }
        // Static arbitrage in the published marks: per expiry and right,
        // a price that moves the wrong way with the strike or a negative
        // butterfly.
        let mut sides: BTreeMap<(SimTime, bool), Vec<(f64, f64)>> = BTreeMap::new();
        for (id, o) in &self.options {
            if let (true, Some(&(m, _))) = (o.expiry > t, self.marks.get(id)) {
                sides
                    .entry((o.expiry, o.call))
                    .or_default()
                    .push((o.strike, m));
            }
        }
        let mut arb = 0usize;
        for ((_, call), mut c) in sides {
            c.sort_by(|a, b| a.0.total_cmp(&b.0));
            arb += c
                .windows(2)
                .filter(|w| {
                    if call {
                        w[1].1 > w[0].1 + 1e-6
                    } else {
                        w[1].1 < w[0].1 - 1e-6
                    }
                })
                .count();
            arb += c
                .windows(3)
                .filter(|w| {
                    let chord = w[0].1 + (w[2].1 - w[0].1) * (w[1].0 - w[0].0) / (w[2].0 - w[0].0);
                    w[1].1 > chord + 1e-6
                })
                .count();
        }
        println!("  static arbitrage violations in the option marks: {arb}");
        for (e, v) in by_exp {
            let tau = (e.0 - t.0) as f64 / NS_PER_YEAR;
            let fw = v[0].3;
            let otm: Vec<&(f64, bool, f64, f64)> = v
                .iter()
                .filter(|(k, c, _, _)| if *c { *k >= fw } else { *k < fw })
                .collect();
            let atm = otm
                .iter()
                .min_by(|a, b| (a.0 - fw).abs().total_cmp(&(b.0 - fw).abs()))
                .map(|x| x.2);
            // 25 delta: the OTM option whose B76 delta is nearest 0.25.
            let delta = |k: f64, c: bool, s: f64| {
                let vv = s * tau.sqrt();
                let d1 = ((fw / k).ln() + 0.5 * vv * vv) / vv;
                if c { ncdf(d1) } else { ncdf(d1) - 1.0 }
            };
            let wing = |call: bool| {
                otm.iter()
                    .filter(|x| x.1 == call)
                    .min_by(|a, b| {
                        (delta(a.0, a.1, a.2).abs() - 0.25)
                            .abs()
                            .total_cmp(&(delta(b.0, b.1, b.2).abs() - 0.25).abs())
                    })
                    .map(|x| (x.0, x.2))
            };
            let (p25, c25) = (wing(false), wing(true));
            let kmin = v.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
            let kmax = v.iter().map(|x| x.0).fold(0.0, f64::max);
            println!(
                "  expiry {:>6.2}d F {:.2} strikes {:.0}..{:.0} ATM {:.1}% 25dP {} 25dC {}",
                tau * 365.0,
                fw,
                kmin,
                kmax,
                atm.unwrap_or(f64::NAN) * 100.0,
                p25.map_or("-".into(), |x| format!("{:.1}%@{:.0}", x.1 * 100.0, x.0)),
                c25.map_or("-".into(), |x| format!("{:.1}%@{:.0}", x.1 * 100.0, x.0)),
            );
        }
    }
}

impl Probe {
    /// Trades per minute since the last sample: the perpetual, the front
    /// future, the at the money options (the nearest strike to the
    /// perpetual's mark, of every expiry) per series, and all options per
    /// series; and the wall time per simulated second.
    fn rates(&mut self, t: SimTime) {
        let span = t.0.saturating_sub(self.last_sample.max(self.start));
        let wall = std::time::Instant::now();
        if span > 0 {
            let mins = span as f64 / 60e9;
            let n = |id: InstrumentId| self.trades.get(&id).copied().unwrap_or(0) as f64;
            let fw = self.marks.get(&PERP).map_or(1000.0, |m| m.0);
            let mut atm: BTreeMap<SimTime, (f64, Vec<InstrumentId>)> = BTreeMap::new();
            for (id, o) in &self.options {
                if o.expiry <= t {
                    continue;
                }
                let d = (o.strike - fw).abs();
                let e = atm.entry(o.expiry).or_insert((f64::INFINITY, Vec::new()));
                if d < e.0 {
                    *e = (d, vec![*id]);
                } else if d == e.0 {
                    e.1.push(*id);
                }
            }
            let atm_ids: Vec<InstrumentId> = atm.values().flat_map(|v| v.1.clone()).collect();
            let atm_n: f64 = atm_ids.iter().map(|i| n(*i)).sum();
            let live: Vec<&InstrumentId> = self
                .options
                .iter()
                .filter(|(_, o)| o.expiry > t)
                .map(|(i, _)| i)
                .collect();
            let opt_n: f64 = live.iter().map(|i| n(**i)).sum();
            let ws = self
                .wall
                .map_or(f64::NAN, |w| (wall - w).as_secs_f64() / (span as f64 / 1e9));
            println!(
                "  trades/min perp {:.1} front-future {:.1} atm-option {:.2}/series ({} series) option {:.2}/series ({} series); wall {:.3} s per sim s",
                n(PERP) / mins,
                n(InstrumentId(1)) / mins,
                atm_n / mins / atm_ids.len().max(1) as f64,
                atm_ids.len(),
                opt_n / mins / live.len().max(1) as f64,
                live.len(),
                ws
            );
        }
        self.trades.clear();
        self.last_sample = t.0;
        self.wall = Some(wall);
    }
}

impl HubSink<Out> for Probe {
    fn dispatched(&mut self, _trace: Trace, _seq: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _r: &xynthex_driver::scheduler::RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        if self.start == 0 {
            self.start = t.0;
            self.next = t.0;
        }
        self.inputs += 1;
        self.outputs += outputs.len() as u64;
        let mut moved = false;
        for Out(o) in outputs {
            match o {
                VenueOutput::Listed(spec, _, _) => {
                    let s = spec.spec();
                    self.tick.insert(s.id, f(s.tick));
                    if let (InstrumentKind::Option { strike, right }, Some(d)) = (s.kind, s.dated) {
                        self.options.insert(
                            s.id,
                            Opt {
                                expiry: d.expiry,
                                strike: strike as f64,
                                call: right == OptionRight::Call,
                            },
                        );
                    }
                }
                VenueOutput::Mark(m) => {
                    self.marks
                        .insert(m.instrument, (f(m.value), m.forward.map(|x| f(x.value))));
                }
                VenueOutput::Fundamental(v) => {
                    let s = t.0 / 1_000_000_000;
                    if s != self.last_fund_s {
                        self.last_fund_s = s;
                        self.fundamental.push(f(*v));
                    }
                }
                VenueOutput::Core(CoreOutput::Trade(tr)) => {
                    *self.trades.entry(tr.instrument).or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::Fill(fill)) if fill.instrument.0 <= PERP.0 => {
                    let book = match fill.instrument.0 {
                        0 => "spot",
                        6 => "perp",
                        _ => "future",
                    };
                    let key = format!(
                        "fill {book} {} {:?}",
                        account_kind(fill.account.0),
                        fill.liquidity
                    );
                    *self.tally.entry(key).or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::Rejected { reason, .. }) => {
                    *self
                        .tally
                        .entry(format!("rejected {reason:?}"))
                        .or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::ReplaceRejected { owner, reason, .. }) => {
                    let who = match owner {
                        xynthex_core::orders::Owner::Agent(a) => a.0,
                        _ => 0,
                    };
                    *self
                        .tally
                        .entry(format!("replace rejected {reason:?} agent {who}"))
                        .or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::CancelRejected { reason, .. }) => {
                    *self
                        .tally
                        .entry(format!("cancel rejected {reason:?}"))
                        .or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::Level(l)) if l.instrument == PERP => {
                    let side = u8::from(l.side != Side::Buy);
                    let old = self.perp.insert((side, l.price.0), l.qty.0).unwrap_or(0);
                    let lots = &mut self.lots[usize::from(side)];
                    *lots = lots.saturating_sub(old).saturating_add(l.qty.0);
                    moved = true;
                }
                _ => {}
            }
        }
        // The lowest depth at the end of an input, from the first instant
        // both sides rest something (the makers' first quotes).
        if moved && (self.lots[0] > 0 && self.lots[1] > 0 || self.low[0].is_some()) {
            for side in 0..2 {
                let lots = self.lots[side];
                self.low[side] = Some(self.low[side].map_or(lots, |l| l.min(lots)));
            }
        }
        if t.0 >= self.next {
            if self.depth_only {
                self.depth_line(t);
            } else {
                self.sample(t);
                self.rates(t);
            }
            self.next = t.0 + self.every * 1_000_000_000;
        }
        Ok(())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = arg(&args, "--seed").unwrap_or(7);
    let seconds = arg(&args, "--seconds").unwrap_or(1_200);
    let every = arg(&args, "--every").unwrap_or(300);
    // `--b4 1`: the pinned B4 values; `--liquid 1`: one maker a book;
    // `--takers 0`: B4's noise traders; by default the `serve` presets'
    // market and takers, as `serve` builds them.
    let cfg = RFullConfig::seconds(seed, seconds);
    let cfg = if arg(&args, "--b4") == Some(1) {
        cfg
    } else {
        let profile = if arg(&args, "--liquid") == Some(1) {
            MarketProfile::LIQUID
        } else {
            MarketProfile::LAYERED
        };
        let cfg = cfg.with_market(profile).with_funding_on_grid().with_roll();
        if arg(&args, "--takers") == Some(0) {
            cfg
        } else {
            cfg.with_takers(xynthex_scenarios::takers::TakerProfile::live())
        }
    };
    let mut probe = Probe {
        every,
        depth_only: arg(&args, "--depth") == Some(1),
        ..Probe::default()
    };
    let wall = std::time::Instant::now();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut probe);
    let wall = wall.elapsed().as_secs_f64();
    if probe.depth_only {
        probe.depth_line(SimTime(cfg.end().0));
    } else {
        probe.sample(SimTime(cfg.end().0));
    }
    let s = seconds.max(1) as f64;
    for (what, n) in &probe.tally {
        println!("  {what}: {n} ({:.2}/s)", *n as f64 / s);
    }
    println!(
        "done, {} requotes; {} inputs ({:.0}/s), {} outputs ({:.0}/s), {} rejected, {} fills; tape {} input bytes ({:.0}/s), {} output bytes ({:.0}/s); wall {:.3} s per sim s",
        run.requotes,
        run.counts.inputs,
        run.counts.inputs as f64 / s,
        run.counts.outputs,
        run.counts.outputs as f64 / s,
        run.counts.rejected,
        run.counts.fills,
        run.tape.input_bytes,
        run.tape.input_bytes as f64 / s,
        run.tape.output_bytes,
        run.tape.output_bytes as f64 / s,
        wall / s
    );
    if let Some(t) = run.takers {
        println!("takers {t:?}");
    }
}
