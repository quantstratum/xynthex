//! The market maker of several books (ADR 0034): the delta it shares
//! between its books, the skew and the limit that read it, and its hedge:
//! size, side, band, least time, its own quotes out of the way first, and
//! the roll of the future it hedges in.

use std::collections::{BTreeMap, VecDeque};
use xynthex_agents::desk_mm::{DeskEvent, DeskMarketMaker, HedgeBook, HedgeConfig};
use xynthex_agents::linear_mm::{LinearBook, LinearMarketMaker, LinearMmConfig};
use xynthex_agents::market_maker::{Ladder, Pass};
use xynthex_agents::options_mm::{OptionsMarketMaker, OptionsMmConfig};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{
    AdlFill, CancelReason, CoreOutput, Fill, Liquidity, RejectReason, Terminal,
};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, DatedTerms, Decimal, ExecId, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, Seq, SimDuration,
    SimTime, Ticks, TradeId, ValidatedSpec,
};

const SPOT: u32 = 0;
const NEAR: u32 = 1;
const FAR: u32 = 2;
const PERP: u32 = 6;
const CALL: u32 = 10;
const PUT: u32 = 11;
const SEC: u64 = 1_000_000_000;
const DAY: u64 = 86_400;

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

/// The lots of the venue: 0.001 XYZ of spot, 0.01 of a future, 1 of the
/// perpetual, 0.1 of an option.
fn spec(id: u32, kind: InstrumentKind, expiry_s: u64) -> ValidatedSpec {
    let dated = kind.is_dated().then(|| DatedTerms {
        expiry: SimTime(expiry_s * SEC),
        listing_time: SimTime(0),
        settlement_window: SimDuration(4 * SEC),
        date_key: None,
    });
    let lot = match kind {
        InstrumentKind::Spot => d("0.001"),
        InstrumentKind::Future => d("0.01"),
        InstrumentKind::Perpetual => d("1"),
        InstrumentKind::Option { .. } => d("0.1"),
    };
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: d("0.01"),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

struct Sink {
    now: u64,
    queue: EventQueue<(), AgentArrival, ()>,
    sent: VecDeque<OrderCommand>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        SimTime(self.now)
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push_back(a.command);
        self.queue.push_arrival(t, a)
    }
}

#[derive(Debug, Clone, Copy)]
struct Resting {
    instrument: u32,
    side: Side,
    price: u128,
    qty: u64,
}

/// A desk and a venue of its orders alone: quotes rest, a hedge fills whole
/// at once unless `fills` is off.
struct Run {
    desk: DeskMarketMaker,
    slot: AgentSlot,
    sink: Sink,
    next: u64,
    rests: BTreeMap<u64, Resting>,
    /// Every hedge the venue got: instrument, side, lots and price.
    hedges: Vec<(u32, Side, u64, u128)>,
    fills: bool,
    /// The price the venue fills at, in ticks: the mark.
    price: u128,
}

fn linear(book: LinearBook, limit: u64) -> LinearMarketMaker {
    LinearMarketMaker::new(LinearMmConfig {
        book,
        size: Lots(1),
        half_spread: d("0.001"),
        skew: d("0.001"),
        limit,
    })
    .with_ladder(Ladder {
        levels: 2,
        step: 10,
    })
    .with_refill(true)
}

fn options() -> OptionsMarketMaker {
    OptionsMarketMaker::new(OptionsMmConfig {
        size: Lots(1),
        half_spread: d("0.05"),
        skew: d("0.05"),
        limit: 100,
        requote_move: d("0.001"),
        requote_interval: SimDuration(SEC),
        floor_ticks: 1,
    })
    .with_passes(true)
}

const fn hedge(book: HedgeBook, band: Decimal) -> Option<HedgeConfig> {
    Some(HedgeConfig {
        book,
        band,
        gap: SimDuration(5 * SEC),
    })
}

