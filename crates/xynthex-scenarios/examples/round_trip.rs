//! What an account wins by moving the index with its own orders and closing
//! at the moved price (QA P75; ADR 0017 section 2.2): the market of the
//! `serve` presets with one or two scripted accounts, as fast as possible.
//! Prints one JSON line.
//!
//! `cargo run --release -p xynthex-scenarios --example round_trip --
//! [--seed S] [--seconds L] [--roster FILE] [--lambda X] [--step MS]
//! --do K=V,K=V.. [--do ..]`, with one `--do` for each part of the plan:
//!
//! `--old` measures the impact as it was before section 2.2.
//!
//! - `at`: its first order, in ms of the run;
//! - `n` and `gap`: how many orders, and the ms between them;
//! - `book`: `spot`, `perp` or `future1` to `future5`;
//! - `xyz`: the XYZ of all its orders, negative to sell, or `flat` to send
//!   what brings the account to zero in that book;
//! - `who`: the account, 1 or 2 (1);
//! - `rest`: the order rests, this many basis points behind the last mark:
//!   negative is in front of it;
//! - `slip`: the limit of each order, in basis points from the last mark (100);
//! - `wash`: a second account rests the other side of each order one tick
//!   inside the best price, and the first takes it in the next decision.
//!
//! `--options FROM,TO,CLOSE,LOTS,BPS` also buys calls and sells puts of every
//! series, LOTS of each at a time, from FROM to TO ms, and closes them from
//! CLOSE on: each order up to BPS from the mark of its series.
//!
//! Decisions are every `--step` ms (20), 5 ms after the grid, and the makers
//! read a mark once a second. The step of a lockstep run is whole seconds, so
//! this needs a build with that check of `RFullConfig::validate` taken out; it
//! is for measuring only.

use std::collections::BTreeMap;
use std::num::NonZeroU64;

use serde_json::json;
use xynthex_core::orders::{OrderKind, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::fundamental::Feedback;
use xynthex_driver::lockstep::Step;
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun, Report};
use xynthex_scenarios::rfull::{
    CONTROLLED_FIRST, PERP, RFullConfig, RFullControlled, initial_listing,
};
use xynthex_scenarios::roster::{Entry, apply};
use xynthex_types::{Decimal, InstrumentId, InstrumentKind, Lots, OptionRight, SimDuration, Ticks};

const MS: u64 = 1_000_000;

fn f(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(f64::NAN)
}

#[derive(Clone, Debug)]
struct Part {
    at: u64,
    n: u64,
    gap: u64,
    book: InstrumentId,
    /// Signed XYZ of the whole part; none closes the position in the book.
    xyz: Option<f64>,
    slip: f64,
    wash: bool,
    who: u32,
    rest: Option<f64>,
}

fn book(name: &str) -> InstrumentId {
    InstrumentId(match name {
        "spot" => 0,
        "perp" => PERP.0,
        k => k.trim_start_matches("future").parse().expect("a book"),
    })
}

fn part(text: &str) -> Part {
    let kv: BTreeMap<&str, &str> = text.split(',').filter_map(|p| p.split_once('=')).collect();
    let n = |k: &str, or: u64| kv.get(k).map_or(or, |v| v.parse().expect("a number"));
    let xyz = *kv.get("xyz").expect("xyz");
    Part {
        at: n("at", 20_000),
        n: n("n", 1),
        gap: n("gap", 20),
        book: book(kv.get("book").copied().unwrap_or("perp")),
        xyz: (xyz != "flat").then(|| xyz.parse().expect("an amount")),
        slip: n("slip", 100) as f64,
        wash: n("wash", 0) == 1,
        who: CONTROLLED_FIRST + u32::try_from(n("who", 1)).expect("1 or 2") - 1,
        rest: kv.get("rest").map(|v| v.parse().expect("basis points")),
    }
}

