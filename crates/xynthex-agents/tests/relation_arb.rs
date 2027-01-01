//! The relation arbitrageur (XM3-17): each relation, the decision rule,
//! rolls, and the dissolution of a package that loses a leg to an
//! `AdlClose` or an expiry.
//!
//! Fixture: spot (M 1, lot 1), the perpetual (M 1, lot 1), two futures
//! (M 0.01, lot 1) expiring at `E1` and `E2`, and options of the `E1`
//! expiry (M 0.1, lot 1) at strikes 90, 100 and 110. Ticks are 0.01. One
//! package is 1 XYZ: 1 lot of spot or perpetual, 100 future lots, 10
//! option lots. Taker fees are 5 bps (linear) and 3 bps capped at 12.5 %
//! of the premium (options). The edges themselves are arbitrage-rs's and
//! are tested there; here each fixture is far enough from fair that the
//! direction is plain.

use std::collections::{BTreeMap, BTreeSet};
use xynthex_agents::arbitrageur::BookTop;
use xynthex_agents::relation_arb::{
    AdlGap, LegRemoval, RelArbParams, RelEvent, Relation, RelationArbitrageur,
};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side};
use xynthex_core::outputs::{
    AdlFill, CancelReason, CoreOutput, Fill, Liquidity, RejectReason, Terminal,
};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, ExecId,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, Seq,
    SimDuration, SimTime, Ticks, TradeId, ValidatedSpec,
};

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const F1: InstrumentId = InstrumentId(2);
const F2: InstrumentId = InstrumentId(3);
const C90: InstrumentId = InstrumentId(10);
const P90: InstrumentId = InstrumentId(11);
const C100: InstrumentId = InstrumentId(12);
const P100: InstrumentId = InstrumentId(13);
const C110: InstrumentId = InstrumentId(14);
const P110: InstrumentId = InstrumentId(15);
const E1: SimTime = SimTime(10_000_000_000_000);
const E2: SimTime = SimTime(20_000_000_000_000);
const ME: AccountId = AccountId(4);

fn d(v: &str) -> Decimal {
    v.parse().unwrap()
}

fn spec(id: InstrumentId, kind: InstrumentKind, expiry: SimTime) -> ValidatedSpec {
    let (m, lot) = match kind {
        InstrumentKind::Spot | InstrumentKind::Perpetual => (Decimal::ONE, Decimal::ONE),
        InstrumentKind::Future => (d("0.01"), Decimal::ONE),
        InstrumentKind::Option { .. } => (d("0.1"), Decimal::ONE),
    };
    let mut s = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: m,
        tick: d("0.01"),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: kind.is_dated().then_some(DatedTerms {
            expiry,
            listing_time: SimTime(0),
            settlement_window: SimDuration::from_millis(60_000).unwrap(),
            date_key: None,
        }),
    };
    s.symbol = s.canonical_symbol().unwrap();
    s.validate(CashQuantum::MICRO).unwrap()
}

fn listed(id: InstrumentId) -> RelEvent {
    let option = |strike, right| InstrumentKind::Option { strike, right };
    let (kind, expiry, bps) = match id {
        SPOT => (InstrumentKind::Spot, E1, "5"),
        PERP => (InstrumentKind::Perpetual, E1, "5"),
        F1 => (InstrumentKind::Future, E1, "5"),
        F2 => (InstrumentKind::Future, E2, "5"),
        C90 => (option(90, OptionRight::Call), E1, "3"),
        P90 => (option(90, OptionRight::Put), E1, "3"),
        C100 => (option(100, OptionRight::Call), E1, "3"),
        P100 => (option(100, OptionRight::Put), E1, "3"),
        C110 => (option(110, OptionRight::Call), E1, "3"),
        _ => (option(110, OptionRight::Put), E1, "3"),
    };
    RelEvent::Listed {
        spec: spec(id, kind, expiry),
        taker_bps: d(bps),
    }
}

const ALL: [InstrumentId; 10] = [SPOT, PERP, F1, F2, C90, P90, C100, P100, C110, P110];

fn params(relations: &[Relation]) -> RelArbParams {
    RelArbParams {
        tau: d("0.01"),
        package: d("1"),
        deadline: SimDuration::from_millis(1_000).unwrap(),
        option_cap: d("0.125"),
        funding_interval: SimDuration::from_millis(1_000_000).unwrap(),
        basis_intervals: 3,
        unwind_retries: 2,
        scan_interval: SimDuration(0),
        slippage: xynthex_agents::relation_arb::Slippage::default(),
        relations: relations.iter().copied().collect::<BTreeSet<_>>(),
    }
}

fn every() -> Vec<Relation> {
    vec![
        Relation::CashAndCarry,
        Relation::PerpBasis,
        Relation::Calendar,
        Relation::Synthetic,
        Relation::Box,
    ]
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
    arb: RelationArbitrageur,
    slot: AgentSlot,
    sink: Sink,
    tops: BTreeMap<InstrumentId, BookTop>,
    next_order: u64,
}

fn top(bid: u128, ask: u128) -> BookTop {
    BookTop {
        bid: Some((Ticks(bid), Lots(10_000))),
        ask: Some((Ticks(ask), Lots(10_000))),
    }
}

/// A run with every instrument listed and no tops.
fn run(p: RelArbParams) -> Run {
    let arb = RelationArbitrageur::new(p);
    let slot = AgentSlot::new(AgentId(4), ME, arb.descriptor(), SimDuration(1));
    let mut r = Run {
        arb,
        slot,
        sink: Sink {
            now: SimTime::from_millis(5_000).unwrap(),
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
        tops: BTreeMap::new(),
        next_order: 100,
    };
    for id in ALL {
        r.send(listed(id));
    }
    r
}

/// A started order: its ClOrdId, instrument, side, lots and limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sent {
    cl: u64,
    id: InstrumentId,
    side: Side,
    lots: u64,
    limit: Option<u128>,
}