fn run(
    makers: Vec<LinearMarketMaker>,
    options: Option<OptionsMarketMaker>,
    limit: &str,
    hedge: Option<HedgeConfig>,
) -> Run {
    let desk = DeskMarketMaker::new(makers, options, d(limit), hedge);
    let slot = AgentSlot::new(AgentId(1), AccountId(1), desk.descriptor(), SimDuration(1));
    let mut r = Run {
        desk,
        slot,
        sink: Sink {
            now: SEC,
            queue: EventQueue::new(),
            sent: VecDeque::new(),
        },
        next: 0,
        rests: BTreeMap::new(),
        hedges: Vec::new(),
        fills: true,
        price: 10_000,
    };
    let call = InstrumentKind::Option {
        strike: 100,
        right: OptionRight::Call,
    };
    let put = InstrumentKind::Option {
        strike: 100,
        right: OptionRight::Put,
    };
    for s in [
        spec(SPOT, InstrumentKind::Spot, 0),
        spec(NEAR, InstrumentKind::Future, DAY),
        spec(FAR, InstrumentKind::Future, 2 * DAY),
        spec(PERP, InstrumentKind::Perpetual, 0),
        spec(CALL, call, DAY),
        spec(PUT, put, DAY),
    ] {
        r.send(&DeskEvent::Listed(s));
    }
    r
}

impl Run {
    fn send(&mut self, event: &DeskEvent) {
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.desk.on_event(&mut api, event);
    }
    fn report(&mut self, report: CoreOutput) {
        self.send(&DeskEvent::Report(report));
    }
    /// The venue takes one command and answers it.
    fn answer(&mut self, command: OrderCommand) {
        let owner = Owner::Agent(AgentId(1));
        match command {
            OrderCommand::New(o) => {
                let OrderKind::Limit { price, tif } = o.kind else {
                    panic!("a desk sends limits");
                };
                let crosses = self.rests.values().any(|r| {
                    r.instrument == o.instrument.0
                        && r.side != o.side
                        && match o.side {
                            Side::Buy => r.price <= price.0,
                            Side::Sell => r.price >= price.0,
                        }
                });
                assert!(!crosses, "it trades with itself: {o:?}");
                if tif == Tif::Ioc {
                    self.hedges.push((o.instrument.0, o.side, o.qty.0, price.0));
                    if !self.fills {
                        self.report(CoreOutput::Rejected {
                            owner,
                            cl_ord_id: o.cl_ord_id,
                            reason: RejectReason::NoOppositePrice,
                        });
                        return;
                    }
                }
                self.next += 1;
                let order = self.next;
                self.report(CoreOutput::Accepted {
                    order: OrderId(order),
                    owner,
                    cl_ord_id: o.cl_ord_id,
                    instrument: o.instrument,
                    limit: price,
                    side: o.side,
                    qty: o.qty,
                    display: None,
                });
                if tif == Tif::Ioc {
                    self.fill(order, o.instrument.0, o.side, o.qty.0);
                    self.report(CoreOutput::Done {
                        order: OrderId(order),
                        terminal: Terminal::Filled,
                    });
                } else {
                    self.rests.insert(
                        order,
                        Resting {
                            instrument: o.instrument.0,
                            side: o.side,
                            price: price.0,
                            qty: o.qty.0,
                        },
                    );
                }
            }
            OrderCommand::Replace(r) => {
                let rest = self.rests.get_mut(&r.order.0).unwrap();
                rest.price = r.price.0;
                rest.qty = r.qty.0;
                self.report(CoreOutput::Replaced {
                    order: r.order,
                    owner,
                    price: r.price,
                    qty: r.qty,
                });
            }
            OrderCommand::Cancel(c) => {
                self.rests.remove(&c.order.0).unwrap();
                self.report(CoreOutput::Done {
                    order: c.order,
                    terminal: Terminal::Cancelled(CancelReason::Requested),
                });
            }
            OrderCommand::MassCancel(_) => panic!("a desk sends no mass cancel"),
        }
    }
    /// Answers every command, and those the answers bring.
    fn settle(&mut self) {
        while let Some(c) = self.sink.sent.pop_front() {
            self.answer(c);
        }
    }
    fn fill(&mut self, order: u64, instrument: u32, side: Side, qty: u64) {
        self.report(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(1),
                index: 0,
            },
            trade: TradeId(order),
            order: OrderId(order),
            account: AccountId(1),
            instrument: InstrumentId(instrument),
            side,
            liquidity: Liquidity::Maker,
            price: Ticks(self.price),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        }));
    }
    /// A position change with no order: an ADL close of its account.
    fn adl(&mut self, instrument: u32, position: i64) {
        self.report(CoreOutput::AdlClose(AdlFill {
            exec: ExecId {
                seq: Seq(1),
                index: 0,
            },
            account: AccountId(1),
            instrument: InstrumentId(instrument),
            lots: Lots(1),
            position,
            cash: 0,
            at_mark: false,
        }));
    }
    /// The marks of one step as the host sends them, one second later, with
    /// no answer yet.
    fn marks(&mut self, deltas: &[(u32, &str)]) {
        self.sink.now += SEC;
        let of = deltas.iter().map(|(i, v)| (InstrumentId(*i), d(v)));
        self.send(&DeskEvent::Deltas(of.collect()));
        for (id, value) in [
            (SPOT, "100"),
            (NEAR, "100"),
            (FAR, "100"),
            (PERP, "100"),
            (CALL, "5"),
            (PUT, "5"),
        ] {
            for pass in [Pass::Lead, Pass::Follow] {
                self.send(&DeskEvent::MarkPass {
                    instrument: InstrumentId(id),
                    value: d(value),
                    pass,
                });
            }
        }
        self.send(&DeskEvent::Fundamental(d("100")));
        self.send(&DeskEvent::Marked);
    }
    fn step(&mut self) {
        self.marks(&[(CALL, "0.5"), (PUT, "-0.5")]);
        self.settle();
    }
    /// The prices it rests on a side of a book, best first.
    fn quotes(&self, instrument: u32, side: Side) -> Vec<u128> {
        let mut all: Vec<u128> = self
            .rests
            .values()
            .filter(|r| r.instrument == instrument && r.side == side)
            .map(|r| r.price)
            .collect();
        all.sort_unstable();
        if side == Side::Buy {
            all.reverse();
        }
        all
    }
}

