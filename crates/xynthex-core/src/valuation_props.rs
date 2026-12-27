//! The property test of the valuation records under M2 (XM8-22,
//! `docs/design/incremental-valuation.md` section 6): random sequences of
//! orders, fills outside the book (both ways, through zero), mark writes
//! and removals, index moves and settlements over several accounts, each
//! collateral view an evaluation site whose oracle (debug builds) compares
//! the record's view with the fold's.

use proptest::prelude::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use uuid::Uuid;
use xynthex_types::{
    AccountId, AgentId, BaseQ, CashQ, CashQuantum, ClOrdId, Decimal, ExecId, InstrumentId, Lots,
    Seq, SimTime, Ticks, TradeId,
};

use crate::SimBookClock;
use crate::exchange::{CoreInput, Exchange};
use crate::ledger::collateral::{MarginParams, Prices};
use crate::ledger::{Fill, Ledger, LedgerInput, Side as LedgerSide};
use crate::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use crate::posting::{FillPrices, LedgeredExchange};
use crate::risk::Gate;
use crate::router::Router;
use crate::scenario_props::{fees, specs_with};
use crate::valuation::ValuationStats;

const PERP: InstrumentId = InstrumentId(1);
const CALL: InstrumentId = InstrumentId(2);
const PUT: InstrumentId = InstrumentId(3);
const INSTRUMENTS: [InstrumentId; 3] = [PERP, CALL, PUT];
const ACCOUNTS: [AccountId; 3] = [AccountId(1), AccountId(2), AccountId(3)];
/// The options' expiry (`scenario_props::spec_sized`).
const EXPIRY_MS: u64 = 10_000_000;

#[derive(Debug, Clone)]
enum Step {
    /// A limit order: account, instrument, buy, price (ticks), lots.
    Limit(usize, usize, bool, u128, u64),
    /// A fill outside the book: account, instrument, signed lots, price.
    Hold(usize, usize, i64, u128),
    /// Sets an instrument's mark to one of a few values, or removes it.
    Mark(usize, usize),
    /// Sets the index to one of a few values.
    Index(usize),
    /// Settles an option at a price (its positions close).
    Settle(usize, i64),
    /// Every account's collateral view.
    Views,
}

fn marks() -> [Option<Decimal>; 5] {
    [
        Some(Decimal::new(100, 0)),
        Some(Decimal::new(1005, 1)),
        Some(Decimal::new(9925, 2)),
        Some(Decimal::new(5, 0)),
        None,
    ]
}

fn indices() -> [Decimal; 3] {
    [
        Decimal::new(100, 0),
        Decimal::new(1005, 1),
        Decimal::new(100125, 3),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (0..3_usize, 0..3_usize, any::<bool>(), 9_000_u128..11_000, 1..6_u64)
            .prop_map(|(a, i, b, p, q)| Step::Limit(a, i, b, p, q)),
        4 => (0..3_usize, 0..3_usize, -6_i64..7, 9_000_u128..11_000)
            .prop_map(|(a, i, q, p)| Step::Hold(a, i, q, p)),
        2 => (0..3_usize, 0..5_usize).prop_map(|(i, m)| Step::Mark(i, m)),
        1 => (0..3_usize).prop_map(Step::Index),
        1 => (1..3_usize, 90_i64..110).prop_map(|(i, p)| Step::Settle(i, p)),
        3 => Just(Step::Views),
    ]
}

struct Now {
    marks: BTreeMap<InstrumentId, Decimal>,
    index: Decimal,
}

impl Prices for Now {
    fn index(&self) -> Decimal {
        self.index
    }
    fn mark(&self, id: InstrumentId) -> Option<Decimal> {
        self.marks.get(&id).copied()
    }
}

struct World {
    venue: LedgeredExchange<Gate>,
    marks: Rc<RefCell<BTreeMap<InstrumentId, Decimal>>>,
    index: Rc<RefCell<Decimal>>,
    seq: u64,
}

impl World {
    fn new() -> Self {
        Self::with_aggregates(true)
    }

