//! The live market's new takers (feat/takers): the momentum and mean
//! reverting signal takers and the limit order taker. Their decisions on
//! given prices and tops, their bounds (in flight order, cooldown,
//! position, outstanding orders, the price band), the timeout cancels,
//! and the limit taker's arrivals against its seeded stream.

use xynthex_agents::arbitrageur::BookTop;
use xynthex_agents::limit_taker::{LimitConfig, LimitConfigError, LimitEvent, LimitTaker};
use xynthex_agents::signal_taker::{
    Signal, SignalConfig, SignalConfigError, SignalEvent, SignalTaker,
};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CancelReason, CoreOutput, Fill, Liquidity, Terminal};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_types::{
    AccountId, AgentId, ClOrdId, Decimal, ExecId, InstrumentId, Lots, OrderId, Seq, SimDuration,
    SimTime, Ticks, TradeId,
};

const SEED: u64 = 271;
const SEC: u64 = 1_000_000_000;
const PERP: InstrumentId = InstrumentId(6);
const ME: AgentId = AgentId(4_001);

/// A sink at one instant that records what is sent.
struct Sink {
    now: SimTime,
    queue: EventQueue<(), AgentArrival, ()>,
    sent: Vec<AgentArrival>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        self.now
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push(a);
        self.queue.push_arrival(t, a)
    }
}

/// An agent with its slot, driven at chosen instants.
struct Host<A> {
    agent: A,
    slot: AgentSlot,
}

impl<A> Host<A> {
    fn send<E>(&mut self, now: SimTime, event: &E) -> Vec<AgentArrival>
    where
        A: Agent<E>,
    {
        let mut sink = Sink {
            now,
            queue: EventQueue::new(),
            sent: Vec::new(),
        };
        self.agent
            .on_event(&mut AgentApi::new(&mut self.slot, &mut sink), event);
        sink.sent
    }

    fn start<E>(&mut self, now: SimTime) -> Vec<AgentArrival>
    where
        A: Agent<E>,
    {
        let mut sink = Sink {
            now,
            queue: EventQueue::new(),
            sent: Vec::new(),
        };
        self.agent
            .on_start(&mut AgentApi::new(&mut self.slot, &mut sink));
        sink.sent
    }
}

fn host<A, E>(agent: A) -> Host<A>
where
    A: Agent<E>,
{
    let slot = AgentSlot::new(ME, AccountId(ME.0), agent.descriptor(), SimDuration(1));
    Host { agent, slot }
}

fn at(s: u64) -> SimTime {
    SimTime(s * SEC)
}

/// The new order of an arrival: side, lots, kind.
fn new_order(a: &AgentArrival) -> (Side, u64, OrderKind, ClOrdId) {
    match a.command {
        OrderCommand::New(o) => (o.side, o.qty.0, o.kind, o.cl_ord_id),
        other => panic!("not a new order: {other:?}"),
    }
}

fn accepted(order: u64, cl: ClOrdId) -> CoreOutput {
    CoreOutput::Accepted {
        order: OrderId(order),
        owner: Owner::Agent(ME),
        cl_ord_id: cl,
        instrument: PERP,
        limit: Ticks(100_000),
        side: xynthex_core::orders::Side::Buy,
        qty: xynthex_types::Lots(1),
        display: None,
    }
}

fn fill(order: u64, side: Side, qty: u64) -> CoreOutput {
    CoreOutput::Fill(Fill {
        exec: ExecId {
            seq: Seq(order),
            index: 0,
        },
        trade: TradeId(order),
        order: OrderId(order),
        account: AccountId(ME.0),
        instrument: PERP,
        side,
        liquidity: Liquidity::Taker,
        price: Ticks(100_000),
        qty: Lots(qty),
        leaves: Lots(0),
        fee: 0,
        leg: None,
    })
}

fn done(order: u64) -> CoreOutput {
    CoreOutput::Done {
        order: OrderId(order),
        terminal: Terminal::Filled,
    }
}

fn signal(signal: Signal) -> SignalConfig {
    SignalConfig {
        signal,
        instrument: PERP,
        lookback: 3,
        threshold_bps: 10,
        cooldown: SimDuration(5 * SEC),
        min_lots: Lots(2),
        max_lots: Lots(2),
        max_position: 5,
    }
}

