//! XM4-00: the exact fixed-point figures of `xynthex-scenario-pm/1`
//! (`scenario_exact`) against margin-rs, the full recomputation, after
//! random sequences of accepts, partial fills, cancels, replaces, expiries,
//! mark updates and scenario-value updates, as XM3-18b did for the ledger
//! memo. At each step the gate's dense table equals one rebuilt from its
//! scenario values, and the amended bound's three evaluations (the
//! admission figure with `D_adm`, the scenario figures of the view, the
//! reducing test with resting orders) are equal with and without the fast
//! path. Fixed seed.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use rust_decimal_macros::dec;
use std::collections::BTreeMap;
use xynthex_core::ledger::collateral::{MarginParams, OrderRisk, Prices};
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Fill, Ledger, LedgerInput, Side};
use xynthex_core::risk::Gate;
use xynthex_core::scenario_exact::DenseScenarios;
use xynthex_core::scenario_margin::{self, MarginRule, OptionScenarios, PmParams};
use xynthex_types::{
    AccountId, AssetCode, BaseQ, CashQ, CashQuantum, DatedTerms, Decimal, ExecId, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq, SimDuration, SimTime,
    Ticks, TradeId, ValidatedSpec,
};

const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const FUT: InstrumentId = InstrumentId(2);
const CALL: InstrumentId = InstrumentId(3);
const PUT: InstrumentId = InstrumentId(4);
const SMALL_CALL: InstrumentId = InstrumentId(5);
const TRADED: [InstrumentId; 5] = [PERP, FUT, CALL, PUT, SMALL_CALL];
const OPTIONS: [InstrumentId; 3] = [CALL, PUT, SMALL_CALL];
const USDC: i128 = 1_000_000;

fn ms(x: u64) -> SimTime {
    SimTime::from_millis(x).unwrap()
}

/// Lots and contract sizes of several scales, so the fixed point aligns
/// different scales per line.
fn spec(
    id: InstrumentId,
    kind: InstrumentKind,
    lot: Decimal,
    size: Decimal,
    tick: Decimal,
) -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: size,
        tick,
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: kind.is_dated().then(|| DatedTerms {
            expiry: ms(1_806_048_000_000),
            listing_time: ms(0),
            settlement_window: SimDuration::from_millis(1_800_000).unwrap(),
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CASH.with(|c| c.get())).unwrap()
}

thread_local! {
    /// The cash quantum the specs are validated at.
    static CASH: std::cell::Cell<CashQuantum> = const { std::cell::Cell::new(CashQuantum::MICRO) };
}

fn ledger() -> Ledger {
    ledger_at(CashQuantum::MICRO)
}

fn ledger_at(cq: CashQuantum) -> Ledger {
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    CASH.with(|c| c.set(cq));
    let option = |strike, right| InstrumentKind::Option { strike, right };
    let specs = vec![
        spec(
            SPOT,
            InstrumentKind::Spot,
            dec!(0.001),
            Decimal::ONE,
            dec!(0.01),
        ),
        spec(
            PERP,
            InstrumentKind::Perpetual,
            dec!(0.01),
            Decimal::ONE,
            dec!(0.1),
        ),
        spec(
            FUT,
            InstrumentKind::Future,
            Decimal::ONE,
            dec!(0.1),
            dec!(0.01),
        ),
        spec(
            CALL,
            option(100, OptionRight::Call),
            Decimal::ONE,
            Decimal::ONE,
            dec!(0.01),
        ),
        spec(
            PUT,
            option(100, OptionRight::Put),
            Decimal::ONE,
            Decimal::ONE,
            dec!(0.01),
        ),
        spec(
            SMALL_CALL,
            option(110, OptionRight::Call),
            dec!(0.1),
            dec!(0.5),
            dec!(0.001),
        ),
    ];
    let mut l = Ledger::new(
        cq,
        &[A, B],
        specs
            .into_iter()
            .map(|s| {
                let mut f = fees;
                if matches!(s.spec().kind, InstrumentKind::Option { .. }) {
                    f.basis = FeeBasis::UnderlyingCapped { cap: dec!(0.125) };
                }
                (s, f)
            })
            .collect(),
    )
    .unwrap();
    l.apply(&LedgerInput::Endowment {
        seq: Seq(0),
        t: ms(0),
        grants: vec![
            (A, CashQ(10_000 * USDC), BaseQ(0)),
            (B, CashQ(10_000_000 * USDC), BaseQ(0)),
        ],
    })
    .unwrap();
    l
}

struct Marks(Decimal, BTreeMap<InstrumentId, Decimal>);

