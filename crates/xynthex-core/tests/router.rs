//! XM2-06a acceptance: the router and linear books (CORE 8.1, 8.2), the
//! order flow and its outputs (CORE 8.3, 8.3.1), the collar of market
//! orders, and the differential book test (CORE 9 item 8).

use orderbook_rs::{Clock, ReplayEngine, STPMode, snapshots_match};
use proptest::prelude::*;
use std::sync::Arc;
use uuid::Uuid;
use xynthex_core::exchange::{Admission, AdmitAll, CoreInput, Exchange, PRICE_BAND, PriceBand};
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderEntry, OrderKind, Owner, Side, Tif,
};
use xynthex_core::outputs::{
    AdmissionReject, CancelReason, CancelReject, CoreOutput, Fill, LevelDelta, Liquidity,
    RejectReason, Terminal, Trade,
};
use xynthex_core::router::{InstrumentStatus, Router};
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, Decimal, ExecId, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OrderId, Seq, SimTime, Ticks, TradeId,
};

fn spec(id: u32, symbol: &str, kind: InstrumentKind) -> xynthex_types::ValidatedSpec {
    InstrumentSpec {
        id: InstrumentId(id),
        symbol: symbol.to_owned(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: Decimal::new(1, 2),
        lot: Decimal::new(1, 3),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: None,
    }
    .validate(CashQuantum::MICRO)
    .unwrap()
}

struct Venue<A> {
    ex: Exchange<A>,
    setter: BookClockSetter,
    seq: u64,
}

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);

fn venue_with<A: Admission>(admission: A, collar: u128) -> Venue<A> {
    let (clock, setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(7), true);
    router
        .list(
            spec(0, "XYZ-USDC", InstrumentKind::Spot),
            Ticks(collar),
            STPMode::None,
        )
        .unwrap();
    router
        .list(
            spec(1, "XYZ-PERP", InstrumentKind::Perpetual),
            Ticks(collar),
            STPMode::None,
        )
        .unwrap();
    Venue {
        ex: Exchange::new(router, admission),
        setter,
        seq: 0,
    }
}

fn venue(collar: u128) -> Venue<AdmitAll> {
    venue_with(AdmitAll, collar)
}

const fn agent(n: u32) -> Owner {
    Owner::Agent(AgentId(n))
}

fn limit(
    owner: u32,
    cl: u64,
    instrument: InstrumentId,
    side: Side,
    price: u128,
    qty: u64,
    tif: Tif,
) -> OrderCommand {
    OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: agent(owner),
        account: AccountId(owner),
        cl_ord_id: ClOrdId(cl),
        instrument,
        side,
        qty: Lots(qty),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif,
        },
    })
}

fn market(owner: u32, cl: u64, instrument: InstrumentId, side: Side, qty: u64) -> OrderCommand {
    OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: agent(owner),
        account: AccountId(owner),
        cl_ord_id: ClOrdId(cl),
        instrument,
        side,
        qty: Lots(qty),
        kind: OrderKind::Market,
    })
}

impl<A: Admission> Venue<A> {
    /// Applies one command at `t_ms`.
    fn send(&mut self, t_ms: u64, command: OrderCommand) -> Vec<CoreOutput> {
        self.seq += 1;
        let t = SimTime::from_millis(t_ms).unwrap();
        self.setter.set(t).unwrap();
        self.ex.apply(Seq(self.seq), t, &CoreInput::Order(command))
    }

    fn level(&self, instrument: InstrumentId, side: Side, price: u128) -> u64 {
        self.ex
            .router()
            .slot(instrument)
            .unwrap()
            .book
            .level(side, Ticks(price))
            .0
    }

    fn journal_len(&self, instrument: InstrumentId) -> usize {
        self.ex
            .router()
            .slot(instrument)
            .unwrap()
            .book
            .journal()
            .unwrap()
            .events()
            .len()
    }
}

fn accepted(
    order: u64,
    owner: u32,
    cl: u64,
    instrument: InstrumentId,
    limit: u128,
    side: Side,
    qty: u64,
) -> CoreOutput {
    CoreOutput::Accepted {
        order: OrderId(order),
        owner: agent(owner),
        cl_ord_id: ClOrdId(cl),
        instrument,
        limit: Ticks(limit),
        side,
        qty: Lots(qty),
        display: None,
    }
}

fn level(instrument: InstrumentId, side: Side, price: u128, qty: u64) -> CoreOutput {
    CoreOutput::Level(LevelDelta {
        instrument,
        side,
        price: Ticks(price),
        qty: Lots(qty),
    })
}