const FUTURE: LinearBook = LinearBook::Future { rank: 0 };

#[test]
fn it_is_cross_platform() {
    let r = run(vec![linear(LinearBook::Spot, 100)], None, "10", None);
    assert_eq!(r.desk.descriptor().tier, Tier::CrossPlatform);
}

/// It quotes each of its books and no other, and the net delta counts the
/// XYZ of each: a lot of spot, of a future, of the perpetual and of an
/// option are not the same.
#[test]
fn one_delta_over_every_book() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        Some(options()),
        "100",
        None,
    );
    r.step();
    for id in [SPOT, PERP] {
        assert_eq!(r.quotes(id, Side::Buy), [9_990, 9_980], "{id}");
        assert_eq!(r.quotes(id, Side::Sell), [10_010, 10_020], "{id}");
    }
    for id in [CALL, PUT] {
        assert_eq!(r.quotes(id, Side::Buy).len(), 1);
        assert_eq!(r.quotes(id, Side::Sell).len(), 1);
    }
    assert!(r.quotes(NEAR, Side::Buy).is_empty());

    r.adl(SPOT, 2_000);
    assert_eq!(r.desk.net(), d("2"));
    r.adl(PERP, -3);
    assert_eq!(r.desk.net(), d("-1"));
    r.adl(CALL, 40);
    assert_eq!(r.desk.net(), d("1"));
    r.adl(PUT, 10);
    assert_eq!(r.desk.net(), d("0.5"));
    // The deltas move with no trade.
    r.marks(&[(CALL, "0.75"), (PUT, "-0.25")]);
    assert_eq!(r.desk.net(), d("1.75"));
    // An ADL close gives the position, it does not add to it.
    r.adl(PERP, 0);
    assert_eq!(r.desk.net(), d("4.75"));
    assert_eq!(r.desk.position(InstrumentId(PERP)), 0);
    assert_eq!(r.desk.hedges(), 0, "it has none");
}