impl Run {
    fn send(&mut self, event: RelEvent) -> Vec<OrderCommand> {
        let before = self.sink.sent.len();
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.arb.on_event(&mut api, &event);
        self.sink.sent[before..].to_vec()
    }

    fn market(&mut self) -> Vec<OrderCommand> {
        let discounts = BTreeMap::from([(E1, d("0.99")), (E2, d("0.98"))]);
        self.send(RelEvent::Market {
            t: self.sink.now,
            tops: self.tops.clone(),
            discounts,
            index: d("100"),
        })
    }

    fn funding(&mut self, rate: &str, mark: &str) {
        self.send(RelEvent::Funding {
            rate: d(rate),
            mark: d(mark),
        });
    }

    fn report(&mut self, o: CoreOutput) -> Vec<OrderCommand> {
        self.send(RelEvent::Report(o))
    }

    /// Accepts a sent order and returns its order id.
    fn accept(&mut self, s: Sent) -> u64 {
        self.next_order += 1;
        let order = self.next_order;
        self.report(CoreOutput::Accepted {
            order: OrderId(order),
            owner: Owner::Agent(AgentId(4)),
            cl_ord_id: ClOrdId(s.cl),
            instrument: s.id,
            limit: Ticks(1),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        });
        order
    }

    fn fill(&mut self, order: u64, s: Sent, lots: u64) -> Vec<OrderCommand> {
        self.report(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(order),
                index: 0,
            },
            trade: TradeId(order),
            order: OrderId(order),
            account: ME,
            instrument: s.id,
            side: s.side,
            liquidity: Liquidity::Taker,
            price: Ticks(s.limit.unwrap_or(10_000)),
            qty: Lots(lots),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        }))
    }

    fn done(&mut self, order: u64, terminal: Terminal) -> Vec<OrderCommand> {
        self.report(CoreOutput::Done {
            order: OrderId(order),
            terminal,
        })
    }

    fn adl(&mut self, id: InstrumentId, lots: u64, position: i64) -> Vec<OrderCommand> {
        self.report(CoreOutput::AdlClose(AdlFill {
            exec: ExecId {
                seq: Seq(9_999),
                index: 0,
            },
            account: ME,
            instrument: id,
            lots: Lots(lots),
            position,
            cash: 0,
            at_mark: false,
        }))
    }
}

fn sent(cmds: &[OrderCommand]) -> Vec<Sent> {
    cmds.iter()
        .filter_map(|c| match c {
            OrderCommand::New(o) => Some(Sent {
                cl: o.cl_ord_id.0,
                id: o.instrument,
                side: o.side,
                lots: o.qty.0,
                limit: match o.kind {
                    OrderKind::Limit { price, .. } => Some(price.0),
                    OrderKind::Market => None,
                },
            }),
            _ => None,
        })
        .collect()
}

fn shape(cmds: &[OrderCommand]) -> Vec<(InstrumentId, Side, u64, Option<u128>)> {
    sent(cmds)
        .into_iter()
        .map(|s| (s.id, s.side, s.lots, s.limit))
        .collect()
}

fn cancels(cmds: &[OrderCommand]) -> Vec<u64> {
    cmds.iter()
        .filter_map(|c| match c {
            OrderCommand::Cancel(x) => Some(x.order.0),
            _ => None,
        })
        .collect()
}

/// Spot 100.00 / 100.10 and the near future 103.00 / 103.10: buy spot,
/// sell the future (cash and carry at D = 0.99).
fn cash_and_carry_tops(r: &mut Run) {
    r.tops.insert(SPOT, top(10_000, 10_010));
    r.tops.insert(F1, top(10_300, 10_310));
}

// ------------------------------------------------------------- relations

#[test]
fn it_is_cross_platform() {
    assert_eq!(
        run(params(&every())).arb.descriptor().tier,
        Tier::CrossPlatform
    );
}

#[test]
fn cash_and_carry_buys_spot_and_sells_the_future() {
    let mut r = run(params(&every()));
    cash_and_carry_tops(&mut r);
    let out = r.market();
    assert_eq!(
        shape(&out),
        [
            (SPOT, Side::Buy, 1, Some(10_010)),
            (F1, Side::Sell, 100, Some(10_300))
        ]
    );
    let rec = &r.arb.records()[0];
    assert_eq!(rec.relation, Relation::CashAndCarry);
    assert_eq!(rec.instruments, [SPOT, F1]);
    assert!(rec.expected_net > d("0.01"));
    // One package at a time.
    assert!(r.market().is_empty());
}

#[test]
fn perp_basis_waits_for_published_funding() {
    let mut r = run(params(&[Relation::PerpBasis]));
    r.tops.insert(SPOT, top(10_000, 10_010));
    r.tops.insert(PERP, top(10_100, 10_110));
    // No funding record yet: the perpetual relations are not evaluated.
    assert!(r.market().is_empty());
    r.funding("0.0001", "101");
    assert_eq!(
        shape(&r.market()),
        [
            (SPOT, Side::Buy, 1, Some(10_010)),
            (PERP, Side::Sell, 1, Some(10_100))
        ]
    );
    assert_eq!(r.arb.records()[0].relation, Relation::PerpBasis);
}

#[test]
fn calendar_between_two_futures() {
    let mut r = run(params(&[Relation::Calendar]));
    r.tops.insert(F1, top(10_100, 10_110));
    r.tops.insert(F2, top(11_000, 11_010));
    assert_eq!(
        shape(&r.market()),
        [
            (F1, Side::Buy, 100, Some(10_110)),
            (F2, Side::Sell, 100, Some(11_000))
        ]
    );
    assert_eq!(r.arb.records()[0].relation, Relation::Calendar);
}