    /// The world with the M2 admission aggregates on (as the venue sets
    /// them) or off (a bare gate, whose host reports no mark writes).
    fn with_aggregates(on: bool) -> Self {
        let (clock, _setter) = SimBookClock::pair();
        let router = Router::new(clock, Uuid::from_u128(1), false);
        let mut ledger = Ledger::new(
            CashQuantum::MICRO,
            &ACCOUNTS,
            specs_with(Decimal::ONE)
                .into_iter()
                .map(|s| {
                    let f = fees(&s);
                    (s, f)
                })
                .collect(),
        )
        .unwrap();
        ledger
            .apply(&LedgerInput::Endowment {
                seq: Seq(0),
                t: SimTime(0),
                grants: ACCOUNTS
                    .iter()
                    .map(|a| (*a, CashQ(5_000_000_000), BaseQ(1_000)))
                    .collect(),
            })
            .unwrap();
        // M2: the default rule.
        let mut gate = Gate::new(MarginParams::default(), None);
        gate.set_admission_aggregates(on);
        let mut venue = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
        for s in specs_with(Decimal::ONE) {
            venue
                .list(s, Ticks(1_000), orderbook_rs::STPMode::CancelTaker)
                .unwrap();
        }
        Self {
            venue,
            marks: Rc::new(RefCell::new(BTreeMap::from([
                (PERP, Decimal::new(100, 0)),
                (CALL, Decimal::new(5, 0)),
                (PUT, Decimal::new(5, 0)),
            ]))),
            index: Rc::new(RefCell::new(Decimal::new(100, 0))),
            seq: 0,
        }
    }

    fn next(&mut self) -> (Seq, SimTime) {
        self.seq += 1;
        (Seq(self.seq), SimTime::from_millis(self.seq).unwrap())
    }

    fn stats(&self) -> ValuationStats {
        self.venue.exchange().admission().valuation_stats()
    }

    /// Every account's view through the evaluation site; the oracle
    /// compares each with the fold.
    fn views(&self) {
        self.views_at(&MarginParams::default());
    }

    fn views_at(&self, params: &MarginParams) {
        let prices = Now {
            marks: self.marks.borrow().clone(),
            index: *self.index.borrow(),
        };
        for account in ACCOUNTS {
            let _ = self.venue.pm_view(account, &prices, params, None);
        }
    }

