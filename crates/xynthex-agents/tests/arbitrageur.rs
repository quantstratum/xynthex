//! The arbitrageur (XM2-17) on the plan's fixture E (K = 100, reversal, net
//! 0.173408 USDC per package).

use std::collections::BTreeMap;
use xynthex_agents::arbitrageur::{
    ArbEvent, ArbParams, Arbitrageur, BookTop, LegTerms, StrikeTerms, executable_edge, may_pay,
};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side};
use xynthex_core::outputs::{CoreOutput, Fill, Liquidity, RejectReason, Terminal};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, Decimal, ExecId, InstrumentId, Lots, OrderId, Seq, SimDuration,
    SimTime, Ticks, TradeId,
};

const CALL: InstrumentId = InstrumentId(1);
const PUT: InstrumentId = InstrumentId(2);
const FUT: InstrumentId = InstrumentId(3);

fn d(v: &str) -> Decimal {
    v.parse().unwrap()
}

fn option(id: InstrumentId) -> LegTerms {
    LegTerms {
        instrument: id,
        tick: d("0.01"),
        contract_size: d("0.1"),
        lot: d("1"),
        taker_bps: d("3"),
    }
}

fn params(tau: &str) -> ArbParams {
    ArbParams {
        tau: d(tau),
        package: d("1"),
        deadline: SimDuration::from_millis(1_000).unwrap(),
        strikes: vec![StrikeTerms {
            strike: d("100"),
            call: option(CALL),
            put: option(PUT),
            future: LegTerms {
                instrument: FUT,
                tick: d("0.01"),
                contract_size: d("0.01"),
                lot: d("1"),
                taker_bps: d("5"),
            },
            option_cap: d("0.125"),
            expiry_ms: 1_900_000_000_000,
        }],
    }
}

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

struct Run {
    arb: Arbitrageur,
    slot: AgentSlot,
    sink: Sink,
}

fn run(tau: &str) -> Run {
    let arb = Arbitrageur::new(params(tau));
    let slot = AgentSlot::new(AgentId(2), AccountId(2), arb.descriptor(), SimDuration(1));
    Run {
        arb,
        slot,
        sink: Sink {
            now: SimTime::from_millis(5_000).unwrap(),
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
    }
}

fn top(bid: u128, ask: u128) -> BookTop {
    BookTop {
        bid: Some((Ticks(bid), Lots(1_000))),
        ask: Some((Ticks(ask), Lots(1_000))),
    }
}

impl Run {
    /// The ClOrdId of the last new order sent.
    fn sink_last_cl(&self) -> u64 {
        self.sink
            .sent
            .iter()
            .rev()
            .find_map(|c| match c {
                OrderCommand::New(o) => Some(o.cl_ord_id.0),
                _ => None,
            })
            .unwrap()
    }

    fn send(&mut self, event: ArbEvent) -> Vec<OrderCommand> {
        let before = self.sink.sent.len();
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.arb.on_event(&mut api, &event);
        self.sink.sent[before..].to_vec()
    }
    fn market(&mut self) -> Vec<OrderCommand> {
        let tops = BTreeMap::from([
            (CALL, top(600, 610)),
            (PUT, top(490, 500)),
            (FUT, top(10_150, 10_160)),
        ]);
        self.send(ArbEvent::Market {
            t: self.sink.now,
            tops,
            discount: d("0.99"),
            index: d("101.4037"),
        })
    }
    fn accept(&mut self, order: u64, cl: u64, id: InstrumentId) {
        self.send(ArbEvent::Report(CoreOutput::Accepted {
            order: OrderId(order),
            owner: Owner::Agent(AgentId(2)),
            cl_ord_id: ClOrdId(cl),
            instrument: id,
            limit: Ticks(1),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        }));
    }
    fn fill(
        &mut self,
        order: u64,
        id: InstrumentId,
        side: Side,
        price: u128,
        qty: u64,
    ) -> Vec<OrderCommand> {
        let mut out = self.send(ArbEvent::Report(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(order),
                index: 0,
            },
            trade: TradeId(order),
            order: OrderId(order),
            account: AccountId(2),
            instrument: id,
            side,
            liquidity: Liquidity::Taker,
            price: Ticks(price),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        })));
        out.extend(self.send(ArbEvent::Report(CoreOutput::Done {
            order: OrderId(order),
            terminal: Terminal::Filled,
        })));
        out
    }
}

