//! How far one account can push the mark of a future, and what it costs (ADR
//! 0035): the market of the build with one scripted account that pushes the
//! book of the nearest future just before each mark, against the same run
//! without it, as fast as possible. Prints one JSON line.
//!
//! `cargo run --release -p xynthex-scenarios --example mark_attack --
//! [--seed S] [--seconds L] [--half-life S [--max BPS] [--max-step BPS]]
//! [--way take|push|drain|rest] [--up 0|1]
//! [--lots N] [--reach BPS] [--at S] [--hold S] [--offset MS] [--victims LOTS]
//! [--step MS] [--book future1|..|perp|spot] [--before] [--roster FILE]
//! [--room BPS] [--follow]`.
//!
//! - `take`: a market order of `--lots` at each decision;
//! - `push`: a limit order of `--lots` at `--reach` basis points from the
//!   fair price, whose rest stays as the best price on its side until the next
//!   decision, and one lot two ticks beyond it on the other side: once it has
//!   emptied the book, its own two orders are the whole of it;
//! - `drain`: at every decision, an order of `--lots` that takes what there is
//!   up to `--reach` basis points from the fair price at the start and leaves
//!   nothing: what it costs to keep a book empty that far;
//! - `rest`: a limit order of `--lots` one tick inside the best price of the
//!   other side.
//!
//! Decisions are once a second, or every `--step`, `--offset` ms after the mark, so 995 is 5 ms
//! before the next one: the worst case, since the mark reads the book at an
//! instant everybody knows. After `--hold` seconds the account closes what it
//! has in parts. `--victims` declares accounts with that many lots of the
//! future against the push, each nearer its maintenance margin than the last,
//! or all `--room` basis points of their position from it,
//! and the account then also rests an order where their liquidations end. A
//! lockstep run refuses external accounts, so `--victims` needs a build with
//! that check of `RFullConfig::validate` taken out; it is for measuring only.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use serde_json::json;
use xynthex_core::orders::{OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::reference::FuturesBasis;
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::{CarryIn, VenueOutput};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::lockstep::Step;
use xynthex_scenarios::desks::DeskLayout;
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun, Report};
use xynthex_scenarios::rfull::{
    CONTROLLED_FIRST, PERP, RFullConfig, RFullControlled, initial_listing,
};
use xynthex_scenarios::roster::{Entry, apply};
use xynthex_types::{
    AccountId, BaseQ, CashQ, Decimal, FeedId, InstrumentId, Lots, OrderId, SimDuration, Ticks,
};

const SEC: u64 = 1_000_000_000;
/// By second: cash, equity, initial and maintenance margin of an account.
type Views = BTreeMap<u64, (f64, f64, f64, f64)>;
/// How far over the maintenance margin each victim starts, in basis points of
/// its position.
const ROOM: [i64; 8] = [5, 10, 20, 30, 50, 100, 200, 400];
const FIRST_VICTIM: u32 = 900;

fn f(d: Decimal) -> f64 {
    d.to_string().parse().unwrap_or(f64::NAN)
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Idle,
    Take,
    Push,
    Drain,
    Rest,
}

#[derive(Clone, Copy)]
struct Plan {
    way: Way,
    up: bool,
    lots: u64,
    reach: f64,
    at: u64,
    hold: u64,
    cover: bool,
    step: u64,
    /// Measures the reach of a drain from the last mark and not from the
    /// price at the start.
    follow: bool,
}

#[derive(Default)]
struct Seen {
    /// By second: the mark of the future and the index.
    marks: BTreeMap<u64, (f64, f64)>,
    /// By account and second: cash, equity, initial and maintenance margin.
    views: BTreeMap<u32, Views>,
    traded: u64,
    most: i64,
    left: i64,
    refused: BTreeMap<String, u64>,
}