/// A position of one book moves the quotes of the others, and a position
/// that another cancels moves none.
#[test]
fn every_book_leans_by_the_shared_delta() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        Some(options()),
        "10",
        None,
    );
    r.step();
    let call = r.quotes(CALL, Side::Buy);
    let put = r.quotes(PUT, Side::Buy);
    // Half the limit long, in spot: half the skew of 10 bps, down.
    r.adl(SPOT, 5_000);
    r.step();
    assert_eq!(r.quotes(PERP, Side::Buy), [9_985, 9_975]);
    assert_eq!(r.quotes(PERP, Side::Sell), [10_005, 10_015]);
    assert_eq!(r.quotes(SPOT, Side::Buy), [9_985, 9_975]);
    // A call is a long delta too, a put is a short one.
    assert!(r.quotes(CALL, Side::Buy) < call);
    assert!(r.quotes(PUT, Side::Buy) > put);
    // The perpetual cancels it: no book leans, not even the two that hold.
    r.adl(PERP, -5);
    r.step();
    for id in [SPOT, PERP] {
        assert_eq!(r.quotes(id, Side::Buy), [9_990, 9_980], "{id}");
    }
    assert_eq!(r.quotes(CALL, Side::Buy), call);
}

/// However strong the skew, the shared delta moves a series by half of its
/// half spread at most, so two desks that lean against each other do not
/// trade all their series with each other.
#[test]
fn the_shared_delta_alone_never_moves_a_series_past_the_mark() {
    let quotes = |skew: &str, spot: i64| {
        let options = OptionsMarketMaker::new(OptionsMmConfig {
            size: Lots(1),
            half_spread: d("0.05"),
            skew: d(skew),
            limit: 100,
            requote_move: d("0.001"),
            requote_interval: SimDuration(SEC),
            floor_ticks: 1,
        });
        let books = vec![linear(LinearBook::Spot, 100_000)];
        let mut r = run(books, Some(options.with_passes(true)), "10", None);
        r.adl(SPOT, spot);
        r.step();
        (r.quotes(CALL, Side::Sell), r.quotes(PUT, Side::Buy))
    };
    // Near the limit with a skew of 90 %, as at half of it with 5 %.
    assert_eq!(quotes("0.9", 9_800), quotes("0.9", 5_000));
    assert_ne!(quotes("0.05", 5_000), quotes("0.05", 0));
}

/// At the delta limit no book quotes the side that would raise it: the bids
/// of a linear book and of a call, the asks of a put. The other side stays.
#[test]
fn no_book_quotes_past_the_delta_limit() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        Some(options()),
        "10",
        None,
    );
    // Room for one lot of the perpetual, not for two.
    r.adl(SPOT, 9_000);
    r.step();
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 1);
    assert_eq!(r.quotes(PERP, Side::Sell).len(), 2);
    // At the limit, and past it.
    for spot in [10_000, 12_000] {
        r.adl(SPOT, spot);
        r.step();
        for id in [SPOT, PERP, CALL] {
            assert!(r.quotes(id, Side::Buy).is_empty(), "{id} at {spot}");
            assert!(!r.quotes(id, Side::Sell).is_empty(), "{id} at {spot}");
        }
        assert!(r.quotes(PUT, Side::Sell).is_empty(), "{spot}");
        assert!(!r.quotes(PUT, Side::Buy).is_empty(), "{spot}");
    }
    // The limit of a book stays its own.
    r.adl(SPOT, 0);
    r.adl(PERP, 100);
    r.adl(SPOT, -100_000);
    r.step();
    assert_eq!(r.desk.net(), Decimal::ZERO);
    assert!(r.quotes(PERP, Side::Buy).is_empty());
    assert!(r.quotes(SPOT, Side::Sell).is_empty());
}

