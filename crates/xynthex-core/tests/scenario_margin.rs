//! The X-M3 margin rule `xynthex-scenario-pm/1` (ADR 0014 section 6; the
//! XM3-13 row of its section 7), computed by margin-rs `scenario-pm/2` over
//! the core's scenario values.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use rust_decimal::RoundingStrategy;
use rust_decimal_macros::dec;
use std::collections::BTreeMap;
use xynthex_core::ledger::collateral::{AccountState, MarginParams, OrderRisk, Prices};
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Fill, Ledger, LedgerInput, Side};
use xynthex_core::margin_view::{MarginView, PositionLine, linear_im_v1};
use xynthex_core::scenario_margin::{
    self, M2_RULE_ID, MarginRule, PmParams, SCENARIO_PM_RULE_ID, ScenarioMarks,
};
use xynthex_types::{
    AccountId, AssetCode, BaseQ, CashQ, CashQuantum, DatedTerms, Decimal, ExecId, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq, SimDuration, SimTime,
    Ticks, TradeId, ValidatedSpec,
};

const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const PERP: InstrumentId = InstrumentId(1);
const FUT: InstrumentId = InstrumentId(2);
const CALL: InstrumentId = InstrumentId(3);
const PUT: InstrumentId = InstrumentId(4);
const SPOT: InstrumentId = InstrumentId(0);
const USDC: i128 = 1_000_000;

fn ms(x: u64) -> SimTime {
    SimTime::from_millis(x).unwrap()
}

fn spec(id: InstrumentId, kind: InstrumentKind, lot: Decimal) -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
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
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn ledger() -> Ledger {
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let option = |strike, right| InstrumentKind::Option { strike, right };
    let specs = vec![
        spec(SPOT, InstrumentKind::Spot, dec!(0.001)),
        spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
        spec(FUT, InstrumentKind::Future, Decimal::ONE),
        spec(CALL, option(100, OptionRight::Call), Decimal::ONE),
        spec(PUT, option(100, OptionRight::Put), Decimal::ONE),
    ];
    let mut l = Ledger::new(
        CashQuantum::MICRO,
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
            (A, CashQ(1_000 * USDC), BaseQ(0)),
            (B, CashQ(1_000_000 * USDC), BaseQ(0)),
        ],
    })
    .unwrap();
    l
}

/// `A` takes `q` lots of `id` from `B` at `price` (ticks of 0.01): a long
/// for `q > 0`.
fn hold(l: &mut Ledger, trade: u64, id: InstrumentId, q: i64, price: u128) {
    let (maker, taker, aggressor) = if q > 0 {
        (B, A, Side::Buy)
    } else {
        (B, A, Side::Sell)
    };
    l.apply(&LedgerInput::Fill(Fill {
        seq: Seq(trade),
        t: ms(1),
        trade: TradeId(trade),
        maker_exec: ExecId {
            seq: Seq(trade),
            index: 0,
        },
        taker_exec: ExecId {
            seq: Seq(trade),
            index: 1,
        },
        instrument: id,
        maker,
        taker,
        aggressor,
        price: Ticks(price),
        quantity: Lots(q.unsigned_abs()),
        index: dec!(100),
        mark: Some(dec!(100)),
        maker_leg: None,
        taker_leg: None,
    }))
    .unwrap();
}

struct Marks(Decimal, Vec<(InstrumentId, Decimal)>);

impl Prices for Marks {
    fn index(&self) -> Decimal {
        self.0
    }
    fn mark(&self, id: InstrumentId) -> Option<Decimal> {
        self.1.iter().find(|(i, _)| *i == id).map(|(_, m)| *m)
    }
}

fn marks() -> Marks {
    Marks(
        dec!(100),
        vec![
            (PERP, dec!(100)),
            (FUT, dec!(100)),
            (CALL, dec!(5)),
            (PUT, dec!(5)),
        ],
    )
}