impl Prices for Marks {
    fn index(&self) -> Decimal {
        self.0
    }
    fn mark(&self, id: InstrumentId) -> Option<Decimal> {
        self.1.get(&id).copied()
    }
}

#[derive(Debug, Clone)]
enum Op {
    /// A new resting order: instrument, buy, lots, limit ticks.
    Accept(usize, bool, u64, u128),
    /// Order `i` fills `k` of its lots at its limit.
    Fill(usize, u64),
    Cancel(usize),
    /// Order `i` takes a new limit and quantity.
    Replace(usize, u128, u64),
    /// An option expires: its values go, its orders are cancelled and its
    /// position closes at the mark.
    Expire(usize),
    /// A new mark for an instrument, in units of `10^-scale`.
    Mark(usize, u32, u32),
    /// New scenario values for an option: base, slope, scale; `huge`
    /// takes them out of the fast domain.
    Values(usize, u32, u32, u32, bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..TRADED.len(), any::<bool>(), 1_u64..=6, 1_u128..=30_000)
            .prop_map(|(i, b, q, p)| Op::Accept(i, b, q, p)),
        2 => (0_usize..8, 1_u64..=3).prop_map(|(i, k)| Op::Fill(i, k)),
        1 => (0_usize..8).prop_map(Op::Cancel),
        1 => (0_usize..8, 1_u128..=30_000, 1_u64..=6).prop_map(|(i, p, q)| Op::Replace(i, p, q)),
        1 => (0..OPTIONS.len()).prop_map(Op::Expire),
        2 => (0..TRADED.len(), 1_u32..20_000, 0_u32..=6).prop_map(|(i, v, s)| Op::Mark(i, v, s)),
        2 => (0..OPTIONS.len(), 0_u32..5_000, 0_u32..300, 0_u32..=9, prop::bool::weighted(0.05))
            .prop_map(|(i, b, k, s, h)| Op::Values(i, b, k, s, h)),
    ]
}

struct State {
    ledger: Ledger,
    gate: Gate,
    pm: PmParams,
    marks: Marks,
    orders: Vec<OrderRisk>,
    trade: u64,
}

impl State {
    fn new() -> Self {
        let pm = PmParams::default();
        let mut s = Self {
            ledger: ledger(),
            gate: Gate::new(MarginParams::default(), None)
                .with_rule(MarginRule::ScenarioPm(pm.clone())),
            pm,
            marks: Marks(
                dec!(100),
                [
                    (PERP, dec!(100)),
                    (FUT, dec!(100.5)),
                    (CALL, dec!(5)),
                    (PUT, dec!(5)),
                    (SMALL_CALL, dec!(1.25)),
                ]
                .into_iter()
                .collect(),
            ),
            orders: Vec::new(),
            trade: 1,
        };
        for (k, id) in OPTIONS.into_iter().enumerate() {
            let v = s.values(500, 40 + 10 * u32::try_from(k).unwrap(), 2, false);
            s.gate.set_scenarios(id, v);
        }
        s
    }

    /// Values `base + slope * (100 x) + 2 v`, at least zero, at `scale`.
    fn values(&self, base: u32, slope: u32, scale: u32, huge: bool) -> OptionScenarios {
        self.pm
            .points()
            .into_iter()
            .map(|(x, v)| {
                let b = Decimal::new(i64::from(base), scale);
                let k = Decimal::new(i64::from(slope), scale);
                let mut value = (b + k * dec!(100) * x + dec!(2) * v).max(Decimal::ZERO);
                if huge {
                    value *= dec!(1e20);
                }
                ((x, v), value)
            })
            .collect()
    }

    fn positions(&self) -> BTreeMap<InstrumentId, i64> {
        self.ledger
            .positions()
            .iter()
            .filter(|((a, _), p)| *a == A && p.q != 0)
            .map(|((_, id), p)| (*id, p.q))
            .collect()
    }

    fn fill(&mut self, id: InstrumentId, buy: bool, lots: u64, price: Ticks) {
        let t = self.trade;
        self.trade += 1;
        let mark = self.marks.mark(id);
        // Fills that the ledger refuses (a price it cannot take) leave
        // the state as it was.
        let _ = self.ledger.apply(&LedgerInput::Fill(Fill {
            seq: Seq(t),
            t: ms(1),
            trade: TradeId(t),
            maker_exec: ExecId {
                seq: Seq(t),
                index: 0,
            },
            taker_exec: ExecId {
                seq: Seq(t),
                index: 1,
            },
            instrument: id,
            maker: B,
            taker: A,
            aggressor: if buy { Side::Buy } else { Side::Sell },
            price,
            quantity: Lots(lots),
            index: self.marks.0,
            mark,
            maker_leg: None,
            taker_leg: None,
        }));
    }