/// Inside the band it does nothing; past it, one order for the nearest
/// whole lots, on the side that takes the delta away, and never one that
/// would leave as much on the other side.
#[test]
fn a_hedge_takes_the_net_delta_to_the_nearest_lot() {
    for (spot, want) in [
        (1_000, None),
        (-1_000, None),
        (1_400, Some((Side::Sell, 1, 9_950))),
        (1_500, Some((Side::Sell, 1, 9_950))),
        (1_501, Some((Side::Sell, 2, 9_950))),
        (-3_600, Some((Side::Buy, 4, 10_050))),
    ] {
        let mut r = run(
            vec![linear(LinearBook::Spot, 100_000)],
            None,
            "10",
            hedge(HedgeBook::Perpetual, Decimal::ONE),
        );
        r.step();
        r.adl(SPOT, spot);
        let before = r.desk.net().abs();
        r.step();
        let got = r.hedges.first().map(|h| (h.1, h.2, h.3));
        assert_eq!(got, want, "{spot}");
        assert_eq!(r.hedges.len(), usize::from(want.is_some()), "{spot}");
        if want.is_some() {
            assert!(r.desk.net().abs() < before, "{spot}: {}", r.desk.net());
            assert!(r.desk.net().abs() <= d("0.5"), "{spot}");
        }
    }
    // A band under half a lot of the hedge book: nothing to trade.
    let mut r = run(
        vec![linear(LinearBook::Spot, 100_000)],
        None,
        "10",
        hedge(HedgeBook::Perpetual, d("0.1")),
    );
    r.step();
    r.adl(SPOT, 500);
    r.step();
    assert!(r.hedges.is_empty(), "{:?}", r.hedges);
}

/// The delta of the options is hedged with the nearest future.
#[test]
fn options_are_hedged_with_the_future() {
    let mut r = run(
        vec![],
        Some(options()),
        "10",
        hedge(HedgeBook::Future, d("0.5")),
    );
    r.step();
    r.adl(CALL, 30);
    r.step();
    assert_eq!(r.hedges, [(NEAR, Side::Sell, 150, 9_950)]);
    assert_eq!(r.desk.net(), Decimal::ZERO);
    assert_eq!(r.desk.position(InstrumentId(NEAR)), -150);
}

/// One order at a time, and the least time between two, whether the first
/// traded or not.
#[test]
fn hedges_wait_for_each_other() {
    let mut r = run(
        vec![linear(LinearBook::Spot, 100_000)],
        None,
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    r.adl(SPOT, 3_000);
    r.marks(&[]);
    // In flight, and the delta grows: no second one.
    r.adl(SPOT, 6_000);
    r.marks(&[]);
    r.marks(&[]);
    assert_eq!(r.desk.hedges(), 1);
    r.settle();
    assert_eq!(r.hedges, [(PERP, Side::Sell, 3, 9_950)]);
    assert_eq!(r.desk.net(), d("3"));
    // The first was sent at 2 s, at the report that asked for it: the next
    // one not before 7 s.
    while r.sink.now < 6 * SEC {
        r.step();
        assert_eq!(r.hedges.len(), 1, "at {}", r.sink.now);
    }
    r.fills = false;
    r.step();
    assert_eq!(r.hedges.len(), 2);
    assert_eq!(r.desk.rejected(), 1);
    assert_eq!(r.desk.net(), d("3"), "it did not trade");
    for _ in 0..4 {
        r.step();
        assert_eq!(r.hedges.len(), 2);
    }
    r.fills = true;
    r.step();
    assert_eq!(r.hedges.len(), 3);
    assert_eq!(r.desk.net(), Decimal::ZERO);
}

/// In a book it quotes, it takes the side the hedge would reach away, waits
/// for the venue to say so, sends the hedge and quotes the side again. The
/// venue of these tests panics on an order that reaches its own quote.
#[test]
fn it_never_trades_with_itself() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        None,
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    r.adl(SPOT, 4_000);
    r.marks(&[]);
    // The bids are leaving and no hedge is sent yet.
    assert_eq!(r.desk.hedges(), 0);
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 2, "not answered");
    // Marks while it waits do not bring them back.
    r.marks(&[]);
    assert_eq!(r.desk.hedges(), 0);
    r.settle();
    assert_eq!(r.hedges, [(PERP, Side::Sell, 4, 9_950)]);
    // Over: both sides again, before the next mark, and the maker of the
    // book counts the fill of the hedge.
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 2);
    assert_eq!(r.quotes(PERP, Side::Sell).len(), 2);
    let perp = &r.desk.linear()[1];
    assert_eq!(perp.position(InstrumentId(PERP)), -4);
    assert_eq!(r.desk.net(), Decimal::ZERO);
}