/// Option values a delta-0.5 call and put would take: `m + d * 100 * x`
/// plus `2 * v`, never below zero (any non-negative values do).
fn scenarios(pm: &PmParams) -> ScenarioMarks {
    let mut out = ScenarioMarks::new();
    for (id, d) in [(CALL, dec!(0.5)), (PUT, dec!(-0.5))] {
        out.insert(
            id,
            pm.points()
                .into_iter()
                .map(|(x, v)| {
                    (
                        (x, v),
                        (dec!(5) + d * dec!(100) * x + dec!(2) * v).max(dec!(0)),
                    )
                })
                .collect(),
        );
    }
    out
}

fn figures(l: &Ledger, pm: &PmParams, orders: &[OrderRisk]) -> scenario_margin::PmFigures {
    let positions: BTreeMap<InstrumentId, i64> = l
        .positions()
        .iter()
        .filter(|((a, _), p)| *a == A && p.q != 0)
        .map(|((_, id), p)| (*id, p.q))
        .collect();
    scenario_margin::figures(l, A, &positions, orders, &marks(), pm, &scenarios(pm)).unwrap()
}

fn view(l: &Ledger, rule: &MarginRule) -> xynthex_core::ledger::collateral::CollateralView {
    let pm = rule.pm().cloned().unwrap_or_default();
    scenario_margin::collateral_view(
        l,
        A,
        &marks(),
        &MarginParams::default(),
        rule,
        &scenarios(&pm),
        None,
    )
    .unwrap()
}

#[test]
fn the_rule_ids() {
    assert_eq!(MarginRule::default(), MarginRule::M2);
    assert_eq!(MarginRule::M2.id(), M2_RULE_ID);
    assert_eq!(M2_RULE_ID, "xynthex-m2/1");
    assert_eq!(
        MarginRule::M2V2.id(),
        xynthex_core::scenario_margin::M2_V2_RULE_ID
    );
    assert_eq!(MarginRule::M2V2.id(), "xynthex-m2/2");
    assert!(MarginRule::M2V2.pm().is_none());
    assert!(MarginRule::M2V2.is_m2_v2());
    assert!(!MarginRule::M2.is_m2_v2());
    assert_eq!(MarginRule::M2V4.id(), "xynthex-m2/4");
    assert_eq!(MarginRule::M2V4.m2_version(), Some(4));
    assert!(MarginRule::M2V4.is_m2_v2() && MarginRule::M2V4.cancels_when_stressed());
    for replayed in [MarginRule::M2, MarginRule::M2V2, MarginRule::M2V3] {
        assert!(!replayed.tests_reducing_loss() && !replayed.cancels_unpayable_losses());
    }
    assert_eq!(
        MarginRule::ScenarioPm(PmParams::default()).id(),
        SCENARIO_PM_RULE_ID
    );
    assert_eq!(SCENARIO_PM_RULE_ID, "xynthex-scenario-pm/1");
    assert_eq!(PmParams::default().validate(), Ok(()));
    let mut p = PmParams::default();
    p.im_price_moves.swap(0, 1);
    assert_eq!(p.validate(), Err("pm.im_price_moves"));
    let p = PmParams {
        vol_moves: vec![],
        ..PmParams::default()
    };
    assert_eq!(p.validate(), Err("pm.vol_moves"));
    let p = PmParams {
        mm_price_moves: vec![dec!(-1)],
        ..PmParams::default()
    };
    assert_eq!(p.validate(), Err("pm.mm_price_moves"));
    let p = PmParams {
        linear_spread_floor_mm: dec!(1.5),
        ..PmParams::default()
    };
    assert_eq!(p.validate(), Err("pm.linear_spread_floor_mm"));
}

