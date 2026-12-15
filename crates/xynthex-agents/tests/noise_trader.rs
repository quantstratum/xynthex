//! The Poisson noise traders (XM3-14): the arrival process against its
//! seeded stream, the order rule, stream independence (CORE 9 item 7),
//! rejections, and the golden run on both CI targets.

use orderbook_rs::STPMode;
use uuid::Uuid;
use xynthex_agents::noise_trader::{
    B4_TRADERS, NoiseConfig, NoiseConfigError, NoiseEvent, NoiseHalt, NoiseTrader, population,
};
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CoreOutput, RejectReason};
use xynthex_core::router::Router;
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey, fnv1a_64};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, Seq, SimDuration, SimTime, Ticks,
};

const SEED: u64 = 314;
const SECOND: u64 = 1_000_000_000;
const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const THIN: InstrumentId = InstrumentId(2);
/// The resting side of the golden venue.
const MAKER: u32 = 900;

/// A sink at one instant that records what is sent.
struct Sink {
    now: SimTime,
    queue: EventQueue<(), AgentArrival, ()>,
    sent: Vec<(SimTime, AgentArrival)>,
}

impl Sink {
    fn at(now: SimTime) -> Self {
        Self {
            now,
            queue: EventQueue::new(),
            sent: Vec::new(),
        }
    }
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        self.now
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push((t, a));
        self.queue.push_arrival(t, a)
    }
}

/// Three linear books and the core.
struct Venue {
    ex: Exchange<AdmitAll>,
    setter: BookClockSetter,
    seq: u64,
}

fn spec(id: u32, underlying: &str, kind: InstrumentKind) -> xynthex_types::ValidatedSpec {
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
        symbol: String::new(),
        kind,
        underlying: AssetCode::new(underlying).unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: Decimal::new(1, 2),
        lot: Decimal::new(1, 3),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: None,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

impl Venue {
    /// Empty books: every market order is rejected.
    fn empty() -> Self {
        let (clock, setter) = SimBookClock::pair();
        let mut router = Router::new(clock, Uuid::from_u128(14), true);
        for (id, underlying, kind) in [
            (0, "XYZ", InstrumentKind::Spot),
            (1, "XYZ", InstrumentKind::Perpetual),
            (2, "THIN", InstrumentKind::Perpetual),
        ] {
            router
                .list(spec(id, underlying, kind), Ticks(50), STPMode::None)
                .unwrap();
        }
        Self {
            ex: Exchange::new(router, AdmitAll),
            setter,
            seq: 0,
        }
    }

    /// The golden books: five levels a side on the spot and the perpetual,
    /// and asks only on the thin book, so sells there are rejected, and so
    /// are buys once its 30 lots are gone.
    fn golden() -> Self {
        let mut venue = Self::empty();
        let mut cl = 0;
        let mut rest = |venue: &mut Self, instrument, side, price: u128, qty| {
            cl += 1;
            let outputs = venue.apply(
                SimTime(0),
                OrderCommand::New(NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: Owner::Agent(AgentId(MAKER)),
                    account: AccountId(MAKER),
                    cl_ord_id: ClOrdId(cl),
                    instrument,
                    side,
                    qty: Lots(qty),
                    kind: OrderKind::Limit {
                        price: Ticks(price),
                        tif: Tif::Gtc,
                    },
                }),
            );
            assert!(matches!(outputs[0], CoreOutput::Accepted { .. }));
        };
        for instrument in [SPOT, PERP] {
            for level in 0..5 {
                rest(&mut venue, instrument, Side::Buy, 9_990 - level, 400);
                rest(&mut venue, instrument, Side::Sell, 10_010 + level, 400);
            }
        }
        rest(&mut venue, THIN, Side::Sell, 10_010, 30);
        venue
    }

    fn apply(&mut self, t: SimTime, command: OrderCommand) -> Vec<CoreOutput> {
        self.seq += 1;
        self.setter.set(t).unwrap();
        self.ex.apply(Seq(self.seq), t, &CoreInput::Order(command))
    }
}

/// Traders, each with its slot, and optionally the core they trade on.
struct Lab {
    traders: Vec<(NoiseTrader, AgentSlot)>,
    venue: Option<Venue>,
    /// Every command, in send order, with its arrival time.
    log: Vec<(SimTime, AgentArrival)>,
    /// Every core output of those commands.
    outputs: Vec<CoreOutput>,
}