    fn apply(&mut self, step: &Step) {
        match *step {
            Step::Limit(a, i, buy, price, qty) => {
                let account = ACCOUNTS[a];
                let (seq, t) = self.next();
                let (marks, index) = (self.marks.clone(), self.index.clone());
                let prices = move |id| FillPrices {
                    index: *index.borrow(),
                    mark: marks.borrow().get(&id).copied(),
                };
                self.venue.apply_admitted(
                    seq,
                    t,
                    &CoreInput::Order(OrderCommand::New(NewOrder {
                        flags: crate::orders::OrderFlags::NONE,
                        owner: Owner::Agent(AgentId(account.get())),
                        account,
                        cl_ord_id: ClOrdId(seq.0),
                        instrument: INSTRUMENTS[i],
                        side: if buy { Side::Buy } else { Side::Sell },
                        qty: Lots(qty),
                        kind: OrderKind::Limit {
                            price: Ticks(price),
                            tif: Tif::Gtc,
                        },
                    })),
                    &prices,
                );
            }
            Step::Hold(a, i, q, price) => {
                if q == 0 || a == 1 {
                    return;
                }
                let (seq, t) = self.next();
                let id = INSTRUMENTS[i];
                let mark = self.marks.borrow().get(&id).copied();
                // A settled instrument refuses fills: that is fine.
                let _ = self.venue.ledger_mut().apply(&LedgerInput::Fill(Fill {
                    seq,
                    t,
                    trade: TradeId(1_000_000 + seq.0),
                    maker_exec: ExecId { seq, index: 0 },
                    taker_exec: ExecId { seq, index: 1 },
                    instrument: id,
                    maker: ACCOUNTS[1],
                    taker: ACCOUNTS[a],
                    aggressor: if q > 0 {
                        LedgerSide::Buy
                    } else {
                        LedgerSide::Sell
                    },
                    price: Ticks(price),
                    quantity: Lots(q.unsigned_abs()),
                    index: *self.index.borrow(),
                    mark,
                    maker_leg: None,
                    taker_leg: None,
                }));
            }
            Step::Mark(i, m) => {
                let id = INSTRUMENTS[i];
                match marks()[m] {
                    Some(v) => {
                        self.marks.borrow_mut().insert(id, v);
                    }
                    None => {
                        self.marks.borrow_mut().remove(&id);
                    }
                }
                self.venue.exchange_mut().admission_mut().mark_changed(id);
            }
            Step::Index(i) => *self.index.borrow_mut() = indices()[i],
            Step::Settle(i, price) => {
                let (seq, _) = self.next();
                let _ = self.venue.ledger_mut().apply(&LedgerInput::Settle {
                    seq,
                    t: SimTime::from_millis(EXPIRY_MS).unwrap(),
                    instrument: INSTRUMENTS[i],
                    expiry: SimTime::from_millis(EXPIRY_MS).unwrap(),
                    price: Decimal::from(price),
                });
            }
            Step::Views => self.views(),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Every view from a record equals the fold (the oracle asserts it at
    /// each evaluation site, debug builds).
    #[test]
    fn the_records_value_as_the_fold_through_random_sequences(
        steps in prop::collection::vec(step(), 1..80)
    ) {
        let mut w = World::new();
        for s in &steps {
            w.apply(s);
        }
        w.views();
    }
}

/// The oracle is not vacuous: a fixed sequence is answered warm, with
/// positions recomputed alone, and rebuilt on new prices.
#[test]
fn a_fixed_sequence_is_answered_from_the_records() {
    let mut w = World::new();
    for s in [
        Step::Hold(0, 0, 3, 10_000),
        Step::Hold(2, 1, -2, 500),
        Step::Views,
        Step::Views,
        Step::Hold(0, 0, -5, 10_100),
        Step::Views,
        Step::Mark(0, 1),
        Step::Views,
        Step::Index(2),
        Step::Views,
        Step::Settle(1, 101),
        Step::Views,
        Step::Mark(0, 4),
        Step::Views,
    ] {
        w.apply(&s);
    }
    let s = w.stats();
    assert!(s.warm >= 3, "{s:?}");
    assert!(s.builds >= 6, "{s:?}");
    assert!(s.updates >= 1, "{s:?}");
    assert!(
        s.fallbacks >= 1,
        "a missing mark is left to the fold: {s:?}"
    );
}

/// A view at other margin parameters is not answered from records taken
/// at the old ones: they are cleared and rebuilt, and the oracle holds at
/// both.
#[test]
fn other_margin_parameters_rebuild_the_records() {
    let mut w = World::new();
    w.apply(&Step::Hold(0, 0, 3, 10_000));
    w.apply(&Step::Hold(2, 1, -2, 500));
    w.views();
    w.views();
    let before = w.stats();
    let other = MarginParams {
        im_rate: Decimal::new(25, 2),
        ..MarginParams::default()
    };
    w.views_at(&other);
    let after = w.stats();
    assert_eq!(
        after.warm, before.warm,
        "nothing warm at new params: {after:?}"
    );
    assert!(after.builds > before.builds, "{after:?}");
    w.views_at(&other);
    assert!(w.stats().warm > after.warm, "warm again at the same params");
}

/// With the admission aggregates off the records never answer: a host
/// that reports no mark writes keeps the fold.
#[test]
fn a_gate_without_the_aggregates_keeps_the_fold() {
    let mut w = World::with_aggregates(false);
    w.apply(&Step::Hold(0, 0, 3, 10_000));
    w.views();
    w.views();
    assert_eq!(w.stats(), ValuationStats::default());
}

/// Records from an earlier "on" period are not read after the aggregates
/// were off: a mark written meanwhile without a report is seen at the
/// next view, which the oracle checks against the fold.
#[test]
fn turning_the_aggregates_on_again_starts_from_cleared_records() {
    let mut w = World::new();
    w.apply(&Step::Hold(0, 0, 3, 10_000));
    w.views();
    let before = w.stats();
    w.venue.set_admission_aggregates(false);
    // A mark write the host does not report while the aggregates are off.
    w.marks.borrow_mut().insert(PERP, Decimal::new(130, 0));
    w.venue.set_admission_aggregates(true);
    w.views();
    let after = w.stats();
    assert_eq!(after.warm, before.warm, "nothing answered warm: {after:?}");
    assert!(after.builds > before.builds, "{after:?}");
}
