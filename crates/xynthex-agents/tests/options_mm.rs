//! The options market maker (XM3-16): both sides of every series, quote
//! presence per chain, the requote threshold and interval, the price
//! floor, expiry and roll, venue cancels and position changes, and a golden
//! command sequence on both CI targets.

use xynthex_agents::market_maker::Ladder;
use xynthex_agents::options_mm::{
    OmmEvent, OptionsMarketMaker, OptionsMmConfig, OptionsMmConfigError,
};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner};
use xynthex_core::outputs::{CancelReason, CoreOutput, RejectReason, Terminal};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, DatedTerms, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, SimDuration, SimTime,
    ValidatedSpec,
};

struct Sink {
    now: SimTime,
    queue: EventQueue<(), AgentArrival, ()>,
    sent: Vec<OrderCommand>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        self.now
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push(a.command);
        self.queue.push_arrival(t, a)
    }
}

const SECOND: u64 = 1_000_000_000;
const DAY: u64 = 86_400;

fn config() -> OptionsMmConfig {
    OptionsMmConfig {
        size: Lots(2),
        half_spread: Decimal::new(1, 2),
        skew: Decimal::new(1, 2),
        limit: 4,
        requote_move: Decimal::new(5, 3),
        requote_interval: SimDuration::from_millis(1_000).unwrap(),
        floor_ticks: 1,
    }
}

