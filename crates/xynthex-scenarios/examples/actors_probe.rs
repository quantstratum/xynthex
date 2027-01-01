//! What every actor of a run does (ADR 0035): runs the market of the build, or a
//! roster read from a file, as fast as possible, and prints one JSON line.
//!
//! `cargo run --release -p xynthex-scenarios --example actors_probe --
//! [--seed S] [--seconds L] [--before] [--roster FILE] [--marks-outside]
//! [--futures-average SECONDS]`;
//! `--before` is the market of the build before ADR 0035, and
//! `--marks-outside` lets the makers of several books leave the mark of a
//! series outside their quotes, as before QA N251. `--futures-average` is the half
//! life of the basis average in the mark of a future.
//!
//! For each account with a fill: its orders, its fills as maker and as taker,
//! its lots and its result at the last mark, fees included. For each linear
//! book: the quoted spread, how often, how far, how long and on which side the
//! mark is outside the quotes, the notional of each minute and the trades between market makers. Funding is not
//! in the results.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde_json::{Value, json};
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::{CoreOutput, Fill, Liquidity};
use xynthex_core::reference::FuturesBasis;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::desks::DeskLayout;
use xynthex_scenarios::rfull::{HostOptions, LIVE_FUTURES_BASIS, PERP, RFullConfig, run_with_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::roster::{Entry, apply, of, orders_a_second};
use xynthex_types::{Decimal, InstrumentKind, SimDuration, SimTime};

const SEC: u64 = 1_000_000_000;

fn f(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(f64::NAN)
}

struct Listed {
    tick: f64,
    /// XYZ of a lot.
    xyz: f64,
    kind: &'static str,
    expiry: u64,
}

#[derive(Default)]
struct Account {
    new: u64,
    changed: u64,
    maker: u64,
    taker: u64,
    lots: u64,
    cash: f64,
    fees: f64,
    /// The second of its first order and that of each fill.
    first_order: Option<u64>,
    filled: Vec<u64>,
    /// What its fills were worth against the mark when they happened.
    edge: f64,
    net: BTreeMap<u32, i64>,
}

/// The times the mark of a book was outside its best bid and ask, read ten
/// times a second.
#[derive(Default)]
struct Outside {
    readings: u64,
    /// From the mark to the nearest best price, in basis points and in ticks.
    far: Vec<f64>,
    far_ticks: Vec<f64>,
    /// The seconds of each run of readings outside on the same side.
    lasts: [Vec<f64>; 2],
    /// The side the mark is on now, 0 under the bid and 1 over the ask, and
    /// the readings it has been there.
    now: Option<(usize, u64)>,
}

impl Outside {
    fn read(&mut self, bid: f64, ask: f64, mark: f64, tick: f64) {
        self.readings += 1;
        let side = if bid > mark {
            Some((0, bid - mark))
        } else if ask < mark {
            Some((1, mark - ask))
        } else {
            None
        };
        if let Some((_, far)) = side {
            self.far.push(far / mark * 1e4);
            self.far_ticks.push(far / tick);
        }
        match (self.now, side) {
            (Some((was, n)), Some((is, _))) if was == is => self.now = Some((was, n + 1)),
            (_, next) => {
                self.end();
                self.now = next.map(|(s, _)| (s, 1));
            }
        }
    }

    fn end(&mut self) {
        if let Some((side, n)) = self.now.take() {
            self.lasts[side].push(n as f64 / 10.0);
        }
    }

    fn summary(&mut self) -> Value {
        self.end();
        let [under, over] = &self.lasts;
        let (seconds_under, seconds_over) = (under.iter().sum::<f64>(), over.iter().sum::<f64>());
        let (n_under, n_over) = (under.len(), over.len());
        let mut all: Vec<f64> = self.lasts.concat();
        let three = |v: &mut [f64]| json!([at(v, 500), at(v, 900), at(v, 1_000)]);
        json!({
            "share": self.far.len() as f64 / self.readings.max(1) as f64 * 100.0,
            "bp": three(&mut self.far), "ticks": three(&mut self.far_ticks),
            "lasts": three(&mut all), "timesUnder": n_under, "timesOver": n_over,
            "secondsUnder": seconds_under, "secondsOver": seconds_over,
        })
    }
}

#[derive(Default)]
struct Book {
    levels: [BTreeMap<u128, u64>; 2],
    spreads: Vec<f64>,
    samples: u64,
    outside: u64,
    mark_outside: Outside,
    /// How far the middle is from the mark, in basis points.
    away: Vec<f64>,
    /// How far the mark is from the index with its carry, in basis points.
    basis: Vec<f64>,
    minutes: BTreeMap<u64, f64>,
    trades: u64,
    /// Trades with a market maker on both sides, and their lots.
    between: (u64, u64),
    lots: u64,
}

#[derive(Default)]
struct Seen {
    start: u64,
    next: u64,
    next_options: u64,
    next_outside: u64,
    listed: BTreeMap<u32, Listed>,
    marks: HashMap<u32, f64>,
    accounts: BTreeMap<u32, Account>,
    books: BTreeMap<u32, Book>,
    index: Vec<f64>,
    /// By expiry: readings, those with the mark outside the best bid and ask,
    /// and those with a side that has no quote.
    options: BTreeMap<u64, (u64, u64, u64)>,
    option_spreads: Vec<f64>,
    /// The first fill of a trade: its account and side.
    open: HashMap<u64, u32>,
    orders: BTreeMap<u64, u64>,
    /// The inputs of each second, and of each 20 ms.
    inputs: BTreeMap<u64, u64>,
    bursts: BTreeMap<u64, u64>,
}

fn is_maker(id: u32) -> bool {
    (11..=30).contains(&id) || (10_001..=11_999).contains(&id)
}

impl Seen {
    fn fill(&mut self, t: SimTime, x: &Fill) {
        let id = x.instrument.0;
        let Some(l) = self.listed.get(&id) else {
            return;
        };
        let price = x.price.0 as f64 * l.tick;
        let qty = x.qty.0 as f64 * l.xyz;
        let mark = self.marks.get(&id).copied().unwrap_or(price);
        let sign = if x.side == Side::Buy { 1.0 } else { -1.0 };
        let a = self.accounts.entry(x.account.0).or_default();
        if x.liquidity == Liquidity::Maker {
            a.maker += 1;
        } else {
            a.taker += 1;
        }
        a.filled.push((t.0 - self.start) / SEC);
        a.lots += x.qty.0;
        a.cash -= sign * price * qty;
        a.fees += x.fee as f64 / 1e6;
        a.edge += sign * (mark - price) * qty;
        let lots = x.qty.0.cast_signed();
        *a.net.entry(id).or_default() += if x.side == Side::Buy { lots } else { -lots };
        let trade = x.trade.0;
        if let Some(other) = self.open.remove(&trade) {
            let b = self.books.entry(id).or_default();
            b.trades += 1;
            b.lots += x.qty.0;
            *b.minutes
                .entry((t.0 - self.start) / (60 * SEC))
                .or_default() += price * qty;
            if is_maker(other) && is_maker(x.account.0) {
                b.between.0 += 1;
                b.between.1 += x.qty.0;
            }
        } else {
            self.open.insert(trade, x.account.0);
        }
    }

    fn outside(&mut self) {
        for (id, b) in &mut self.books {
            let (Some(l), Some(mark)) = (self.listed.get(id), self.marks.get(id)) else {
                continue;
            };
            if l.kind == "option" {
                continue;
            }
            let bid = b.levels[0].keys().next_back();
            let ask = b.levels[1].keys().next();
            if let (Some(x), Some(y)) = (bid, ask) {
                let price = |p: &u128| *p as f64 * l.tick;
                b.mark_outside.read(price(x), price(y), *mark, l.tick);
            }
        }
    }

    fn sample(&mut self, t: u64, options: bool) {
        let index = self.marks.get(&0).copied().unwrap_or(f64::NAN);
        for (id, b) in &mut self.books {
            let (Some(l), Some(mark)) = (self.listed.get(id), self.marks.get(id)) else {
                continue;
            };
            let option = l.kind == "option";
            if option != options {
                continue;
            }
            let bid = b.levels[0].keys().next_back().map(|p| *p as f64 * l.tick);
            let ask = b.levels[1].keys().next().map(|p| *p as f64 * l.tick);
            if option {
                if *mark < l.tick {
                    continue;
                }
                let e = self.options.entry(l.expiry).or_default();
                e.0 += 1;
                if bid.is_none() || ask.is_none() {
                    e.2 += 1;
                } else if bid.is_some_and(|x| x > *mark) || ask.is_some_and(|x| x < *mark) {
                    e.1 += 1;
                }
                if let (Some(x), Some(y), true) = (bid, ask, *mark > 5.0) {
                    self.option_spreads.push((y - x) / mark * 100.0);
                }
                continue;
            }
            b.samples += 1;
            let years = l.expiry.saturating_sub(t) as f64 / 31_536e12;
            let fair = index * (0.04 * if l.expiry == 0 { 0.0 } else { years }).exp();
            b.basis.push((mark / fair - 1.0) * 1e4);
            if let (Some(x), Some(y)) = (bid, ask) {
                b.spreads.push((y - x) / mark * 1e4);
                b.away.push(((x + y) / 2.0 / mark - 1.0) * 1e4);
                if x > *mark || y < *mark {
                    b.outside += 1;
                }
            } else {
                b.outside += 1;
            }
        }
    }
}

impl HubSink<Out> for Seen {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        if self.start == 0 {
            self.start = t.0;
            self.next = t.0 + 5 * SEC + SEC / 2;
            // Never on the step of the marks, whose requotes are on their way.
            self.next_options = self.next + SEC / 20;
            self.next_outside = self.next_options;
        }
        let at = t.0 - self.start;
        *self.inputs.entry(at / SEC).or_default() += 1;
        *self.bursts.entry(at / (SEC / 50)).or_default() += 1;
        // Before the outputs of this instant: the book as it stood.
        while t.0 > self.next {
            self.sample(self.next, false);
            self.next += SEC * 97 / 100;
        }
        while t.0 > self.next_outside {
            self.outside();
            self.next_outside += SEC / 10;
        }
        while t.0 > self.next_options {
            self.sample(self.next_options, true);
            self.next_options += SEC * 21 / 10;
        }
        for Out(o) in outputs {
            match o {
                VenueOutput::Listed(spec, _, _) => {
                    let s = spec.spec();
                    self.listed.insert(
                        s.id.0,
                        Listed {
                            tick: f(s.tick),
                            xyz: f(s.lot * s.contract_size),
                            kind: match s.kind {
                                InstrumentKind::Spot => "spot",
                                InstrumentKind::Future => "future",
                                InstrumentKind::Perpetual => "perpetual",
                                InstrumentKind::Option { .. } => "option",
                            },
                            expiry: s.dated.map_or(0, |d| d.expiry.0),
                        },
                    );
                }
                VenueOutput::Index(i) => {
                    let v = f(i.value);
                    self.marks.insert(0, v);
                    self.index.push(v);
                }
                VenueOutput::Mark(m) if m.instrument.0 != 0 => {
                    self.marks.insert(m.instrument.0, f(m.value));
                }
                VenueOutput::Core(CoreOutput::Accepted {
                    owner: Owner::Agent(a),
                    ..
                }) => {
                    let second = (t.0 - self.start) / SEC;
                    let account = self.accounts.entry(a.0).or_default();
                    account.new += 1;
                    account.first_order.get_or_insert(second);
                    *self.orders.entry((t.0 - self.start) / SEC).or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::Replaced {
                    owner: Owner::Agent(a),
                    ..
                }) => {
                    self.accounts.entry(a.0).or_default().changed += 1;
                    *self.orders.entry((t.0 - self.start) / SEC).or_default() += 1;
                }
                VenueOutput::Core(CoreOutput::Fill(x)) => self.fill(t, x),
                VenueOutput::Core(CoreOutput::Level(l)) => {
                    let b = self.books.entry(l.instrument.0).or_default();
                    let side = &mut b.levels[usize::from(l.side != Side::Buy)];
                    if l.qty.0 == 0 {
                        side.remove(&l.price.0);
                    } else {
                        side.insert(l.price.0, l.qty.0);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// The value at `q` thousandths of `v`.
fn at(v: &mut [f64], q: u16) -> f64 {
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return f64::NAN;
    }
    // The quantile in thousandths, so the place is whole.
    v[((v.len() - 1) * usize::from(q) + 500) / 1_000]
}

/// The mean and the standard deviation.
fn spread(v: &[f64]) -> (f64, f64) {
    let n = v.len().max(1) as f64;
    let m = v.iter().sum::<f64>() / n;
    (
        m,
        (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt(),
    )
}

/// The volatility of a year, in percent, from steps of `every` updates.
fn volatility(index: &[f64], every: usize) -> f64 {
    let v: Vec<f64> = index.iter().copied().step_by(every).collect();
    let r: Vec<f64> = v.windows(2).map(|w| (w[1] / w[0]).ln()).collect();
    let mean_square = r.iter().map(|x| x * x).sum::<f64>() / r.len().max(1) as f64;
    (mean_square * 31_536_000.0 / every as f64).sqrt() * 100.0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        let i = args.iter().position(|a| a == name)?;
        args.get(i + 1).cloned()
    };
    let number = |name: &str, or: u64| arg(name).and_then(|v| v.parse().ok()).unwrap_or(or);
    let (seed, seconds) = (number("--seed", 11), number("--seconds", 1_200));
    let base = if args.iter().any(|a| a == "--before") {
        RFullConfig::live_market(seed, seconds).with_desks(vec![DeskLayout::LIVE_OPTIONS])
    } else {
        RFullConfig::hosted_market(seed, seconds)
    };
    let actors: Vec<Entry> = match arg("--roster").map(PathBuf::from) {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(p).expect("the roster reads"))
            .expect("a roster"),
        None => of(&base),
    };
    if args.iter().any(|a| a == "--print-roster") {
        println!(
            "{}",
            serde_json::to_string_pretty(&actors).expect("a roster")
        );
        return;
    }
    let mut cfg = apply(&actors, &base).expect("the roster is valid");
    if args.iter().any(|a| a == "--marks-outside") {
        for o in cfg.desks.iter_mut().flat_map(|d| &mut d.options) {
            o.mark_inside = false;
        }
    }
    if let Some(h) = arg("--futures-average").and_then(|v| v.parse::<u64>().ok()) {
        cfg.futures_basis = Some(FuturesBasis {
            half_life: SimDuration(h * SEC),
            ..LIVE_FUTURES_BASIS
        });
    }
    let wall = std::time::Instant::now();
    let mut seen = Seen::default();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::CHECKED, &mut seen);
    assert_eq!(run.cycles.fatal, None);
    let wall = wall.elapsed().as_secs_f64();

    let accounts: Vec<Value> = seen
        .accounts
        .iter()
        .map(|(id, a)| {
            let held: f64 = a
                .net
                .iter()
                .map(|(i, q)| {
                    let l = &seen.listed[i];
                    *q as f64 * l.xyz * seen.marks.get(i).copied().unwrap_or(0.0)
                })
                .sum();
            let fills_in = [300, 600, 1_200].map(|s| a.filled.iter().filter(|t| **t < s).count());
            json!({"id": id, "new": a.new, "changed": a.changed, "maker": a.maker,
                "firstOrder": a.first_order, "firstFill": a.filled.first(),
                "fillsIn": fills_in,
                "taker": a.taker, "lots": a.lots, "pnl": a.cash - a.fees + held,
                "edge": a.edge, "fees": a.fees, "net": a.net})
        })
        .collect();
    let mut books = Vec::new();
    for (id, b) in &mut seen.books {
        let l = &seen.listed[id];
        if l.kind == "option" {
            continue;
        }
        let minutes: Vec<f64> = (0..seconds / 60)
            .map(|m| b.minutes.get(&m).copied().unwrap_or(0.0))
            .collect();
        let (mean, sd) = spread(&minutes);
        let mut size: Vec<f64> = b.away.iter().map(|x| x.abs()).collect();
        let mut basis: Vec<f64> = b.basis.iter().map(|x| x.abs()).collect();
        books.push(json!({"basis50": at(&mut basis, 500), "basis90": at(&mut basis, 900), "basis99": at(&mut basis, 990), "id": id, "kind": l.kind, "expiry": l.expiry,
            "spread": at(&mut b.spreads, 500), "spread90": at(&mut b.spreads, 900),
            "markOutside": b.mark_outside.summary(),
            "outside": b.outside as f64 / b.samples.max(1) as f64 * 100.0,
            "away50": at(&mut size, 500), "away90": at(&mut size, 900), "away99": at(&mut size, 990),
            "minute": mean, "minuteCv": sd / mean, "trades": b.trades, "lots": b.lots,
            "between": b.between.0, "betweenLots": b.between.1}));
    }
    let options: Vec<Value> = seen
        .options
        .iter()
        .map(|(e, (n, out, bare))| {
            let share = |k: &u64| *k as f64 / (*n).max(1) as f64 * 100.0;
            json!([(e - seen.start) / SEC, n, share(out), share(bare)])
        })
        .collect();
    let per_second: Vec<f64> = seen.orders.values().map(|n| *n as f64).collect();
    let inputs: Vec<f64> = seen.inputs.values().map(|n| *n as f64).collect();
    // The busiest 20 ms of each second: the marks' and what they set off.
    let mut burst: BTreeMap<u64, f64> = BTreeMap::new();
    for (k, n) in &seen.bursts {
        let most = burst.entry(k / 50).or_default();
        *most = most.max(*n as f64);
    }
    let mut burst: Vec<f64> = burst.into_values().collect();
    let high = seen.index.iter().copied().fold(0.0, f64::max);
    let low = seen.index.iter().copied().fold(f64::INFINITY, f64::min);
    println!(
        "{}",
        json!({"seed": seed, "seconds": seconds, "perp": PERP.0, "accounts": accounts, "books": books,
            "options": options, "optionSpread": at(&mut seen.option_spreads, 500),
            "vol1": volatility(&seen.index, 1), "vol10": volatility(&seen.index, 10),
            "vol60": volatility(&seen.index, 60), "range": (high / low - 1.0) * 1e4,
            "index": seen.index.len(),
            "orders": spread(&per_second).0, "ordersPeak": per_second.iter().copied().fold(0.0, f64::max),
            "inputs": spread(&inputs).0, "inputsPeak": inputs.iter().copied().fold(0.0, f64::max),
            "burst50": at(&mut burst, 500), "burst99": at(&mut burst, 990), "burstMost": at(&mut burst, 1_000),
            "estimate": orders_a_second(&actors, &base), "wall": wall,
            "inputBytes": run.tape.input_bytes, "outputBytes": run.tape.output_bytes,
            "takers": format!("{:?}", run.takers), "desks": format!("{:?}", run.desks)})
    );
}