/// One linear position gives exactly the `linear-im/1` figures, with a mark
/// that does not round evenly and a non-zero spread floor: `G` is zero for
/// one position.
#[test]
fn one_linear_position_gives_the_linear_im_v1_figures() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 3, 10_000);
    let pm = PmParams {
        linear_spread_floor_im: dec!(0.02),
        linear_spread_floor_mm: dec!(0.01),
        ..PmParams::default()
    };
    let odd = Marks(dec!(100), vec![(PERP, dec!(33.3333333))]);
    let positions = BTreeMap::from([(PERP, 3)]);
    let f =
        scenario_margin::figures(&l, A, &positions, &[], &odd, &pm, &ScenarioMarks::new()).unwrap();
    // 3 * 33.3333333 * 0.10 = 9.99999999, up to 10.000000; mm 4.999999995
    // up to 5.000000.
    assert_eq!((f.im, f.mm), (10 * USDC, 5 * USDC));
    let m2 = l
        .collateral_view(A, &odd, &MarginParams::default(), None)
        .unwrap();
    assert_eq!((f.im, f.mm), (m2.im, m2.mm));
    let mv = MarginView {
        seq: Seq(1),
        view: m2,
        positions: vec![PositionLine {
            instrument: PERP,
            kind: InstrumentKind::Perpetual,
            contracts: dec!(3),
            multiplier: Decimal::ONE,
            mark: Some(dec!(33.3333333)),
            basis: 0,
        }],
        reservations: vec![],
    };
    let reference = linear_im_v1(&mv, 6).unwrap();
    assert_eq!(
        (
            f.requirement.requirement.initial,
            f.requirement.requirement.maintenance
        ),
        (reference.initial, reference.maintenance)
    );
    assert_eq!(f.requirement.initial.linear_floor, Decimal::ZERO);
}

#[test]
fn a_long_option_alone_needs_nothing() {
    let mut l = ledger();
    hold(&mut l, 1, CALL, 10, 500);
    let f = figures(&l, &PmParams::default(), &[]);
    assert_eq!((f.im, f.mm), (0, 0));
}

/// A short call hedged by a long perp is below the sum of its legs.
#[test]
fn a_hedged_pair_is_below_the_sum_of_its_legs() {
    let pm = PmParams::default();
    let alone = |id, q| {
        let mut l = ledger();
        hold(&mut l, 1, id, q, 500);
        figures(&l, &pm, &[]).im
    };
    let (call, perp) = (alone(CALL, -1), alone(PERP, 1));
    // The short call: worst m_s - m = 50 * 0.10 + 2 * 0.25 = 5.5, F = 0.01
    // * 100 = 1. The perp: 10.
    assert_eq!((call, perp), (6_500_000, 10 * USDC));
    let mut l = ledger();
    hold(&mut l, 1, CALL, -1, 500);
    hold(&mut l, 2, PERP, 1, 10_000);
    let pair = figures(&l, &pm, &[]).im;
    // -50 x + 2 v at x = -0.10, v = 0.25: 5.5, plus F = 1.
    assert_eq!(pair, 6_500_000);
    assert!(pair < call + perp);
}

/// A calendar spread pays `G` at the `im` rate in `im` and the `mm` rate in
/// `mm`, so `im > mm`; a uniform move leaves it otherwise free.
#[test]
fn a_calendar_spread_pays_the_spread_floor() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 1, 10_000);
    hold(&mut l, 2, FUT, -1, 10_000);
    let f = figures(&l, &PmParams::default(), &[]);
    // gross 200, net 0: G = 0.01 * 200 and 0.005 * 200.
    assert_eq!((f.im, f.mm), (2 * USDC, USDC));
    assert!(f.im > f.mm);
    assert_eq!(f.requirement.initial.scenario_loss, Decimal::ZERO);
}

/// The volatility moves leave a perp's loss unchanged: the three scenarios
/// at the worst price move tie, and the lowest index wins.
#[test]
fn a_worst_scenario_tie_takes_the_lowest_index() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 1, 10_000);
    let f = figures(&l, &PmParams::default(), &[]);
    assert_eq!(f.requirement.initial.worst, 0);
    assert_eq!(f.requirement.maintenance.worst, 0);
    let mut l = ledger();
    hold(&mut l, 1, PERP, -1, 10_000);
    let f = figures(&l, &PmParams::default(), &[]);
    // x = 0.10 is the fifth price move: index 4 * 3.
    assert_eq!(f.requirement.initial.worst, 12);
}

/// A flat account with a resting option sell pays `F_adm`: the order at a
/// limit above every scenario value loses nothing.
#[test]
fn a_flat_account_with_a_resting_option_sell_pays_the_short_floor() {
    let l = ledger();
    let sell = OrderRisk {
        instrument: CALL,
        side: Side::Sell,
        qty: 2,
        price: Ticks(5_000),
    };
    let f = figures(&l, &PmParams::default(), &[sell]);
    // 0.01 * 100 * 1 * 2.
    assert_eq!(f.im, 2 * USDC);
    assert_eq!(f.requirement.initial.scenario_loss, Decimal::ZERO);
    assert_eq!(figures(&l, &PmParams::default(), &[]).im, 0);
}