/// What a hedge paid past the mark is asked for by the other side of every
/// linear book for a minute, so a desk that hedges against this one cannot
/// give the position back for less (ADR 0034 section 4). Both sides stay.
#[test]
fn its_quotes_ask_for_what_a_hedge_paid() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        None,
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    // It buys 4 at 20 bps over the mark: both books ask 10 more.
    r.adl(SPOT, -4_000);
    r.price = 10_020;
    r.step();
    assert_eq!(r.hedges, [(PERP, Side::Buy, 4, 10_050)]);
    for id in [SPOT, PERP] {
        assert_eq!(r.quotes(id, Side::Sell), [10_031, 10_041], "{id}");
        assert_eq!(r.quotes(id, Side::Buy), [9_990, 9_980], "{id}");
    }
    // It sells one at a better price than the mark: nothing to ask for, and
    // the asks keep what they had.
    r.adl(SPOT, -2_000);
    r.sink.now += 5 * SEC;
    r.step();
    assert_eq!(r.hedges.len(), 2);
    assert_eq!(r.quotes(PERP, Side::Buy), [9_990, 9_980]);
    assert_eq!(r.quotes(PERP, Side::Sell), [10_031, 10_041]);
    // The first hedge was sent at 3 s: over at 63 s.
    r.sink.now = 61 * SEC;
    r.step();
    assert_eq!(r.quotes(PERP, Side::Sell), [10_031, 10_041]);
    r.step();
    assert_eq!(r.quotes(PERP, Side::Sell), [10_010, 10_020]);
    assert_eq!(r.quotes(SPOT, Side::Sell), [10_010, 10_020]);
}

/// A series about to settle leaves the quotes, and its delta stays until it
/// settles: nothing is hedged a second early.
#[test]
fn a_retired_series_keeps_its_delta() {
    let mut r = run(
        vec![],
        Some(options()),
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    r.adl(CALL, 80);
    r.step();
    assert_eq!(r.hedges, [(PERP, Side::Sell, 4, 9_950)]);
    r.send(&DeskEvent::Retired(InstrumentId(CALL)));
    r.rests.retain(|_, q| q.instrument != CALL);
    r.sink.now += 5 * SEC;
    r.step();
    assert!(r.quotes(CALL, Side::Buy).is_empty());
    assert_eq!((r.desk.net(), r.hedges.len()), (Decimal::ZERO, 1));
    r.send(&DeskEvent::Expired(InstrumentId(CALL)));
    r.step();
    assert_eq!(r.hedges[1..], [(PERP, Side::Buy, 4, 10_050)]);
}

/// A hedge asked for before the first quotes are answered waits for them:
/// they cannot be cancelled until the venue names them.
#[test]
fn a_quote_in_flight_is_waited_for() {
    let mut r = run(
        vec![linear(LinearBook::Perpetual, 100)],
        None,
        "50",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.marks(&[]);
    r.adl(PERP, 7);
    r.marks(&[]);
    assert_eq!(r.desk.hedges(), 0);
    r.settle();
    assert_eq!(r.hedges, [(PERP, Side::Sell, 7, 9_950)]);
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 2);
}

/// What it waited for can go: the delta came back inside the band, so no
/// hedge is sent and the side is quoted again.
#[test]
fn a_hedge_no_longer_needed_is_dropped() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        None,
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    r.adl(SPOT, 4_000);
    r.marks(&[]);
    r.adl(SPOT, 0);
    r.settle();
    assert!(r.hedges.is_empty());
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 2);
}