fn price(p: i64) -> SignalEvent {
    SignalEvent::Price(Decimal::new(p, 2))
}

/// Momentum: nothing before lookback + 1 samples or inside the threshold;
/// a buy after a rise of at least 10 bps over 3 samples, a sell after a
/// fall.
#[test]
fn momentum_buys_after_a_rise_and_sells_after_a_fall() {
    let mut h = host(SignalTaker::new(SEED, ME, signal(Signal::Momentum)).unwrap());
    // 1000.00, 1000.50, 1000.90: three samples, no decision yet.
    for (s, p) in [(1, 100_000), (2, 100_050), (3, 100_090)] {
        assert!(h.send(at(s), &price(p)).is_empty());
    }
    // 1001.00 is 10 bps above 1000.00, three samples back: a buy.
    let out = h.send(at(4), &price(100_100));
    assert_eq!(out.len(), 1);
    let (side, qty, kind, cl) = new_order(&out[0]);
    assert_eq!((side, qty, kind), (Side::Buy, 2, OrderKind::Market));
    assert!(h.agent.in_flight());
    // In flight: no second order, whatever the signal.
    assert!(h.send(at(5), &price(100_300)).is_empty());
    h.send(at(5), &SignalEvent::Report(accepted(1, cl)));
    h.send(at(5), &SignalEvent::Report(fill(1, Side::Buy, 2)));
    h.send(at(5), &SignalEvent::Report(done(1)));
    assert_eq!(h.agent.position(), 2);
    assert!(!h.agent.in_flight());
    // Inside the cooldown (5 s from 4 s): nothing.
    assert!(h.send(at(6), &price(100_500)).is_empty());
    // A fall of more than 10 bps over three samples: a sell.
    let mut h = host(SignalTaker::new(SEED, ME, signal(Signal::Momentum)).unwrap());
    for (s, p) in [(1, 100_500), (2, 100_400), (3, 100_300)] {
        assert!(h.send(at(s), &price(p)).is_empty());
    }
    let out = h.send(at(4), &price(100_000));
    assert_eq!(new_order(&out[0]).0, Side::Sell);
}

/// Mean reversion fades the move: a sell above the moving average, a buy
/// below it.
#[test]
fn mean_reversion_fades_moves_away_from_the_average() {
    let mut h = host(SignalTaker::new(SEED, ME, signal(Signal::MeanReversion)).unwrap());
    for (s, p) in [(1, 100_000), (2, 100_000), (3, 100_000)] {
        assert!(h.send(at(s), &price(p)).is_empty());
    }
    // The mean of the last three (1000, 1000, 1003) is 1001; 1003 is about
    // 20 bps above it: a sell.
    let out = h.send(at(4), &price(100_300));
    assert_eq!(new_order(&out[0]).0, Side::Sell);
    assert_eq!(h.agent.decision(), Some(Side::Sell));
    let mut down = host(SignalTaker::new(SEED, ME, signal(Signal::MeanReversion)).unwrap());
    for s in 1..=3 {
        down.send(at(s), &price(100_000));
    }
    let out = down.send(at(4), &price(99_700));
    assert_eq!(new_order(&out[0]).0, Side::Buy);
}

/// The position bound cuts an order to the room left and sends none
/// with no room; a rejection frees the in flight slot.
#[test]
fn a_signal_taker_stays_within_its_position() {
    let mut cfg = signal(Signal::Momentum);
    cfg.cooldown = SimDuration(0);
    cfg.min_lots = Lots(3);
    cfg.max_lots = Lots(3);
    let mut h = host(SignalTaker::new(SEED, ME, cfg).unwrap());
    let mut p = 100_000;
    for s in 1..=3 {
        h.send(at(s), &price(p));
        p += 100;
    }
    let mut order = 0;
    let mut sizes = Vec::new();
    for s in 4..=8 {
        let out = h.send(at(s), &price(p));
        p += 100;
        let Some(a) = out.first() else {
            sizes.push(0);
            continue;
        };
        let (_, qty, _, cl) = new_order(a);
        sizes.push(qty);
        order += 1;
        h.send(at(s), &SignalEvent::Report(accepted(order, cl)));
        h.send(at(s), &SignalEvent::Report(fill(order, Side::Buy, qty)));
        h.send(at(s), &SignalEvent::Report(done(order)));
    }
    // 3, then 2 (the room to 5), then nothing.
    assert_eq!(sizes, vec![3, 2, 0, 0, 0]);
    assert_eq!(h.agent.position(), 5);
    assert!(h.agent.signals() >= 5);
}

