//! The market makers of several books in a run (ADR 0034): their rules,
//! their endowment, what the hedge does to the delta of the account, an
//! expiry, and a run with them (fundamental block version 22) replaying and
//! re-simulating to its hashes.
#![allow(clippy::unwrap_used, reason = "a test")]

use std::collections::BTreeMap;
use xynthex_agents::desk_mm::HedgeBook;
use xynthex_core::ledger::LedgerAccount;
use xynthex_core::orders::{NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, Side};
use xynthex_core::outputs::{CancelReason, CoreOutput, RejectReason, Terminal};
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{
    Afap, HubGone, HubSink, Ingress, IngressLimits, Paced, RunResults, ScriptedWall, Slowed, Speed,
    Trace,
};
use xynthex_scenarios::desks::{
    DESK_FIRST, DeskBooks, DeskHedge, DeskLayout, DeskLinear, DeskOptions, MAX_DESKS, MAX_LEVELS,
    OWN_MOVE, desk_endowment,
};
use xynthex_scenarios::live::{DeclaredHandles, IngressSession};
use xynthex_scenarios::rfull::{
    AGENT_BASE, AGENT_CASH, HostOptions, RFullConfig, RFullRun, run_with_hub,
    run_with_ingress_and_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_DESKS, RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE,
    RFULL_CONFIG_SCHEMA_MARKET_FAIR, fingerprint_input, replay_any, resim, rfull_config_of,
    write_rfull_run,
};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{
    AccountId, BaseQ, CashQ, ClOrdId, Decimal, FeedId, InstrumentId, Lots, OrderId, SessionId,
    SimDuration, SimTime,
};

#[path = "support/mod.rs"]
mod support;

const MS: u64 = 1_000_000;
const SEC: u64 = 1_000 * MS;

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

/// The live market with two strikes a chain and these desks.
fn live(seconds: u64, desks: &[DeskLayout]) -> RFullConfig {
    let mut cfg = RFullConfig::live_market(7, seconds).with_desks(desks.to_vec());
    cfg.strikes.count = 2;
    cfg
}

/// A desk over every book, hedged with the nearest future.
fn desk() -> DeskLayout {
    DeskLayout {
        books: DeskBooks {
            spot: true,
            perpetual: true,
            future: true,
            option: true,
        },
        linear: Some(DeskLinear {
            levels: 3,
            step: 5,
            size: d("1"),
            limit: d("50"),
            half_spread: d("0.00035"),
            skew: d("0.0005"),
            requote_move: d("0.0001"),
            refill: SimDuration(100 * MS),
        }),
        options: Some(DeskOptions {
            size: Lots(10),
            half_spread: d("0.015"),
            skew: d("0.02"),
            limit: 200,
            requote_move: d("0.001"),
            requote_interval: SimDuration(5 * SEC),
            own_move: Some(OWN_MOVE),
            mark_inside: true,
        }),
        hedge: DeskHedge {
            book: Some(HedgeBook::Future),
            band: d("2"),
            limit: d("50"),
            gap: SimDuration(SEC),
        },
    }
}

/// A desk of the options only.
fn options_desk(book: Option<HedgeBook>) -> DeskLayout {
    let all = desk();
    DeskLayout {
        books: DeskBooks {
            option: true,
            ..DeskBooks::default()
        },
        linear: None,
        hedge: DeskHedge {
            book,
            band: d("0.1"),
            ..all.hedge
        },
        ..all
    }
}

/// What the venue refused a desk or cancelled for it.
#[derive(Default)]
struct Refusals {
    orders: BTreeMap<OrderId, u32>,
    /// Refusals other than of a hedge with nothing to match.
    rejects: Vec<String>,
    self_trades: u64,
    fills: BTreeMap<u32, u64>,
}