#[test]
fn calendar_of_the_perpetual_against_a_future() {
    // Only the perpetual and the far future quoted, so the dated calendar
    // has no candidate.
    let mut r = run(params(&[Relation::Calendar]));
    r.funding("0", "101");
    r.tops.insert(PERP, top(10_100, 10_110));
    r.tops.insert(F2, top(11_000, 11_010));
    assert_eq!(
        shape(&r.market()),
        [
            (PERP, Side::Buy, 1, Some(10_110)),
            (F2, Side::Sell, 100, Some(11_000))
        ]
    );
    assert_eq!(r.arb.records()[0].instruments, [PERP, F2]);
}

#[test]
fn synthetic_against_the_perpetual() {
    // C 6.00 / 6.10, P 4.90 / 5.00 at K 100, the perpetual at 103: the
    // reversal (buy call, sell put, sell perpetual).
    let mut r = run(params(&[Relation::Synthetic]));
    r.funding("0", "103");
    r.tops.insert(C100, top(600, 610));
    r.tops.insert(P100, top(490, 500));
    r.tops.insert(PERP, top(10_300, 10_310));
    assert_eq!(
        shape(&r.market()),
        [
            (C100, Side::Buy, 10, Some(610)),
            (P100, Side::Sell, 10, Some(490)),
            (PERP, Side::Sell, 1, Some(10_300))
        ]
    );
    assert_eq!(r.arb.records()[0].relation, Relation::Synthetic);
}

#[test]
fn synthetic_waits_for_published_funding() {
    let mut r = run(params(&[Relation::Synthetic]));
    r.tops.insert(C100, top(600, 610));
    r.tops.insert(P100, top(490, 500));
    r.tops.insert(PERP, top(10_300, 10_310));
    assert!(r.market().is_empty());
}

#[test]
fn box_of_adjacent_strikes() {
    // 90 and 100 are not both quoted; 100 and 110 are: a long box at
    // D = 0.99 over a width of 10 costs 6.10 - 4.90 - 1.80 + 9.50 = 8.90.
    let mut r = run(params(&[Relation::Box]));
    r.tops.insert(C100, top(600, 610));
    r.tops.insert(P100, top(490, 500));
    r.tops.insert(C110, top(180, 190));
    r.tops.insert(P110, top(940, 950));
    assert_eq!(
        shape(&r.market()),
        [
            (C100, Side::Buy, 10, Some(610)),
            (P100, Side::Sell, 10, Some(490)),
            (C110, Side::Sell, 10, Some(180)),
            (P110, Side::Buy, 10, Some(950))
        ]
    );
    assert_eq!(r.arb.records()[0].relation, Relation::Box);
}

#[test]
fn a_disabled_relation_is_not_traded() {
    let mut r = run(params(&[Relation::Calendar, Relation::Box]));
    cash_and_carry_tops(&mut r);
    assert!(r.market().is_empty());
}

/// An operator reads what the best package leaves, and reading it changes
/// nothing of what is sent.
#[test]
fn a_look_shows_the_best_edge_and_changes_nothing() {
    let (mut looked, mut plain) = (run(params(&every())), run(params(&every())));
    cash_and_carry_tops(&mut looked);
    cash_and_carry_tops(&mut plain);
    assert_eq!(looked.arb.look(), (None, d("0.01")));
    assert_eq!(looked.market(), plain.market());
    let net = plain.arb.records()[0].expected_net;
    assert_eq!(looked.arb.look().0, Some(net));
}

#[test]
fn tau_gates_the_start() {
    let mut p = params(&every());
    p.tau = d("1000");
    let mut r = run(p);
    cash_and_carry_tops(&mut r);
    assert!(r.market().is_empty());
}

#[test]
fn the_largest_net_edge_wins() {
    // Three candidates over a net of 0.01: cash and carry on F1 (about
    // 1.8, first in order), the calendar F1 / F2 (about 5.8) and cash and
    // carry on F2 at 110.00 / 110.10 (about 7.7, last): the largest wins.
    let mut r = run(params(&every()));
    cash_and_carry_tops(&mut r);
    r.tops.insert(F2, top(11_000, 11_010));
    r.market();
    assert_eq!(r.arb.records()[0].relation, Relation::CashAndCarry);
    assert_eq!(r.arb.records()[0].instruments, [SPOT, F2]);
}

#[test]
fn a_tie_goes_to_the_first_candidate() {
    // Both futures quoted alike with the same discount: two equal cash and
    // carry edges; the nearer expiry comes first.
    let mut r = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut r);
    r.tops.insert(F2, top(10_300, 10_310));
    let discounts = BTreeMap::from([(E1, d("0.99")), (E2, d("0.99"))]);
    let t = r.sink.now;
    let tops = r.tops.clone();
    r.send(RelEvent::Market {
        t,
        tops,
        discounts,
        index: d("100"),
    });
    assert_eq!(r.arb.records()[0].instruments, [SPOT, F1]);
}

// ----------------------------------------------------------------- rolls