#[test]
fn a_crossing_limit_fills_maker_then_taker_legs_then_trades_then_l2() {
    let mut v = venue(5);
    assert_eq!(
        v.send(1, limit(1, 1, SPOT, Side::Sell, 100, 3, Tif::Gtc)),
        [
            accepted(1, 1, 1, SPOT, 100, Side::Sell, 3),
            level(SPOT, Side::Sell, 100, 3)
        ]
    );
    v.send(1, limit(1, 2, SPOT, Side::Sell, 101, 2, Tif::Gtc));
    // Buy 4 at 101: takes 3 at 100 and 1 at 101; nothing rests.
    let out = v.send(2, limit(2, 1, SPOT, Side::Buy, 101, 4, Tif::Gtc));
    let fill = |index, trade, order, account, side, liquidity, price, qty, leaves| {
        CoreOutput::Fill(Fill {
            exec: ExecId { seq: Seq(3), index },
            trade: TradeId(trade),
            order: OrderId(order),
            account: AccountId(account),
            instrument: SPOT,
            side,
            liquidity,
            price: Ticks(price),
            qty: Lots(qty),
            leaves: Lots(leaves),
            fee: 0,
            leg: None,
        })
    };
    let trade = |id, price, qty, maker| {
        CoreOutput::Trade(Trade {
            id: TradeId(id),
            instrument: SPOT,
            price: Ticks(price),
            qty: Lots(qty),
            taker_side: Side::Buy,
            maker: OrderId(maker),
            taker: OrderId(3),
        })
    };
    assert_eq!(
        out,
        [
            accepted(3, 2, 1, SPOT, 101, Side::Buy, 4),
            fill(1, 1, 1, 1, Side::Sell, Liquidity::Maker, 100, 3, 0),
            fill(2, 1, 3, 2, Side::Buy, Liquidity::Taker, 100, 3, 1),
            fill(3, 2, 2, 1, Side::Sell, Liquidity::Maker, 101, 1, 1),
            fill(4, 2, 3, 2, Side::Buy, Liquidity::Taker, 101, 1, 0),
            trade(1, 100, 3, 1),
            trade(2, 101, 1, 2),
            CoreOutput::Done {
                order: OrderId(1),
                terminal: Terminal::Filled
            },
            CoreOutput::Done {
                order: OrderId(3),
                terminal: Terminal::Filled
            },
            level(SPOT, Side::Sell, 100, 0),
            level(SPOT, Side::Sell, 101, 1),
        ]
    );
    assert!(v.ex.table().get(OrderId(1)).is_none());
    assert_eq!(v.ex.table().get(OrderId(2)).unwrap().leaves, Lots(1));
}

#[test]
fn an_ioc_remainder_is_accepted_filled_then_cancelled_and_a_fok_that_cannot_fill_is_rejected() {
    let mut v = venue(5);
    v.send(1, limit(1, 1, SPOT, Side::Sell, 100, 2, Tif::Gtc));
    let out = v.send(2, limit(2, 1, SPOT, Side::Buy, 100, 5, Tif::Ioc));
    assert_eq!(out[0], accepted(2, 2, 1, SPOT, 100, Side::Buy, 5));
    let fills: Vec<&Fill> = out
        .iter()
        .filter_map(|o| match o {
            CoreOutput::Fill(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[1].leaves, Lots(3));
    assert!(out.contains(&CoreOutput::Done {
        order: OrderId(2),
        terminal: Terminal::Cancelled(CancelReason::IocRemainder)
    }));
    assert!(v.ex.table().is_empty());

    // FOK for more than rests: rejected, no fill, no id consumed.
    v.send(3, limit(1, 2, SPOT, Side::Sell, 100, 2, Tif::Gtc));
    let out = v.send(4, limit(2, 2, SPOT, Side::Buy, 100, 3, Tif::Fok));
    assert!(matches!(
        out.as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::Book(_),
            ..
        }]
    ));
    // The next accepted order takes id 4, so the FOK consumed none.
    let out = v.send(5, limit(2, 3, SPOT, Side::Buy, 90, 1, Tif::Gtc));
    assert_eq!(out[0], accepted(4, 2, 3, SPOT, 90, Side::Buy, 1));
    assert_eq!(v.level(SPOT, Side::Sell, 100), 2);
}

#[test]
fn a_market_order_is_an_ioc_at_the_collar_and_never_trades_through_it() {
    let mut v = venue(2);
    for (cl, price) in [(1, 100), (2, 101), (3, 103)] {
        v.send(1, limit(1, cl, SPOT, Side::Sell, price, 1, Tif::Gtc));
    }
    // Collar 2 above the best ask 100: limit 102, so 103 is never touched.
    let out = v.send(2, market(2, 1, SPOT, Side::Buy, 3));
    assert_eq!(out[0], accepted(4, 2, 1, SPOT, 102, Side::Buy, 3));
    let prices: Vec<u128> = out
        .iter()
        .filter_map(|o| match o {
            CoreOutput::Trade(t) => Some(t.price.0),
            _ => None,
        })
        .collect();
    assert_eq!(prices, [100, 101]);
    assert!(out.contains(&CoreOutput::Done {
        order: OrderId(4),
        terminal: Terminal::Cancelled(CancelReason::IocRemainder)
    }));
    assert_eq!(v.level(SPOT, Side::Sell, 103), 1);
}