    fn apply(&mut self, op: &Op) {
        let pick = |n: usize, i: usize| (n > 0).then(|| i % n);
        match *op {
            Op::Accept(i, buy, qty, price) => self.orders.push(OrderRisk {
                instrument: TRADED[i],
                side: if buy { Side::Buy } else { Side::Sell },
                qty,
                price: Ticks(price),
            }),
            Op::Fill(i, k) => {
                if let Some(i) = pick(self.orders.len(), i) {
                    let o = self.orders[i];
                    let k = k.min(o.qty);
                    self.fill(o.instrument, o.side == Side::Buy, k, o.price);
                    self.orders[i].qty -= k;
                    if self.orders[i].qty == 0 {
                        self.orders.remove(i);
                    }
                }
            }
            Op::Cancel(i) => {
                if let Some(i) = pick(self.orders.len(), i) {
                    self.orders.remove(i);
                }
            }
            Op::Replace(i, price, qty) => {
                if let Some(i) = pick(self.orders.len(), i) {
                    self.orders[i].price = Ticks(price);
                    self.orders[i].qty = qty;
                }
            }
            Op::Expire(i) => {
                let id = OPTIONS[i];
                self.gate.remove_scenarios(id);
                self.orders.retain(|o| o.instrument != id);
                let q = self.positions().get(&id).copied().unwrap_or(0);
                if q != 0 {
                    let tick = self.ledger.instrument_spec(id).unwrap().spec().tick;
                    let mark = self.marks.mark(id).unwrap();
                    let price = Ticks(
                        u128::try_from((mark / tick).round().mantissa())
                            .unwrap_or(1)
                            .max(1),
                    );
                    self.fill(id, q < 0, q.unsigned_abs(), price);
                }
            }
            Op::Mark(i, v, scale) => {
                let value = Decimal::new(i64::from(v), scale).max(dec!(0.000001));
                let id = TRADED[i];
                self.marks.1.insert(id, value);
                if id == PERP {
                    self.marks.0 = value;
                }
            }
            Op::Values(i, base, slope, scale, huge) => {
                let v = self.values(base, slope, scale, huge);
                self.gate.set_scenarios(OPTIONS[i], v);
            }
        }
    }

    /// Every evaluation with and without the fast path: equal results.
    fn check(&self, fast_runs: &mut u32) -> Result<(), TestCaseError> {
        let (l, pm, prices) = (&self.ledger, &self.pm, &self.marks);
        let marks = self.gate.scenarios();
        let dense = self.gate.dense();
        prop_assert_eq!(dense, &DenseScenarios::new(pm, marks));
        let positions = self.positions();
        let rule = MarginRule::ScenarioPm(pm.clone());
        let params = MarginParams::default();
        let slow = scenario_margin::collateral_view(l, A, prices, &params, &rule, marks, None);
        let fast = scenario_margin::collateral_view_with(
            l,
            A,
            prices,
            &params,
            &rule,
            marks,
            Some(dense),
            None,
        );
        prop_assert_eq!(format!("{slow:?}"), format!("{fast:?}"));
        let slow =
            scenario_margin::admission_figure(l, A, &positions, &self.orders, prices, pm, marks);
        let fast = scenario_margin::admission_figure_with(
            l,
            A,
            &positions,
            &self.orders,
            prices,
            pm,
            marks,
            Some(dense),
        );
        prop_assert_eq!(&slow, &fast);
        if let Ok(Some(terms)) =
            scenario_margin::fast_initial_terms(l, &positions, &self.orders, prices, pm, dense)
        {
            *fast_runs += 1;
            let f = scenario_margin::figures(l, A, &positions, &self.orders, prices, pm, marks)
                .unwrap();
            let b = &f.requirement.initial;
            prop_assert_eq!(
                (
                    terms.scenario_loss,
                    terms.short_option_floor,
                    terms.linear_floor,
                    terms.figure
                ),
                (
                    b.scenario_loss,
                    b.short_option_floor,
                    b.linear_floor,
                    b.figure
                )
            );
        }
        for (k, order) in self.orders.iter().enumerate() {
            let mut resting = self.orders.clone();
            resting.remove(k);
            let slow =
                scenario_margin::reduces_risk(l, A, &positions, order, &resting, prices, pm, marks);
            let fast = scenario_margin::reduces_risk_with(
                l,
                A,
                &positions,
                order,
                &resting,
                prices,
                pm,
                marks,
                Some(dense),
            );
            prop_assert_eq!(slow, fast);
        }
        Ok(())
    }
}