impl Lab {
    /// Starts `traders` at time 0, with a fixed inbound latency of 1 ns.
    fn start(traders: Vec<NoiseTrader>, venue: Option<Venue>) -> Self {
        let traders = traders
            .into_iter()
            .map(|mut trader| {
                let id = trader.agent();
                let mut slot =
                    AgentSlot::new(id, AccountId(id.0), trader.descriptor(), SimDuration(1));
                let mut sink = Sink::at(SimTime(0));
                trader.on_start(&mut AgentApi::new(&mut slot, &mut sink));
                assert!(sink.sent.is_empty());
                (trader, slot)
            })
            .collect();
        Self {
            traders,
            venue,
            log: Vec::new(),
            outputs: Vec::new(),
        }
    }

    fn event(&mut self, index: usize, now: SimTime, event: &NoiseEvent) {
        let (trader, slot) = &mut self.traders[index];
        let mut sink = Sink::at(now);
        trader.on_event(&mut AgentApi::new(slot, &mut sink), event);
        for (t, arrival) in sink.sent {
            self.log.push((t, arrival));
            if let Some(venue) = &mut self.venue {
                for output in venue.apply(t, arrival.command) {
                    self.outputs.push(output.clone());
                    let (trader, slot) = &mut self.traders[index];
                    let mut sink = Sink::at(t);
                    trader.on_event(
                        &mut AgentApi::new(slot, &mut sink),
                        &NoiseEvent::Report(output),
                    );
                    assert!(sink.sent.is_empty(), "a report sends nothing");
                }
            }
        }
    }

    /// Wakes each trader at each of its arrivals up to `end`, in time
    /// order, ties by agent id: what a host with exact timers does.
    fn run_until(&mut self, end: SimTime) {
        loop {
            let next = self
                .traders
                .iter()
                .enumerate()
                .filter_map(|(i, (trader, _))| Some((trader.next_arrival()?, trader.agent(), i)))
                .min();
            match next {
                Some((at, _, index)) if at <= end => self.event(index, at, &NoiseEvent::Wake),
                _ => break,
            }
        }
        // Woken exactly at each arrival: nothing is late.
        for (trader, _) in &self.traders {
            assert_eq!(trader.late(), 0, "{:?}", trader.agent());
        }
    }

    /// The commands of one agent, with their arrival times.
    fn of(&self, agent: AgentId) -> Vec<(SimTime, OrderCommand)> {
        self.log
            .iter()
            .filter(|(_, a)| a.agent == agent)
            .map(|(t, a)| (*t, a.command))
            .collect()
    }
}

fn config() -> NoiseConfig {
    NoiseConfig::new([SPOT, PERP, THIN])
}

fn trader(agent: u32) -> NoiseTrader {
    NoiseTrader::new(SEED, AgentId(agent), config()).unwrap()
}

fn order(command: &OrderCommand) -> &NewOrder {
    match command {
        OrderCommand::New(order) => order,
        other => panic!("a noise trader sends only new orders, got {other:?}"),
    }
}