fn ticks(price: f64) -> Ticks {
    Ticks(format!("{:.0}", price * 100.0).parse().expect("a price"))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        let i = args.iter().position(|a| a == name)?;
        args.get(i + 1).cloned()
    };
    let number = |name: &str, or: u64| arg(name).and_then(|v| v.parse().ok()).unwrap_or(or);
    if args.iter().any(|a| a == "--print-roster") {
        let actors = xynthex_scenarios::roster::factory();
        println!("{}", serde_json::to_string(&actors).expect("json"));
        return;
    }
    let (seed, seconds) = (number("--seed", 11), number("--seconds", 60));
    let step = number("--step", 20);
    let mut cfg = RFullConfig::hosted_market(seed, seconds);
    if let Some(p) = arg("--roster") {
        let text = std::fs::read_to_string(p).expect("the roster reads");
        let actors: Vec<Entry> = serde_json::from_str(&text).expect("a roster");
        cfg = apply(&actors, &cfg).expect("the roster is valid");
    }
    if args.iter().any(|a| a == "--old") {
        cfg = cfg.with_live_impact();
    }
    if let (Some(l), Feedback::LinearImpact(p)) = (arg("--lambda"), &mut cfg.feedback) {
        p.lambda = l.parse().expect("a lambda");
    }
    cfg.controlled = Some(RFullControlled {
        count: 2,
        kind: "round-trip".to_owned(),
        crate_name: "xynthex-scenarios".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(step * MS),
        decision_offset: SimDuration(5 * MS),
    });
    let parts: Vec<Part> = args
        .iter()
        .zip(args.iter().skip(1))
        .filter(|(a, _)| *a == "--do")
        .map(|(_, v)| part(v))
        .collect();
    // XYZ of a lot of each linear book.
    let lot: BTreeMap<InstrumentId, f64> = initial_listing(&cfg)
        .iter()
        .map(|(s, _)| (s.spec().id, f(s.spec().lot * s.spec().contract_size)))
        .collect();
    let options: Vec<(InstrumentId, bool)> = initial_listing(&cfg)
        .iter()
        .filter_map(|(s, _)| match s.spec().kind {
            InstrumentKind::Option { right, .. } => Some((s.spec().id, right == OptionRight::Call)),
            _ => None,
        })
        .collect();
    let deck: Option<Vec<u64>> = arg("--options").map(|v| {
        let of = v.split(',').map(|n| n.parse().expect("a number"));
        of.collect()
    });
    let mut next = 0;
    let host = LockstepRFull {
        base: cfg.clone(),
        max_commands: NonZeroU64::new(64).expect("64"),
    };
    let mut run = LockstepRFullRun::start(&host, cfg.seed).expect("starts");
    let mut net: BTreeMap<(u32, InstrumentId), i64> = BTreeMap::new();
    let mut marks: BTreeMap<InstrumentId, f64> = BTreeMap::new();
    let mut sent = vec![0_u64; parts.len()];
    // The takes that answer what the second account rested.
    let mut answer: Vec<AgentCommand> = Vec::new();
    let (mut bought, mut sold) = (BTreeMap::new(), BTreeMap::new());
    let mut refused: BTreeMap<String, u64> = BTreeMap::new();
    while let Step::Decision(d) = run.run_until_decision().expect("runs") {
        let now = (d.t.0 - cfg.start.0) / MS;
        let mut tops = BTreeMap::new();
        for (agent, deliveries) in &d.agents {
            for r in deliveries.iter().flat_map(|x| &x.reports) {
                match r {
                    Report::Marks(m, _) => {
                        marks.extend(m.iter().map(|m| (m.instrument, f(m.value))))
                    }
                    Report::Order(CoreOutput::Rejected { reason, .. }) => {
                        *refused.entry(format!("{reason:?}")).or_default() += 1;
                    }
                    Report::Order(CoreOutput::Fill(x)) if x.account.0 == agent.0 => {
                        let q = x.qty.0.cast_signed();
                        let buy = x.side == Side::Buy;
                        *net.entry((agent.0, x.instrument)).or_default() +=
                            if buy { q } else { -q };
                        let side = if buy { &mut bought } else { &mut sold };
                        *side.entry(x.instrument.0).or_insert(0.0) +=
                            x.qty.0 as f64 * lot.get(&x.instrument).copied().unwrap_or(0.0);
                    }
                    _ => {}
                }
            }
            if let Some(last) = deliveries.last() {
                for p in &parts {
                    tops.insert(p.book, last.feed.top(p.book));
                }
            }
        }
        let mut mine = std::mem::take(&mut answer);
        let mut other = Vec::new();
        if let Some([from, to, close, lots, bps]) = deck.as_deref() {
            let (open, shut) = ((*from..*to).contains(&now), now >= *close);
            for _ in 0..if open || shut { 50 } else { 0 } {
                let (id, call) = options[next % options.len()];
                next += 1;
                let has = net
                    .get(&(CONTROLLED_FIRST, id))
                    .copied()
                    .unwrap_or_default();
                let (buy, q) = if shut {
                    (has < 0, has.unsigned_abs())
                } else {
                    (call, *lots)
                };
                let Some(mark) = marks.get(&id).filter(|_| q > 0) else {
                    continue;
                };
                let sign = if buy { 1.0 } else { -1.0 };
                mine.push(AgentCommand::New {
                    instrument: id,
                    side: if buy { Side::Buy } else { Side::Sell },
                    qty: Lots(q),
                    kind: OrderKind::Limit {
                        price: ticks((mark * (1.0 + sign * *bps as f64 / 1e4)).max(0.01)),
                        tif: Tif::Ioc,
                    },
                    cl_ord_id: None,
                });
            }
        }
        for (k, p) in parts.iter().enumerate() {
            while sent[k] < p.n && now >= p.at + sent[k] * p.gap {
                let one = lot[&p.book];
                let (i, n) = (sent[k].cast_signed(), p.n.cast_signed());
                let q = match p.xyz {
                    Some(x) => {
                        let all: i64 = format!("{:.0}", x / one).parse().expect("lots");
                        all * (i + 1) / n - all * i / n
                    }
                    None => -net.get(&(p.who, p.book)).copied().unwrap_or_default() / (n - i),
                };
                sent[k] += 1;
                if q == 0 {
                    continue;
                }
                let (side, away, sign) = if q > 0 {
                    (Side::Buy, Side::Sell, 1.0)
                } else {
                    (Side::Sell, Side::Buy, -1.0)
                };
                let new = |side, price, tif| AgentCommand::New {
                    instrument: p.book,
                    side,
                    qty: Lots(q.unsigned_abs()),
                    kind: OrderKind::Limit { price, tif },
                    cl_ord_id: None,
                };
                if p.wash {
                    let top = tops[&p.book];
                    let price = if q > 0 {
                        top.ask.map(|(a, _)| Ticks(a.0 - 1))
                    } else {
                        top.bid.map(|(b, _)| Ticks(b.0 + 1))
                    };
                    if let Some(price) = price {
                        other.push(new(away, price, Tif::Gtc));
                        answer.push(new(side, price, Tif::Ioc));
                    }
                } else {
                    let (far, tif) = match p.rest {
                        Some(r) => (-r, Tif::Gtc),
                        None => (p.slip, Tif::Ioc),
                    };
                    let price = ticks(marks[&p.book] * (1.0 + sign * far / 1e4));
                    let to = if p.who == CONTROLLED_FIRST {
                        &mut mine
                    } else {
                        &mut other
                    };
                    to.push(new(side, price, tif));
                }
            }
        }
        let actions: Vec<_> = d
            .agents
            .iter()
            .filter(|(_, x)| !x.is_empty())
            .map(|(agent, x)| {
                let out = if agent.0 == CONTROLLED_FIRST {
                    std::mem::take(&mut mine)
                } else {
                    std::mem::take(&mut other)
                };
                (*agent, vec![(x.len() - 1, out)])
            })
            .collect();
        run.submit(&actions).expect("submits");
    }
    let tape = run.tape();
    let mut views: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
    let (mut index, mut trace) = (0.0, Vec::new());
    for (_, t, o) in &tape.outputs {
        match o {
            // The mark of spot is the index.
            VenueOutput::Mark(m) if m.instrument.0 == 0 => {
                index = f(m.value);
                trace.push((t.0 - cfg.start.0, index));
            }
            VenueOutput::Collateral(v) if v.account.0 >= CONTROLLED_FIRST => {
                let e = v.collateral as f64 / 1e6;
                views.entry(v.account.0).or_insert((e, e)).1 = e;
            }
            _ => {}
        }
    }
    let options_bought: f64 = bought
        .iter()
        .filter(|(i, _)| **i > PERP.0)
        .map(|(_, q)| *q)
        .sum();
    bought.retain(|i, _| *i <= PERP.0);
    sold.retain(|i, _| *i <= PERP.0);
    let pnl: f64 = views
        .iter()
        .filter(|(a, _)| **a < CONTROLLED_FIRST + 2)
        .map(|(_, (a, b))| b - a)
        .sum();
    // Spot is a balance: what is left of it at the last index.
    let spot: f64 = net
        .iter()
        .filter(|((_, i), _)| i.0 == 0)
        .map(|(_, q)| *q as f64 * lot[&InstrumentId(0)] * index)
        .sum();
    let pnl = pnl + spot;
    // The index against the one before the first order.
    let first = parts.iter().map(|p| p.at).min().unwrap_or(0) * MS;
    let before = trace
        .iter()
        .rfind(|(t, _)| *t <= first)
        .map_or(f64::NAN, |x| x.1);
    let after = trace
        .iter()
        .filter(|(t, _)| *t > first)
        .map(|x| (x.1 / before - 1.0) * 1e4);
    let (lo, hi) = after.fold((0.0_f64, 0.0_f64), |(l, h), x| (l.min(x), h.max(x)));
    println!(
        "{}",
        json!({"seed": seed, "pnl": pnl, "up": hi, "down": lo, "bought": bought, "sold": sold,
            "options": options_bought,
            "left": net.iter().filter(|(_, q)| **q != 0).take(9).map(|((a, i), q)| json!([a, i.0, q])).collect::<Vec<_>>(),
            "feedback": format!("{:?}", cfg.feedback), "refused": refused, "end": index})
    );
}
