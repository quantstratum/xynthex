//! The property test of the incremental scenario figures
//! (`docs/design/margin-incremental.md` section 6, step 1b): random
//! sequences of orders, cancels, replaces and fills over several accounts
//! and instruments, with marks, scenario values and the index moving, each
//! admission an evaluation site whose oracle (debug builds) compares the
//! record with a fresh read and E1 to E4 from the record with today's
//! path, term by term.
//!
//! The steps are steered to cross a position's sign (fills both ways), the
//! linear net's sign, a growth of `K*` (marks and the index with more
//! decimals) and a fall of an evaluation's `K` (back to fewer), a candidate
//! on a new line with a larger scale (a limit with more decimals than the
//! record holds), and a missing mark (an instrument whose mark goes away).

use proptest::prelude::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use uuid::Uuid;
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

use crate::SimBookClock;
use crate::exchange::{CoreInput, Exchange};
use crate::ledger::collateral::MarginParams;
use crate::ledger::fees::{FeeBasis, FeeSchedule};
use crate::ledger::{Ledger, LedgerInput};
use crate::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif,
};
use crate::outputs::CoreOutput;
use crate::posting::{FillPrices, LedgeredExchange};
use crate::risk::Gate;
use crate::router::Router;
use crate::scenario_margin::{MarginRule, OptionScenarios, PmParams};

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const CALL: InstrumentId = InstrumentId(2);
const PUT: InstrumentId = InstrumentId(3);
const INSTRUMENTS: [InstrumentId; 3] = [PERP, CALL, PUT];
const ACCOUNTS: [AccountId; 3] = [AccountId(1), AccountId(2), AccountId(3)];

fn spec(id: InstrumentId, kind: InstrumentKind, lot: Decimal) -> ValidatedSpec {
    spec_sized(id, kind, lot, Decimal::ONE)
}

fn spec_sized(
    id: InstrumentId,
    kind: InstrumentKind,
    lot: Decimal,
    size: Decimal,
) -> ValidatedSpec {
    let dated = matches!(kind, InstrumentKind::Option { .. }).then(|| DatedTerms {
        expiry: SimTime::from_millis(10_000_000).unwrap(),
        listing_time: SimTime(0),
        settlement_window: SimDuration::from_millis(1_000).unwrap(),
        date_key: None,
    });
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: size,
        tick: Decimal::new(1, 2),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

/// The instruments, the perp of contract size `perp_size`.
pub(crate) fn specs_with(perp_size: Decimal) -> Vec<ValidatedSpec> {
    let option = |strike, right| InstrumentKind::Option { strike, right };
    vec![
        spec(SPOT, InstrumentKind::Spot, Decimal::new(1, 3)),
        spec_sized(PERP, InstrumentKind::Perpetual, Decimal::ONE, perp_size),
        spec(CALL, option(100, OptionRight::Call), Decimal::new(1, 1)),
        spec(PUT, option(100, OptionRight::Put), Decimal::ONE),
    ]
}

pub(crate) fn fees(spec: &ValidatedSpec) -> FeeSchedule {
    let basis = if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
        FeeBasis::UnderlyingCapped {
            cap: Decimal::new(125, 3),
        }
    } else {
        FeeBasis::Notional
    };
    FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis,
    }
}

/// One step of a sequence.
#[derive(Debug, Clone)]
enum Step {
    /// A limit order: account, instrument, buy, price (ticks), lots.
    Limit(usize, usize, bool, u128, u64),
    /// Cancels the account's `n`-th live order.
    Cancel(usize, usize),
    /// Replaces the account's `n`-th live order: price, lots.
    Replace(usize, usize, u128, u64),
    /// Sets an instrument's mark: one of a few values with different
    /// scales, or none.
    Mark(usize, usize),
    /// Sets an option's scenario values around its mark, with a slope.
    Values(usize, i64),
    /// Sets the index: one of a few values with different scales.
    Index(usize),
    /// A collateral view of every account (the venue's evaluation site).
    Views,
}

/// The marks the steps choose from: scales 0 to 3, and none.
fn marks() -> [Option<Decimal>; 6] {
    [
        Some(Decimal::new(100, 0)),
        Some(Decimal::new(1005, 1)),
        Some(Decimal::new(9925, 2)),
        Some(Decimal::new(101125, 3)),
        Some(Decimal::new(5, 0)),
        None,
    ]
}
fn indices() -> [Decimal; 4] {
    [
        Decimal::new(100, 0),
        Decimal::new(1005, 1),
        Decimal::new(9975, 2),
        Decimal::new(100125, 3),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        6 => (0..3_usize, 0..3_usize, any::<bool>(), 9_000_u128..11_000, 1..6_u64)
            .prop_map(|(a, i, b, p, q)| Step::Limit(a, i, b, p, q)),
        1 => (0..3_usize, 0..4_usize).prop_map(|(a, n)| Step::Cancel(a, n)),
        1 => (0..3_usize, 0..4_usize, 9_000_u128..11_000, 1..6_u64)
            .prop_map(|(a, n, p, q)| Step::Replace(a, n, p, q)),
        2 => (0..3_usize, 0..6_usize).prop_map(|(i, m)| Step::Mark(i, m)),
        1 => (1..3_usize, -60_i64..60).prop_map(|(i, s)| Step::Values(i, s)),
        1 => (0..4_usize).prop_map(Step::Index),
        1 => Just(Step::Views),
    ]
}