#[test]
fn the_fast_figures_equal_margin_rs_after_random_sequences() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 48,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[21; 32]),
    );
    let fast_runs = std::cell::Cell::new(0_u32);
    let steps = std::cell::Cell::new(0_u32);
    runner
        .run(&prop::collection::vec(op(), 1..30), |ops| {
            let mut state = State::new();
            let mut runs = 0;
            for op in &ops {
                state.apply(op);
                state.check(&mut runs)?;
                steps.set(steps.get() + 1);
            }
            fast_runs.set(fast_runs.get() + runs);
            Ok(())
        })
        .unwrap();
    // The fast path ran on most steps: the domain is the common case.
    assert!(
        fast_runs.get() * 2 > steps.get(),
        "fast path on {} of {} steps",
        fast_runs.get(),
        steps.get()
    );
}

// ---- The rule margin-rs refuses to build ----

/// A small book under `pm` at cash quantum `cq`: the fast path must not
/// answer, and the gate's figures must be margin-rs's, error included.
fn refused(pm: PmParams, cq: CashQuantum) {
    let mut state = State::new();
    state.ledger = ledger_at(cq);
    state.pm = pm.clone();
    let marks = {
        let mut m = xynthex_core::scenario_margin::ScenarioMarks::new();
        for (k, id) in OPTIONS.into_iter().enumerate() {
            m.insert(
                id,
                state.values(500, 40 + 10 * u32::try_from(k).unwrap(), 2, false),
            );
        }
        m
    };
    state.fill(PERP, true, 300, Ticks(1_000));
    state.fill(CALL, false, 2, Ticks(500));
    let orders = vec![OrderRisk {
        instrument: PUT,
        side: Side::Sell,
        qty: 3,
        price: Ticks(450),
    }];
    let dense = DenseScenarios::new(&pm, &marks);
    let positions = state.positions();
    let l = &state.ledger;
    assert_eq!(
        scenario_margin::fast_initial_terms(l, &positions, &orders, &state.marks, &pm, &dense),
        Ok(None)
    );
    let slow =
        scenario_margin::admission_figure(l, A, &positions, &orders, &state.marks, &pm, &marks);
    let fast = scenario_margin::admission_figure_with(
        l,
        A,
        &positions,
        &orders,
        &state.marks,
        &pm,
        &marks,
        Some(&dense),
    );
    assert!(slow.is_err(), "margin-rs accepted {pm:?}: {slow:?}");
    assert_eq!(slow, fast);
    let rule = MarginRule::ScenarioPm(pm.clone());
    let params = MarginParams::default();
    let slow = scenario_margin::collateral_view(l, A, &state.marks, &params, &rule, &marks, None);
    let fast = scenario_margin::collateral_view_with(
        l,
        A,
        &state.marks,
        &params,
        &rule,
        &marks,
        Some(&dense),
        None,
    );
    assert_eq!(format!("{slow:?}"), format!("{fast:?}"));
}

#[test]
fn a_cash_scale_above_18_is_left_to_margin_rs() {
    for dp in [19, 28] {
        let cq = CashQuantum::new(Decimal::new(1, dp)).unwrap();
        refused(PmParams::default(), cq);
    }
}

#[test]
fn a_rate_outside_0_1_is_left_to_margin_rs() {
    let d = PmParams::default();
    for pm in [
        PmParams {
            short_option_floor_im: dec!(1.5),
            ..d.clone()
        },
        PmParams {
            short_option_floor_mm: dec!(-0.1),
            ..d.clone()
        },
        PmParams {
            linear_spread_floor_im: dec!(-0.5),
            ..d.clone()
        },
        PmParams {
            linear_spread_floor_mm: dec!(1.01),
            ..d.clone()
        },
    ] {
        refused(pm, CashQuantum::MICRO);
    }
}

#[test]
fn an_empty_grid_is_left_to_margin_rs() {
    let d = PmParams::default();
    for pm in [
        PmParams {
            mm_price_moves: Vec::new(),
            ..d.clone()
        },
        PmParams {
            im_price_moves: Vec::new(),
            ..d.clone()
        },
        PmParams {
            vol_moves: Vec::new(),
            ..d.clone()
        },
    ] {
        refused(pm, CashQuantum::MICRO);
    }
}