/// D4: under `xynthex-m2/1` the view is the ledger's M2 view, the one every
/// run before config schema 5 publishes.
#[test]
fn the_d4_fallback_is_the_m2_rule() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 3, 10_000);
    hold(&mut l, 2, CALL, -2, 500);
    hold(&mut l, 3, FUT, -1, 10_100);
    let m2 = l
        .collateral_view(A, &marks(), &MarginParams::default(), None)
        .unwrap();
    assert_eq!(view(&l, &MarginRule::M2), m2);
    let pm = view(&l, &MarginRule::ScenarioPm(PmParams::default()));
    assert_eq!(
        (pm.collateral, pm.equity, pm.cash_usdc),
        (m2.collateral, m2.equity, m2.cash_usdc)
    );
    assert_ne!((pm.im, pm.mm), (m2.im, m2.mm));
}

/// The state follows the scenario `mm`.
#[test]
fn the_state_reads_the_scenario_maintenance_figure() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 100, 10_000);
    // mm = 100 * 100 * 0.05 = 500 < 1000 of cash: healthy; at 300 lots
    // 1500 > 1000.
    let v = view(&l, &MarginRule::ScenarioPm(PmParams::default()));
    assert_eq!((v.mm, v.state), (500 * USDC, AccountState::Healthy));
    hold(&mut l, 2, PERP, 200, 10_000);
    let v = view(&l, &MarginRule::ScenarioPm(PmParams::default()));
    assert_eq!((v.mm, v.state), (1_500 * USDC, AccountState::ReduceOnly));
}

// ---- the admission bound against a brute force over fill subsets ----

#[derive(Debug, Clone)]
struct Case {
    positions: Vec<(InstrumentId, i64)>,
    orders: Vec<OrderRisk>,
    values: ScenarioMarks,
    pm: PmParams,
}

const INSTRUMENTS: [InstrumentId; 4] = [PERP, FUT, CALL, PUT];

fn mark_of(id: InstrumentId) -> Decimal {
    marks().mark(id).unwrap()
}

fn is_option(id: InstrumentId) -> bool {
    id == CALL || id == PUT
}

fn round_up(value: Decimal) -> i128 {
    let r = value.round_dp_with_strategy(6, RoundingStrategy::AwayFromZero);
    (r * dec!(1000000)).mantissa() / 10_i128.pow((r * dec!(1000000)).scale())
}

/// The requirement after the fills `subset`, from the definitions of ADR
/// 0014 section 6, independent of margin-rs: `R_s` over the positions as
/// held plus the loss of each filled order at its limit, `F` and `G` over
/// the positions after the fills.
fn brute(case: &Case, subset: usize, im: bool) -> i128 {
    let grid = if im {
        case.pm.im_grid()
    } else {
        case.pm.mm_grid()
    };
    let (f_rate, g_rate) = if im {
        (
            case.pm.short_option_floor_im,
            case.pm.linear_spread_floor_im,
        )
    } else {
        (
            case.pm.short_option_floor_mm,
            case.pm.linear_spread_floor_mm,
        )
    };
    let value = |id: InstrumentId, (x, v): (Decimal, Decimal)| {
        if is_option(id) {
            case.values[&id][&(x, v)]
        } else {
            mark_of(id) * (Decimal::ONE + x)
        }
    };
    let filled: Vec<&OrderRisk> = case
        .orders
        .iter()
        .enumerate()
        .filter(|(i, _)| subset & (1 << i) != 0)
        .map(|(_, o)| o)
        .collect();
    let signed = |o: &OrderRisk| {
        let q = Decimal::from(o.qty);
        if o.side == Side::Buy { q } else { -q }
    };
    let mut worst: Option<Decimal> = None;
    for s in grid {
        let mut r = Decimal::ZERO;
        for (id, q) in &case.positions {
            let q = Decimal::from(*q);
            r += if is_option(*id) && q > Decimal::ZERO {
                -q * value(*id, s)
            } else {
                -q * (value(*id, s) - mark_of(*id))
            };
        }
        for o in &filled {
            let limit = Decimal::from(o.price.0) * dec!(0.01);
            r += -signed(o) * (value(o.instrument, s) - limit);
        }
        worst = Some(worst.map_or(r, |w: Decimal| w.max(r)));
    }
    let mut after: BTreeMap<InstrumentId, Decimal> = BTreeMap::new();
    for (id, q) in &case.positions {
        *after.entry(*id).or_default() += Decimal::from(*q);
    }
    for o in &filled {
        *after.entry(o.instrument).or_default() += signed(o);
    }
    let (mut f, mut gross, mut net) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for (id, q) in &after {
        if is_option(*id) {
            f += f_rate * dec!(100) * (-*q).max(Decimal::ZERO);
        } else {
            gross += (q * mark_of(*id)).abs();
            net += q * mark_of(*id);
        }
    }
    let g = g_rate * (gross - net.abs());
    round_up(worst.unwrap().max(Decimal::ZERO) + f + g)
}