#[test]
fn an_instrument_trades_only_after_its_listing() {
    let arb = RelationArbitrageur::new(params(&every()));
    let slot = AgentSlot::new(AgentId(4), ME, arb.descriptor(), SimDuration(1));
    let mut r = Run {
        arb,
        slot,
        sink: Sink {
            now: SimTime::from_millis(5_000).unwrap(),
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
        tops: BTreeMap::new(),
        next_order: 100,
    };
    r.send(listed(SPOT));
    cash_and_carry_tops(&mut r);
    // The future is quoted but not listed to the agent yet.
    assert!(r.market().is_empty());
    // A new listing (the replacement of a roll) is a candidate at once.
    r.send(listed(F1));
    assert_eq!(r.market().len(), 2);
    assert_eq!(r.arb.universe(), [SPOT, F1]);
}

#[test]
fn a_leg_expiring_within_the_deadline_is_not_used() {
    // At E1 - 0.5 s the deadline of 1 s would outlive F1.
    let mut r = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut r);
    r.sink.now = SimTime(E1.0 - 500_000_000);
    assert!(r.market().is_empty());
    // At E1 - 2 s it may still trade.
    r.sink.now = SimTime(E1.0 - 2_000_000_000);
    assert_eq!(r.market().len(), 2);
}

#[test]
fn an_expired_instrument_leaves_the_universe() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut r);
    r.send(RelEvent::Expired(F1));
    assert!(!r.arb.universe().contains(&F1));
    assert!(r.market().is_empty());
}

// ------------------------------------ a leg removed: expiry and AdlClose

/// Starts the cash and carry package and accepts both legs.
fn started(r: &mut Run) -> (Sent, u64, Sent, u64) {
    cash_and_carry_tops(r);
    let out = sent(&r.market());
    let (spot, fut) = (out[0], out[1]);
    let os = r.accept(spot);
    let of = r.accept(fut);
    (spot, os, fut, of)
}

/// Starts the cash and carry package and fills it completely: held long
/// spot and short the future.
fn held(r: &mut Run) -> (Sent, Sent) {
    let (spot, os, fut, of) = started(r);
    r.fill(os, spot, spot.lots);
    r.done(os, Terminal::Filled);
    r.fill(of, fut, fut.lots);
    r.done(of, Terminal::Filled);
    (spot, fut)
}

fn cancelled() -> Terminal {
    Terminal::Cancelled(CancelReason::Requested)
}

#[test]
fn a_completed_package_is_held_and_does_not_block_the_next() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    assert!(!r.arb.is_working());
    assert_eq!(r.arb.positions(), [(0, vec![(SPOT, 1), (F1, -100)])]);
    assert_eq!(r.arb.executed_by_relation()[&Relation::CashAndCarry], 1);
    assert!(r.arb.records()[0].executed);
    // The next market data starts another package.
    assert_eq!(r.market().len(), 2);
    assert_eq!(r.arb.records().len(), 2);
}

#[test]
fn the_expiry_of_a_held_leg_unwinds_the_others() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    let out = r.send(RelEvent::Expired(F1));
    assert_eq!(shape(&out), [(SPOT, Side::Sell, 1, None)]);
    assert_eq!(r.arb.records()[0].removal, Some(LegRemoval::Expiry(F1)));
    // The unwind executes: the package is flat and dropped.
    let u = sent(&out)[0];
    let ou = r.accept(u);
    r.fill(ou, u, 1);
    r.done(ou, Terminal::Filled);
    assert!(r.arb.positions().is_empty());
}

#[test]
fn the_expiry_of_a_working_leg_cancels_and_unwinds() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (spot, os, _fut, of) = started(&mut r);
    r.fill(os, spot, 1);
    r.done(os, Terminal::Filled);
    let out = r.send(RelEvent::Expired(F1));
    // The future's live order is cancelled; the spot bought is sold.
    assert_eq!(cancels(&out), [of]);
    assert_eq!(shape(&out), [(SPOT, Side::Sell, 1, None)]);
    assert!(!r.arb.is_working());
}

#[test]
fn a_partial_adl_keeps_the_matched_package_and_unwinds_the_excess() {
    // Two XYZ: 2 spot lots, 200 future lots. ADL closes 40 future lots:
    // the legs hold 2 and 1.6 XYZ, the matched package on the 1 XYZ grid
    // is 1 XYZ, so 1 spot lot and 60 future lots are unwound.
    let mut p = params(&[Relation::CashAndCarry]);
    p.package = d("2");
    let mut r = run(p);
    held(&mut r);
    let out = r.adl(F1, 40, -160);
    assert_eq!(
        shape(&out),
        [(SPOT, Side::Sell, 1, None), (F1, Side::Buy, 60, None)]
    );
    assert_eq!(
        r.arb.records()[0].removal,
        Some(LegRemoval::Adl {
            instrument: F1,
            lots: 40
        })
    );
    assert_eq!(r.arb.positions(), [(0, vec![(SPOT, 2), (F1, -160)])]);
}

#[test]
fn an_adl_of_a_whole_leg_unwinds_the_other_legs() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    let out = r.adl(F1, 100, 0);
    assert_eq!(shape(&out), [(SPOT, Side::Sell, 1, None)]);
}

#[test]
fn an_adl_on_a_working_package_drops_its_plan() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (spot, os, fut, of) = started(&mut r);
    r.fill(os, spot, 1);
    r.fill(of, fut, 50);
    // Half the future filled and both orders still live as far as the
    // agent knows: both are cancelled. ADL closes 20 of the 50 future
    // lots; 1 XYZ of spot against 0.3 XYZ of future matches nothing on
    // the 1 XYZ grid, so both legs are unwound.
    let out = r.adl(F1, 20, -30);
    assert_eq!(cancels(&out), [os, of]);
    assert_eq!(
        shape(&out),
        [(SPOT, Side::Sell, 1, None), (F1, Side::Buy, 30, None)]
    );
    assert!(!r.arb.is_working());
}