#[test]
fn collar_edges() {
    // Empty book: no opposite price.
    let mut v = venue(2);
    assert!(matches!(
        v.send(1, market(1, 1, SPOT, Side::Buy, 1)).as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::NoOppositePrice,
            ..
        }]
    ));
    // A sell whose collar reaches below 1 tick is floored at 1.
    v.send(1, limit(2, 1, SPOT, Side::Buy, 2, 1, Tif::Gtc));
    let out = v.send(2, market(1, 2, SPOT, Side::Sell, 1));
    assert_eq!(out[0], accepted(2, 1, 2, SPOT, 1, Side::Sell, 1));
    // Collar 0: the limit is the best opposite price itself.
    let mut v = venue(0);
    v.send(1, limit(2, 1, SPOT, Side::Sell, 50, 1, Tif::Gtc));
    v.send(1, limit(2, 2, SPOT, Side::Sell, 51, 1, Tif::Gtc));
    let out = v.send(2, market(1, 1, SPOT, Side::Buy, 2));
    assert_eq!(out[0], accepted(3, 1, 1, SPOT, 50, Side::Buy, 2));
    assert_eq!(v.level(SPOT, Side::Sell, 51), 1);
    // A buy collar past u128::MAX is rejected before any book call.
    let mut v = venue(5);
    v.send(1, limit(2, 1, SPOT, Side::Sell, u128::MAX - 2, 1, Tif::Gtc));
    let calls = v.journal_len(SPOT);
    assert!(matches!(
        v.send(2, market(1, 1, SPOT, Side::Buy, 1)).as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::CollarOverflow,
            ..
        }]
    ));
    assert_eq!(v.journal_len(SPOT), calls);
}

#[test]
fn a_cl_ord_id_is_used_for_the_whole_run() {
    let mut v = venue(5);
    v.send(1, limit(1, 7, SPOT, Side::Buy, 90, 1, Tif::Gtc));
    v.send(
        2,
        OrderCommand::Cancel(CancelOrder {
            owner: agent(1),
            order: OrderId(1),
        }),
    );
    // The order is gone, but its ClOrdId stays used, on every instrument.
    let out = v.send(3, limit(1, 7, PERP, Side::Buy, 90, 1, Tif::Gtc));
    assert!(matches!(
        out.as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::DuplicateClOrdId,
            ..
        }]
    ));
    // Another owner may use the same number.
    assert!(matches!(
        v.send(3, limit(2, 7, PERP, Side::Buy, 90, 1, Tif::Gtc))[0],
        CoreOutput::Accepted { .. }
    ));
}

#[test]
fn halted_rejects_new_orders_and_still_accepts_cancels() {
    let mut v = venue(5);
    v.send(1, limit(1, 1, SPOT, Side::Buy, 90, 1, Tif::Gtc));
    assert!(v.ex.router_mut().set_status(SPOT, InstrumentStatus::Halted));
    assert!(matches!(
        v.send(2, limit(1, 2, SPOT, Side::Buy, 91, 1, Tif::Gtc))
            .as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::NotActive,
            ..
        }]
    ));
    let out = v.send(
        3,
        OrderCommand::Cancel(CancelOrder {
            owner: agent(1),
            order: OrderId(1),
        }),
    );
    assert_eq!(
        out,
        [
            CoreOutput::Done {
                order: OrderId(1),
                terminal: Terminal::Cancelled(CancelReason::Requested)
            },
            level(SPOT, Side::Buy, 90, 0),
        ]
    );
}

#[test]
fn a_cancel_by_another_owner_or_of_an_unknown_order_changes_nothing() {
    let mut v = venue(5);
    v.send(1, limit(1, 1, SPOT, Side::Buy, 90, 2, Tif::Gtc));
    let calls = v.journal_len(SPOT);
    let cancel = |owner, order| {
        OrderCommand::Cancel(CancelOrder {
            owner: agent(owner),
            order: OrderId(order),
        })
    };
    assert_eq!(
        v.send(2, cancel(2, 1)),
        [CoreOutput::CancelRejected {
            owner: agent(2),
            order: OrderId(1),
            reason: CancelReject::NotOwner
        }]
    );
    assert_eq!(
        v.send(2, cancel(1, 9)),
        [CoreOutput::CancelRejected {
            owner: agent(1),
            order: OrderId(9),
            reason: CancelReject::UnknownOrder
        }]
    );
    assert_eq!(v.journal_len(SPOT), calls);
    assert_eq!(v.ex.table().len(), 1);
    assert_eq!(v.level(SPOT, Side::Buy, 90), 2);
}