/// A dense table built for other grids is not read: the figures fall back
/// to margin-rs, equal to the slow path; the gate rebuilds its table when
/// its rule changes.
#[test]
fn a_table_built_for_other_grids_falls_back() {
    let state = State::new();
    let pm = state.pm.clone();
    let other = PmParams {
        vol_moves: vec![dec!(-0.5), dec!(0), dec!(0.5)],
        ..pm.clone()
    };
    let marks = state.gate.scenarios().clone();
    let foreign = DenseScenarios::new(&other, &marks);
    assert!(!foreign.built_for(&pm));
    assert!(state.gate.dense().built_for(&pm));
    let positions = state.positions();
    let orders = vec![OrderRisk {
        instrument: CALL,
        side: Side::Sell,
        qty: 2,
        price: Ticks(520),
    }];
    let l = &state.ledger;
    assert_eq!(
        scenario_margin::fast_initial_terms(l, &positions, &orders, &state.marks, &pm, &foreign),
        Ok(None)
    );
    assert!(
        scenario_margin::fast_initial_terms(
            l,
            &positions,
            &orders,
            &state.marks,
            &pm,
            state.gate.dense()
        )
        .unwrap()
        .is_some()
    );
    assert_eq!(
        scenario_margin::admission_figure(l, A, &positions, &orders, &state.marks, &pm, &marks),
        scenario_margin::admission_figure_with(
            l,
            A,
            &positions,
            &orders,
            &state.marks,
            &pm,
            &marks,
            Some(&foreign)
        )
    );
    let gate = state
        .gate
        .clone()
        .with_rule(MarginRule::ScenarioPm(other.clone()));
    assert!(gate.dense().built_for(&other));
    let mut fresh = DenseScenarios::new_empty();
    fresh.set(&pm, CALL, &marks[&CALL]);
    assert!(fresh.built_for(&pm));
    fresh.set(&other, PUT, &marks[&PUT]);
    assert!(fresh.built_for(&other) && !fresh.built_for(&pm));
}

// ---- The guard's whole range, single evaluations ----

/// One evaluation over random specs, rules and sizes, far beyond the
/// sequence test's comfortable range.
#[derive(Debug, Clone)]
struct Wide {
    cash_dp: u32,
    /// Lot, contract size and tick of PERP, FUT, CALL, PUT, SMALL_CALL.
    specs: Vec<(Decimal, Decimal, Decimal)>,
    pm: PmParams,
    index: Decimal,
    marks: Vec<Decimal>,
    /// Scenario values per option: one per point, or `None` for "equal to
    /// the mark", to make ties.
    values: Vec<Vec<Option<Decimal>>>,
    positions: Vec<(usize, i64)>,
    orders: Vec<(usize, bool, u64, u128)>,
}

/// A decimal `m * 10^-dp` with `m` drawn up to `max` and `dp` up to `dps`.
fn decimal(max: i64, dps: u32) -> impl Strategy<Value = Decimal> {
    (0..=max, 0..=dps).prop_map(|(m, dp)| Decimal::new(m, dp))
}

fn positive(max: i64, dps: u32) -> impl Strategy<Value = Decimal> {
    (1..=max, 0..=dps).prop_map(|(m, dp)| Decimal::new(m, dp))
}

fn rate() -> impl Strategy<Value = Decimal> {
    prop_oneof![
        Just(Decimal::ZERO),
        Just(Decimal::ONE),
        decimal(1_000, 3).prop_map(|r| r.min(Decimal::ONE))
    ]
}

/// A strictly ascending grid inside (-1, 1), possibly one-sided.
fn grid(n: usize) -> impl Strategy<Value = Vec<Decimal>> {
    prop::collection::btree_set(-999_i64..=999, 1..=n)
        .prop_map(|s| s.into_iter().map(|x| Decimal::new(x, 3)).collect())
}