#[test]
fn an_adl_never_closes_past_flat() {
    // 30 future lots filled, an ADL of 50: the leg is flat, not long, and
    // nothing is left to unwind.
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (_spot, _os, fut, of) = started(&mut r);
    r.fill(of, fut, 30);
    let out = r.adl(F1, 50, 0);
    assert!(shape(&out).is_empty());
    assert_eq!(r.arb.positions(), [(0, vec![(SPOT, 0), (F1, 0)])]);
}

#[test]
fn an_adl_is_taken_from_the_oldest_package_first() {
    // Two held packages, each short 100 future lots. An ADL of 150 closes
    // the first package's 100 and 50 of the second's.
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    held(&mut r);
    let out = r.adl(F1, 150, -50);
    assert_eq!(
        shape(&out),
        [
            (SPOT, Side::Sell, 1, None),
            (SPOT, Side::Sell, 1, None),
            (F1, Side::Buy, 50, None)
        ]
    );
    let removal = |i: usize| r.arb.records()[i].removal;
    assert_eq!(
        removal(0),
        Some(LegRemoval::Adl {
            instrument: F1,
            lots: 100
        })
    );
    assert_eq!(
        removal(1),
        Some(LegRemoval::Adl {
            instrument: F1,
            lots: 50
        })
    );
}

#[test]
fn an_adl_on_another_instrument_is_ignored() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    assert!(r.adl(PERP, 5, 0).is_empty());
    assert_eq!(r.arb.records()[0].removal, None);
}

#[test]
fn a_late_entry_fill_after_a_removal_is_unwound() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (spot, os, fut, of) = started(&mut r);
    r.fill(os, spot, 1);
    r.adl(SPOT, 1, 0);
    // The future fills before its cancel lands: 100 short, bought back.
    let out = r.fill(of, fut, 100);
    assert_eq!(shape(&out), [(F1, Side::Buy, 100, None)]);
}

#[test]
fn a_failed_leg_unwinds_the_filled_ones() {
    // The plan's fallback: the future is rejected, the spot bought is
    // unwound at market.
    let mut r = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut r);
    let out = sent(&r.market());
    let (spot, fut) = (out[0], out[1]);
    let os = r.accept(spot);
    r.fill(os, spot, 1);
    r.done(os, Terminal::Filled);
    let out = r.report(CoreOutput::Rejected {
        owner: Owner::Agent(AgentId(4)),
        cl_ord_id: ClOrdId(fut.cl),
        reason: RejectReason::NotActive,
    });
    assert_eq!(shape(&out), [(SPOT, Side::Sell, 1, None)]);
    assert!(!r.arb.is_working());
}

#[test]
fn an_unwind_left_is_retried_then_stuck() {
    let mut p = params(&[Relation::CashAndCarry]);
    p.unwind_retries = 1;
    let mut r = run(p);
    held(&mut r);
    // No quotes while the unwind is retried, so no other package starts.
    r.tops.clear();
    let out = r.adl(F1, 100, 0);
    let u1 = sent(&out)[0];
    let o1 = r.accept(u1);
    // Nothing executes: the unwind ends with its lot left.
    r.done(o1, cancelled());
    // The next market sends it again (the one retry).
    let out = r.market();
    assert_eq!(shape(&out), [(SPOT, Side::Sell, 1, None)]);
    let u2 = sent(&out)[0];
    let o2 = r.accept(u2);
    r.done(o2, cancelled());
    // No retry left: stuck, residual visible.
    assert!(sent(&r.market()).is_empty());
    assert!(r.arb.is_stuck());
    assert_eq!(r.arb.positions(), [(0, vec![(SPOT, 1), (F1, 0)])]);
    // With an edge quoted again, nothing new starts while stuck.
    cash_and_carry_tops(&mut r);
    assert!(sent(&r.market()).is_empty());
    assert_eq!(r.arb.records().len(), 1);
}

#[test]
fn executed_counts_only_with_a_fill_on_every_leg() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (spot, os, _fut, _of) = started(&mut r);
    r.fill(os, spot, 1);
    assert!(r.arb.executed_by_relation().is_empty());
    assert!(!r.arb.records()[0].executed);
}

#[test]
fn the_record_keeps_the_first_removal() {
    // An ADL, then the expiry of the same leg: the record names the ADL.
    let mut p = params(&[Relation::CashAndCarry]);
    p.package = d("2");
    let mut r = run(p);
    held(&mut r);
    r.adl(F1, 40, -160);
    r.send(RelEvent::Expired(F1));
    assert_eq!(
        r.arb.records()[0].removal,
        Some(LegRemoval::Adl {
            instrument: F1,
            lots: 40
        })
    );
}

// ------------------------------------------------- inputs to arbitrage-rs

mod expected {
    //! The expected nets, computed with arbitrage-rs from the fixture's
    //! numbers, to pin the inputs the agent builds: carry from the
    //! discount factors, funding intervals to the expiry, fees and sizes.
    use super::d;
    use arbitrage_rs::linear::{
        CalendarInput, CashAndCarryInput, LinearLeg, LinearTerms, evaluate_calendar,
        evaluate_cash_and_carry,
    };
    use arbitrage_rs::parity::{
        OptionFee, ParityFuture, ParityInput, ParityOption, SyntheticInput, evaluate_synthetic,
    };
    use arbitrage_rs::{
        Currency, Decimal, FeeRate, Instrument, InstrumentId, Level, Price, Quantity, Rounding,
        Timestamp, TopOfBook,
    };

    const NOW_MS: i64 = 5_000;
    const E1_MS: i64 = 10_000_000;
    const E2_MS: i64 = 20_000_000;

    fn q(v: &str) -> Quantity {
        Quantity::new(d(v)).unwrap()
    }