#[test]
fn cancel_all_goes_in_order_id_order_then_emits_the_levels() {
    let mut v = venue(5);
    v.send(1, limit(1, 1, SPOT, Side::Sell, 105, 1, Tif::Gtc));
    v.send(1, limit(2, 1, SPOT, Side::Buy, 95, 1, Tif::Gtc));
    v.send(1, limit(1, 2, PERP, Side::Buy, 95, 1, Tif::Gtc));
    v.send(1, limit(1, 3, SPOT, Side::Buy, 94, 1, Tif::Gtc));
    let out = v.ex.cancel_all(Seq(99), SPOT, CancelReason::MassCancel);
    let done = |order| CoreOutput::Done {
        order: OrderId(order),
        terminal: Terminal::Cancelled(CancelReason::MassCancel),
    };
    assert_eq!(
        out,
        [
            done(1),
            done(2),
            done(4),
            level(SPOT, Side::Buy, 94, 0),
            level(SPOT, Side::Buy, 95, 0),
            level(SPOT, Side::Sell, 105, 0),
        ]
    );
    // The other instrument is untouched.
    assert_eq!(v.ex.table().of_instrument(PERP), [OrderId(3)]);
    assert!(v.ex.table().of_instrument(SPOT).is_empty());
}

/// Refuses every order and counts releases, commits and rollbacks.
#[derive(Default)]
struct Strict {
    refuse: bool,
    released: Vec<OrderId>,
    committed: Vec<OrderId>,
    rolled_back: Vec<ClOrdId>,
}

impl Admission for Strict {
    type Hold = ClOrdId;

    fn reserve(
        &mut self,
        order: &NewOrder,
        _limit: Ticks,
        _t: SimTime,
    ) -> Result<ClOrdId, AdmissionReject> {
        if self.refuse {
            Err(AdmissionReject::InsufficientCollateral)
        } else {
            Ok(order.cl_ord_id)
        }
    }
    fn resize(
        &mut self,
        entry: &OrderEntry,
        _price: Ticks,
        _qty: Lots,
        _t: SimTime,
    ) -> Result<ClOrdId, AdmissionReject> {
        Ok(entry.cl_ord_id)
    }
    fn commit(&mut self, _hold: ClOrdId, entry: &OrderEntry) {
        self.committed.push(entry.id);
    }
    fn rollback(&mut self, hold: ClOrdId) {
        self.rolled_back.push(hold);
    }
    fn released(&mut self, order: &OrderEntry) {
        self.released.push(order.id);
    }
}

#[test]
fn an_admission_refusal_is_typed_and_makes_no_book_call() {
    let mut v = venue_with(
        Strict {
            refuse: true,
            ..Strict::default()
        },
        5,
    );
    let out = v.send(1, limit(1, 1, SPOT, Side::Buy, 90, 1, Tif::Gtc));
    assert_eq!(
        out,
        [CoreOutput::Rejected {
            owner: agent(1),
            cl_ord_id: ClOrdId(1),
            reason: RejectReason::Admission(AdmissionReject::InsufficientCollateral)
        }]
    );
    assert_eq!(v.journal_len(SPOT), 0);
}

#[test]
fn every_order_that_leaves_the_table_is_released() {
    let mut v = venue_with(Strict::default(), 5);
    v.send(1, limit(1, 1, SPOT, Side::Sell, 100, 1, Tif::Gtc));
    v.send(1, limit(1, 2, SPOT, Side::Sell, 101, 1, Tif::Gtc));
    v.send(2, limit(2, 1, SPOT, Side::Buy, 100, 1, Tif::Gtc));
    v.send(
        3,
        OrderCommand::Cancel(CancelOrder {
            owner: agent(1),
            order: OrderId(2),
        }),
    );
    // An IOC that fills part and cancels the rest: maker 4, then taker 5.
    v.send(4, limit(1, 3, SPOT, Side::Sell, 100, 1, Tif::Gtc));
    v.send(5, limit(2, 2, SPOT, Side::Buy, 100, 2, Tif::Ioc));
    assert_eq!(
        v.ex.admission().released,
        [OrderId(1), OrderId(3), OrderId(2), OrderId(4), OrderId(5)]
    );
    // A FOK the book refuses before any fill is rolled back, not released.
    v.send(6, limit(2, 3, SPOT, Side::Buy, 100, 9, Tif::Fok));
    assert_eq!(v.ex.admission().rolled_back, [ClOrdId(3)]);
    assert_eq!(v.ex.admission().released.len(), 5);
    assert_eq!(v.ex.admission().committed.len(), 5);
}