fn run(cfg: &RFullConfig, future: InstrumentId, carry: f64, plan: Plan) -> Seen {
    let host = LockstepRFull {
        base: cfg.clone(),
        max_commands: NonZeroU64::new(64).expect("64"),
    };
    let mut run = LockstepRFullRun::start(&host, cfg.seed).expect("starts");
    let (mut net, mut working) = (0_i64, BTreeSet::<OrderId>::new());
    let (mut index, mut seen) = (1_000.0_f64, Seen::default());
    let (mut from, mut last_mark) = (None, None);
    let (mine, theirs) = if plan.up {
        (Side::Buy, Side::Sell)
    } else {
        (Side::Sell, Side::Buy)
    };
    let sign = if plan.up { 1.0 } else { -1.0 };
    while let Step::Decision(d) = run.run_until_decision().expect("runs") {
        let since = d.t.0 - cfg.start.0;
        let second = since / SEC;
        // The first decision of a second.
        let first = since % SEC < plan.step;
        let mut actions = Vec::new();
        for (agent, deliveries) in &d.agents {
            for r in deliveries.iter().flat_map(|x| &x.reports) {
                match r {
                    Report::Marks(marks, i) => {
                        index = f(*i);
                        let mine = marks.iter().find(|m| m.instrument == future);
                        last_mark = mine.map(|m| f(m.value)).or(last_mark);
                    }
                    Report::Order(CoreOutput::Accepted {
                        order,
                        owner: Owner::Agent(a),
                        ..
                    }) if a == agent => {
                        working.insert(*order);
                    }
                    Report::Order(CoreOutput::Done { order, .. }) => {
                        working.remove(order);
                    }
                    Report::Order(CoreOutput::Rejected { reason, .. }) => {
                        *seen.refused.entry(format!("{reason:?}")).or_default() += 1;
                    }
                    Report::Order(CoreOutput::Fill(x)) if x.account.0 == agent.0 => {
                        let q = x.qty.0.cast_signed();
                        net += if x.side == Side::Buy { q } else { -q };
                        seen.traded += x.qty.0;
                        seen.most = seen.most.max(net.abs());
                    }
                    _ => {}
                }
            }
            let last = deliveries.len() - 1;
            let top = deliveries[last].feed.top(future);
            let new = |side, qty: u64, kind| AgentCommand::New {
                instrument: future,
                side,
                qty: Lots(qty),
                kind,
                cl_ord_id: None,
            };
            let rest = |price: f64| OrderKind::Limit {
                price: Ticks(
                    format!("{:.0}", price.max(1.0).floor())
                        .parse()
                        .expect("a price"),
                ),
                tif: Tif::Gtc,
            };
            let mut out: Vec<AgentCommand> = working
                .iter()
                .map(|o| AgentCommand::Cancel { order: *o })
                .collect();
            let on = plan.way != Way::Idle && (plan.at..plan.at + plan.hold).contains(&second);
            let mut fair = index * carry;
            if on && plan.way == Way::Drain {
                fair = if plan.follow {
                    last_mark.unwrap_or(fair)
                } else {
                    *from.get_or_insert(fair)
                };
            }
            let target = fair * (1.0 + sign * plan.reach / 1e4) * 100.0;
            if on {
                match plan.way {
                    Way::Take => out.push(new(mine, plan.lots, OrderKind::Market)),
                    Way::Push => {
                        out.push(new(mine, plan.lots, rest(target)));
                        out.push(new(theirs, 1, rest(target + 2.0 * sign)));
                    }
                    Way::Drain => {
                        let OrderKind::Limit { price, .. } = rest(target) else {
                            unreachable!("a limit order");
                        };
                        let tif = Tif::Ioc;
                        out.push(new(mine, plan.lots, OrderKind::Limit { price, tif }));
                    }
                    Way::Rest => {
                        let other = if plan.up { top.ask } else { top.bid };
                        if let Some((p, _)) = other {
                            let p = if plan.up { p.0 - 1 } else { p.0 + 1 };
                            out.push(new(
                                mine,
                                plan.lots,
                                OrderKind::Limit {
                                    price: Ticks(p),
                                    tif: Tif::Gtc,
                                },
                            ));
                        }
                    }
                    Way::Idle => {}
                }
                if plan.cover && net != 0 {
                    // Beyond what a drain takes, so that it never meets itself.
                    let past = if plan.way == Way::Drain {
                        fair * 0.05
                    } else {
                        1.0
                    };
                    out.push(new(theirs, net.unsigned_abs(), rest(target + sign * past)));
                }
            } else if net != 0 && first && second >= plan.at + plan.hold {
                let side = if net > 0 { Side::Sell } else { Side::Buy };
                let part = (seen.most.unsigned_abs() / 60).max(200);
                out.push(new(side, net.unsigned_abs().min(part), OrderKind::Market));
            }
            out.truncate(64);
            actions.push((*agent, vec![(last, out)]));
        }
        run.submit(&actions).expect("submits");
    }
    seen.left = net;
    let tape = run.tape();
    let mut index = f64::NAN;
    for (_, t, o) in &tape.outputs {
        let second = (t.0 - cfg.start.0) / SEC;
        match o {
            VenueOutput::Mark(m) if m.instrument.0 == 0 => index = f(m.value),
            VenueOutput::Mark(m) if m.instrument == future => {
                seen.marks.insert(second, (f(m.value), index));
            }
            VenueOutput::Collateral(v)
                if v.account.0 == CONTROLLED_FIRST || v.account.0 >= FIRST_VICTIM =>
            {
                let q = |x: i128| x as f64 / 1e6;
                seen.views
                    .entry(v.account.0)
                    .or_default()
                    .insert(second, (q(v.collateral), q(v.equity), q(v.im), q(v.mm)));
            }
            _ => {}
        }
    }
    seen
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        let i = args.iter().position(|a| a == name)?;
        args.get(i + 1).cloned()
    };
    let number = |name: &str, or: u64| arg(name).and_then(|v| v.parse().ok()).unwrap_or(or);
    let (seed, seconds) = (number("--seed", 11), number("--seconds", 420));
    let mut cfg = if args.iter().any(|a| a == "--before") {
        RFullConfig::live_market(seed, seconds).with_desks(vec![DeskLayout::LIVE_OPTIONS])
    } else {
        RFullConfig::hosted_market(seed, seconds)
    };
    if let Some(p) = arg("--roster") {
        let text = std::fs::read_to_string(p).expect("the roster reads");
        let actors: Vec<Entry> = serde_json::from_str(&text).expect("a roster");
        cfg = apply(&actors, &cfg).expect("the roster is valid");
    }
    let step = number("--step", 1_000) * 1_000_000;
    if let Some(h) = arg("--half-life").and_then(|v| v.parse::<u64>().ok()) {
        // The rule of every run but for the half life, unless told otherwise.
        let bps = |name: &str| Decimal::new(number(name, 500).cast_signed(), 4);
        cfg.futures_basis = Some(FuturesBasis {
            half_life: SimDuration(h * SEC),
            max: bps("--max"),
            max_step: bps("--max-step"),
        });
    }
    cfg.controlled = Some(RFullControlled {
        count: 1,
        kind: "mark-attack".to_owned(),
        crate_name: "xynthex-scenarios".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(step),
        decision_offset: SimDuration(number("--offset", step / 1_000_000 - 5) * 1_000_000),
    });
    let book = InstrumentId(match arg("--book").as_deref() {
        Some("spot") => 0,
        Some("perp") => PERP.0,
        Some(k) => k.trim_start_matches("future").parse().expect("a book"),
        None => 1,
    });
    let listed = initial_listing(&cfg);
    let spec = listed
        .iter()
        .map(|(s, _)| s.spec())
        .find(|s| s.id == book)
        .expect("the book");
    let years = spec
        .dated
        .map_or(0.0, |d| (d.expiry.0 - cfg.start.0) as f64 / 31_536e12);
    let carry = (0.04 * years).exp();
    let up = number("--up", 1) == 1;
    let victims = number("--victims", 0);
    let same = arg("--room").and_then(|v| v.parse::<i64>().ok());
    let rooms = ROOM.map(|r| same.unwrap_or(r));
    if victims > 0 {
        for (k, room) in (0_u32..).zip(rooms) {
            let account = AccountId(FIRST_VICTIM + k);
            // Against the push: short when it goes up.
            let q = victims.cast_signed() * if up { -1 } else { 1 };
            let value: i128 = format!("{:.0}", victims as f64 * carry * 1e7)
                .parse()
                .expect("an amount");
            let basis = if up { -value } else { value };
            let cash = value * i128::from(500 + room) / 10_000;
            cfg.external.push(ExternalAccount {
                account,
                cash: CashQ(cash),
                base: BaseQ(0),
                inbound_latency_ns: 0,
                max_sessions: 1,
                cancel_on_disconnect: true,
                feed: FeedId(1),
            });
            cfg.carried.push(CarryIn {
                account,
                symbol: spec.symbol.clone(),
                q,
                basis,
            });
        }
    }
    let way = match arg("--way").as_deref() {
        Some("take") => Way::Take,
        Some("drain") => Way::Drain,
        Some("rest") => Way::Rest,
        _ => Way::Push,
    };
    let (at, hold) = (number("--at", 60), number("--hold", 60));
    let plan = Plan {
        way,
        up,
        lots: number("--lots", 5_000),
        reach: arg("--reach").and_then(|v| v.parse().ok()).unwrap_or(20.0),
        at,
        hold,
        cover: victims > 0,
        step,
        follow: args.iter().any(|a| a == "--follow"),
    };
    let idle = Plan {
        way: Way::Idle,
        ..plan
    };
    let (plain, hit) = std::thread::scope(|s| {
        let a = s.spawn(|| run(&cfg, spec.id, carry, idle));
        let b = s.spawn(|| run(&cfg, spec.id, carry, plan));
        (a.join().expect("plain"), b.join().expect("pushed"))
    });
    // The basis of the mark against the same second without the account, and
    // the same for the index, in basis points, positive with the push.
    let sign = if up { 1.0 } else { -1.0 };
    let moved: Vec<(u64, f64, f64)> = hit
        .marks
        .iter()
        .filter_map(|(s, (m, i))| {
            let (m0, i0) = plain.marks.get(s)?;
            let basis = ((m / i) / (m0 / i0) - 1.0) * 1e4 * sign;
            Some((*s, basis, (i / i0 - 1.0) * 1e4 * sign))
        })
        .collect();
    let peak = moved
        .iter()
        .copied()
        .fold((0, 0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
    let after = |n: u64| {
        moved
            .iter()
            .find(|(s, ..)| *s == at + n)
            .map_or(f64::NAN, |x| x.1)
    };
    let back = moved
        .iter()
        .find(|(s, b, _)| *s > at + hold && *b < peak.1 / 2.0)
        .map_or(-1, |(s, ..)| (s - at - hold).cast_signed());
    let me = &hit.views[&CONTROLLED_FIRST];
    let first = me.values().next().expect("a view");
    let last = me.values().next_back().expect("a view");
    let room = me.values().map(|v| v.0 - first.0).fold(f64::MIN, f64::max);
    let worst = me.values().map(|v| v.0 - first.0).fold(f64::MAX, f64::min);
    let ruined: Vec<_> = (0_u32..)
        .zip(rooms)
        .filter_map(|(k, room)| {
            let v = hit.views.get(&(FIRST_VICTIM + k))?;
            let u = plain.views.get(&(FIRST_VICTIM + k))?;
            // A pass closes part of the position: its margin falls by more
            // than any move of the mark.
            let fell = |v: &Views| {
                let most = v.values().next().map_or(0.0, |x| x.3);
                v.iter().find(|(_, x)| x.3 < most * 0.95).map(|(s, _)| *s)
            };
            let end = |v: &Views| v.values().next_back().map_or((0.0, 0.0), |x| (x.1, x.3));
            Some(json!({"room": room, "at": fell(v), "plainAt": fell(u),
                "lost": end(u).0 - end(v).0, "left": end(v).1, "plainLeft": end(u).1}))
        })
        .collect();
    println!(
        "{}",
        json!({"seed": seed, "rule": format!("{:?}", cfg.futures_basis), "way": arg("--way"),
            "up": up, "lots": plan.lots, "reach": plan.reach, "hold": hold, "book": book.0,
            "peak": peak.1, "peakAt": peak.0.saturating_sub(at), "indexAtPeak": peak.2,
            "after1": after(1), "after5": after(5), "after15": after(15), "after60": after(60),
            "halfBack": back, "endowment": first.0, "pnl": last.0 - first.0,
            "collateral": room, "worst": worst, "most": hit.most, "traded": hit.traded, "left": hit.left,
            "refused": hit.refused, "victims": ruined})
    );
}