fn wide() -> impl Strategy<Value = Wide> {
    // Mostly a few decimals and prices up to 100, a minority with up to 8
    // decimals (lots and sizes) and prices or scenario values with 12, so
    // `K` crosses 28 on some books.
    let small =
        |max: i64, dps: u32| prop_oneof![8 => positive(max, dps.min(3)), 1 => positive(max, dps)];
    let spec = (small(100, 8), small(100, 8), small(100, 6));
    // A price or value with 12 decimals: `d / 1000 + 10^-12`.
    let fine = |d: Decimal| d / dec!(1000) + Decimal::new(1, 12);
    let price = move || {
        (prop::bool::weighted(0.04), decimal(100_000, 3))
            .prop_map(move |(f, d)| if f { fine(d) } else { d })
    };
    // Scenario values: 12 decimals for a whole option at a time (one in
    // eight), since one fine value raises `K` for every product of it.
    let option_values = (
        prop::bool::weighted(0.125),
        prop::collection::vec(prop::option::weighted(0.8, decimal(100_000, 3)), 50),
    )
        .prop_map(move |(f, v)| {
            v.into_iter()
                .map(|d| d.map(|d| if f { fine(d) } else { d }))
                .collect::<Vec<_>>()
        });
    let pm = (grid(4), grid(4), grid(3), rate(), rate(), rate(), rate()).prop_map(
        |(im, mm, v, a, b, c, d)| {
            // A valid rule: the mm moves inside the im range and the mm
            // rates at most the im ones (`PmParams::validate`).
            let (lo, hi) = (im[0], *im.last().unwrap());
            let mut mm: Vec<Decimal> = mm.into_iter().map(|x| x.max(lo).min(hi)).collect();
            mm.dedup();
            let v: Vec<Decimal> = v.into_iter().map(|x| x.max(-Decimal::ONE)).collect();
            PmParams {
                im_price_moves: im,
                mm_price_moves: mm,
                vol_moves: v,
                short_option_floor_im: a.max(b),
                short_option_floor_mm: a.min(b),
                linear_spread_floor_im: c.max(d),
                linear_spread_floor_mm: c.min(d),
            }
        },
    );
    // Quantities by digit count: a mantissa of 1 to 9 times `10^d`. Most
    // books stay inside the `2^96` bound (`d` up to 13), a minority cross
    // it (`d` up to 18, 9e18).
    let size = prop_oneof![
        5 => (1_i64..=9, 0_u32..=12),
        1 => (1_i64..=9, 13_u32..=18),
    ]
    .prop_map(|(m, d)| m * 10_i64.pow(d));
    (
        // Cash scales mostly up to 8, a minority up to 18.
        prop_oneof![8 => 0_u32..=8, 1 => 9_u32..=18],
        prop::collection::vec(spec, 5),
        pm,
        positive(1_000_000, 4),
        // Marks: rarely zero (refused for a linear instrument, valid for an
        // option), otherwise positive.
        prop::collection::vec(
            prop_oneof![1 => Just(Decimal::ZERO), 40 => price().prop_map(|p| p.max(dec!(0.0001)))],
            5,
        ),
        prop::collection::vec(option_values, 3),
        prop::collection::vec((0_usize..5, size.clone()), 0..4).prop_map(|v| {
            v.into_iter()
                .map(|(i, q)| (i, if i % 2 == 0 { q } else { -q }))
                .collect()
        }),
        prop::collection::vec(
            (
                0_usize..5,
                any::<bool>(),
                size.prop_map(|q| q.unsigned_abs()),
                1_u128..=2_000_000,
            ),
            0..5,
        ),
    )
        .prop_map(
            |(cash_dp, specs, pm, index, marks, values, positions, orders)| Wide {
                cash_dp,
                specs,
                pm,
                index,
                marks,
                values,
                positions,
                orders,
            },
        )
}

struct WideBook {
    ledger: Ledger,
    marks: Marks,
    table: xynthex_core::scenario_margin::ScenarioMarks,
    positions: BTreeMap<InstrumentId, i64>,
    orders: Vec<OrderRisk>,
}