fn case_strategy(floors: bool) -> impl Strategy<Value = Case> {
    let position = (0..INSTRUMENTS.len(), -5_i64..=5);
    let order = (
        0..INSTRUMENTS.len(),
        any::<bool>(),
        1_u64..=4,
        1_u128..=20_000,
    );
    let value = 0_u32..2_000;
    (
        prop::collection::vec(position, 0..4),
        prop::collection::vec(order, 0..7),
        prop::collection::vec(value, 42),
    )
        .prop_map(move |(positions, orders, values)| {
            let pm = if floors {
                PmParams::default()
            } else {
                PmParams {
                    short_option_floor_im: Decimal::ZERO,
                    short_option_floor_mm: Decimal::ZERO,
                    linear_spread_floor_im: Decimal::ZERO,
                    linear_spread_floor_mm: Decimal::ZERO,
                    ..PmParams::default()
                }
            };
            let mut held: BTreeMap<InstrumentId, i64> = BTreeMap::new();
            for (i, q) in positions {
                *held.entry(INSTRUMENTS[i]).or_default() += q;
            }
            let orders = orders
                .into_iter()
                .map(|(i, buy, qty, price)| {
                    let instrument = INSTRUMENTS[i];
                    // Option limits as premiums of 0.01 to 20, linear ones
                    // around the mark of 100.
                    let price = if is_option(instrument) {
                        1 + price % 2_000
                    } else {
                        9_000 + price % 2_000
                    };
                    OrderRisk {
                        instrument,
                        side: if buy { Side::Buy } else { Side::Sell },
                        qty,
                        price: Ticks(price),
                    }
                })
                .collect();
            let points = pm.points();
            let mut table = ScenarioMarks::new();
            for (k, id) in [CALL, PUT].into_iter().enumerate() {
                table.insert(
                    id,
                    points
                        .iter()
                        .enumerate()
                        .map(|(j, p)| (*p, Decimal::new(i64::from(values[k * 21 + j]), 2)))
                        .collect(),
                );
            }
            Case {
                positions: held.into_iter().filter(|(_, q)| *q != 0).collect(),
                orders,
                values: table,
                pm,
            }
        })
}

fn check(case: &Case) -> Result<(), TestCaseError> {
    let l = ledger();
    let positions: BTreeMap<InstrumentId, i64> = case.positions.iter().copied().collect();
    let f = scenario_margin::figures(
        &l,
        A,
        &positions,
        &case.orders,
        &marks(),
        &case.pm,
        &case.values,
    )
    .unwrap();
    let floors = case.pm.short_option_floor_im > Decimal::ZERO;
    for im in [true, false] {
        let got = if im { f.im } else { f.mm };
        let worst = (0..1_usize << case.orders.len())
            .map(|s| brute(case, s, im))
            .max()
            .unwrap();
        prop_assert!(got >= worst, "figure {got} below a fill subset {worst}");
        if !floors {
            prop_assert_eq!(got, worst);
        }
    }
    // XM3-13b: the amended admission figure covers every subset after its
    // fills, against post-fill collateral: collateral >= figure implies
    // collateral + delta(S) >= im'(S) for each subset `S`.
    let figure = scenario_margin::admission_figure(
        &l,
        A,
        &positions,
        &case.orders,
        &marks(),
        &case.pm,
        &case.values,
    )
    .unwrap();
    prop_assert!(
        figure >= f.im,
        "the amended figure is below the scenario one"
    );
    for subset in 0..1_usize << case.orders.len() {
        let need = post_fill_need(case, subset);
        prop_assert!(
            figure >= need,
            "figure {figure} below the post-fill need {need} of subset {subset:b}"
        );
    }
    Ok(())
}

