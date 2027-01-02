//! The market maker (XM2-16): quotes, inventory limit, requotes and its
//! golden command sequence on both CI targets.

use xynthex_agents::market_maker::{MarketMaker, MmEvent, QuoteParams};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side};
use xynthex_core::outputs::{CoreOutput, Fill, Liquidity, Terminal};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, Decimal, ExecId, InstrumentId, Lots, OrderId, Seq, SimDuration,
    SimTime, Ticks, TradeId,
};

const I: InstrumentId = InstrumentId(0);

struct Sink {
    queue: EventQueue<(), AgentArrival, ()>,
    sent: Vec<OrderCommand>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        SimTime(0)
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push(a.command);
        self.queue.push_arrival(t, a)
    }
}

fn params() -> QuoteParams {
    QuoteParams {
        instrument: I,
        tick: Decimal::new(1, 2),
        size: Lots(2),
        half_spread: Decimal::new(1, 2),
        skew: Decimal::new(1, 2),
        limit: 4,
        past_limit: 0,
    }
}

struct Run {
    mm: MarketMaker,
    slot: AgentSlot,
    sink: Sink,
}

fn run() -> Run {
    let mm = MarketMaker::new([params()]);
    let slot = AgentSlot::new(AgentId(1), AccountId(1), mm.descriptor(), SimDuration(1));
    Run {
        mm,
        slot,
        sink: Sink {
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
    }
}

impl Run {
    fn send(&mut self, event: MmEvent) -> Vec<OrderCommand> {
        let before = self.sink.sent.len();
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.mm.on_event(&mut api, &event);
        self.sink.sent[before..].to_vec()
    }
    fn mark(&mut self, value: &str) -> Vec<OrderCommand> {
        self.send(MmEvent::Mark {
            instrument: I,
            value: value.parse().unwrap(),
        })
    }
    fn accept(&mut self, order: u64, cl: u64, limit: u128) {
        self.send(MmEvent::Report(CoreOutput::Accepted {
            order: OrderId(order),
            owner: Owner::Agent(AgentId(1)),
            cl_ord_id: ClOrdId(cl),
            instrument: I,
            limit: Ticks(limit),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        }));
    }
    fn fill(&mut self, order: u64, side: Side, qty: u64) {
        self.send(MmEvent::Report(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(1),
                index: 0,
            },
            trade: TradeId(order),
            order: OrderId(order),
            account: AccountId(1),
            instrument: I,
            side,
            liquidity: Liquidity::Maker,
            price: Ticks(1),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        })));
        self.send(MmEvent::Report(CoreOutput::Done {
            order: OrderId(order),
            terminal: Terminal::Filled,
        }));
    }
}

fn price(c: &OrderCommand) -> (Side, u128) {
    match c {
        OrderCommand::New(o) => match o.kind {
            OrderKind::Limit { price, .. } => (o.side, price.0),
            OrderKind::Market => (o.side, 0),
        },
        OrderCommand::Replace(r) => (Side::Buy, r.price.0),
        OrderCommand::Cancel(_) | OrderCommand::MassCancel(_) => (Side::Buy, 0),
    }
}

#[test]
fn it_is_cross_platform() {
    assert_eq!(run().mm.descriptor().tier, Tier::CrossPlatform);
}

#[test]
fn it_quotes_both_sides_around_the_mark_and_requotes_on_moves() {
    let mut r = run();
    let first = r.mark("100");
    assert_eq!(
        first.iter().map(price).collect::<Vec<_>>(),
        [(Side::Buy, 9_900), (Side::Sell, 10_100)]
    );
    assert!(
        r.mark("100").is_empty(),
        "unacknowledged quotes are not resent"
    );
    r.accept(1, 1, 9_900);
    r.accept(2, 2, 10_100);
    assert!(r.mark("100").is_empty());
    let moved = r.mark("101");
    assert_eq!(moved.len(), 2);
    assert!(moved.iter().all(|c| matches!(c, OrderCommand::Replace(_))));
}

#[test]
fn inventory_skews_quotes_and_the_limit_stops_a_side() {
    let mut r = run();
    r.mark("100");
    r.accept(1, 1, 9_900);
    r.accept(2, 2, 10_100);
    r.fill(1, Side::Buy, 2);
    // Long 2 of 4: skew 0.005, so bid 98.5 (new) and ask 100.5 (replace).
    let after: Vec<_> = r.mark("100").iter().map(price).collect();
    assert_eq!(after, [(Side::Buy, 9_850), (Side::Buy, 10_050)]);
    r.accept(3, 3, 9_850);
    r.fill(3, Side::Buy, 2);
    assert_eq!(r.mm.position(I), 4);
    let at_limit = r.mark("100");
    assert!(
        at_limit
            .iter()
            .all(|c| !matches!(c, OrderCommand::New(o) if o.side == Side::Buy))
    );
}