fn book(w: &Wide) -> Option<WideBook> {
    // The cash scale: the drawn one, raised to what every spec's `tick *
    // lot * size` needs to be whole quanta (the spot one needs 5).
    let need = w
        .specs
        .iter()
        .map(|(lot, size, tick)| (*lot * *size * *tick).normalize().scale())
        .max()
        .unwrap_or(0)
        .max(5);
    let dp = w.cash_dp.max(need);
    if dp > 18 {
        return None;
    }
    let cq = CashQuantum::new(Decimal::new(1, dp)).ok()?;
    CASH.with(|c| c.set(cq));
    let option = |strike, right| InstrumentKind::Option { strike, right };
    let kinds = [
        InstrumentKind::Perpetual,
        InstrumentKind::Future,
        option(100, OptionRight::Call),
        option(100, OptionRight::Put),
        option(110, OptionRight::Call),
    ];
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let mut specs = vec![(
        spec(
            SPOT,
            InstrumentKind::Spot,
            dec!(0.001),
            Decimal::ONE,
            dec!(0.01),
        ),
        fees,
    )];
    for (k, (lot, size, tick)) in w.specs.iter().enumerate() {
        let mut s = InstrumentSpec {
            id: TRADED[k],
            symbol: String::new(),
            kind: kinds[k],
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: *size,
            tick: *tick,
            lot: *lot,
            min_qty: Lots(1),
            max_qty: Lots(u64::MAX / 2),
            fee_schedule: FeeScheduleId(0),
            dated: kinds[k].is_dated().then(|| DatedTerms {
                expiry: ms(1_806_048_000_000),
                listing_time: ms(0),
                settlement_window: SimDuration::from_millis(1_800_000).unwrap(),
                date_key: None,
            }),
        };
        s.symbol = s.canonical_symbol().ok()?;
        let mut f = fees;
        if matches!(kinds[k], InstrumentKind::Option { .. }) {
            f.basis = FeeBasis::UnderlyingCapped { cap: dec!(0.125) };
        }
        specs.push((s.validate(cq).ok()?, f));
    }
    let ledger = Ledger::new(cq, &[A, B], specs).ok()?;
    let mut table = xynthex_core::scenario_margin::ScenarioMarks::new();
    for (k, id) in OPTIONS.into_iter().enumerate() {
        let mark = w.marks[TRADED.iter().position(|t| *t == id).unwrap()];
        table.insert(
            id,
            w.pm.points()
                .into_iter()
                .zip(&w.values[k])
                .map(|(p, v)| (p, v.unwrap_or(mark)))
                .collect(),
        );
    }
    let mut positions = BTreeMap::new();
    for (i, q) in &w.positions {
        if *q != 0 {
            positions.insert(TRADED[*i], *q);
        }
    }
    let orders = w
        .orders
        .iter()
        .map(|(i, buy, qty, price)| OrderRisk {
            instrument: TRADED[*i],
            side: if *buy { Side::Buy } else { Side::Sell },
            qty: *qty,
            price: Ticks(*price),
        })
        .collect();
    let marks = Marks(
        w.index,
        TRADED
            .iter()
            .copied()
            .zip(w.marks.iter().copied())
            .collect(),
    );
    Some(WideBook {
        ledger,
        marks,
        table,
        positions,
        orders,
    })
}

/// Fast and margin-rs agree on one evaluation: the admission figure, the
/// reducing test of each order against the others, and the `im` terms when
/// the fast path answers. Returns whether it answered.
/// How one evaluation went.
struct Agreed {
    /// The fast path answered.
    answered: bool,
    /// The book holds a position or an order.
    non_empty: bool,
    /// margin-rs computed the figures (not an error).
    margin_rs_ok: bool,
}

fn agree(b: &WideBook, pm: &PmParams) -> Result<Agreed, TestCaseError> {
    let dense = DenseScenarios::new(pm, &b.table);
    let (l, p) = (&b.ledger, &b.marks);
    let slow = scenario_margin::admission_figure(l, A, &b.positions, &b.orders, p, pm, &b.table);
    let fast = scenario_margin::admission_figure_with(
        l,
        A,
        &b.positions,
        &b.orders,
        p,
        pm,
        &b.table,
        Some(&dense),
    );
    prop_assert_eq!(&slow, &fast);
    for (k, order) in b.orders.iter().enumerate() {
        let mut resting = b.orders.clone();
        resting.remove(k);
        let slow =
            scenario_margin::reduces_risk(l, A, &b.positions, order, &resting, p, pm, &b.table);
        let fast = scenario_margin::reduces_risk_with(
            l,
            A,
            &b.positions,
            order,
            &resting,
            p,
            pm,
            &b.table,
            Some(&dense),
        );
        prop_assert_eq!(slow, fast);
    }
    let answered = matches!(
        scenario_margin::fast_initial_terms(l, &b.positions, &b.orders, p, pm, &dense),
        Ok(Some(_))
    );
    let f = scenario_margin::figures(l, A, &b.positions, &b.orders, p, pm, &b.table);
    if answered {
        prop_assert!(
            f.is_ok(),
            "the fast path answered where margin-rs fails: {f:?}"
        );
    }
    Ok(Agreed {
        answered,
        non_empty: !b.positions.is_empty() || !b.orders.is_empty(),
        margin_rs_ok: f.is_ok(),
    })
}