impl HubSink<Out> for Refusals {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, _: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            match o {
                VenueOutput::Core(CoreOutput::Accepted {
                    order,
                    owner: Owner::Agent(a),
                    ..
                }) if a.0 >= DESK_FIRST => {
                    self.orders.insert(*order, a.0);
                }
                VenueOutput::Core(CoreOutput::Rejected {
                    owner: Owner::Agent(a),
                    reason,
                    ..
                }) if a.0 >= DESK_FIRST && !matches!(reason, RejectReason::Book(_)) => {
                    self.rejects.push(format!("{} {reason:?}", a.0));
                }
                VenueOutput::Core(CoreOutput::Done { order, terminal })
                    if self.orders.remove(order).is_some()
                        && *terminal == Terminal::Cancelled(CancelReason::SelfTradePrevention) =>
                {
                    self.self_trades += 1;
                }
                VenueOutput::Core(CoreOutput::Fill(f)) if f.account.0 >= DESK_FIRST => {
                    *self.fills.entry(f.instrument.0).or_default() += 1;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn watched(cfg: &RFullConfig) -> (RFullRun, Refusals) {
    cfg.validate().unwrap();
    let mut seen = Refusals::default();
    let run = run_with_hub(cfg, &mut Afap, false, HostOptions::CHECKED, &mut seen);
    assert_eq!(run.cycles.fatal, None);
    run.venue.exchange().ledger().check_zero_sum().unwrap();
    (run, seen)
}

/// The delta of its linear positions and the lots of its options, from the
/// venue's ledger. The spot position is what it holds past its endowment.
fn held(run: &RFullRun, account: u32) -> (Decimal, i64) {
    let ledger = run.venue.exchange().ledger();
    let (mut delta, mut options) = (Decimal::ZERO, 0);
    for ((a, id), p) in ledger.positions() {
        if a.0 != account {
            continue;
        }
        let spec = ledger.instrument_spec(*id).unwrap().spec();
        match spec.kind {
            InstrumentKind::Option { .. } => options += p.q.abs(),
            InstrumentKind::Spot => {}
            _ => delta += Decimal::from(p.q) * spec.lot * spec.contract_size,
        }
    }
    (delta, options)
}

/// The same desk of options with a hedge and without: hedged, its net delta
/// stays smaller over the run and at its end.
#[test]
fn a_hedge_leaves_a_smaller_delta() {
    let (with, seen) = watched(&live(40, &[options_desk(Some(HedgeBook::Future))]));
    let (without, _) = watched(&live(40, &[options_desk(None)]));
    let (hedged, bare) = (with.desks[0], without.desks[0]);
    assert!(hedged.hedges > 0 && bare.hedges == 0, "{hedged:?} {bare:?}");
    assert!(
        hedged.net.abs() < bare.net.abs(),
        "at the end: {hedged:?} {bare:?}"
    );
    assert!(hedged.peak < bare.peak, "{hedged:?} {bare:?}");
    let (delta, options) = held(&with, DESK_FIRST);
    assert!(delta != Decimal::ZERO && options > 0, "{delta} {options}");
    assert!(seen.rejects.is_empty(), "{:?}", seen.rejects);
}

/// The most desks over every book: each trades, no order of theirs is
/// refused for margin or price, and none reaches a quote of its own
/// account, though each hedges in a book it quotes.
#[test]
fn eight_desks_quote_every_book() {
    let hedges = [HedgeBook::Spot, HedgeBook::Perpetual, HedgeBook::Future];
    let desks: Vec<_> = (0_i64..8)
        .zip(hedges.into_iter().cycle())
        .map(|(n, book)| {
            let mut x = desk();
            // Inside the makers every run has, so that they trade.
            let l = x.linear.as_mut().unwrap();
            l.half_spread = Decimal::new(60 + n, 6);
            l.requote_move = Decimal::new(3, 5);
            l.skew = Decimal::new(4, 4);
            x.options.as_mut().unwrap().half_spread = Decimal::new(40 + 3 * n, 4);
            x.hedge.book = Some(book);
            x.hedge.band = Decimal::ONE;
            x
        })
        .collect();
    let (run, seen) = watched(&live(15, &desks));
    assert_eq!(run.desks.len(), MAX_DESKS);
    assert!(seen.rejects.is_empty(), "{:?}", seen.rejects);
    assert_eq!(seen.self_trades, 0);
    assert!(seen.fills.len() > 7, "{:?}", seen.fills);
    assert!(run.desks.iter().any(|x| x.hedges > 0), "{:?}", run.desks);
}

/// One outside account that buys 20 XYZ of the nearest future eight times,
/// half a second apart.
struct Pusher {
    handles: DeclaredHandles,
    start: SimTime,
    near: Option<(SimTime, InstrumentId)>,
    sent: u64,
}

const PUSHER: AccountId = AccountId(100);

impl HubSink<Out> for Pusher {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Listed(s, ..) = o
                && s.spec().kind == InstrumentKind::Future
            {
                let this = (s.spec().dated.unwrap().expiry, s.spec().id);
                self.near = Some(self.near.map_or(this, |n| n.min(this)));
            }
        }
        if self.sent > 8 || t.0 < self.start.0 + 5 * SEC + self.sent * SEC / 2 {
            return Ok(());
        }
        if self.sent == 0 {
            let open = IngressSession::Open {
                cancel_on_disconnect: true,
            };
            let pending = self.handles.pending(PUSHER).unwrap();
            pending.open(open).map_err(|(e, _)| e).unwrap();
        } else {
            let buy = NewOrder {
                flags: OrderFlags::NONE,
                owner: Owner::Session(SessionId(1)),
                account: PUSHER,
                cl_ord_id: ClOrdId(self.sent),
                instrument: self.near.unwrap().1,
                side: Side::Buy,
                qty: Lots(2_000),
                kind: OrderKind::Market,
            };
            let session = self.handles.session(SessionId(1), PUSHER).unwrap();
            let sent = session.command(IngressSession::Command(OrderCommand::New(buy)));
            sent.unwrap();
        }
        self.sent += 1;
        Ok(())
    }
}

/// Two desks that quote the futures and hedge there: what an outside account
/// takes from both leaves them, and is not passed from one to the other
/// (QA P64). With quotes that did not ask for what the hedge paid, each sent
/// over 20 in the same run.
#[test]
fn two_desks_do_not_pass_a_position_to_each_other() {
    let desks = [350, 361].map(|half_spread| {
        let mut x = desk();
        x.books = DeskBooks {
            future: true,
            ..DeskBooks::default()
        };
        x.options = None;
        let l = x.linear.as_mut().unwrap();
        (l.levels, l.limit) = (5, d("100"));
        l.half_spread = Decimal::new(half_spread, 6);
        x.hedge.limit = d("100");
        x
    });
    let mut cfg = live(60, &desks);
    cfg.external = vec![ExternalAccount {
        account: PUSHER,
        cash: CashQ(1_000_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    let mut ingress: Ingress<IngressSession> = Ingress::new(IngressLimits::default(), cfg.start);
    let (wall, script) = ScriptedWall::new(0);
    let speed = Speed::new(Decimal::ONE).unwrap();
    let mut mode = Slowed {
        inner: Paced::new(wall, speed, cfg.start).with_signal(ingress.signal()),
        script,
        cost: 10,
    };
    let mut pusher = Pusher {
        handles: DeclaredHandles::new(ingress.handles(), &cfg.external),
        start: cfg.start,
        near: None,
        sent: 0,
    };
    let run = run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut pusher);
    assert_eq!(run.cycles.fatal, None);
    assert_eq!(pusher.sent, 9);
    for x in &run.desks {
        assert!((1..=8).contains(&x.hedges), "{:?}", run.desks);
        assert!(x.net.abs() <= d("2"), "{:?}", run.desks);
    }
}

/// The base makers and the desks see the same marks: the desk reads the
/// delta its account has at the venue.
#[test]
fn it_reads_the_delta_of_its_account() {
    let mut linear = desk();
    linear.books.option = false;
    linear.options = None;
    let (run, _) = watched(&live(20, &[linear]));
    let (delta, _) = held(&run, DESK_FIRST);
    let ledger = run.venue.exchange().ledger();
    let [_, base] = ledger.balances()[&LedgerAccount::Participant(AccountId(DESK_FIRST))];
    let spot = Decimal::from_i128_with_scale(base - AGENT_BASE, 3);
    assert_eq!(run.desks[0].net, delta + spot, "{delta} {spot}");
}

/// A run across an expiry: the future it hedges in settles, and it goes on
/// in the next one.
#[test]
fn the_hedge_goes_on_after_an_expiry() {
    let mut cfg = live(80, &[options_desk(Some(HedgeBook::Future))]);
    let cal = cfg.calendar;
    let expiry = cal.expiry(cal.day_of(cfg.start).unwrap() + 4).unwrap();
    cfg.start = SimTime(expiry.0 - 40 * SEC);
    // It hedges in the future that settles until its window opens.
    cfg.window = SimDuration(10 * SEC);
    let (run, seen) = watched(&cfg);
    let ledger = run.venue.exchange().ledger();
    let futures: Vec<bool> = seen
        .fills
        .keys()
        .map(|id| {
            ledger
                .instrument_spec(xynthex_types::InstrumentId(*id))
                .unwrap()
                .spec()
        })
        .filter(|s| s.kind == InstrumentKind::Future)
        .map(|s| s.dated.unwrap().expiry > expiry)
        .collect();
    assert!(
        futures.contains(&true) && futures.contains(&false),
        "{:?}",
        seen.fills
    );
    assert!(seen.rejects.is_empty(), "{:?}", seen.rejects);
}

/// Every rule of a desk, at its bound and one past it.
#[test]
fn each_bound_of_a_desk_holds() {
    type Set<'a> = &'a dyn Fn(&mut DeskLayout);
    fn l(x: &mut DeskLayout) -> &mut DeskLinear {
        x.linear.as_mut().unwrap()
    }
    fn o(x: &mut DeskLayout) -> &mut DeskOptions {
        x.options.as_mut().unwrap()
    }
    desk().check().unwrap();
    let good: [Set; 21] = [
        &|x| {
            o(x).own_move = None;
            o(x).mark_inside = false;
        },
        &|x| o(x).mark_inside = false,
        &|x| o(x).own_move = Some(Decimal::ONE),
        &|x| l(x).levels = 1,
        &|x| {
            l(x).levels = MAX_LEVELS;
            l(x).limit = d("250");
        },
        &|x| l(x).limit = d("1000"),
        &|x| l(x).skew = Decimal::ZERO,
        &|x| l(x).refill = SimDuration(0),
        &|x| l(x).refill = SimDuration(SEC),
        &|x| o(x).size = Lots(1),
        &|x| o(x).limit = 1_000,
        &|x| {
            o(x).limit = 10;
            o(x).skew = d("0.015");
        },
        &|x| {
            o(x).size = Lots(1);
            o(x).skew = d("0.485");
        },
        &|x| l(x).skew = d("0.0025"),
        &|x| o(x).requote_interval = SimDuration(SEC),
        &|x| o(x).requote_interval = SimDuration(60 * SEC),
        &|x| x.hedge.limit = d("1000"),
        &|x| x.hedge.band = x.hedge.limit,
        &|x| x.hedge.band = d("0.01"),
        &|x| x.hedge.gap = SimDuration(3_600 * SEC),
        // Not read without a hedge.
        &|x| {
            x.hedge.book = None;
            x.hedge.band = d("60");
            x.hedge.gap = SimDuration(0);
        },
    ];
    for (n, set) in good.iter().enumerate() {
        let mut x = desk();
        set(&mut x);
        assert_eq!(x.check(), Ok(()), "good {n}");
        live(1, &[x]).validate().unwrap();
    }
    let bad: [(Set, &str); 39] = [
        (&|x| o(x).own_move = None, "needs the move of a series"),
        (&|x| o(x).own_move = Some(Decimal::ZERO), "move of a series"),
        (&|x| o(x).own_move = Some(d("1.01")), "move of a series"),
        (&|x| x.books = DeskBooks::default(), "at least one"),
        (&|x| x.linear = None, "missing"),
        (&|x| x.options = None, "missing"),
        (&|x| x.books.option = false, "not chosen"),
        (
            &|x| {
                x.books = DeskBooks {
                    option: true,
                    ..DeskBooks::default()
                }
            },
            "none is chosen",
        ),
        (&|x| l(x).levels = 0, "levels"),
        (&|x| l(x).levels = MAX_LEVELS + 1, "levels"),
        (&|x| l(x).size = Decimal::ZERO, "size"),
        (&|x| l(x).size = d("0.5"), "whole lots of 1 XYZ"),
        (&|x| l(x).limit = d("1001"), "size"),
        (
            &|x| l(x).limit = d("2"),
            "the ladder: one whole side is 3 XYZ and the inventory limit 2 XYZ: lower the levels or \
             the size, or raise the limit",
        ),
        (
            &|x| {
                l(x).levels = MAX_LEVELS;
                l(x).step = 20;
                l(x).limit = d("250");
            },
            "is 5.07% from the price and the most is 5%: lower the levels to 246, or the step",
        ),
        (&|x| l(x).half_spread = Decimal::ZERO, "ladder"),
        (&|x| l(x).half_spread = d("0.0001"), "ladder"),
        (&|x| l(x).half_spread = d("0.05"), "ladder"),
        (&|x| l(x).skew = d("-0.0001"), "ladder"),
        (&|x| l(x).refill = SimDuration(SEC + MS), "ladder"),
        (&|x| l(x).refill = SimDuration(1), "ladder"),
        (&|x| o(x).size = Lots(0), "options"),
        (&|x| o(x).limit = 9, "options"),
        (&|x| o(x).limit = 1_001, "options"),
        (&|x| o(x).half_spread = Decimal::ZERO, "options"),
        (&|x| o(x).skew = d("0.486"), "50%"),
        (&|x| o(x).requote_move = Decimal::ZERO, "options"),
        (&|x| o(x).requote_move = d("0.51"), "50%"),
        (&|x| o(x).requote_interval = SimDuration(999 * MS), "1 s"),
        (&|x| o(x).requote_interval = SimDuration(61 * SEC), "1 s"),
        (&|x| x.hedge.limit = d("1000.001"), "delta limit"),
        (
            &|x| {
                l(x).skew = Decimal::ZERO;
                x.hedge.limit = d("0.9");
            },
            "band",
        ),
        (&|x| x.hedge.band = Decimal::ZERO, "band"),
        (&|x| x.hedge.band = d("0.009"), "one lot"),
        (&|x| x.hedge.band = d("50.001"), "band"),
        (&|x| x.hedge.gap = SimDuration(999 * MS), "between hedges"),
        (
            &|x| x.hedge.gap = SimDuration(3_600 * SEC + MS),
            "between hedges",
        ),
        // One fill turns the quotes over: these are a step past the bound.
        // Seven books of 1 XYZ in 50, and 11 lots in 200.
        (&|x| l(x).skew = d("0.00251"), "skew of the linear"),
        (
            &|x| {
                o(x).size = Lots(11);
                o(x).skew = d("0.28");
            },
            "skew of the options",
        ),
    ];
    for (n, (set, why)) in bad.iter().enumerate() {
        let mut x = desk();
        set(&mut x);
        let said = x.check().unwrap_err();
        assert!(said.contains(why), "bad {n}: {said}");
        assert_eq!(live(1, &[x]).validate(), Err("desks"), "bad {n}");
    }
    // The delta limit holds one level, and a fraction of a lot of the
    // perpetual is no size there, but is one of the others.
    let mut x = desk();
    l(&mut x).skew = Decimal::ZERO;
    x.hedge.limit = d("0.5");
    x.hedge.band = d("0.5");
    assert!(x.check().unwrap_err().contains("one level"));
    let mut x = desk();
    x.books.perpetual = false;
    l(&mut x).size = d("0.25");
    x.check().unwrap();
    l(&mut x).size = d("0.255");
    assert!(x.check().unwrap_err().contains("the futures"));
}

/// The rules of a run with desks: their number, the population they need,
/// and the half spreads of a book.
#[test]
fn a_run_refuses_desks_it_cannot_hold() {
    let spread = |n: i64| {
        let mut x = desk();
        x.linear.as_mut().unwrap().half_spread = Decimal::new(35 + 10 * n, 5);
        x.options.as_mut().unwrap().half_spread = Decimal::new(150 + 11 * n, 4);
        x
    };
    let eight: Vec<_> = (0..8).map(spread).collect();
    live(1, &eight).validate().unwrap();
    let nine: Vec<_> = (0..9).map(spread).collect();
    assert_eq!(live(1, &nine).validate(), Err("desks"));
    for (n, change) in [
        (|c: &mut RFullConfig| c.takers = None) as fn(&mut RFullConfig),
        |c| c.impact_level_cap = None,
        |c| c.market = None,
        // The half spread of the base makers, and of another desk.
        |c| c.desks[0].linear.as_mut().unwrap().half_spread = Decimal::new(1, 4),
        |c| c.desks[0].options.as_mut().unwrap().half_spread = Decimal::new(2, 2),
        |c| c.desks.push(c.desks[0]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut cfg = live(1, &[desk()]);
        change(&mut cfg);
        assert!(cfg.validate().is_err(), "{n}");
    }
    // The same half spread on books they do not share.
    let mut spot = desk();
    spot.books = DeskBooks {
        spot: true,
        ..DeskBooks::default()
    };
    spot.options = None;
    let mut perp = spot;
    perp.books = DeskBooks {
        perpetual: true,
        ..DeskBooks::default()
    };
    live(1, &[spot, perp]).validate().unwrap();
}

/// The account covers its limits twice at the initial index: seven linear
/// books of 50 XYZ, 640 series of 20 XYZ and a delta of 50.
#[test]
fn the_endowment_covers_every_book() {
    let cfg = live(1, &[desk()]);
    let xyz = i128::from(7 * 50 + 640 * 20 + 50);
    assert_eq!(
        desk_endowment(&cfg, &desk()),
        AGENT_CASH + 2 * xyz * 1_000 * 1_000_000
    );
}

/// A run with a desk writes version 25, reads back to its configuration,
/// replays, and re-simulates to its hashes: the record rebuilds the desk. So
/// does one of version 22, whose desk leaves a mark outside its quotes (QA
/// N251), and one of version 21, whose series do not follow their own marks;
/// each is another run.
#[test]
fn a_run_with_a_desk_replays_and_resimulates() {
    // Tight, so that a second's marks move a series by half of it, and at its
    // limit after one fill, where a maker without the rule of N251 moves the side it
    // has left at every mark.
    let mut now = desk();
    let options = now.options.as_mut().unwrap();
    (options.half_spread, options.skew) = (d("0.002"), d("0.002"));
    (options.size, options.limit) = (Lots(1), 1);
    let mut outside = now;
    outside.options.as_mut().unwrap().mark_inside = false;
    let mut before = outside;
    before.options.as_mut().unwrap().own_move = None;
    let mut seen = Vec::new();
    for (desk, version) in [
        (now, RFULL_CONFIG_SCHEMA_MARKET_FAIR),
        (outside, RFULL_CONFIG_SCHEMA_MARKET_DESKS_OWN_MOVE),
        (before, RFULL_CONFIG_SCHEMA_MARKET_DESKS),
    ] {
        let mut cfg = live(10, &[desk]);
        // One slippage cap for all, as recorded before version 24, which
        // would go around both.
        cfg.liquidation.as_mut().unwrap().option_max_slippage = None;
        cfg.liquidation.as_mut().unwrap().bankrupt_wait = None;
        cfg.validate_serve().unwrap();
        let run = run_with_mode(&cfg, &mut Afap, true);
        let dir = support::RunDir::new(&format!("desk-resim-{version}"));
        let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, version);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg);
        assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
        let r = resim(&m, &fingerprint_input()).unwrap();
        let results = m.results.unwrap();
        assert_eq!(r.input_hash, results.input_hash);
        assert_eq!(r.output_hash, results.output_hash);
        seen.push(r.output_hash);
    }
    assert!(seen[0] != seen[1] && seen[1] != seen[2] && seen[0] != seen[2]);
}