/// `round_up(im'(S) - delta(S))` from the definitions, independent of the
/// core: `im'` the requirement of the positions after the fills `S`, each
/// option long or short by its post-fill position (long at full value), and
/// `delta` the change of ECON 11.1 collateral: a linear fill gains `q M (m -
/// p)` of `upnl`, an option fill pays or receives `q M p` in cash and its
/// short liability `min(0, Q) M m` moves with the position.
fn post_fill_need(case: &Case, subset: usize) -> i128 {
    round_up(post_fill_exact(case, subset))
}

/// `im'(S) - delta(S)` before rounding.
fn post_fill_exact(case: &Case, subset: usize) -> Decimal {
    let filled: Vec<&OrderRisk> = case
        .orders
        .iter()
        .enumerate()
        .filter(|(i, _)| subset & (1 << i) != 0)
        .map(|(_, o)| o)
        .collect();
    let signed = |o: &OrderRisk| {
        let q = Decimal::from(o.qty);
        if o.side == Side::Buy { q } else { -q }
    };
    let held: BTreeMap<InstrumentId, Decimal> = case
        .positions
        .iter()
        .map(|(id, q)| (*id, Decimal::from(*q)))
        .collect();
    let mut after = held.clone();
    let mut delta = Decimal::ZERO;
    for o in &filled {
        let q = signed(o);
        let p = Decimal::from(o.price.0) * dec!(0.01);
        *after.entry(o.instrument).or_default() += q;
        delta += if is_option(o.instrument) {
            -q * p
        } else {
            q * (mark_of(o.instrument) - p)
        };
    }
    for id in [CALL, PUT] {
        let before = held
            .get(&id)
            .copied()
            .unwrap_or_default()
            .min(Decimal::ZERO);
        let now = after
            .get(&id)
            .copied()
            .unwrap_or_default()
            .min(Decimal::ZERO);
        delta += (now - before) * mark_of(id);
    }
    let value = |id: InstrumentId, (x, v): (Decimal, Decimal)| {
        if is_option(id) {
            case.values[&id][&(x, v)]
        } else {
            mark_of(id) * (Decimal::ONE + x)
        }
    };
    let mut worst = Decimal::ZERO;
    for s in case.pm.im_grid() {
        let mut r = Decimal::ZERO;
        for (id, q) in &after {
            r += if is_option(*id) && *q > Decimal::ZERO {
                -q * value(*id, s)
            } else {
                -q * (value(*id, s) - mark_of(*id))
            };
        }
        worst = worst.max(r);
    }
    let (mut f, mut gross, mut net) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for (id, q) in &after {
        if is_option(*id) {
            f += case.pm.short_option_floor_im * dec!(100) * (-*q).max(Decimal::ZERO);
        } else {
            gross += (q * mark_of(*id)).abs();
            net += q * mark_of(*id);
        }
    }
    let g = case.pm.linear_spread_floor_im * (gross - net.abs());
    worst + f + g - delta
}

fn runner() -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases: 256,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[13; 32]),
    )
}

/// ADR 0014 section 7: resting orders, linear and option, buys and sells:
/// the figure is never below the brute force over fill subsets, and equals
/// it with both floors at zero. Fixed seed.
#[test]
fn the_admission_bound_against_every_fill_subset() {
    for floors in [false, true] {
        runner()
            .run(&case_strategy(floors), |case| check(&case))
            .unwrap();
    }
}