fn shape(c: &OrderCommand) -> (InstrumentId, Side, u64, Option<u128>) {
    match c {
        OrderCommand::New(o) => (
            o.instrument,
            o.side,
            o.qty.0,
            match o.kind {
                OrderKind::Limit { price, .. } => Some(price.0),
                OrderKind::Market => None,
            },
        ),
        _ => panic!("only new orders"),
    }
}

#[test]
fn it_is_cross_platform() {
    assert_eq!(run("0.1").arb.descriptor().tier, Tier::CrossPlatform);
}

#[test]
fn a_reversal_above_tau_sends_the_three_legs_and_completes() {
    let mut r = run("0.1");
    let legs: Vec<_> = r.market().iter().map(shape).collect();
    assert_eq!(
        legs,
        [
            (CALL, Side::Buy, 10, Some(610)),
            (PUT, Side::Sell, 10, Some(490)),
            (FUT, Side::Sell, 100, Some(10_150))
        ]
    );
    assert!(r.arb.is_working());
    // No second package while one works.
    assert!(r.market().is_empty());
    r.accept(1, 1, CALL);
    r.accept(2, 2, PUT);
    r.accept(3, 3, FUT);
    r.fill(1, CALL, Side::Buy, 610, 10);
    r.fill(2, PUT, Side::Sell, 490, 10);
    r.fill(3, FUT, Side::Sell, 10_150, 100);
    assert!(!r.arb.is_working());
    assert_eq!(r.arb.started(), 1);
}

#[test]
fn an_edge_below_tau_sends_nothing() {
    let mut r = run("0.2");
    assert!(r.market().is_empty());
}

/// An operator reads what the best package leaves, and reading it changes
/// nothing of what is sent.
#[test]
fn a_look_shows_the_best_edge_and_changes_nothing() {
    let mut r = run("0.2");
    assert_eq!(r.arb.look(), (None, d("0.2")), "it looks at the next data");
    assert!(r.market().is_empty());
    assert_eq!(r.arb.look().0, Some(d("0.173408")));

    let (mut looked, mut plain) = (run("0.1"), run("0.1"));
    looked.arb.look();
    assert_eq!(looked.market(), plain.market());
    assert_eq!(looked.arb.started(), 1);
}

/// What one worked out serves one alike: it decides and shows the same as
/// alone, with the same books and with others at the same instant. One with
/// another threshold or package takes nothing.
#[test]
fn one_alike_decides_the_same_with_what_another_worked_out() {
    let event = |put: BookTop| ArbEvent::Market {
        t: SimTime::from_millis(5_000).unwrap(),
        tops: BTreeMap::from([
            (CALL, top(590, 610)),
            (PUT, put),
            (FUT, top(10_150, 10_160)),
        ]),
        discount: d("1"),
        index: d("101"),
    };
    let puts = [top(490, 510), top(430, 450), top(500, 520)];
    let mut sent = 0;
    for tau in ["0.01", "0.2", "5"] {
        for first in puts {
            for second in puts {
                let (mut one, mut alone, mut told) = (run("5"), run(tau), run(tau));
                // One that never sends, so what it knows is of its strikes.
                one.arb.look();
                one.send(event(first));
                assert_eq!(told.arb.is_like(&one.arb), tau == "5");

                let mut same = run(tau);
                same.arb.look();
                same.send(event(first));
                let known = same.arb.known();
                assert!(told.arb.is_like(&same.arb));
                // With the same books, one that learns of no edge has none.
                let (t, one, index) = (SimTime::from_millis(5_000).unwrap(), d("1"), d("101"));
                let nothing = told.arb.has_nothing_as(&known, t, one, index);
                assert_eq!(nothing, !same.arb.is_working());
                assert_eq!(same.arb.has_nothing(t, one, index), nothing);
                assert!(!told.arb.has_nothing_as(&known, t, one, d("102")));
                assert!(!told.arb.has_nothing_as(&known, t, d("0.9"), index));
                assert!(
                    !told
                        .arb
                        .has_nothing_as(&known, SimTime(t.0 + 1), one, index)
                );
                told.arb.learn(&known);
                alone.arb.look();
                told.arb.look();
                let orders = alone.send(event(second));
                assert_eq!(told.send(event(second)), orders);
                assert_eq!(told.arb.look(), alone.arb.look());
                sent += orders.len();
            }
        }
    }
    assert!(sent > 0);
}