fn spec(id: u32, kind: InstrumentKind, expiry_day: u64) -> ValidatedSpec {
    let dated = kind.is_dated().then(|| DatedTerms {
        expiry: SimTime::from_millis(expiry_day * DAY * 1_000).unwrap(),
        listing_time: SimTime(0),
        settlement_window: SimDuration::from_millis(4_000).unwrap(),
        date_key: None,
    });
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: Decimal::new(1, 2),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn option(id: u32, strike: u64, right: OptionRight, day: u64) -> ValidatedSpec {
    spec(id, InstrumentKind::Option { strike, right }, day)
}

/// Two chains (days 1 and 2), strikes 90, 100, 110, call and put: ids 10
/// to 15 on day 1 and 20 to 25 on day 2; the spot and a future, which it
/// does not quote.
fn listing() -> Vec<ValidatedSpec> {
    let mut v = vec![
        spec(0, InstrumentKind::Spot, 0),
        spec(2, InstrumentKind::Future, 1),
    ];
    for (base, day) in [(10, 1), (20, 2)] {
        for (i, strike) in [90, 100, 110].into_iter().enumerate() {
            let i = u32::try_from(i).unwrap();
            v.push(option(base + 2 * i, strike, OptionRight::Call, day));
            v.push(option(base + 2 * i + 1, strike, OptionRight::Put, day));
        }
    }
    v
}

const CHAIN_1: [u32; 6] = [10, 11, 12, 13, 14, 15];
const CHAIN_2: [u32; 6] = [20, 21, 22, 23, 24, 25];

struct Run {
    mm: OptionsMarketMaker,
    slot: AgentSlot,
    sink: Sink,
    next: u64,
}

fn config_interval(ms: u64) -> OptionsMmConfig {
    OptionsMmConfig {
        requote_interval: SimDuration::from_millis(ms).unwrap(),
        ..config()
    }
}

fn run() -> Run {
    run_with(config(), Ladder::ONE, false)
}

fn run_with(config: OptionsMmConfig, ladder: Ladder, refresh: bool) -> Run {
    let mm = OptionsMarketMaker::new(config)
        .with_ladder(ladder)
        .with_refresh(refresh);
    let slot = AgentSlot::new(AgentId(1), AccountId(1), mm.descriptor(), SimDuration(1));
    let mut r = Run {
        mm,
        slot,
        sink: Sink {
            now: SimTime(0),
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
        next: 0,
    };
    for s in listing() {
        assert!(r.send(&OmmEvent::Listed(s)).is_empty());
    }
    r
}

impl Run {
    fn at(&mut self, ns: u64) {
        self.sink.now = SimTime(ns);
    }
    fn send(&mut self, event: &OmmEvent) -> Vec<OrderCommand> {
        let before = self.sink.sent.len();
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.mm.on_event(&mut api, event);
        self.sink.sent[before..].to_vec()
    }
    fn fundamental(&mut self, value: &str) -> Vec<OrderCommand> {
        self.send(&OmmEvent::Fundamental(value.parse().unwrap()))
    }
    fn mark(&mut self, instrument: u32, value: &str) -> Vec<OrderCommand> {
        self.send(&OmmEvent::Mark {
            instrument: InstrumentId(instrument),
            value: value.parse().unwrap(),
        })
    }
    /// Acknowledges every new order and replace in `sent`.
    fn accept_all(&mut self, sent: &[OrderCommand]) {
        for c in sent {
            match c {
                OrderCommand::New(o) => {
                    let OrderKind::Limit { price, .. } = o.kind else {
                        panic!("a market maker sends limits");
                    };
                    self.next += 1;
                    self.send(&OmmEvent::Report(CoreOutput::Accepted {
                        order: OrderId(self.next),
                        owner: Owner::Agent(AgentId(1)),
                        cl_ord_id: o.cl_ord_id,
                        instrument: o.instrument,
                        limit: price,
                        side: xynthex_core::orders::Side::Buy,
                        qty: xynthex_types::Lots(1),
                        display: None,
                    }));
                }
                OrderCommand::Replace(x) => {
                    self.send(&OmmEvent::Report(CoreOutput::Replaced {
                        order: x.order,
                        price: x.price,
                        qty: x.qty,
                        owner: Owner::Agent(AgentId(1)),
                    }));
                }
                OrderCommand::Cancel(_) | OrderCommand::MassCancel(_) => {}
            }
        }
    }
    /// The first marks of every series: ATM 5, the wings 1 and 12.
    fn warm_up(&mut self) {
        let mut sent = self.fundamental("100");
        for base in [10, 20] {
            for (i, m) in ["12", "1", "5", "5", "1", "12"].into_iter().enumerate() {
                sent.extend(self.mark(base + u32::try_from(i).unwrap(), m));
            }
        }
        self.accept_all(&sent);
    }
    fn present(&self, chain: &[u32]) -> bool {
        chain
            .iter()
            .all(|id| self.mm.sides(InstrumentId(*id)) == (true, true))
    }
}

fn shape(c: &OrderCommand) -> String {
    match c {
        OrderCommand::New(o) => match o.kind {
            OrderKind::Limit { price, .. } => {
                format!(
                    "new {} {:?} {}x{}",
                    o.instrument.0, o.side, o.qty.0, price.0
                )
            }
            OrderKind::Market => format!("market {}", o.instrument.0),
        },
        OrderCommand::Replace(r) => format!("replace {} {}x{}", r.order.0, r.qty.0, r.price.0),
        OrderCommand::Cancel(c) => format!("cancel {}", c.order.0),
        OrderCommand::MassCancel(_) => "mass cancel".to_owned(),
    }
}

fn shapes(sent: &[OrderCommand]) -> Vec<String> {
    sent.iter().map(shape).collect()
}

#[test]
fn it_is_cross_platform() {
    assert_eq!(run().mm.descriptor().tier, Tier::CrossPlatform);
}

#[test]
fn the_config_is_validated() {
    let ok = config();
    assert_eq!(ok.validate(), Ok(()));
    let cases = [
        (
            OptionsMmConfig {
                size: Lots(0),
                ..ok
            },
            OptionsMmConfigError::ZeroSize,
        ),
        (
            OptionsMmConfig { limit: 1, ..ok },
            OptionsMmConfigError::LimitBelowSize,
        ),
        (
            OptionsMmConfig {
                half_spread: Decimal::ZERO,
                ..ok
            },
            OptionsMmConfigError::HalfSpread,
        ),
        (
            OptionsMmConfig {
                skew: Decimal::new(-1, 2),
                ..ok
            },
            OptionsMmConfigError::Skew,
        ),
        (
            OptionsMmConfig {
                skew: Decimal::new(99, 2),
                ..ok
            },
            OptionsMmConfigError::Skew,
        ),
        (
            OptionsMmConfig {
                requote_move: Decimal::ZERO,
                ..ok
            },
            OptionsMmConfigError::RequoteMove,
        ),
        (
            OptionsMmConfig {
                requote_interval: SimDuration(0),
                ..ok
            },
            OptionsMmConfigError::RequoteInterval,
        ),
        (
            OptionsMmConfig {
                floor_ticks: 0,
                ..ok
            },
            OptionsMmConfigError::FloorTicks,
        ),
    ];
    for (c, e) in cases {
        assert_eq!(c.validate(), Err(e));
    }
}

/// CORE 14 B4: every option series, and only options, by chain.
#[test]
fn it_takes_every_series_and_no_linear_book() {
    let r = run();
    let chains: Vec<(SimTime, Vec<u32>)> =
        r.mm.chains()
            .into_iter()
            .map(|(t, ids)| (t, ids.into_iter().map(|i| i.0).collect()))
            .collect();
    assert_eq!(chains.len(), 2);
    assert_eq!(chains[0].1, CHAIN_1);
    assert_eq!(chains[1].1, CHAIN_2);
    let mut r = r;
    assert!(r.mark(0, "100").is_empty());
    assert!(r.mark(2, "100").is_empty());
}

/// Section 6.1: both sides of every series of every chain once the first
/// quotes are acknowledged, and across requotes.
#[test]
fn both_sides_of_every_chain_stay_present() {
    let mut r = run();
    r.warm_up();
    assert!(r.present(&CHAIN_1) && r.present(&CHAIN_2));
    for (k, f) in ["101", "99", "99.2", "103"].into_iter().enumerate() {
        r.at((u64::try_from(k).unwrap() + 1) * SECOND / 2);
        let sent = r.fundamental(f);
        r.accept_all(&sent);
        assert!(r.present(&CHAIN_1) && r.present(&CHAIN_2), "at {f}");
    }
}

/// A move within the threshold before the interval sends nothing, even
/// with new marks; a move beyond it requotes every series.
#[test]
fn it_requotes_on_a_move_beyond_the_threshold() {
    let mut r = run();
    r.warm_up();
    assert_eq!(r.mm.requotes(), 1);
    r.at(100_000_000);
    // 0.4 %: within the 0.5 % threshold.
    assert!(r.fundamental("100.4").is_empty());
    assert!(r.mark(14, "5.5").is_empty());
    assert_eq!(r.mm.requotes(), 1);
    // 0.6 %: beyond it. Only the series whose mark changed moves.
    r.at(200_000_000);
    let sent = r.fundamental("100.6");
    assert_eq!(r.mm.requotes(), 2);
    assert_eq!(shapes(&sent), ["replace 10 2x556", "replace 9 2x544"]);
    // The threshold reads from the last requote: 100.6 * 0.5 % = 0.503.
    r.accept_all(&sent);
    assert!(r.fundamental("101.1").is_empty());
    assert_eq!(r.mm.requotes(), 2);
}

/// The maker of a run whose series follow their own marks, at half of the
/// half spread: 0.025 for a series at 5.
fn follower() -> Run {
    let mut r = run();
    r.mm = r.mm.with_own_move(Some(Decimal::new(5, 1)));
    r.warm_up();
    r
}

/// Following its own mark (QA N240), a series is requoted when that mark
/// moved by half of the half spread since its last quote, in one step or in
/// several, and no other series is.
#[test]
fn a_series_follows_its_own_mark() {
    let mut r = follower();
    assert!(r.present(&CHAIN_1) && r.present(&CHAIN_2));
    r.at(100_000_000);
    assert!(r.mark(12, "5.024").is_empty());
    assert!(r.mark(14, "0.9951").is_empty());
    let sent = r.mark(12, "5.03");
    assert_eq!(shapes(&sent), ["replace 6 2x509", "replace 5 2x497"]);
    r.accept_all(&sent);
    // From the last quote, and down too.
    assert!(r.mark(12, "5.01").is_empty());
    let sent = r.mark(12, "4.99");
    assert_eq!(shapes(&sent), ["replace 5 2x494", "replace 6 2x504"]);
}

/// A move of the index that requotes every series reads the marks of its own
/// step: the first of them does not requote the rest from the marks of the
/// step before.
#[test]
fn a_follower_never_requotes_from_an_older_step() {
    let mut r = follower();
    // Past the interval: without following, this requotes every series.
    r.at(SECOND);
    assert!(r.mark(10, "12").is_empty());
    assert_eq!(r.mark(12, "5.2").len(), 2);
    assert_eq!(r.mark(13, "5.02").len(), 0);
    let sent = r.fundamental("100");
    assert_eq!(shapes(&sent), ["replace 8 2x508", "replace 7 2x496"]);
    assert_eq!(r.mm.requotes(), 2);
}

/// A side the venue freed is quoted again from the new mark, not from the
/// last quote's.
#[test]
fn a_follower_quotes_a_freed_side_from_the_new_mark() {
    let mut r = follower();
    r.send(&OmmEvent::Report(CoreOutput::Done {
        order: OrderId(5),
        terminal: Terminal::Cancelled(CancelReason::MassCancel),
    }));
    r.at(100_000_000);
    let sent = r.mark(12, "5.02");
    assert_eq!(shapes(&sent), ["replace 6 2x508", "new 12 Buy 2x496"]);
}

/// A maker of one series with the quoting of the hosted desk and `skew`,
/// holding `position`, its first quotes at 196.24 accepted.
fn leaning(skew: &str, position: i64, inside: bool) -> Run {
    let mut r = run_with(
        OptionsMmConfig {
            size: Lots(5),
            half_spread: Decimal::new(4, 3),
            skew: skew.parse().unwrap(),
            limit: 25,
            requote_move: Decimal::new(5, 4),
            requote_interval: SimDuration::from_millis(5_000).unwrap(),
            floor_ticks: 1,
        },
        Ladder::ONE,
        false,
    );
    r.mm =
        r.mm.with_own_move(Some(Decimal::new(5, 1)))
            .with_mark_inside(inside);
    r.fundamental("100");
    r.send(&OmmEvent::Report(adl(12, position)));
    let sent = r.mark(12, "196.24");
    r.accept_all(&sent);
    r
}

/// QA N251: short of its limit, a maker quotes with the mark near its bid, so
/// a move short of half of the half spread leaves it there, for seconds. The
/// quotes and marks are those seen in production: a mark outside the quotes
/// requotes the series, one back inside does not.
#[test]
fn a_mark_outside_the_quotes_requotes_its_series() {
    let marks = ["196.008", "195.895", "196.032", "195.86"];
    let mut r = leaning("0.004", -20, true);
    let quotes: Vec<String> = shapes(&r.sink.sent);
    assert_eq!(quotes, ["new 12 Buy 5x19608", "new 12 Sell 5x19766"]);
    let sent = marks.map(|m| {
        let sent = r.mark(12, m);
        r.accept_all(&sent);
        shapes(&sent)
    });
    assert_eq!(sent[0], ["replace 1 5x19585", "replace 2 5x19742"]);
    assert!(sent[1..].iter().all(Vec::is_empty), "{sent:?}");
    // Before it, as in the runs of versions 21 and 22, none of them did.
    let mut before = leaning("0.004", -20, false);
    assert!(marks.iter().all(|m| before.mark(12, m).is_empty()));
}

/// What a maker holds can keep its quotes on one side of the mark on purpose:
/// then a mark outside them does not requote, which would move them at every
/// mark for nothing. Nor does the side the limit keeps away.
#[test]
fn a_mark_kept_outside_on_purpose_does_not_requote() {
    let marks = ["196.20", "196.19", "196.22", "196.25", "196.15"];
    // The skew is twice the half spread: both quotes are over the mark.
    let mut r = leaning("0.008", -20, true);
    assert_eq!(
        shapes(&r.sink.sent),
        ["new 12 Buy 5x19671", "new 12 Sell 5x19829"]
    );
    assert!(marks.iter().all(|m| r.mark(12, m).is_empty()));
    // At the limit it sells no more: the bid alone rests, at the mark.
    let mut r = leaning("0.004", -25, true);
    assert_eq!(shapes(&r.sink.sent), ["new 12 Buy 5x19624"]);
    assert!(
        ["196.25", "196.30", "196.24"]
            .iter()
            .all(|m| r.mark(12, m).is_empty())
    );
    assert_eq!(shapes(&r.mark(12, "196.23")), ["replace 1 5x19623"]);
}

/// With no move at all, it requotes at least every `requote_interval`.
#[test]
fn it_requotes_at_least_every_interval() {
    let mut r = run();
    r.warm_up();
    r.at(SECOND - 1);
    assert!(r.mark(12, "5.2").is_empty());
    r.at(SECOND);
    let sent = r.mark(12, "5.2");
    assert_eq!(r.mm.requotes(), 2);
    assert_eq!(shapes(&sent), ["replace 6 2x526", "replace 5 2x514"]);
}

/// A series whose mark cannot bid one tick is quoted from the floor.
#[test]
fn a_deep_out_of_the_money_series_keeps_both_sides() {
    let mut r = run();
    r.fundamental("100");
    let sent = r.mark(10, "0.001");
    assert_eq!(shapes(&sent), ["new 10 Buy 2x1", "new 10 Sell 2x2"]);
}

/// A roll: chain 1 expires. The maker sends nothing for it and forgets it;
/// chain 2 keeps its quotes and positions. The new chain and a refresh
/// strike on chain 2 are quoted at their first mark, without waiting for a
/// requote.
#[test]
fn it_survives_expiry_and_roll() {
    let mut r = run();
    r.warm_up();
    r.send(&OmmEvent::Report(adl(22, 2)));
    // The venue mass cancels chain 1, then settles it.
    for order in 1..=12 {
        r.send(&OmmEvent::Report(CoreOutput::Done {
            order: OrderId(order),
            terminal: Terminal::Cancelled(CancelReason::MassCancel),
        }));
    }
    for id in CHAIN_1 {
        assert!(r.send(&OmmEvent::Expired(InstrumentId(id))).is_empty());
    }
    assert_eq!(r.mm.chains().len(), 1);
    assert!(r.present(&CHAIN_2));
    assert_eq!(r.mm.position(InstrumentId(22)), 2);
    // A mark of an expired series is ignored.
    assert!(r.mark(10, "12").is_empty());
    // The new chain (day 3) and a refresh strike 120 on chain 2.
    let new = [
        option(30, 100, OptionRight::Call, 3),
        option(31, 100, OptionRight::Put, 3),
        option(26, 120, OptionRight::Call, 2),
        option(27, 120, OptionRight::Put, 2),
    ];
    r.at(100_000_000);
    for s in new {
        assert!(r.send(&OmmEvent::Listed(s)).is_empty());
    }
    assert_eq!(r.mm.chains().len(), 2);
    let mut sent = Vec::new();
    for (id, m) in [(30, "6"), (31, "6"), (26, "0.5"), (27, "20")] {
        sent.extend(r.mark(id, m));
    }
    assert_eq!(r.mm.requotes(), 1);
    assert_eq!(sent.len(), 8);
    r.accept_all(&sent);
    assert!(r.present(&[30, 31]));
    assert!(r.present(&[20, 21, 22, 23, 24, 25, 26, 27]));
}

/// A quote still pending at expiry cannot rest as an orphan.
#[test]
fn a_pending_quote_at_expiry_leaves_no_orphan() {
    let mut r = run();
    r.fundamental("100");
    let sent = r.mark(10, "12");
    assert_eq!(sent.len(), 2);
    assert!(r.send(&OmmEvent::Expired(InstrumentId(10))).is_empty());
    assert_eq!(r.mm.sides(InstrumentId(10)), (false, false));
    for c in &sent {
        let OrderCommand::New(o) = c else {
            panic!("new orders")
        };
        let reply = r.send(&OmmEvent::Report(CoreOutput::Rejected {
            cl_ord_id: o.cl_ord_id,
            owner: Owner::Agent(AgentId(1)),
            reason: RejectReason::NotActive,
        }));
        assert!(reply.is_empty());
    }
    r.at(2 * SECOND);
    assert!(r.mark(10, "12").is_empty());
}

/// A venue cancel it did not ask for (the `AutoDeleverage` cancel of ADR
/// 0014 takes the same path) is quoted again at the next mark of its
/// series, at the last requote price, without waiting for a requote.
#[test]
fn a_venue_cancel_is_requoted_at_the_next_mark() {
    let mut r = run();
    r.warm_up();
    // Order 5 is the bid of series 12 (ATM call, mark 5).
    r.send(&OmmEvent::Report(CoreOutput::Done {
        order: OrderId(5),
        terminal: Terminal::Cancelled(CancelReason::MassCancel),
    }));
    assert_eq!(r.mm.sides(InstrumentId(12)), (false, true));
    r.at(100_000_000);
    assert_eq!(shapes(&r.mark(12, "5.1")), ["new 12 Buy 2x495"]);
    assert_eq!(r.mm.requotes(), 1);
}

/// A position change without one of its fills (the `AdlClose` of ADR 0014
/// takes this path) moves the skew and the limit at the next requote.
#[test]
fn a_venue_position_change_is_requoted() {
    let mut r = run();
    r.warm_up();
    r.send(&OmmEvent::Report(adl(12, 4)));
    assert_eq!(r.mm.position(InstrumentId(12)), 4);
    r.at(SECOND);
    let sent = r.fundamental("100");
    // At the limit it stops bidding and skews the ask down by 1 %.
    assert_eq!(shapes(&sent), ["cancel 5", "replace 6 2x500"]);
}

/// The golden command sequence of a fixed run, the same on both targets.
#[test]
fn the_command_sequence_is_golden() {
    let mut r = run();
    let mut all = Vec::new();
    let steps: [(u64, &str, [&str; 2]); 4] = [
        (0, "100", ["5", "4.98"]),
        (100, "100.3", ["5.13", "4.85"]),
        (200, "100.9", ["5.47", "4.52"]),
        (1_200, "100.9", ["5.47", "4.52"]),
    ];
    for (ms, f, [c, p]) in steps {
        r.at(ms * 1_000_000);
        // The host forwards a step's marks before its fundamental.
        let mut sent = r.mark(12, c);
        sent.extend(r.mark(13, p));
        sent.extend(r.fundamental(f));
        r.accept_all(&sent);
        all.extend(shapes(&sent));
    }
    // Step 2 (0.3 %) is within the threshold, step 3 (0.9 % from the
    // requote at step 1) beyond it, and step 4 requotes on the interval
    // with nothing to change.
    assert_eq!(
        all,
        [
            "new 12 Buy 2x495",
            "new 12 Sell 2x505",
            "new 13 Buy 2x493",
            "new 13 Sell 2x503",
            "replace 2 2x553",
            "replace 1 2x541",
            "replace 3 2x447",
            "replace 4 2x457",
        ]
    );
    // Four requotes: the first mark, the first fundamental (which anchors
    // the threshold and changes nothing), step 3 and step 4.
    assert_eq!(r.mm.requotes(), 4);
}

/// XM3-16b: a host timer requotes on the interval between marks; without
/// refresh an unchanged requote sends nothing, so the default is the run
/// of XM3-16.
#[test]
fn a_timer_requotes_between_marks() {
    let mut r = run_with(config_interval(100), Ladder::ONE, false);
    r.warm_up();
    assert_eq!(r.mm.next_requote(), Some(SimTime(100_000_000)));
    r.at(99_999_999);
    assert!(r.send(&OmmEvent::Timer).is_empty());
    assert_eq!(r.mm.requotes(), 1);
    r.at(100_000_000);
    assert!(r.send(&OmmEvent::Timer).is_empty());
    assert_eq!(r.mm.requotes(), 2);
    assert_eq!(r.mm.next_requote(), Some(SimTime(200_000_000)));
    // A mark between timers is stored and quoted at the next timer.
    r.at(150_000_000);
    assert!(r.mark(12, "5.2").is_empty());
    r.at(200_000_000);
    assert_eq!(
        shapes(&r.send(&OmmEvent::Timer)),
        ["replace 6 2x526", "replace 5 2x514"]
    );
}

/// XM3-16b: with refresh, a requote replaces both sides of every series at
/// the same shape: the traffic of the CORE 14 requote interval sweep.
#[test]
fn a_refresh_requote_replaces_every_order() {
    let mut r = run_with(config_interval(100), Ladder::ONE, true);
    r.warm_up();
    r.at(100_000_000);
    let sent = r.send(&OmmEvent::Timer);
    // 12 series, 2 sides each, all replaced at their shape.
    assert_eq!(sent.len(), 24);
    assert!(sent.iter().all(|c| matches!(c, OrderCommand::Replace(_))));
    assert_eq!(shapes(&sent[4..6]), ["replace 5 2x495", "replace 6 2x505"]);
    // One change in flight at a time: before the answers, nothing more.
    r.at(200_000_000);
    assert!(r.send(&OmmEvent::Timer).is_empty());
    r.accept_all(&sent);
    r.at(300_000_000);
    assert_eq!(r.send(&OmmEvent::Timer).len(), 24);
}

/// XM3-16b: a ladder of 3 levels, 5 ticks apart, on every series; the
/// inventory limit drops the levels it could not absorb.
#[test]
fn a_ladder_rests_depth_on_every_series() {
    let cfg = OptionsMmConfig {
        limit: 6,
        ..config()
    };
    let mut r = run_with(cfg, Ladder { levels: 3, step: 5 }, false);
    r.fundamental("100");
    assert_eq!(
        shapes(&r.mark(12, "5")),
        [
            "new 12 Buy 2x495",
            "new 12 Buy 2x490",
            "new 12 Buy 2x485",
            "new 12 Sell 2x505",
            "new 12 Sell 2x510",
            "new 12 Sell 2x515",
        ]
    );
    let sent = r.mark(13, "5");
    r.accept_all(&sent);
    assert_eq!(r.mm.depth(InstrumentId(13)), (3, 3));
    // Long 2: two more bids reach the limit of 6, so the third goes.
    r.send(&OmmEvent::Report(adl(13, 2)));
    r.at(SECOND);
    let sent = r.send(&OmmEvent::Timer);
    assert!(shapes(&sent).contains(&"cancel 3".to_owned()), "{sent:?}");
}

/// An ADL close of the maker's account to `position` in `instrument`.
fn adl(instrument: u32, position: i64) -> CoreOutput {
    CoreOutput::AdlClose(xynthex_core::outputs::AdlFill {
        exec: xynthex_types::ExecId {
            seq: xynthex_types::Seq(1),
            index: 0,
        },
        account: xynthex_types::AccountId(1),
        instrument: InstrumentId(instrument),
        lots: xynthex_types::Lots(1),
        position,
        cash: 0,
        at_mark: false,
    })
}

/// XM5-11 (DES-SCEN 4 `withdraw`): quotes in flight at `from` (new
/// orders not acknowledged yet) are cancelled at their answer, so nothing
/// of the options maker rests through the window, although no requote is
/// due inside it.
#[test]
fn an_order_in_flight_at_the_withdrawal_is_cancelled_at_its_answer() {
    let mut r = run();
    let mut sent = r.fundamental("100");
    sent.extend(r.mark(10, "12"));
    sent.extend(r.mark(11, "1"));
    assert_eq!(sent.len(), 4);
    let cancels = r.send(&OmmEvent::Withdraw(true));
    assert!(cancels.is_empty(), "every quote is still pending");
    let before = r.sink.sent.len();
    r.accept_all(&sent);
    let late = r.sink.sent[before..].to_vec();
    assert_eq!(late.len(), 4, "{late:?}");
    assert!(late.iter().all(|c| matches!(c, OrderCommand::Cancel(_))));
    // No requote inside the window places anything.
    r.at(SECOND);
    assert!(r.mark(10, "12").is_empty());
    assert!(r.mark(12, "5").is_empty());
}