#[test]
fn quantity_and_price_checks() {
    let mut v = venue(5);
    for (qty, price, reason) in [
        (0, 10, RejectReason::QuantityOutOfRange),
        (1_000_001, 10, RejectReason::QuantityOutOfRange),
        (1, 0, RejectReason::ZeroPrice),
    ] {
        let out = v.send(
            1,
            limit(1, qty * 10 + 1, SPOT, Side::Buy, price, qty, Tif::Gtc),
        );
        assert_eq!(
            out,
            [CoreOutput::Rejected {
                owner: agent(1),
                cl_ord_id: ClOrdId(qty * 10 + 1),
                reason
            }]
        );
    }
    let out = v.send(1, limit(1, 99, InstrumentId(9), Side::Buy, 10, 1, Tif::Gtc));
    assert!(matches!(
        out.as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::UnknownInstrument,
            ..
        }]
    ));
}

// ---- Property and differential tests ----

#[derive(Debug, Clone)]
enum Cmd {
    Limit {
        owner: u32,
        book: u32,
        buy: bool,
        price: u128,
        qty: u64,
        tif: u8,
    },
    Market {
        owner: u32,
        book: u32,
        buy: bool,
        qty: u64,
    },
    Cancel {
        owner: u32,
        pick: usize,
    },
}

fn cmd() -> impl Strategy<Value = Cmd> {
    prop_oneof![
        6 => (0..3_u32, 0..2_u32, any::<bool>(), 95..106_u128, 1..6_u64, 0..3_u8)
            .prop_map(|(owner, book, buy, price, qty, tif)| Cmd::Limit { owner, book, buy, price, qty, tif }),
        2 => (0..3_u32, 0..2_u32, any::<bool>(), 1..8_u64)
            .prop_map(|(owner, book, buy, qty)| Cmd::Market { owner, book, buy, qty }),
        2 => (0..3_u32, any::<usize>()).prop_map(|(owner, pick)| Cmd::Cancel { owner, pick }),
    ]
}