#[test]
fn a_rejected_leg_unwinds_the_others_at_market() {
    let mut r = run("0.1");
    r.market();
    r.accept(1, 1, CALL);
    r.accept(3, 3, FUT);
    r.send(ArbEvent::Report(CoreOutput::Rejected {
        owner: Owner::Agent(AgentId(2)),
        cl_ord_id: ClOrdId(2),
        reason: RejectReason::NotActive,
    }));
    let mut unwinds = r.fill(1, CALL, Side::Buy, 610, 10);
    unwinds.extend(r.fill(3, FUT, Side::Sell, 10_150, 100));
    let unwinds: Vec<_> = unwinds.iter().map(shape).collect();
    assert_eq!(
        unwinds,
        [(CALL, Side::Sell, 10, None), (FUT, Side::Buy, 100, None)]
    );
}

/// After the unwinds execute, the package is released, and a new edge can be
/// taken; a partly executed unwind is sent again for the rest.
#[test]
fn executed_unwinds_release_the_package() {
    let mut r = run("0.1");
    r.market();
    r.accept(1, 1, CALL);
    r.accept(3, 3, FUT);
    r.send(ArbEvent::Report(CoreOutput::Rejected {
        owner: Owner::Agent(AgentId(2)),
        cl_ord_id: ClOrdId(2),
        reason: RejectReason::NotActive,
    }));
    r.fill(1, CALL, Side::Buy, 610, 10);
    r.fill(3, FUT, Side::Sell, 10_150, 100);
    assert!(r.arb.is_working());
    // Unwinds are ClOrdIds 4 (sell 10 calls) and 5 (buy 100 futures).
    r.accept(4, 4, CALL);
    r.accept(5, 5, FUT);
    r.fill(4, CALL, Side::Sell, 600, 10);
    // The future unwind executes 60 of 100: the rest goes again at market.
    assert!(
        r.fill(5, FUT, Side::Buy, 10_160, 60).is_empty(),
        "the rest waits for market data"
    );
    let again = r.market();
    assert_eq!(
        again.iter().map(shape).collect::<Vec<_>>(),
        [(FUT, Side::Buy, 40, None)]
    );
    assert!(r.arb.is_working());
    r.accept(6, 6, FUT);
    r.fill(6, FUT, Side::Buy, 10_160, 40);
    assert!(!r.arb.is_working());
    assert_eq!(r.market().len(), 3, "a new package can start");
}

/// At the deadline the plan cancels the legs still open, and they are sent.
#[test]
fn the_deadline_cancels_open_legs() {
    let mut r = run("0.1");
    r.market();
    r.accept(1, 1, CALL);
    r.accept(2, 2, PUT);
    r.accept(3, 3, FUT);
    r.sink.now = SimTime::from_millis(7_000).unwrap();
    let late = r.market();
    assert!(!late.is_empty());
    assert!(late.iter().all(|c| matches!(c, OrderCommand::Cancel(_))));
}

/// Unwinds that keep failing never forget the exposure: the package stays
/// stuck with its residual, and no new package starts.
#[test]
fn exhausted_unwind_retries_keep_the_residual() {
    let mut r = run("0.1");
    r.market();
    r.accept(1, 1, CALL);
    r.accept(3, 3, FUT);
    r.send(ArbEvent::Report(CoreOutput::Rejected {
        owner: Owner::Agent(AgentId(2)),
        cl_ord_id: ClOrdId(2),
        reason: RejectReason::NotActive,
    }));
    r.fill(1, CALL, Side::Buy, 610, 10);
    r.fill(3, FUT, Side::Sell, 10_150, 100);
    // FUT unwind (ClOrdId 5) executes; CALL unwinds (4, then retries) are refused.
    r.accept(5, 5, FUT);
    r.fill(5, FUT, Side::Buy, 10_160, 100);
    // CALL's unwind is refused at every try: 1 + 100 retries, one per
    // market data update.
    let mut cl = 4;
    for _ in 0..=100 {
        r.send(ArbEvent::Report(CoreOutput::Rejected {
            owner: Owner::Agent(AgentId(2)),
            cl_ord_id: ClOrdId(cl),
            reason: RejectReason::NotActive,
        }));
        let resent = r.market();
        if resent.is_empty() {
            break;
        }
        cl = r.sink_last_cl();
    }
    assert!(r.arb.is_working());
    assert!(r.arb.is_stuck());
    assert_eq!(r.arb.residual(), [10, 0, 0]);
    assert!(r.market().is_empty(), "no new package while stuck");
}