/// The prices as they are now.
struct Now {
    marks: BTreeMap<InstrumentId, Decimal>,
    index: Decimal,
}

impl crate::ledger::collateral::Prices for Now {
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
        Self::with(Decimal::ONE, 5_000_000_000)
    }

    /// A world whose perp has contract size `perp_size`, and whose first
    /// two accounts hold `cash` quanta.
    fn with(perp_size: Decimal, cash: i128) -> Self {
        let pm = PmParams::default();
        let (clock, _setter) = SimBookClock::pair();
        let router = Router::new(clock, Uuid::from_u128(1), false);
        let mut ledger = Ledger::new(
            CashQuantum::MICRO,
            &ACCOUNTS,
            specs_with(perp_size)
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
                grants: vec![
                    (ACCOUNTS[0], CashQ(cash), BaseQ(0)),
                    (ACCOUNTS[1], CashQ(cash), BaseQ(0)),
                    (ACCOUNTS[2], CashQ(60_000_000), BaseQ(0)),
                ],
            })
            .unwrap();
        let gate = Gate::new(MarginParams::default(), None).with_rule(MarginRule::ScenarioPm(pm));
        let mut venue = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
        for s in specs_with(perp_size) {
            venue
                .list(s, Ticks(1_000), orderbook_rs::STPMode::CancelTaker)
                .unwrap();
        }
        let marks = Rc::new(RefCell::new(BTreeMap::from([
            (PERP, Decimal::new(100, 0)),
            (CALL, Decimal::new(5, 0)),
            (PUT, Decimal::new(5, 0)),
        ])));
        let mut w = Self {
            venue,
            marks,
            index: Rc::new(RefCell::new(Decimal::new(100, 0))),
            seq: 0,
        };
        w.values(CALL, 50);
        w.values(PUT, -50);
        w
    }

    /// `account` takes `q` lots of `id` from the second account at `price`
    /// ticks, outside the book (a ledger fill: journaled like any write).
    fn hold(&mut self, account: AccountId, id: InstrumentId, q: i64, price: u128) {
        use crate::ledger::{Fill, Side as LedgerSide};
        use xynthex_types::{ExecId, TradeId};
        self.seq += 1;
        let seq = Seq(self.seq);
        let mark = self.marks.borrow().get(&id).copied();
        self.venue
            .ledger_mut()
            .apply(&LedgerInput::Fill(Fill {
                seq,
                t: SimTime::from_millis(self.seq).unwrap(),
                trade: TradeId(1_000_000 + self.seq),
                maker_exec: ExecId { seq, index: 0 },
                taker_exec: ExecId { seq, index: 1 },
                instrument: id,
                maker: ACCOUNTS[1],
                taker: account,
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
            }))
            .unwrap();
    }

    /// Sets `id`'s mark to `value` (the venue's mark hook).
    fn mark(&mut self, id: InstrumentId, value: Decimal) {
        self.marks.borrow_mut().insert(id, value);
        self.venue.exchange_mut().admission_mut().mark_changed(id);
    }

    /// The records' counters.
    fn stats(&self) -> crate::scenario_incremental::PmStats {
        self.venue.exchange().admission().pm_stats()
    }

    /// Every account's collateral view, the venue's evaluation site.
    fn views(&self) {
        let prices = Now {
            marks: self.marks.borrow().clone(),
            index: *self.index.borrow(),
        };
        for account in ACCOUNTS {
            self.venue.pm_sync(Some(account), &prices);
        }
    }

    fn values(&mut self, id: InstrumentId, slope: i64) {
        let base = self
            .marks
            .borrow()
            .get(&id)
            .copied()
            .unwrap_or(Decimal::new(5, 0));
        let values: OptionScenarios = PmParams::default()
            .points()
            .into_iter()
            .map(|(x, v)| {
                let value = base + Decimal::from(slope) * x + Decimal::new(2, 0) * v;
                ((x, v), value.max(Decimal::ZERO))
            })
            .collect();
        self.venue
            .exchange_mut()
            .admission_mut()
            .set_scenarios(id, values);
    }

    fn send(&mut self, command: OrderCommand) -> Vec<CoreOutput> {
        self.seq += 1;
        let t = SimTime::from_millis(self.seq).unwrap();
        let (marks, index) = (self.marks.clone(), self.index.clone());
        let prices = move |id| FillPrices {
            index: *index.borrow(),
            mark: marks.borrow().get(&id).copied(),
        };
        self.venue
            .apply_admitted(Seq(self.seq), t, &CoreInput::Order(command), &prices)
    }

    fn live(&self, account: AccountId, n: usize) -> Option<crate::orders::OrderEntry> {
        self.venue
            .exchange()
            .table()
            .iter()
            .filter(|e| e.account == account)
            .nth(n)
            .copied()
    }

    fn apply(&mut self, step: &Step) {
        match *step {
            Step::Limit(a, i, buy, price, qty) => {
                let account = ACCOUNTS[a];
                let cl = self.seq + 1;
                self.send(OrderCommand::New(NewOrder {
                    flags: crate::orders::OrderFlags::NONE,
                    owner: Owner::Agent(AgentId(account.get())),
                    account,
                    cl_ord_id: ClOrdId(cl),
                    instrument: INSTRUMENTS[i],
                    side: if buy { Side::Buy } else { Side::Sell },
                    qty: Lots(qty),
                    kind: OrderKind::Limit {
                        price: Ticks(price),
                        tif: Tif::Gtc,
                    },
                }));
            }
            Step::Cancel(a, n) => {
                if let Some(e) = self.live(ACCOUNTS[a], n) {
                    self.send(OrderCommand::Cancel(CancelOrder {
                        owner: e.owner,
                        order: e.id,
                    }));
                }
            }
            Step::Replace(a, n, price, qty) => {
                if let Some(e) = self.live(ACCOUNTS[a], n) {
                    self.send(OrderCommand::Replace(ReplaceOrder {
                        owner: e.owner,
                        order: e.id,
                        price: Ticks(price),
                        qty: Lots(qty),
                    }));
                }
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
            Step::Values(i, slope) => self.values(INSTRUMENTS[i], slope),
            Step::Index(i) => *self.index.borrow_mut() = indices()[i],
            Step::Views => self.views(),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        // No regressions file: a failure prints its case, and the fixed
        // and targeted tests below pin what matters.
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Every evaluation of every admission, and every account's view, from
    /// the records equals today's path (the oracle asserts it at each
    /// site); and across the cases the record answers.
    #[test]
    fn the_records_answer_as_today_through_random_sequences(steps in prop::collection::vec(step(), 1..60)) {
        let (_, fallbacks, _) = crate::scenario_terms::oracle_counts();
        let mut w = World::new();
        for s in &steps {
            w.apply(s);
        }
        w.views();
        // Wherever today's fast path answers, so does the record (no
        // fallback): a `K` or a rescale off by the index's scale shows here.
        if cfg!(debug_assertions) {
            prop_assert_eq!(crate::scenario_terms::oracle_counts().1, fallbacks, "no fallback");
        }
    }
}

/// Across the property cases the record does answer: the oracle is not
/// vacuous. One fixed sequence through fills both ways, scale changes and
/// a missing mark.
#[test]
fn a_fixed_sequence_is_answered_by_the_record() {
    let (before, _, _) = crate::scenario_terms::oracle_counts();
    let mut w = World::new();
    let steps = [
        Step::Limit(0, 0, true, 10_000, 3),
        Step::Limit(1, 0, false, 10_000, 5),
        Step::Limit(0, 1, false, 500, 4),
        Step::Limit(1, 1, true, 500, 2),
        Step::Mark(0, 1),
        Step::Index(3),
        Step::Limit(2, 2, false, 450, 2),
        Step::Values(1, 30),
        Step::Limit(0, 0, false, 10_050, 6),
        Step::Views,
        Step::Mark(2, 5),
        Step::Limit(1, 2, true, 460, 1),
        Step::Mark(2, 0),
        Step::Replace(0, 0, 10_025, 2),
        Step::Cancel(1, 0),
        Step::Views,
    ];
    for s in &steps {
        w.apply(s);
    }
    let (after, _, _) = crate::scenario_terms::oracle_counts();
    if cfg!(debug_assertions) {
        assert!(
            after > before + 20,
            "the record answered: {before} then {after}"
        );
    }
}

/// One admission of `account`: a small perp buy far from the book, so its
/// verdict runs every evaluation (E1 to E4) through the oracle.
fn probe(w: &mut World, account: usize) {
    w.apply(&Step::Limit(account, 0, true, 9_000, 1));
}

/// The index's scale decides `K` (section 5 step 1): a
/// short option whose floor term `lot + ms + U.scale + rate_scale` is the
/// largest scale, above the cash scale. The record must answer every
/// evaluation as today does, at that `K` (a `K` without the index's scale
/// falls back or differs).
#[test]
fn the_index_scale_decides_k() {
    let mut w = World::new();
    w.hold(ACCOUNTS[0], PUT, -3, 500);
    // Scale 4: 0 + 4 + 3 = 7 above the cash scale 6.
    *w.index.borrow_mut() = Decimal::new(1_001_255, 4);
    let before = w.stats().oracle;
    probe(&mut w, 0);
    w.views();
    let after = w.stats().oracle;
    if cfg!(debug_assertions) {
        assert!(after.answered > before.answered, "{before:?} {after:?}");
        assert_eq!(after.fallbacks, before.fallbacks, "no fallback: {after:?}");
    }
}

/// `A >= 2^96` (section 5 step 1): a perp of contract size 10^6 at a mark
/// of 12 decimals, 10^6 lots held, so `|q m| (xm + 3 x0)` at `K = 15`
/// passes `2^96`. Today's `set_terms` refuses; so must the record (an
/// answer here fails the oracle), and nothing falls back.
#[test]
fn a_bound_at_or_above_2_pow_96_is_refused_by_both() {
    let mut w = World::with(Decimal::new(1_000_000, 0), 1 << 100);
    w.mark(PERP, Decimal::new(100_123_456_789_012, 12));
    w.hold(ACCOUNTS[0], PERP, 1_000_000, 10_000);
    let before = w.stats().oracle;
    probe(&mut w, 0);
    w.views();
    let after = w.stats().oracle;
    if cfg!(debug_assertions) {
        assert!(after.outside > before.outside, "both refused: {after:?}");
        assert_eq!(after.fallbacks, before.fallbacks, "{after:?}");
    }
    // Back under the bound (one lot), the record answers again.
    w.hold(ACCOUNTS[0], PERP, -999_999, 10_000);
    let before = w.stats().oracle;
    probe(&mut w, 0);
    if cfg!(debug_assertions) {
        assert!(w.stats().oracle.answered > before.answered);
    }
}

/// `K > 28` (section 5.2): a held perp's mark with 26 decimals needs
/// `K = 26 + 3 = 29`. The record's figures are dropped (a line cannot be
/// held at that `K*`) and today's path refuses too; when the mark is back
/// to two decimals the figures are rebuilt and answer.
#[test]
fn a_k_above_28_drops_the_figures_and_they_are_rebuilt() {
    let mut w = World::new();
    w.hold(ACCOUNTS[0], PERP, 2, 10_000);
    probe(&mut w, 0);
    let built = w.stats();
    w.mark(
        PERP,
        Decimal::from_i128_with_scale(10_000_000_000_000_000_000_000_000_000, 26),
    );
    let before = w.stats().oracle;
    probe(&mut w, 0);
    let dropped = w.stats();
    if cfg!(debug_assertions) {
        assert!(
            dropped.builds > built.builds,
            "the figures were built anew: {dropped:?}"
        );
        assert!(
            dropped.rescales > built.rescales,
            "because a line needs a larger K*"
        );
        assert_eq!(
            dropped.oracle.answered, before.answered,
            "nothing answered past 28"
        );
        assert!(dropped.oracle.outside > before.outside);
        assert_eq!(dropped.oracle.fallbacks, before.fallbacks);
    }
    w.mark(PERP, Decimal::new(10_025, 2));
    let before = w.stats().oracle;
    probe(&mut w, 0);
    if cfg!(debug_assertions) {
        assert!(
            w.stats().oracle.answered > before.answered,
            "rebuilt and answering"
        );
        assert_eq!(w.stats().oracle.fallbacks, before.fallbacks);
    }
}

/// A candidate on a new line past `K = 28` (the evaluation's `Grow`): the
/// account holds a put only; its perp candidate's mark has 26 decimals.
/// E3 and E4 are refused by both paths; E1 and E2 (without it) answer.
#[test]
fn a_candidate_past_28_is_refused_by_both() {
    let mut w = World::new();
    w.hold(ACCOUNTS[0], PUT, -2, 500);
    probe(&mut w, 0);
    w.apply(&Step::Cancel(0, 0));
    w.mark(
        PERP,
        Decimal::from_i128_with_scale(10_000_000_000_000_000_000_000_000_000, 26),
    );
    let before = w.stats().oracle;
    probe(&mut w, 0);
    let after = w.stats().oracle;
    if cfg!(debug_assertions) {
        assert!(
            after.answered > before.answered,
            "E1 and E2 answer: {after:?}"
        );
        assert!(
            after.outside >= before.outside + 2,
            "E3 and E4 refused: {after:?}"
        );
        assert_eq!(after.fallbacks, before.fallbacks);
    }
}