/// The table and the book agree: every live order rests in its book with
/// its leaves, and the book holds nothing else.
fn check_table<A: Admission>(v: &Venue<A>) -> Result<(), TestCaseError> {
    let mut per_level = std::collections::BTreeMap::<(u32, bool, u128), u64>::new();
    for entry in v.ex.table().iter() {
        let book = &v.ex.router().slot(entry.instrument).unwrap().book;
        let order = book.order(entry.id);
        prop_assert_eq!(
            order,
            Some((entry.limit, entry.leaves)),
            "order {} in its book",
            entry.id
        );
        *per_level
            .entry((
                entry.instrument.get(),
                entry.side == Side::Buy,
                entry.limit.0,
            ))
            .or_default() += entry.leaves.0;
    }
    for book in [SPOT, PERP] {
        for buy in [true, false] {
            for price in 1..200_u128 {
                let side = if buy { Side::Buy } else { Side::Sell };
                let expected = per_level
                    .get(&(book.get(), buy, price))
                    .copied()
                    .unwrap_or(0);
                prop_assert_eq!(
                    v.level(book, side, price),
                    expected,
                    "level {:?} {:?} {}",
                    book,
                    side,
                    price
                );
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Random flows over two books. After every input: the table matches
    /// the books, every L2 delta matches its level, every buy fill is at or
    /// below its order's limit and every sell fill at or above (the collar
    /// included), committed trades appear once, and ids are contiguous.
    /// At the end, each book's command stream replays through orderbook-rs
    /// `ReplayEngine` to the same snapshot (CORE 9 item 8).
    #[test]
    fn flows_match_the_books_and_replay_to_the_same_snapshot(cmds in prop::collection::vec(cmd(), 1..60)) {
        let mut v = venue(3);
        let mut cl = 0_u64;
        let mut last_trade = 0_u64;
        let mut last_order = 0_u64;
        for (i, c) in cmds.iter().enumerate() {
            cl += 1;
            let t = u64::try_from(i).unwrap() + 1;
            let command = match *c {
                Cmd::Limit { owner, book, buy, price, qty, tif } => {
                    let tif = [Tif::Gtc, Tif::Ioc, Tif::Fok][usize::from(tif)];
                    limit(owner, cl, InstrumentId(book), if buy { Side::Buy } else { Side::Sell }, price, qty, tif)
                }
                Cmd::Market { owner, book, buy, qty } => {
                    market(owner, cl, InstrumentId(book), if buy { Side::Buy } else { Side::Sell }, qty)
                }
                Cmd::Cancel { owner, pick } => {
                    let live: Vec<OrderId> = v.ex.table().iter().map(|e| e.id).collect();
                    let order = if live.is_empty() { OrderId(1) } else { live[pick % live.len()] };
                    OrderCommand::Cancel(CancelOrder { owner: agent(owner), order })
                }
            };
            let limits: std::collections::BTreeMap<OrderId, (Side, u128)> = v
                .ex
                .table()
                .iter()
                .map(|e| (e.id, (e.side, e.limit.0)))
                .collect();
            let out = v.send(t, command);
            prop_assert!(!out.iter().any(CoreOutput::is_fatal), "fatal: {:?}", out);
            let mut accepted_limit = None;
            for o in &out {
                match o {
                    CoreOutput::Accepted { order, limit, .. } => {
                        prop_assert_eq!(order.get(), last_order + 1);
                        last_order = order.get();
                        accepted_limit = Some((*order, limit.0));
                    }
                    CoreOutput::Trade(trade) => {
                        prop_assert_eq!(trade.id.get(), last_trade + 1);
                        last_trade = trade.id.get();
                    }
                    CoreOutput::Fill(fill) => {
                        let lim = if Some(fill.order) == accepted_limit.map(|(o, _)| o) {
                            accepted_limit.map(|(_, l)| l).unwrap()
                        } else {
                            limits.get(&fill.order).map(|(_, l)| *l).unwrap()
                        };
                        match fill.side {
                            Side::Buy => prop_assert!(fill.price.0 <= lim),
                            Side::Sell => prop_assert!(fill.price.0 >= lim),
                        }
                    }
                    CoreOutput::Level(delta) => {
                        prop_assert_eq!(v.level(delta.instrument, delta.side, delta.price.0), delta.qty.0);
                    }
                    _ => {}
                }
            }
            // Two fill legs per trade.
            let fills = out.iter().filter(|o| matches!(o, CoreOutput::Fill(_))).count();
            let trades = out.iter().filter(|o| matches!(o, CoreOutput::Trade(_))).count();
            prop_assert_eq!(fills, 2 * trades);
            check_table(&v)?;
        }
        for id in [SPOT, PERP] {
            let slot = v.ex.router().slot(id).unwrap();
            let recorded = slot.book.journal().unwrap();
            if recorded.events().is_empty() {
                continue;
            }
            let journal = recorded.to_journal().unwrap();
            let clock: Arc<dyn Clock> = Arc::clone(v.ex.router().clock()) as Arc<dyn Clock>;
            let (replayed, _) = ReplayEngine::replay_from_with_clock(&journal, 0, &slot.spec.spec().symbol, clock)
                .map_err(|e| TestCaseError::fail(format!("replay of {id}: {e}")))?;
            let live = slot.book.linear().unwrap().snapshot(usize::MAX).unwrap();
            let again = replayed.create_snapshot(usize::MAX).unwrap();
            prop_assert!(snapshots_match(&again, &live), "book {} differs after replay", id);
        }
    }
}

/// QA 44 (ADR 0027): an admission that gives one price band, as the venue's
/// gate gives the band around the instrument's last mark.
struct Banded(Option<PriceBand>);

impl Admission for Banded {
    type Hold = ();

    fn reserve(&mut self, _: &NewOrder, _: Ticks, _: SimTime) -> Result<(), AdmissionReject> {
        Ok(())
    }

    fn resize(
        &mut self,
        _: &OrderEntry,
        _: Ticks,
        _: Lots,
        _: SimTime,
    ) -> Result<(), AdmissionReject> {
        Ok(())
    }

    fn commit(&mut self, (): (), _: &OrderEntry) {}

    fn rollback(&mut self, (): ()) {}

    fn price_band(&self) -> Option<PriceBand> {
        self.0
    }
}

/// The band around a 1,038.00 mark on a 0.01 tick: 986.10 to 1,089.90.
fn band_1038() -> PriceBand {
    PriceBand::around(Decimal::new(1_038, 0), Decimal::new(1, 2)).unwrap()
}

fn trade_prices(out: &[CoreOutput]) -> Vec<u128> {
    out.iter()
        .filter_map(|o| match o {
            CoreOutput::Trade(t) => Some(t.price.0),
            _ => None,
        })
        .collect()
}

fn reject_reason(out: &[CoreOutput]) -> Option<RejectReason> {
    out.iter().find_map(|o| match o {
        CoreOutput::Rejected { reason, .. } => Some(reason.clone()),
        _ => None,
    })
}

#[test]
fn the_band_is_five_percent_of_the_mark_on_the_tick_grid() {
    assert_eq!(PRICE_BAND, Decimal::new(5, 2));
    let b = band_1038();
    assert_eq!((b.low, b.high), (Ticks(98_610), Ticks(108_990)));
    // `low` rounds up and `high` down: both stay inside the band.
    let b = PriceBand::around(Decimal::new(100_001, 2), Decimal::new(1, 2)).unwrap();
    assert_eq!((b.low, b.high), (Ticks(95_001), Ticks(105_001)));
    assert!(b.beyond(Side::Sell, Ticks(95_000)) && !b.beyond(Side::Sell, Ticks(95_001)));
    assert!(b.beyond(Side::Buy, Ticks(105_002)) && !b.beyond(Side::Buy, Ticks(105_001)));
    assert_eq!(b.clip(Side::Sell, Ticks(1)), Ticks(95_001));
    assert_eq!(b.clip(Side::Buy, Ticks(200_000)), Ticks(105_001));
    assert_eq!(b.clip(Side::Buy, Ticks(100)), Ticks(100));
    // No band for a mark or a tick that is not positive.
    assert_eq!(PriceBand::around(Decimal::ZERO, Decimal::new(1, 2)), None);
    assert_eq!(PriceBand::around(Decimal::ONE, Decimal::ZERO), None);
}

/// QA N32: an option's band is 5 % of the index on either side of its
/// mark, also at a mark of 0, and never under one tick.
#[test]
fn the_option_band_is_five_percent_of_the_index_or_ten_of_the_mark() {
    let tick = Decimal::new(1, 2);
    let band = |mark: Decimal| PriceBand::around_option(mark, Decimal::new(122_193, 2), tick);
    // 5 % of 1,221.93 is 61.0965.
    let b = band(Decimal::ZERO).unwrap();
    assert_eq!((b.low, b.high), (Ticks(1), Ticks(6_109)));
    let b = band(Decimal::new(100, 0)).unwrap();
    assert_eq!((b.low, b.high), (Ticks(3_891), Ticks(16_109)));
    // Over half the index, 10 % of the mark is the wider: a maker's quote
    // 5 % from a mark of 1,375.56 is inside.
    let b = band(Decimal::new(137_556, 2)).unwrap();
    assert_eq!((b.low, b.high), (Ticks(123_801), Ticks(151_311)));
    assert_eq!(band(Decimal::NEGATIVE_ONE), None);
    assert_eq!(
        PriceBand::around_option(Decimal::ONE, Decimal::ZERO, tick),
        None
    );
}

/// QA 44: the perpetual's bid side is one far resting buy (900.00, 13 %
/// under a 1,038.00 mark) at the instant a market sell arrives. The collar
/// is measured from the best bid, so without a band the sell prints at
/// 900.00; with the band it is rejected and the bid stays.
#[test]
fn a_market_sell_into_a_lone_far_bid_prints_there_without_the_band_only() {
    let mut v = venue(1_000);
    v.send(1, limit(1, 1, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    let out = v.send(2, market(2, 1, PERP, Side::Sell, 1));
    assert_eq!(out[0], accepted(2, 2, 1, PERP, 89_000, Side::Sell, 1));
    assert_eq!(trade_prices(&out), [90_000], "the 900.00 print");

    let mut v = venue_with(Banded(Some(band_1038())), 1_000);
    v.send(1, limit(1, 1, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    let calls = v.journal_len(PERP);
    let out = v.send(2, market(2, 1, PERP, Side::Sell, 1));
    assert_eq!(reject_reason(&out), Some(RejectReason::PriceBand));
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(v.journal_len(PERP), calls, "no book call");
    assert_eq!(v.level(PERP, Side::Buy, 90_000), 1);
}

/// A market sell that sweeps the bids trades down to the band's `low`,
/// and its remainder is cancelled `PriceBand`.
#[test]
fn a_sweep_stops_at_the_band_and_the_remainder_is_cancelled_price_band() {
    let mut v = venue_with(Banded(Some(band_1038())), 20_000);
    v.send(1, limit(1, 1, PERP, Side::Buy, 103_700, 2, Tif::Gtc));
    v.send(1, limit(1, 2, PERP, Side::Buy, 98_610, 1, Tif::Gtc));
    v.send(1, limit(1, 3, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    let out = v.send(2, market(2, 1, PERP, Side::Sell, 5));
    // The collar limit 837.00 is clipped to the band's 986.10.
    assert_eq!(out[0], accepted(4, 2, 1, PERP, 98_610, Side::Sell, 5));
    assert_eq!(trade_prices(&out), [103_700, 98_610]);
    assert!(out.contains(&CoreOutput::Done {
        order: OrderId(4),
        terminal: Terminal::Cancelled(CancelReason::PriceBand)
    }));
    assert_eq!(v.level(PERP, Side::Buy, 90_000), 1);
    // Inside the band the collar decides as before: `IocRemainder`.
    let mut v = venue_with(Banded(Some(band_1038())), 100);
    v.send(1, limit(1, 1, PERP, Side::Buy, 103_700, 1, Tif::Gtc));
    let out = v.send(2, market(2, 1, PERP, Side::Sell, 2));
    assert_eq!(out[0], accepted(2, 2, 1, PERP, 103_600, Side::Sell, 2));
    assert!(out.contains(&CoreOutput::Done {
        order: OrderId(2),
        terminal: Terminal::Cancelled(CancelReason::IocRemainder)
    }));
}

/// A resting order beyond the band is refused; an IOC is clipped; a FOK
/// the band leaves short is refused `PriceBand` with nothing traded; a
/// passive order far from the mark is untouched by the band.
#[test]
fn limits_beyond_the_band() {
    let mut v = venue_with(Banded(Some(band_1038())), 1_000);
    // Passive: a bid far below and an ask far above rest.
    let out = v.send(1, limit(1, 1, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    assert_eq!(out[0], accepted(1, 1, 1, PERP, 90_000, Side::Buy, 1));
    let out = v.send(1, limit(1, 2, PERP, Side::Sell, 120_000, 1, Tif::Gtc));
    assert_eq!(out[0], accepted(2, 1, 2, PERP, 120_000, Side::Sell, 1));
    // Aggressive and resting: refused.
    for (cl, side, price) in [(3, Side::Sell, 98_609), (4, Side::Buy, 108_991)] {
        let out = v.send(2, limit(2, cl, PERP, side, price, 1, Tif::Gtc));
        assert_eq!(
            reject_reason(&out),
            Some(RejectReason::PriceBand),
            "{side:?}"
        );
    }
    // At the edge: rests.
    let out = v.send(2, limit(2, 5, PERP, Side::Sell, 98_610, 1, Tif::Gtc));
    assert_eq!(out[0], accepted(3, 2, 5, PERP, 98_610, Side::Sell, 1));
    v.send(
        2,
        OrderCommand::Cancel(CancelOrder {
            owner: agent(2),
            order: OrderId(3),
        }),
    );
    // An IOC sell at 1 tick is clipped to 986.10 and trades a bid inside.
    v.send(3, limit(1, 6, PERP, Side::Buy, 103_700, 1, Tif::Gtc));
    let out = v.send(4, limit(2, 7, PERP, Side::Sell, 1, 2, Tif::Ioc));
    assert_eq!(out[0], accepted(5, 2, 7, PERP, 98_610, Side::Sell, 2));
    assert_eq!(trade_prices(&out), [103_700]);
    assert!(out.contains(&CoreOutput::Done {
        order: OrderId(5),
        terminal: Terminal::Cancelled(CancelReason::PriceBand)
    }));
    // A FOK of 2 with one lot inside the band: refused, nothing trades.
    v.send(5, limit(1, 8, PERP, Side::Buy, 103_700, 1, Tif::Gtc));
    let out = v.send(6, limit(2, 9, PERP, Side::Sell, 1, 2, Tif::Fok));
    assert_eq!(reject_reason(&out), Some(RejectReason::PriceBand));
    assert!(trade_prices(&out).is_empty());
    assert_eq!(v.level(PERP, Side::Buy, 103_700), 1);
    assert_eq!(v.level(PERP, Side::Buy, 90_000), 1);
}

/// A replace may not move a resting order beyond the band; the order
/// stays as it was. With no band (no mark) nothing changes.
#[test]
fn a_replace_beyond_the_band_is_rejected() {
    let mut v = venue_with(Banded(Some(band_1038())), 1_000);
    v.send(1, limit(1, 1, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    v.send(1, limit(2, 1, PERP, Side::Sell, 104_000, 3, Tif::Gtc));
    let replace = |price, qty| {
        OrderCommand::Replace(xynthex_core::orders::ReplaceOrder {
            owner: agent(2),
            order: OrderId(2),
            price: Ticks(price),
            qty: Lots(qty),
        })
    };
    let out = v.send(2, replace(90_000, 3));
    assert_eq!(
        out,
        [CoreOutput::ReplaceRejected {
            owner: agent(2),
            order: OrderId(2),
            reason: xynthex_core::outputs::ReplaceReject::PriceBand,
        }]
    );
    assert_eq!(v.level(PERP, Side::Sell, 104_000), 3);
    assert_eq!(v.level(PERP, Side::Buy, 90_000), 1);
    // No band: the same replace crosses and prints at 900.00.
    let mut v = venue_with(Banded(None), 1_000);
    v.send(1, limit(1, 1, PERP, Side::Buy, 90_000, 1, Tif::Gtc));
    v.send(1, limit(2, 1, PERP, Side::Sell, 104_000, 3, Tif::Gtc));
    assert_eq!(trade_prices(&v.send(2, replace(90_000, 3))), [90_000]);
}