/// Option values from the core kernel (ECON 6.8) on the forward `100 (1 +
/// x)` and `sigma = 0.5 (1 + v)`, `tau = 0.1`, rounded to the mark
/// decimals: the shape the venue's scenario values have.
fn kernel_values(pm: &PmParams) -> ScenarioMarks {
    let mut out = ScenarioMarks::new();
    for (id, call) in [(CALL, true), (PUT, false)] {
        out.insert(
            id,
            pm.points()
                .into_iter()
                .map(|(x, v)| {
                    let (c, p) = xynthex_kernels::b76::prices(
                        dec!(100) * (Decimal::ONE + x),
                        dec!(100),
                        dec!(0.5) * (Decimal::ONE + v),
                        dec!(0.1),
                    )
                    .unwrap();
                    let value = if call { c } else { p };
                    ((x, v), value.round_dp(6))
                })
                .collect(),
        );
    }
    out
}

/// `im >= mm` on the default grids, whose `im` price moves span the `mm`
/// ones, over random portfolios and resting orders priced by the kernel.
/// Fixed seed. Not a theorem for every declared grid: a short butterfly
/// centred on an `mm`-only move could make `mm` the larger scenario loss.
#[test]
fn im_is_at_least_mm_on_the_default_grids() {
    let pm = PmParams::default();
    let values = kernel_values(&pm);
    runner()
        .run(&case_strategy(true), |case| {
            let l = ledger();
            let positions: BTreeMap<InstrumentId, i64> = case.positions.iter().copied().collect();
            for orders in [&case.orders[..], &[]] {
                let f = scenario_margin::figures(&l, A, &positions, orders, &marks(), &pm, &values)
                    .unwrap();
                prop_assert!(f.im >= f.mm, "im {} below mm {}", f.im, f.mm);
            }
            Ok(())
        })
        .unwrap();
}

/// XM3-13b review: grids and rates under which `mm` could exceed `im` are
/// refused.
#[test]
fn mm_above_im_is_refused_at_validation() {
    let wide = PmParams {
        mm_price_moves: vec![dec!(-0.2), dec!(0)],
        ..PmParams::default()
    };
    assert_eq!(wide.validate(), Err("pm.mm_price_moves"));
    let rate = PmParams {
        short_option_floor_mm: dec!(0.02),
        ..PmParams::default()
    };
    assert_eq!(rate.validate(), Err("pm.short_option_floor_mm"));
    let spread = PmParams {
        linear_spread_floor_mm: dec!(0.011),
        ..PmParams::default()
    };
    assert_eq!(spread.validate(), Err("pm.linear_spread_floor_mm"));
}