/// QA N116: a strike skipped before the exact evaluation is one whose net
/// edge is not above `tau`, in both directions, near the edge of paying and
/// with a side of a book missing.
#[test]
fn a_skipped_strike_never_pays() {
    let terms = params("0").strikes[0];
    let (mut skipped, mut paid) = (0, 0);
    for future in (9_900_u128..=10_300).step_by(5) {
        for (call, put) in [(600, 490), (610, 470), (550, 640), (500, 500)] {
            for missing in [None, Some(CALL), Some(PUT), Some(FUT)] {
                let mut tops = BTreeMap::from([
                    (CALL, top(call, call + 10)),
                    (PUT, top(put, put + 10)),
                    (FUT, top(future, future + 10)),
                ]);
                if let Some(book) = missing.and_then(|id| tops.get_mut(&id)) {
                    book.bid = None;
                }
                for tau in ["-0.2", "0", "0.000001", "0.173408", "1"].map(d) {
                    let (discount, index) = (d("0.99"), d("101.4037"));
                    let at = SimTime::from_millis(5_000).unwrap();
                    let net = executable_edge(&terms, &tops, discount, index, d("1"), at);
                    let pays = net.is_some_and(|n| n > tau);
                    if may_pay(&terms, &tops, discount, d("1"), tau) {
                        paid += u32::from(pays);
                    } else {
                        assert!(!pays, "{future} {call} {put} {missing:?} {tau}: {net:?}");
                        skipped += 1;
                    }
                }
            }
        }
    }
    assert!(skipped > 500 && paid > 100, "{skipped} {paid}");
}

/// An arbitrageur keeps what each strike read when it gave no package. Over
/// a long run of market data it sends what one that has just started sends
/// at each: nothing it keeps hides an edge, whatever changed since.
#[test]
fn what_a_strike_read_never_hides_an_edge() {
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    let (mut call, mut put, mut future) = (top(600, 610), top(490, 500), top(10_120, 10_130));
    let (mut discount, mut index, mut now) = (d("0.99"), d("101.4037"), 5_000_u64);
    let mut kept = run("0.1");
    let (mut sent, mut quiet) = (0, 0);
    for _ in 0..20_000 {
        match next(8) {
            0 => call = top(590 + u128::from(next(20)), 610 + u128::from(next(20))),
            1 => put = top(480 + u128::from(next(20)), 500 + u128::from(next(20))),
            2 => future = top(10_100 + 5 * u128::from(next(12)), 10_170),
            3 => discount = d("0.98") + Decimal::new(i64::try_from(next(20)).unwrap(), 3),
            // Fees are of the index: far enough to close an edge or open it.
            4 => index = d("20") + Decimal::from(next(200)),
            5 => now += 1,
            // The size of a leg alone: too small, or enough.
            6 => {
                call.ask = call
                    .ask
                    .map(|(p, _)| (p, Lots(if next(2) == 0 { 1 } else { 1_000 })))
            }
            // The same again.
            _ => {}
        }
        let mut fresh = run("0.1");
        let at = SimTime::from_millis(now).unwrap();
        let [one, other] = [&mut kept, &mut fresh].map(|r| {
            r.sink.now = at;
            r.send(ArbEvent::Market {
                t: at,
                tops: BTreeMap::from([(CALL, call), (PUT, put), (FUT, future)]),
                discount,
                index,
            })
            .iter()
            .map(shape)
            .collect::<Vec<_>>()
        });
        assert_eq!(one, other);
        if one.is_empty() {
            quiet += 1;
        } else {
            // It works its package now: another starts in its place.
            sent += 1;
            kept.arb = run("0.1").arb;
        }
    }
    assert!(sent > 200 && quiet > 2_000, "{sent} {quiet}");
}