/// A canonical encoding of the commands, for the golden hash.
fn encode(log: &[(SimTime, AgentArrival)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (t, arrival) in log {
        let o = order(&arrival.command);
        assert_eq!(o.kind, OrderKind::Market);
        assert_eq!(o.owner, Owner::Agent(arrival.agent));
        bytes.extend(t.0.to_le_bytes());
        bytes.extend(arrival.agent.0.to_le_bytes());
        bytes.extend(o.cl_ord_id.0.to_le_bytes());
        bytes.extend(o.instrument.0.to_le_bytes());
        bytes.push(match o.side {
            Side::Buy => 0,
            Side::Sell => 1,
        });
        bytes.extend(o.qty.0.to_le_bytes());
    }
    bytes
}

/// The arrivals of one trader are the gaps of its `AGENT` stream: one gap
/// at the start, then three order draws and one gap per arrival. The count
/// over 1 000 s at one order per second is an exact value of the seed.
#[test]
fn arrivals_are_the_exponential_gaps_of_the_agent_stream() {
    let end = SimTime(1_000 * SECOND);
    let mut lab = Lab::start(vec![trader(7)], None);
    lab.run_until(end);

    let mut stream = Stream::new(SEED, StreamKey::new(Domain::AGENT, 7, 0));
    let mut expected = Vec::new();
    let mut at = exponential_ns(&mut stream, SECOND).unwrap();
    while at <= end.0 {
        // The arrival is sent at `at` and arrives 1 ns later.
        expected.push(SimTime(at + 1));
        for _ in 0..3 {
            stream.next_u64();
        }
        at += exponential_ns(&mut stream, SECOND).unwrap();
    }
    let got: Vec<SimTime> = lab.log.iter().map(|(t, _)| *t).collect();
    assert_eq!(got, expected);
    assert_eq!(lab.traders[0].0.next_arrival(), Some(SimTime(at)));

    assert_eq!(got.len(), ARRIVALS_IN_1000_S);
    assert_eq!(lab.traders[0].0.sent(), ARRIVALS_IN_1000_S as u64);
    assert_eq!(got[..4], FIRST_ARRIVALS.map(SimTime));
    // Client order ids count the arrivals.
    let ids: Vec<u64> = lab
        .log
        .iter()
        .map(|(_, a)| order(&a.command).cl_ord_id.0)
        .collect();
    assert_eq!(ids, (1..=ARRIVALS_IN_1000_S as u64).collect::<Vec<_>>());
}

/// Arrivals of agent 7 under [`SEED`] in 1 000 s at a mean gap of 1 s.
const ARRIVALS_IN_1000_S: usize = 1_014;
/// Its first four arrival times at the core, in ns.
const FIRST_ARRIVALS: [u64; 4] = [1_185_707_054, 1_903_884_982, 2_972_259_111, 3_054_426_551];

/// The gaps scale with the mean, so the same stream at ten times the rate
/// has the same number of arrivals in a tenth of the time.
#[test]
fn the_rate_scales_the_arrivals() {
    let mut fast = config();
    fast.mean_gap = SimDuration(SECOND / 10);
    let mut lab = Lab::start(
        vec![NoiseTrader::new(SEED, AgentId(7), fast).unwrap()],
        None,
    );
    lab.run_until(SimTime(100 * SECOND));
    assert_eq!(lab.log.len(), ARRIVALS_IN_1000_S);
    lab.run_until(SimTime(200 * SECOND));
    assert_eq!(lab.log.len(), ARRIVALS_IN_200_S_AT_10_HZ);
}

/// Arrivals of agent 7 under [`SEED`] in 200 s at a mean gap of 100 ms.
const ARRIVALS_IN_200_S_AT_10_HZ: usize = 1_946;

/// Instrument, side and size follow the declared rule.
#[test]
fn orders_follow_the_declared_rule() {
    let mut lab = Lab::start(vec![trader(7)], None);
    lab.run_until(SimTime(1_000 * SECOND));
    let mut by_instrument = [0_usize; 3];
    let mut buys = 0_usize;
    let mut by_size = [0_usize; 11];
    for (_, arrival) in &lab.log {
        let o = order(&arrival.command);
        assert_eq!(o.kind, OrderKind::Market);
        assert_eq!(o.account, AccountId(7));
        by_instrument[o.instrument.0 as usize] += 1;
        buys += usize::from(o.side == Side::Buy);
        by_size[usize::try_from(o.qty.0).unwrap()] += 1;
    }
    assert_eq!(by_size[0], 0);
    assert_eq!(by_instrument, BY_INSTRUMENT);
    assert_eq!(buys, BUYS);
    assert_eq!(by_size, BY_SIZE);

    // The edges of the side rule, and a single size.
    for (per_mille, side) in [(0, Side::Sell), (1000, Side::Buy)] {
        let mut one_sided = NoiseConfig::new([PERP]);
        one_sided.buy_per_mille = per_mille;
        one_sided.min_lots = Lots(3);
        one_sided.max_lots = Lots(3);
        let mut lab = Lab::start(
            vec![NoiseTrader::new(SEED, AgentId(7), one_sided).unwrap()],
            None,
        );
        lab.run_until(SimTime(100 * SECOND));
        assert!(!lab.log.is_empty());
        for (_, arrival) in &lab.log {
            let o = order(&arrival.command);
            assert_eq!((o.instrument, o.side, o.qty), (PERP, side, Lots(3)));
        }
    }
}

/// Orders of agent 7 in 1 000 s per instrument, buys, and per size.
const BY_INSTRUMENT: [usize; 3] = [336, 339, 339];
const BUYS: usize = 511;
const BY_SIZE: [usize; 11] = [0, 100, 101, 100, 103, 116, 100, 90, 111, 86, 107];

/// CORE 9 item 7 on the agents: a run with traders {1, 2, 3} and a run
/// with {1, 3}, both on the venue, so the books and the reports differ.
/// The commands of 1 and 3 are identical, times and client ids included.
#[test]
fn removing_a_trader_leaves_the_others_unchanged() {
    let end = SimTime(300 * SECOND);
    let mut all = Lab::start(vec![trader(1), trader(2), trader(3)], Some(Venue::golden()));
    all.run_until(end);
    let mut without = Lab::start(vec![trader(1), trader(3)], Some(Venue::golden()));
    without.run_until(end);

    assert!(!all.of(AgentId(2)).is_empty());
    assert!(without.of(AgentId(2)).is_empty());
    for agent in [AgentId(1), AgentId(3)] {
        assert!(!all.of(agent).is_empty());
        assert_eq!(all.of(agent), without.of(agent), "{agent:?}");
    }
    // The venue did answer differently: the property is not vacuous.
    assert_ne!(all.outputs.len(), without.outputs.len());
}

/// The same property at the size of benchmark B4: 50 traders, then the
/// same run without one of them and with one more.
#[test]
fn the_b4_population_has_independent_streams() {
    let end = SimTime(60 * SECOND);
    let first = AgentId(100);
    let full = population(SEED, first, B4_TRADERS, &config()).unwrap();
    assert_eq!(full.len(), 50);
    let mut fewer = full.clone();
    let removed = fewer.remove(17).agent();
    let more = population(SEED, first, B4_TRADERS + 1, &config()).unwrap();

    let mut full = Lab::start(full, None);
    full.run_until(end);
    let mut fewer = Lab::start(fewer, None);
    fewer.run_until(end);
    let mut more = Lab::start(more, None);
    more.run_until(end);

    let mut first_orders = Vec::new();
    for n in 0..B4_TRADERS {
        let agent = AgentId(first.0 + n);
        let commands = full.of(agent);
        assert!(!commands.is_empty(), "{agent:?} trades");
        assert_eq!(commands, more.of(agent), "{agent:?} with one more");
        if agent != removed {
            assert_eq!(commands, fewer.of(agent), "{agent:?} with one fewer");
        }
        first_orders.push(commands[0]);
    }
    assert!(fewer.of(removed).is_empty());
    // No two traders share a stream: their first orders differ.
    first_orders.sort_by_key(|(t, _)| *t);
    first_orders.dedup_by_key(|(t, _)| *t);
    assert_eq!(first_orders.len(), 50);
}

/// A rejected order is counted, and the trader keeps its arrivals: on
/// empty books every market order is rejected, and the commands are those
/// of a run with no venue at all.
#[test]
fn a_trader_keeps_going_after_rejections() {
    let end = SimTime(100 * SECOND);
    let mut rejected = Lab::start(vec![trader(7)], Some(Venue::empty()));
    rejected.run_until(end);
    let mut alone = Lab::start(vec![trader(7)], None);
    alone.run_until(end);

    let sent = rejected.traders[0].0.sent();
    assert!(sent > 50);
    assert_eq!(rejected.outputs.len() as u64, sent);
    for output in &rejected.outputs {
        assert!(
            matches!(
                output,
                CoreOutput::Rejected {
                    reason: RejectReason::NoOppositePrice,
                    ..
                }
            ),
            "{output:?}"
        );
    }
    assert_eq!(rejected.traders[0].0.rejected(), sent);
    assert_eq!(rejected.traders[0].0.halt(), None);
    assert_eq!(rejected.log, alone.log);
    assert_eq!(alone.traders[0].0.rejected(), 0);

    // Another agent's rejection is not counted.
    let before = rejected.traders[0].0.rejected();
    rejected.event(
        0,
        end,
        &NoiseEvent::Report(CoreOutput::Rejected {
            owner: Owner::Agent(AgentId(8)),
            cl_ord_id: ClOrdId(1),
            reason: RejectReason::NotActive,
        }),
    );
    assert_eq!(rejected.traders[0].0.rejected(), before);
}

/// A host that wakes the traders late sends the same orders, in the same
/// order per trader, at later times, and the traders count them as late.
#[test]
fn late_wakeups_send_the_same_orders() {
    let end = 100 * SECOND;
    let mut exact = Lab::start(vec![trader(1), trader(2)], None);
    exact.run_until(SimTime(end));
    let mut coarse = Lab::start(vec![trader(1), trader(2)], None);
    for step in 1..=10 {
        for index in 0..2 {
            coarse.event(index, SimTime(step * end / 10), &NoiseEvent::Wake);
        }
    }
    for agent in [AgentId(1), AgentId(2)] {
        let orders = |lab: &Lab| -> Vec<OrderCommand> {
            lab.of(agent).into_iter().map(|(_, c)| c).collect()
        };
        assert!(!orders(&exact).is_empty());
        assert_eq!(orders(&exact), orders(&coarse));
    }
    for ((on_time, _), (late, _)) in exact.traders.iter().zip(&coarse.traders) {
        assert_eq!(on_time.late(), 0);
        // No arrival falls exactly on a coarse wakeup: every order is late.
        assert!(late.sent() > 0);
        assert_eq!(late.late(), late.sent());
    }
    // A wakeup before the next arrival sends nothing.
    let sent = coarse.log.len();
    let late = coarse.traders[0].0.late();
    coarse.event(0, SimTime(end), &NoiseEvent::Wake);
    assert_eq!(coarse.log.len(), sent);
    assert_eq!(coarse.traders[0].0.late(), late);
}

/// The golden run: five traders on three instruments for 120 s on the
/// venue. Their commands and the core's answers have the stored hashes on
/// both CI targets (`make ci` runs this test on each).
#[test]
fn golden_run() {
    let traders = population(SEED, AgentId(1), 5, &config()).unwrap();
    let mut lab = Lab::start(traders, Some(Venue::golden()));
    lab.run_until(SimTime(120 * SECOND));

    let head: Vec<(u64, u32, u32, Side, u64)> = lab.log[..6]
        .iter()
        .map(|(t, a)| {
            let o = order(&a.command);
            (t.0, a.agent.0, o.instrument.0, o.side, o.qty.0)
        })
        .collect();
    assert_eq!(head, GOLDEN_HEAD);

    let mut accepted = 0_u64;
    let mut rejected = 0_u64;
    let mut taker_lots = 0_u64;
    let mut answers = Vec::new();
    for output in &lab.outputs {
        match output {
            CoreOutput::Accepted { order, limit, .. } => {
                accepted += 1;
                answers.push(1);
                answers.extend(order.0.to_le_bytes());
                answers.extend(limit.0.to_le_bytes());
            }
            CoreOutput::Rejected { cl_ord_id, .. } => {
                rejected += 1;
                answers.push(2);
                answers.extend(cl_ord_id.0.to_le_bytes());
            }
            CoreOutput::Fill(fill) if fill.account != AccountId(MAKER) => {
                taker_lots += fill.qty.0;
                answers.push(3);
                answers.extend(fill.account.0.to_le_bytes());
                answers.extend(fill.price.0.to_le_bytes());
                answers.extend(fill.qty.0.to_le_bytes());
            }
            _ => {}
        }
    }
    let seen: u64 = lab.traders.iter().map(|(t, _)| t.rejected()).sum();
    assert_eq!(seen, rejected);
    assert_eq!(
        (
            lab.log.len(),
            accepted,
            rejected,
            taker_lots,
            fnv1a_64(&encode(&lab.log)),
            fnv1a_64(&answers),
        ),
        GOLDEN
    );
    for (trader, _) in &lab.traders {
        assert_eq!(trader.descriptor().tier, Tier::CrossPlatform);
        assert_eq!(trader.halt(), None);
        assert_eq!(trader.late(), 0);
    }
}

/// The first six commands: arrival ns, agent, instrument, side, lots.
const GOLDEN_HEAD: [(u64, u32, u32, Side, u64); 6] = [
    (100_333_775, 1, 2, Side::Buy, 5),
    (107_727_625, 3, 1, Side::Buy, 7),
    (704_453_197, 2, 2, Side::Buy, 9),
    (790_037_341, 3, 0, Side::Sell, 7),
    (1_443_069_718, 5, 0, Side::Sell, 7),
    (1_514_745_840, 4, 1, Side::Buy, 5),
];
/// Commands, accepted, rejected, lots taken, and the two hashes.
const GOLDEN: (usize, u64, u64, u64, u64, u64) = (
    609,
    408,
    201,
    2_236,
    3_542_609_560_265_623_759,
    717_614_792_900_124_215,
);

#[test]
fn invalid_configs_are_typed_errors() {
    let check = |edit: fn(&mut NoiseConfig), error: NoiseConfigError| {
        let mut c = config();
        edit(&mut c);
        assert_eq!(c.validate(), Err(error));
        assert_eq!(
            NoiseTrader::new(SEED, AgentId(1), c.clone()).err(),
            Some(error)
        );
        assert_eq!(population(SEED, AgentId(1), 2, &c).err(), Some(error));
    };
    check(|c| c.instruments.clear(), NoiseConfigError::NoInstruments);
    check(
        |c| c.mean_gap = SimDuration(0),
        NoiseConfigError::MeanGap(SimDuration(0)),
    );
    check(
        |c| c.mean_gap = SimDuration(1 << 53),
        NoiseConfigError::MeanGap(SimDuration(1 << 53)),
    );
    check(
        |c| c.buy_per_mille = 1001,
        NoiseConfigError::BuyPerMille(1001),
    );
    check(
        |c| c.min_lots = Lots(0),
        NoiseConfigError::Lots {
            min: Lots(0),
            max: Lots(10),
        },
    );
    check(
        |c| c.max_lots = Lots(0),
        NoiseConfigError::Lots {
            min: Lots(1),
            max: Lots(0),
        },
    );
    assert_eq!(config().validate(), Ok(()));
    let mut widest = config();
    widest.mean_gap = SimDuration((1 << 53) - 1);
    widest.max_lots = Lots(u64::MAX);
    assert_eq!(widest.validate(), Ok(()));
    assert_eq!(
        population(SEED, AgentId(u32::MAX), 2, &config()).err(),
        Some(NoiseConfigError::AgentIds {
            first: AgentId(u32::MAX),
            count: 2
        })
    );
    assert_eq!(config().mean_gap, SimDuration(SECOND));
    assert_eq!(
        (config().buy_per_mille, config().min_lots, config().max_lots),
        (500, Lots(1), Lots(10))
    );
}

/// A trader started at the end of simulated time halts and sends nothing.
#[test]
fn the_end_of_time_halts_the_trader() {
    let mut t = trader(1);
    assert_eq!(t.next_arrival(), None);
    let mut slot = AgentSlot::new(AgentId(1), AccountId(1), t.descriptor(), SimDuration(1));
    let mut sink = Sink::at(SimTime(u64::MAX));
    t.on_start(&mut AgentApi::new(&mut slot, &mut sink));
    assert_eq!(t.halt(), Some(NoiseHalt::EndOfTime));
    assert_eq!(t.next_arrival(), None);
    t.on_event(&mut AgentApi::new(&mut slot, &mut sink), &NoiseEvent::Wake);
    assert!(sink.sent.is_empty());
    assert_eq!(t.sent(), 0);
}

/// XM5-11 (DES-SCEN 4 `focus`): a focus window changes the terms of the
/// arrivals due in it only. The arrival instants, and every order before
/// and after the window, are those of the trader without it: the draws are
/// the same in number and order.
#[test]
fn a_focus_window_changes_only_the_orders_inside_it() {
    let end = SimTime(60 * SECOND);
    let (from, to) = (SimTime(10 * SECOND), SimTime(30 * SECOND));
    let mut focus = NoiseConfig::new([THIN]);
    focus.buy_per_mille = 1000;
    focus.max_lots = Lots(1);
    let focused = trader(7).with_focus(vec![(from, to)], focus).unwrap();
    let mut plain = Lab::start(vec![trader(7)], None);
    let mut windowed = Lab::start(vec![focused], None);
    plain.run_until(end);
    windowed.run_until(end);
    let (p, w) = (plain.of(AgentId(7)), windowed.of(AgentId(7)));
    assert_eq!(p.len(), w.len());
    let mut inside = 0;
    for ((tp, cp), (tw, cw)) in p.iter().zip(&w) {
        assert_eq!(tp, tw);
        // Sent at its due instant, it arrives 1 ns later.
        let due = SimTime(tw.0 - 1);
        if from <= due && due < to {
            inside += 1;
            let o = order(cw);
            assert_eq!((o.instrument, o.side, o.qty), (THIN, Side::Buy, Lots(1)));
        } else {
            assert_eq!(cp, cw);
        }
    }
    assert!(inside > 5, "{inside}");
}

/// Empty, unordered or overlapping windows are refused.
#[test]
fn bad_focus_windows_are_refused() {
    let s = |n: u64| SimTime(n * SECOND);
    for windows in [
        vec![(s(2), s(2))],
        vec![(s(3), s(2))],
        vec![(s(1), s(3)), (s(2), s(4))],
        vec![(s(4), s(5)), (s(1), s(2))],
        vec![(s(1), s(2)), (s(2), s(3))],
    ] {
        assert!(matches!(
            trader(7).with_focus(windows, config()),
            Err(NoiseConfigError::Windows)
        ));
    }
}