    fn book(bid: &str, ask: &str) -> TopOfBook {
        TopOfBook {
            bid: Some(Level::new(Price::new(d(bid)).unwrap(), q("100000"))),
            ask: Some(Level::new(Price::new(d(ask)).unwrap(), q("100000"))),
        }
    }

    fn id(n: u32) -> InstrumentId {
        InstrumentId::new(&n.to_string()).unwrap()
    }

    fn leg(n: u32, expiry: Option<i64>, m: &str, b: (&str, &str)) -> LinearLeg {
        LinearLeg {
            instrument: expiry.map_or_else(
                || Instrument::undated(id(n)),
                |e| Instrument::dated(id(n), Timestamp::from_millis(e)),
            ),
            book: book(b.0, b.1),
            contract_size: q(m),
            lot: q("1"),
            fee: FeeRate::from_bps(d("5")).unwrap(),
        }
    }

    fn terms() -> LinearTerms {
        LinearTerms {
            as_of: Timestamp::from_millis(NOW_MS),
            quote_currency: Currency::new("USDC").unwrap(),
            package: q("1"),
            fee_dp: 6,
            fee_rounding: Rounding::TowardZero,
            edge_dp: 6,
            edge_rounding: Rounding::HalfEven,
        }
    }

    /// Spot against F1 at D = 0.99: carry `1 / 0.99 - 1` over one unit.
    pub fn cash_and_carry() -> Decimal {
        let one = Decimal::ONE;
        evaluate_cash_and_carry(&CashAndCarryInput {
            terms: terms(),
            spot: leg(0, None, "1", ("100.00", "100.10")),
            future: leg(2, Some(E1_MS), "0.01", ("103.00", "103.10")),
            carry_rate: one / d("0.99") - one,
            time_to_expiry: one,
        })
        .unwrap()
        .executable()
        .unwrap()
        .expected_net
        .amount()
    }

    /// F1 against F2 at D1 = 0.99, D2 = 0.98: carry `0.99 / 0.98 - 1`.
    pub fn calendar() -> Decimal {
        let one = Decimal::ONE;
        evaluate_calendar(&CalendarInput {
            terms: terms(),
            near: leg(2, Some(E1_MS), "0.01", ("101.00", "101.10")),
            far: leg(3, Some(E2_MS), "0.01", ("110.00", "110.10")),
            carry_rate: d("0.99") / d("0.98") - one,
            time_between: one,
            funding: None,
        })
        .unwrap()
        .executable()
        .unwrap()
        .expected_net
        .amount()
    }

    /// K 100 against the perpetual, funding 1 bp at 103 for
    /// `ceil((10 000 s - 5 s) / 1 000 s) = 10` intervals.
    pub fn synthetic() -> Decimal {
        let option = |n: u32, b: (&str, &str)| ParityOption {
            instrument: Instrument::dated(id(n), Timestamp::from_millis(E1_MS)),
            book: book(b.0, b.1),
            contract_size: q("0.1"),
            lot: q("1"),
            fee: OptionFee::UnderlyingCapped {
                rate: FeeRate::from_bps(d("3")).unwrap(),
                cap: d("0.125"),
            },
        };
        let perp = leg(1, None, "1", ("103.00", "103.10"));
        evaluate_synthetic(&SyntheticInput {
            parity: ParityInput {
                as_of: Timestamp::from_millis(NOW_MS),
                quote_currency: Currency::new("USDC").unwrap(),
                strike: Price::new(d("100")).unwrap(),
                discount: d("0.99"),
                index: Price::new(d("100")).unwrap(),
                call: option(12, ("6.00", "6.10")),
                put: option(13, ("4.90", "5.00")),
                future: ParityFuture {
                    instrument: perp.instrument,
                    book: perp.book,
                    contract_size: perp.contract_size,
                    lot: perp.lot,
                    fee: perp.fee,
                },
                package: q("1"),
                fee_dp: 6,
                fee_rounding: Rounding::TowardZero,
                edge_dp: 6,
                edge_rounding: Rounding::HalfEven,
            },
            funding: Some(arbitrage_rs::linear::PerpFunding {
                rate: d("0.0001"),
                mark: Price::new(d("103")).unwrap(),
                intervals: 10,
            }),
        })
        .unwrap()
        .executable()
        .unwrap()
        .expected_net
        .amount()
    }
}

#[test]
fn cash_and_carry_reads_its_carry_from_the_discount_factor() {
    let mut r = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut r);
    r.market();
    assert_eq!(r.arb.records()[0].expected_net, expected::cash_and_carry());
}

#[test]
fn a_dated_calendar_carries_the_ratio_of_discount_factors() {
    let mut r = run(params(&[Relation::Calendar]));
    r.tops.insert(F1, top(10_100, 10_110));
    r.tops.insert(F2, top(11_000, 11_010));
    r.market();
    assert_eq!(r.arb.records()[0].expected_net, expected::calendar());
}

#[test]
fn the_synthetic_holds_funding_to_the_expiry() {
    let mut r = run(params(&[Relation::Synthetic]));
    r.funding("0.0001", "103");
    r.tops.insert(C100, top(600, 610));
    r.tops.insert(P100, top(490, 500));
    r.tops.insert(PERP, top(10_300, 10_310));
    r.market();
    assert_eq!(r.arb.records()[0].expected_net, expected::synthetic());
}