#[test]
fn signal_configs_out_of_their_domain_are_refused() {
    let ok = signal(Signal::Momentum);
    for (bad, field) in [
        (SignalConfig { lookback: 0, ..ok }, "lookback"),
        (
            SignalConfig {
                threshold_bps: 0,
                ..ok
            },
            "threshold_bps",
        ),
        (
            SignalConfig {
                min_lots: Lots(3),
                ..ok
            },
            "lots",
        ),
        (
            SignalConfig {
                max_position: 1,
                ..ok
            },
            "max_position",
        ),
    ] {
        assert_eq!(bad.validate(), Err(SignalConfigError(field)));
    }
    assert!(ok.validate().is_ok());
}

fn limit() -> LimitConfig {
    LimitConfig {
        instrument: PERP,
        tick: Decimal::new(1, 2),
        mean_gap: SimDuration(SEC),
        buy_per_mille: 500,
        min_lots: Lots(1),
        max_lots: Lots(3),
        gtc_per_mille: 1_000,
        improve_ticks: 3,
        timeout: SimDuration(5 * SEC),
        max_outstanding: 2,
        max_position: 100,
        band_bps: 400,
    }
}

/// A two sided top: bid 1000.00 and ask at 1000.00 plus `spread` ticks.
fn top(spread: u128) -> BookTop {
    BookTop {
        bid: Some((Ticks(100_000), Lots(10))),
        ask: Some((Ticks(100_000 + spread), Lots(10))),
    }
}

fn wake(top: BookTop) -> LimitEvent {
    LimitEvent::Wake {
        top,
        reference: Some(Decimal::new(100_000, 2)),
    }
}

/// The arrivals are those of its own stream: one gap at the start, then
/// four draws and the next gap per arrival.
#[test]
fn the_limit_takers_arrivals_follow_its_stream() {
    let mut h = host(LimitTaker::new(SEED, ME, limit()).unwrap());
    assert!(h.start(at(0)).is_empty());
    let mut stream = Stream::new(SEED, StreamKey::new(Domain::AGENT, ME.0, 0));
    let mut due = exponential_ns(&mut stream, SEC).unwrap();
    assert_eq!(h.agent.next_arrival(), Some(SimTime(due)));
    for _ in 0..5 {
        for _ in 0..4 {
            stream.next_u64();
        }
        let out = h.send(SimTime(due), &wake(top(10)));
        assert!(out.len() <= 1);
        due += exponential_ns(&mut stream, SEC).unwrap();
        assert_eq!(h.agent.next_arrival(), Some(SimTime(due)));
        // Free the slots so the bound does not skip the next arrivals.
        if let Some(a) = out.first() {
            let (_, _, _, cl) = new_order(a);
            h.send(
                SimTime(due - 1),
                &LimitEvent::Report(CoreOutput::Rejected {
                    owner: Owner::Agent(ME),
                    cl_ord_id: cl,
                    reason: xynthex_core::outputs::RejectReason::NotActive,
                }),
            );
        }
    }
    assert_eq!(h.agent.late(), 0);
}

/// GTC orders join or improve the touch and never cross; IOC orders take
/// the touch.
#[test]
fn limit_prices_are_at_or_inside_the_spread() {
    let mut prices = Vec::new();
    for gtc in [1_000, 0] {
        let mut h = host(
            LimitTaker::new(
                SEED,
                ME,
                LimitConfig {
                    gtc_per_mille: gtc,
                    max_outstanding: 64,
                    ..limit()
                },
            )
            .unwrap(),
        );
        h.start::<LimitEvent>(at(0));
        for spread in [1_u128, 2, 10] {
            let t = h.agent.next_arrival().unwrap();
            for a in h.send(t, &wake(top(spread))) {
                let (side, _, kind, _) = new_order(&a);
                let OrderKind::Limit { price, tif } = kind else {
                    panic!("a limit order");
                };
                let (bid, ask) = (100_000, 100_000 + spread);
                if gtc == 1_000 {
                    assert_eq!(tif, Tif::Gtc);
                    match side {
                        Side::Buy => assert!(
                            price.0 >= bid && (price.0 < ask || spread == 1 && price.0 == bid)
                        ),
                        Side::Sell => assert!(
                            price.0 <= ask && (price.0 > bid || spread == 1 && price.0 == ask)
                        ),
                    }
                } else {
                    assert_eq!(tif, Tif::Ioc);
                    assert_eq!(price.0, if side == Side::Buy { ask } else { bid });
                }
                prices.push(price.0);
            }
        }
    }
    assert!(!prices.is_empty());
}