/// The same events give the same commands on both targets.
#[test]
fn golden_commands() {
    let mut r = run();
    let mut got = Vec::new();
    for (n, mark) in ["100", "100.37", "99.995", "250.123456"]
        .into_iter()
        .enumerate()
    {
        let sent = r.mark(mark);
        got.extend(sent.iter().map(price));
        // The venue confirms each replace at its new shape.
        for c in &sent {
            if let OrderCommand::Replace(rep) = c {
                r.send(MmEvent::Report(CoreOutput::Replaced {
                    order: rep.order,
                    owner: rep.owner,
                    price: rep.price,
                    qty: rep.qty,
                }));
            }
        }
        if n == 0 {
            r.accept(1, 1, 9_900);
            r.accept(2, 2, 10_100);
        }
    }
    assert_eq!(got, GOLDEN);
}

/// Replaces carry no side here, so they read as `Buy`. On a rise the ask
/// moves before the bid.
const GOLDEN: [(Side, u128); 8] = [
    (Side::Buy, 9_900),
    (Side::Sell, 10_100),
    (Side::Buy, 10_138),
    (Side::Buy, 9_936),
    (Side::Buy, 9_899),
    (Side::Buy, 10_100),
    (Side::Buy, 25_263),
    (Side::Buy, 24_762),
];

/// A refused replace leaves the confirmed price, and the next mark retries.
#[test]
fn a_rejected_replace_is_retried_and_a_confirmed_one_is_kept() {
    let mut r = run();
    r.mark("100");
    r.accept(1, 1, 9_900);
    r.accept(2, 2, 10_100);
    assert_eq!(r.mark("101").len(), 2);
    assert!(
        r.mark("102").is_empty(),
        "nothing new while the replaces are in flight"
    );
    for order in [1, 2] {
        r.send(MmEvent::Report(CoreOutput::ReplaceRejected {
            owner: Owner::Agent(AgentId(1)),
            order: OrderId(order),
            reason: xynthex_core::outputs::ReplaceReject::Admission(
                xynthex_core::outputs::AdmissionReject::RateLimited,
            ),
        }));
    }
    assert_eq!(r.mark("101").len(), 2, "the old prices are still resting");
    r.send(MmEvent::Report(CoreOutput::Replaced {
        order: OrderId(1),
        owner: Owner::Agent(AgentId(1)),
        price: Ticks(9_999),
        qty: Lots(2),
    }));
    // Order 1 is at its target of 99.99; order 2's replace is in flight.
    assert!(r.mark("101").is_empty());
}

/// XM5-11 (DES-SCEN 4 `withdraw`): a withdrawn maker cancels every resting
/// order, places nothing while withdrawn, and quotes again at its first
/// mark after it returns.
#[test]
fn a_withdrawn_maker_cancels_and_stops_until_it_returns() {
    let mut r = run();
    r.mark("100");
    r.accept(1, 1, 9_900);
    r.accept(2, 2, 10_100);
    let cancels = {
        let before = r.sink.sent.len();
        let mut api = AgentApi::new(&mut r.slot, &mut r.sink);
        r.mm.withdraw(&mut api, true);
        r.sink.sent[before..].to_vec()
    };
    assert_eq!(cancels.len(), 2);
    assert!(cancels.iter().all(|c| matches!(c, OrderCommand::Cancel(_))));
    assert!(r.mm.withdrawn());
    for order in [1, 2] {
        r.send(MmEvent::Report(CoreOutput::Done {
            order: OrderId(order),
            terminal: Terminal::Cancelled(xynthex_core::outputs::CancelReason::Requested),
        }));
    }
    assert!(r.mark("101").is_empty(), "nothing while withdrawn");
    assert_eq!(r.mm.sides(I), (false, false));
    {
        let mut api = AgentApi::new(&mut r.slot, &mut r.sink);
        r.mm.withdraw(&mut api, false);
    }
    let back: Vec<_> = r.mark("100").iter().map(price).collect();
    assert_eq!(back, [(Side::Buy, 9_900), (Side::Sell, 10_100)]);
}

/// An order still pending at the withdrawal is cancelled at its
/// acknowledgement, with no mark needed.
#[test]
fn a_pending_order_is_cancelled_at_its_answer() {
    let mut r = run();
    r.mark("100");
    {
        let mut api = AgentApi::new(&mut r.slot, &mut r.sink);
        r.mm.withdraw(&mut api, true);
    }
    let before = r.sink.sent.len();
    r.accept(1, 1, 9_900);
    r.accept(2, 2, 10_100);
    let late = r.sink.sent[before..].to_vec();
    assert_eq!(late.len(), 2);
    assert!(late.iter().all(|c| matches!(c, OrderCommand::Cancel(_))));
}