#[test]
fn the_fast_figures_equal_margin_rs_over_the_guards_range() {
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 1_400,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[34; 32]),
    );
    let built = std::cell::Cell::new(0_u32);
    let answered = std::cell::Cell::new(0_u32);
    let fallback_compared = std::cell::Cell::new(0_u32);
    // Answered non-empty books by the digit count of their largest
    // quantity: 1 to 5, 6 to 10, 11 to 14, 15 to 19.
    let histogram = std::cell::RefCell::new([0_u32; 4]);
    let bump = |c: &std::cell::Cell<u32>| c.set(c.get() + 1);
    runner
        .run(&wide(), |w| {
            prop_assume!(w.pm.validate().is_ok());
            let Some(b) = book(&w) else {
                return Ok(());
            };
            bump(&built);
            let a = agree(&b, &w.pm)?;
            if a.answered && a.non_empty {
                bump(&answered);
                let largest = w
                    .positions
                    .iter()
                    .map(|(_, q)| q.unsigned_abs())
                    .chain(w.orders.iter().map(|o| o.2))
                    .max()
                    .unwrap_or(0);
                let digits = largest.checked_ilog10().map_or(1, |d| d + 1);
                let bucket = match digits {
                    0..=5 => 0,
                    6..=10 => 1,
                    11..=14 => 2,
                    _ => 3,
                };
                histogram.borrow_mut()[bucket] += 1;
            }
            if !a.answered && a.margin_rs_ok {
                bump(&fallback_compared);
            }
            Ok(())
        })
        .unwrap();
    eprintln!(
        "wide: {} books, {} non-empty answered by the fast path, {} fallbacks margin-rs computed",
        built.get(),
        answered.get(),
        fallback_compared.get()
    );
    let histogram = histogram.into_inner();
    eprintln!(
        "wide: answered by largest quantity's digits (1-5, 6-10, 11-14, 15-19): {histogram:?}"
    );
    // Both sides of the guard carry real comparisons. With the fixed seed
    // (1,400 cases, about 27 s in debug): 1,399 books, 552 non-empty
    // books the fast path answered, 395 fallbacks where margin-rs computed
    // the figures (not an error); the answered books by the digit count of
    // their largest quantity: 78 (1 to 5), 204 (6 to 10), 212 (11 to 14),
    // 58 (15 to 19). The floors leave margin under those counts.
    assert!(answered.get() >= FLOOR_ANSWERED, "{}", answered.get());
    assert!(
        fallback_compared.get() >= FLOOR_FALLBACK,
        "{}",
        fallback_compared.get()
    );
    // Large quantities inside the domain, not only small ones.
    assert!(
        histogram.iter().all(|n| *n >= FLOOR_BUCKET),
        "{histogram:?}"
    );
}

const FLOOR_ANSWERED: u32 = 500;
const FLOOR_FALLBACK: u32 = 300;
const FLOOR_BUCKET: u32 = 40;

/// The guard's edge, by bisection of one quantity: the last size the fast
/// path answers for, the first it does not, and one far beyond, all equal
/// to margin-rs.
#[test]
fn the_guards_edge_by_bisection() {
    let pm = PmParams::default();
    let w = Wide {
        cash_dp: 6,
        specs: vec![
            (dec!(0.00000001), dec!(0.1), dec!(0.0001)),
            (dec!(0.001), Decimal::ONE, dec!(0.01)),
            (dec!(0.01), dec!(0.5), dec!(0.001)),
            (Decimal::ONE, Decimal::ONE, dec!(0.01)),
            (dec!(0.1), dec!(0.25), dec!(0.001)),
        ],
        pm: pm.clone(),
        index: dec!(1234.5678),
        marks: vec![
            dec!(1234.5678),
            dec!(1240.25),
            dec!(55.125),
            dec!(48.5),
            dec!(12.5),
        ],
        values: (0..3)
            .map(|k| {
                (0..50)
                    .map(|j| Some(Decimal::new(1_000 + 37 * j + 500 * k, 2)))
                    .collect()
            })
            .collect(),
        positions: vec![(1, 7), (2, -3)],
        orders: vec![(2, false, 4, 5_600), (3, true, 2, 4_000)],
    };
    let with = |q: i64| -> WideBook {
        let mut w = w.clone();
        w.positions.push((0, q));
        book(&w).unwrap()
    };
    let answers = |q: i64| {
        let b = with(q);
        let dense = DenseScenarios::new(&pm, &b.table);
        scenario_margin::fast_initial_terms(
            &b.ledger,
            &b.positions,
            &b.orders,
            &b.marks,
            &pm,
            &dense,
        )
        .unwrap()
        .is_some()
    };
    let (mut lo, mut hi) = (1_i64, i64::MAX / 4);
    assert!(answers(lo) && !answers(hi));
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if answers(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    eprintln!("edge: last inside {lo}, first outside {hi}");
    for q in [lo, hi, hi.saturating_mul(3)] {
        agree(&with(q), &pm).unwrap();
    }
    assert!(answers(lo) && !answers(hi));
}