#[test]
fn a_roll_replaces_the_expired_future_in_the_calendar() {
    // F1 settles; F4, the replacement listed by the roll, expires after
    // F2. The calendar then pairs F2 (near) with F4 (far).
    const F4: InstrumentId = InstrumentId(4);
    const E4: SimTime = SimTime(30_000_000_000_000);
    let mut r = run(params(&[Relation::Calendar]));
    r.send(RelEvent::Expired(F1));
    r.tops.insert(F1, top(10_100, 10_110));
    r.tops.insert(F2, top(11_000, 11_010));
    // Only the settled F1 and F2 are quoted: no pair.
    assert!(r.market().is_empty());
    r.send(RelEvent::Listed {
        spec: spec(F4, InstrumentKind::Future, E4),
        taker_bps: d("5"),
    });
    r.tops.insert(F4, top(12_000, 12_010));
    let discounts = BTreeMap::from([(E2, d("0.98")), (E4, d("0.97"))]);
    let t = r.sink.now;
    let tops = r.tops.clone();
    let out = r.send(RelEvent::Market {
        t,
        tops,
        discounts,
        index: d("100"),
    });
    assert_eq!(
        shape(&out),
        [
            (F2, Side::Buy, 100, Some(11_010)),
            (F4, Side::Sell, 100, Some(12_000))
        ]
    );
    assert_eq!(r.arb.records()[0].instruments, [F2, F4]);
}

/// Fills every order of a just started package completely.
fn complete(r: &mut Run, out: &[OrderCommand]) {
    for s in sent(out) {
        let o = r.accept(s);
        r.fill(o, s, s.lots);
        r.done(o, Terminal::Filled);
    }
}

#[test]
fn an_adl_is_taken_only_from_packages_of_the_closed_side() {
    // Package 0: the perpetual basis, short 1 perpetual lot. Packages 1
    // to 3: perpetual / F2 calendars, each long 1 perpetual lot. Net long
    // 2. The venue closes 1 long lot (position 1 after): it comes from
    // the oldest long package, 1, never from the short package 0.
    let mut r = run(params(&[Relation::PerpBasis, Relation::Calendar]));
    r.funding("0", "101");
    r.tops.insert(SPOT, top(10_000, 10_010));
    r.tops.insert(PERP, top(10_100, 10_110));
    let out = r.market();
    assert_eq!(r.arb.records()[0].relation, Relation::PerpBasis);
    complete(&mut r, &out);
    r.tops.remove(&SPOT);
    r.tops.insert(F2, top(11_000, 11_010));
    for _ in 0..3 {
        let out = r.market();
        complete(&mut r, &out);
    }
    assert_eq!(r.arb.records().len(), 4);
    assert!(
        r.arb.records()[1..]
            .iter()
            .all(|x| x.relation == Relation::Calendar)
    );
    let out = r.adl(PERP, 1, 1);
    // Package 1 lost its perpetual leg: its F2 short is bought back.
    assert_eq!(shape(&out), [(F2, Side::Buy, 100, None)]);
    assert_eq!(r.arb.records()[0].removal, None);
    assert_eq!(
        r.arb.records()[1].removal,
        Some(LegRemoval::Adl {
            instrument: PERP,
            lots: 1
        })
    );
    assert!(r.arb.adl_gaps().is_empty());
}

#[test]
fn a_close_that_takes_the_account_flat_reads_the_side_from_its_packages() {
    // Short 1 (basis) and long 2 (calendars): net long 1. A close of 1
    // that leaves the account flat closed a long lot.
    let mut r = run(params(&[Relation::PerpBasis, Relation::Calendar]));
    r.funding("0", "101");
    r.tops.insert(SPOT, top(10_000, 10_010));
    r.tops.insert(PERP, top(10_100, 10_110));
    let out = r.market();
    complete(&mut r, &out);
    r.tops.remove(&SPOT);
    r.tops.insert(F2, top(11_000, 11_010));
    for _ in 0..2 {
        let out = r.market();
        complete(&mut r, &out);
    }
    r.adl(PERP, 1, 0);
    assert_eq!(r.arb.records()[0].removal, None);
    assert!(r.arb.records()[1].removal.is_some());
    assert!(r.arb.adl_gaps().is_empty());
}

#[test]
fn lots_no_package_held_are_a_gap_that_stops_the_agent() {
    // 30 future lots filled, the venue closes 50: 20 are not the agent's
    // packages'. The gap is recorded and no new package starts.
    let mut r = run(params(&[Relation::CashAndCarry]));
    let (_spot, _os, fut, of) = started(&mut r);
    r.fill(of, fut, 30);
    r.adl(F1, 50, 0);
    assert_eq!(
        r.arb.adl_gaps(),
        [AdlGap {
            instrument: F1,
            lots: 50,
            unmatched: 20,
            reported: 0,
            held: 0
        }]
    );
    assert!(r.arb.is_stuck());
    cash_and_carry_tops(&mut r);
    assert!(sent(&r.market()).is_empty());
    assert_eq!(r.arb.records().len(), 1);
}

#[test]
fn a_reported_position_that_differs_from_the_packages_is_a_gap() {
    // Held short 100; the venue closes 10 and reports -50, not -90.
    let mut r = run(params(&[Relation::CashAndCarry]));
    held(&mut r);
    r.adl(F1, 10, -50);
    assert_eq!(
        r.arb.adl_gaps(),
        [AdlGap {
            instrument: F1,
            lots: 10,
            unmatched: 0,
            reported: -50,
            held: -90
        }]
    );
    assert!(r.arb.is_stuck());
}

#[test]
fn candidates_are_scanned_at_most_once_per_interval() {
    // With a 1 s interval, an edge that appears 0.5 s after an empty scan
    // waits for the next scan at 1 s.
    let mut p = params(&[Relation::CashAndCarry]);
    p.scan_interval = SimDuration::from_millis(1_000).unwrap();
    let mut r = run(p);
    assert!(r.market().is_empty());
    cash_and_carry_tops(&mut r);
    r.sink.now = SimTime(r.sink.now.0 + 500_000_000);
    assert!(r.market().is_empty());
    r.sink.now = SimTime(r.sink.now.0 + 500_000_000);
    assert_eq!(r.market().len(), 2);
}