/// Inside the settlement window of a future it hedges in the next one, and
/// its expiry takes the position of the hedge out of the delta.
#[test]
fn the_hedge_follows_the_roll() {
    let mut r = run(
        vec![linear(FUTURE, 100_000), linear(LinearBook::Spot, 100_000)],
        None,
        "50",
        hedge(HedgeBook::Future, Decimal::ONE),
    );
    r.step();
    r.adl(SPOT, 2_000);
    r.step();
    assert_eq!(r.hedges, [(NEAR, Side::Sell, 200, 9_950)]);
    // The window of the near one opens 4 s before its expiry.
    r.sink.now = (DAY - 4) * SEC;
    r.adl(SPOT, 4_000);
    r.step();
    assert_eq!(r.hedges[1..], [(FAR, Side::Sell, 200, 9_950)]);
    r.send(&DeskEvent::Expired(InstrumentId(NEAR)));
    r.rests.retain(|_, q| q.instrument != NEAR);
    assert_eq!(r.desk.net(), d("2"), "4 of spot, 2 of the far one");
    // A late fill of the one gone counts for nothing.
    r.fill(99, NEAR, Side::Buy, 100);
    assert_eq!(r.desk.net(), d("2"));
    r.sink.now += 5 * SEC;
    r.step();
    assert_eq!(r.hedges[2..], [(FAR, Side::Sell, 200, 9_950)]);
    assert_eq!(r.desk.net(), Decimal::ZERO);
    // The maker whose future went takes the one listed for it, as alone.
    assert_eq!(r.desk.linear()[0].target(), None);
    r.send(&DeskEvent::Listed(spec(7, InstrumentKind::Future, 6 * DAY)));
    assert_eq!(r.desk.linear()[0].target(), Some(InstrumentId(7)));
}

/// The book of a hedge can expire while it waits or trades: the desk is
/// free to hedge in another.
#[test]
fn an_expiry_ends_the_hedge_in_flight() {
    let mut r = run(
        vec![linear(LinearBook::Spot, 100_000)],
        None,
        "50",
        hedge(HedgeBook::Future, Decimal::ONE),
    );
    r.step();
    r.adl(SPOT, 2_000);
    r.marks(&[]);
    assert_eq!(r.desk.hedges(), 1);
    r.sink.sent.clear();
    r.send(&DeskEvent::Expired(InstrumentId(NEAR)));
    r.sink.now += 5 * SEC;
    r.step();
    assert_eq!(r.hedges, [(FAR, Side::Sell, 200, 9_950)]);
}

/// A fill asks for one refill, which quotes the book it was filled in.
#[test]
fn a_fill_asks_for_a_refill_of_its_book() {
    let mut r = run(
        vec![
            linear(LinearBook::Spot, 100_000),
            linear(LinearBook::Perpetual, 100),
        ],
        None,
        "10",
        None,
    );
    r.step();
    let (order, _) = r
        .rests
        .iter()
        .find(|(_, q)| q.instrument == PERP && q.side == Side::Buy && q.price == 9_990)
        .map(|(o, q)| (*o, *q))
        .unwrap();
    r.rests.remove(&order);
    r.fill(order, PERP, Side::Buy, 1);
    r.report(CoreOutput::Done {
        order: OrderId(order),
        terminal: Terminal::Filled,
    });
    assert!(r.desk.refill_due());
    assert!(r.sink.sent.is_empty());
    r.send(&DeskEvent::Refill);
    assert!(!r.desk.refill_due());
    r.settle();
    assert_eq!(r.quotes(PERP, Side::Buy).len(), 2);
    assert_eq!(
        r.quotes(SPOT, Side::Buy),
        [9_990, 9_980],
        "at the next mark"
    );
}

/// Withdrawn, it rests nothing and hedges nothing.
#[test]
fn a_withdrawn_desk_is_out_of_the_market() {
    let mut r = run(
        vec![linear(LinearBook::Spot, 100_000)],
        Some(options()),
        "10",
        hedge(HedgeBook::Perpetual, Decimal::ONE),
    );
    r.step();
    r.send(&DeskEvent::Withdraw(true));
    r.settle();
    assert!(r.rests.is_empty());
    r.adl(SPOT, 5_000);
    r.step();
    assert!(r.rests.is_empty() && r.hedges.is_empty());
    r.send(&DeskEvent::Withdraw(false));
    r.step();
    assert_eq!(r.hedges.len(), 1);
    assert_eq!(r.quotes(SPOT, Side::Sell).len(), 2);
}