/// Under M2 a failed view reads as the ledger's own error, the text the
/// venue's `Fatal` carries.
#[test]
fn a_failed_view_keeps_the_ledger_text() {
    let mut l = ledger();
    hold(&mut l, 1, PERP, 1, 10_000);
    let none = Marks(dec!(100), vec![]);
    let ledger_text = l
        .collateral_view(A, &none, &MarginParams::default(), None)
        .unwrap_err()
        .to_string();
    let rule_text = scenario_margin::collateral_view(
        &l,
        A,
        &none,
        &MarginParams::default(),
        &MarginRule::M2,
        &ScenarioMarks::new(),
        None,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(rule_text, ledger_text);
}

/// A rule figure checked by hand with `lot = 0.01` and `M = 0.1`: long 7
/// lots of a future at 123.45 and short 3 lots of a call marked 5 (values
/// `5 + 50 x + 2 v`, at least 0), index 100.
///
/// - the future alone: `0.07 * 0.1 * 123.45 * 0.10 = 0.0864150`, im
///   0.086415; mm at 0.05: 0.0432075, up to 0.043208;
/// - both: the worst `im` scenario is `x = -0.10`, `v = 0.25`: future
///   `+0.0864150`, call `0.03 * 0.1 * (0.5 - 5) = -0.0135`, sum 0.072915;
///   `F = 0.01 * 100 * 0.1 * 0.03 = 0.003`, `G = 0` (one linear leg): im
///   0.075915.
#[test]
fn a_hand_checked_figure_with_small_lots_and_multiplier() {
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let small = |id: InstrumentId, kind: InstrumentKind| {
        let mut spec = InstrumentSpec {
            id,
            symbol: String::new(),
            kind,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: dec!(0.1),
            tick: dec!(0.01),
            lot: dec!(0.01),
            min_qty: Lots(1),
            max_qty: Lots(1_000_000),
            fee_schedule: FeeScheduleId(0),
            dated: Some(DatedTerms {
                expiry: ms(1_806_048_000_000),
                listing_time: ms(0),
                settlement_window: SimDuration::from_millis(1_800_000).unwrap(),
                date_key: None,
            }),
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        spec.validate(CashQuantum::MICRO).unwrap()
    };
    let mut option_fees = fees;
    option_fees.basis = FeeBasis::UnderlyingCapped { cap: dec!(0.125) };
    let l = Ledger::new(
        CashQuantum::MICRO,
        &[A, B],
        vec![
            (small(FUT, InstrumentKind::Future), fees),
            (
                small(
                    CALL,
                    InstrumentKind::Option {
                        strike: 100,
                        right: OptionRight::Call,
                    },
                ),
                option_fees,
            ),
        ],
    )
    .unwrap();
    let pm = PmParams::default();
    let prices = Marks(dec!(100), vec![(FUT, dec!(123.45)), (CALL, dec!(5))]);
    let future = BTreeMap::from([(FUT, 7)]);
    let f = scenario_margin::figures(&l, A, &future, &[], &prices, &pm, &scenarios(&pm)).unwrap();
    assert_eq!((f.im, f.mm), (86_415, 43_208));
    let both = BTreeMap::from([(FUT, 7), (CALL, -3)]);
    let f = scenario_margin::figures(&l, A, &both, &[], &prices, &pm, &scenarios(&pm)).unwrap();
    assert_eq!(f.requirement.initial.scenario_loss, dec!(0.072915));
    assert_eq!(f.requirement.initial.short_option_floor, dec!(0.003));
    assert_eq!(f.im, 75_915);
}

/// An exempt order with the resting orders kept. For random
/// positions `P`, resting orders `O` and an order `o` that
/// `reduces_risk` exempts, an account with collateral at the admission
/// figure `B(P, O)` still meets, after `o` fills (losing `d_o`), the
/// post-fill need of every subset of `O`: `B(P, O) - d_o >= im'(S) -
/// delta(S)` on the positions after `o`. Fixed seed; the exempt cases are
/// counted so the property is not vacuous.
#[test]
fn an_exempt_order_keeps_every_resting_subset_covered() {
    let exempt = std::cell::Cell::new(0_u32);
    runner()
        .run(&case_strategy(true), |case| {
            let Some((o, resting)) = case.orders.split_last() else {
                return Ok(());
            };
            let l = ledger();
            let positions: BTreeMap<InstrumentId, i64> = case.positions.iter().copied().collect();
            let ok = scenario_margin::reduces_risk(
                &l,
                A,
                &positions,
                o,
                resting,
                &marks(),
                &case.pm,
                &case.values,
            )
            .unwrap();
            if !ok {
                return Ok(());
            }
            exempt.set(exempt.get() + 1);
            let figure = scenario_margin::admission_figure(
                &l,
                A,
                &positions,
                resting,
                &marks(),
                &case.pm,
                &case.values,
            )
            .unwrap();
            let d = scenario_margin::collateral_losses(
                &l,
                &positions,
                std::slice::from_ref(o),
                &marks(),
            )
            .unwrap()[0];
            let mut after = positions.clone();
            let q = i64::try_from(o.qty).unwrap();
            *after.entry(o.instrument).or_default() += if o.side == Side::Buy { q } else { -q };
            let filled = Case {
                positions: after.into_iter().filter(|(_, q)| *q != 0).collect(),
                orders: resting.to_vec(),
                values: case.values.clone(),
                pm: case.pm.clone(),
            };
            let have = Decimal::from_i128_with_scale(figure, 6) - d;
            for subset in 0..1_usize << resting.len() {
                let need = post_fill_exact(&filled, subset);
                prop_assert!(have >= need, "after the exempt order: {have} below {need}");
            }
            Ok(())
        })
        .unwrap();
    assert!(exempt.get() >= 20, "only {} exempt cases", exempt.get());
}