// ---------------------------------------------------------------- slippage

fn with_future_slippage(k: u32) -> RelArbParams {
    let mut p = params(&[Relation::CashAndCarry]);
    p.slippage = xynthex_agents::relation_arb::Slippage {
        future: k,
        ..Default::default()
    };
    p
}

#[test]
fn slippage_prices_each_leg_beyond_its_top() {
    // Five ticks on futures, none on spot: the future is sold at
    // 103.00 - 0.05, the spot bought at its ask.
    let mut r = run(with_future_slippage(5));
    cash_and_carry_tops(&mut r);
    assert_eq!(
        shape(&r.market()),
        [
            (SPOT, Side::Buy, 1, Some(10_010)),
            (F1, Side::Sell, 100, Some(10_295))
        ]
    );
}

#[test]
fn the_edge_is_evaluated_at_the_worst_prices() {
    // Selling the future 0.05 lower costs 0.05 of gross and saves
    // 0.05 * 5e-4 = 0.000025 of fee: the net is 0.049975 lower.
    let mut a = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut a);
    a.market();
    let mut b = run(with_future_slippage(5));
    cash_and_carry_tops(&mut b);
    b.market();
    assert_eq!(
        a.arb.records()[0].expected_net - b.arb.records()[0].expected_net,
        d("0.049975")
    );
}

#[test]
fn tau_is_cleared_at_the_worst_prices() {
    // A tau between the net at the top and the net at the worst prices:
    // traded without slippage, not with it.
    let mut a = run(params(&[Relation::CashAndCarry]));
    cash_and_carry_tops(&mut a);
    a.market();
    let tau = a.arb.records()[0].expected_net - d("0.01");
    let mut p = with_future_slippage(5);
    p.tau = tau;
    let mut b = run(p);
    cash_and_carry_tops(&mut b);
    assert!(b.market().is_empty());
}

#[test]
fn a_bid_within_the_slippage_is_not_tradable() {
    // A future bid of 3 ticks with 5 ticks of slippage leaves no price to
    // sell at. The spot has no bid, so the reverse direction is not
    // quoted either, and with any edge accepted nothing trades.
    let mut p = with_future_slippage(5);
    p.tau = d("-1000");
    let mut r = run(p);
    r.tops.insert(
        SPOT,
        BookTop {
            bid: None,
            ask: Some((Ticks(10_010), Lots(10_000))),
        },
    );
    r.tops.insert(F1, top(3, 4));
    assert!(r.market().is_empty());
    // At 6 ticks the bid survives the slippage (1 tick) and it trades.
    r.tops.insert(F1, top(6, 7));
    assert_eq!(
        shape(&r.market()),
        [
            (SPOT, Side::Buy, 1, Some(10_010)),
            (F1, Side::Sell, 100, Some(1))
        ]
    );
    assert!(r.market().is_empty());
}

// ------------------------------------------------------- fractional lots

/// Spot as the R-FULL grid lists it: a contract of 1 XYZ traded in lots of
/// 0.001 XYZ.
fn fine_spot() -> RelEvent {
    let RelEvent::Listed { spec: s, taker_bps } = listed(SPOT) else {
        unreachable!()
    };
    let mut spec = s.spec().clone();
    spec.lot = d("0.001");
    RelEvent::Listed {
        spec: spec.validate(CashQuantum::MICRO).unwrap(),
        taker_bps,
    }
}

/// A run of `arb` with spot in lots of 0.001 XYZ and the rest of the
/// fixture.
fn run_fine(arb: RelationArbitrageur) -> Run {
    let slot = AgentSlot::new(AgentId(4), ME, arb.descriptor(), SimDuration(1));
    let mut r = Run {
        arb,
        slot,
        sink: Sink {
            now: SimTime::from_millis(5_000).unwrap(),
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
        tops: BTreeMap::new(),
        next_order: 100,
    };
    r.send(fine_spot());
    for id in ALL.into_iter().filter(|i| *i != SPOT) {
        r.send(listed(id));
    }
    r
}

/// feat/arb-packages: a package of 0.5 XYZ is 500 spot lots and 50 future
/// lots. arbitrage-rs counts a package in whole contracts, and half a spot
/// contract is none, so without `with_lot_contracts` the cash and carry
/// is never sent; with it the arbitrageur counts one contract a lot and
/// sends both legs at the same size.
#[test]
fn a_fractional_package_trades_spot_in_its_lots() {
    let mut p = params(&[Relation::CashAndCarry]);
    p.package = d("0.5");
    let tops = |r: &mut Run| {
        r.tops.insert(
            SPOT,
            BookTop {
                bid: Some((Ticks(10_000), Lots(1_000_000))),
                ask: Some((Ticks(10_010), Lots(1_000_000))),
            },
        );
        r.tops.insert(F1, top(10_300, 10_310));
    };
    let mut before = run_fine(RelationArbitrageur::new(p.clone()));
    tops(&mut before);
    assert!(before.market().is_empty());
    assert!(before.arb.records().is_empty());
    let mut r = run_fine(RelationArbitrageur::new(p).with_lot_contracts());
    tops(&mut r);
    assert_eq!(r.arb.package_lots(SPOT), Some(500));
    assert_eq!(r.arb.package_lots(F1), Some(50));
    assert_eq!(r.arb.package_lots(InstrumentId(99)), None);
    assert_eq!(
        shape(&r.market()),
        [
            (SPOT, Side::Buy, 500, Some(10_010)),
            (F1, Side::Sell, 50, Some(10_300))
        ]
    );
    assert_eq!(r.arb.records()[0].relation, Relation::CashAndCarry);
}