/// Nothing past the band, nothing past the outstanding bound, and a GTC
/// order is cancelled at its timeout.
#[test]
fn limit_takers_are_bounded_and_cancel_at_the_timeout() {
    // A reference far from the book: every arrival is skipped.
    let mut h = host(LimitTaker::new(SEED, ME, limit()).unwrap());
    h.start::<LimitEvent>(at(0));
    let t = h.agent.next_arrival().unwrap();
    let far = LimitEvent::Wake {
        top: top(10),
        reference: Some(Decimal::new(110_000, 2)),
    };
    assert!(h.send(t, &far).is_empty());
    assert_eq!(h.agent.counts().skipped, 1);

    // Two out at most.
    let mut h = host(LimitTaker::new(SEED, ME, limit()).unwrap());
    h.start::<LimitEvent>(at(0));
    let mut sent = Vec::new();
    for _ in 0..4 {
        let t = h.agent.next_arrival().unwrap();
        sent.extend(h.send(t, &wake(top(10))).into_iter().map(|a| (t, a)));
    }
    assert_eq!(sent.len(), 2);
    assert_eq!(h.agent.outstanding(), 2);
    assert_eq!(h.agent.counts().skipped, 2);
    // The first is accepted and rests; at its timeout the wakeup cancels it.
    let (t0, a0) = sent[0];
    let (_, _, _, cl) = new_order(&a0);
    let now = h.agent.next_arrival().unwrap();
    h.send(now, &LimitEvent::Report(accepted(77, cl)));
    let expires = SimTime(t0.0 + 5 * SEC);
    assert!(h.agent.next_wake().unwrap() <= expires);
    let out = h.send(expires, &wake(top(10)));
    assert!(
        out.iter()
            .any(|a| matches!(a.command, OrderCommand::Cancel(c) if c.order == OrderId(77)))
    );
    assert_eq!(h.agent.counts().timeouts, 1);
    h.send(
        expires,
        &LimitEvent::Report(CoreOutput::Done {
            order: OrderId(77),
            terminal: Terminal::Cancelled(CancelReason::Requested),
        }),
    );
    assert_eq!(h.agent.outstanding(), 1);
}

#[test]
fn limit_configs_out_of_their_domain_are_refused() {
    let ok = limit();
    for (bad, field) in [
        (
            LimitConfig {
                tick: Decimal::ZERO,
                ..ok
            },
            "tick",
        ),
        (
            LimitConfig {
                mean_gap: SimDuration(0),
                ..ok
            },
            "mean_gap",
        ),
        (
            LimitConfig {
                buy_per_mille: 1_001,
                ..ok
            },
            "buy_per_mille",
        ),
        (
            LimitConfig {
                min_lots: Lots(0),
                ..ok
            },
            "lots",
        ),
        (
            LimitConfig {
                gtc_per_mille: 1_001,
                ..ok
            },
            "gtc_per_mille",
        ),
        (
            LimitConfig {
                improve_ticks: 10_001,
                ..ok
            },
            "improve_ticks",
        ),
        (
            LimitConfig {
                timeout: SimDuration(0),
                ..ok
            },
            "timeout",
        ),
        (
            LimitConfig {
                max_outstanding: 0,
                ..ok
            },
            "max_outstanding",
        ),
        (
            LimitConfig {
                max_position: 2,
                ..ok
            },
            "max_position",
        ),
        (
            LimitConfig {
                band_bps: 501,
                ..ok
            },
            "band_bps",
        ),
    ] {
        assert_eq!(bad.validate(), Err(LimitConfigError(field)));
    }
    assert!(ok.validate().is_ok());
}
