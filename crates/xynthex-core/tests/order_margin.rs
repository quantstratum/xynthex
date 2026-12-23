//! QA N25 (live 1.2.22): a resting order on a futures, perpetual or
//! option book reserves a sound initial margin, whatever its distance from
//! the mark.
//!
//! On `XYZ-PERP`, with about 10 M USDC of equity and the mark at 1221.93,
//! a GTC buy of 1,000,000 lots was refused at 91 % to 95 % of the mark but
//! admitted at 90 %, 85 % and 50 %; sells were admitted at 110 %, 111 % and
//! 120 %; eight of them rested at once and the account's figures did not
//! move. Under `xynthex-m2/1` (the default of `MarginRule`, which `serve`
//! used) the pre-trade figures fill every order at its limit and value the
//! position at the mark, so a bid under the mark (an offer over it) counts
//! `|mark - limit|` as a gain that pays its own initial margin: at 10 %
//! from the mark the credit equals the 10 % initial margin. That gain does
//! not exist when the order fills: a bid at half the mark fills when the
//! market has come down to it. `xynthex-m2/2` and `xynthex-m2/3` bound
//! each order's loss at `max(0, d_o)` and charge the initial margin of
//! the filled line at the mark: a favourable limit never lowers the
//! requirement, an unfavourable one adds to it. `xynthex-m2/1` is kept,
//! unchanged, to replay the runs recorded under it.

use orderbook_rs::STPMode;
use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Ledger, LedgerInput};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{AdmissionReject, CoreOutput, RejectReason};
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::risk::{AdmissionFigures, Gate};
use xynthex_core::router::Router;
use xynthex_core::scenario_margin::MarginRule;
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

const PERP: InstrumentId = InstrumentId(0);
const FUT: InstrumentId = InstrumentId(1);
const CALL: InstrumentId = InstrumentId(2);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const USDC: i128 = 1_000_000;
/// The QA mark, 1221.93, in ticks of 0.01.
const MARK: u128 = 122_193;
/// The QA order size: the perpetual's `max_qty`.
const QTY: u64 = 1_000_000;

/// The live shapes (`rm2::spec`): the perpetual 1 XYZ a lot, the future
/// 0.01, the option 0.1; tick 0.01; `max_qty` 1,000,000.
fn spec(id: InstrumentId, kind: InstrumentKind, m: Decimal) -> ValidatedSpec {
    let dated = kind.is_dated().then(|| DatedTerms {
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
        contract_size: m,
        tick: dec!(0.01),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn specs() -> Vec<ValidatedSpec> {
    vec![
        spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
        spec(FUT, InstrumentKind::Future, dec!(0.01)),
        spec(
            CALL,
            InstrumentKind::Option {
                strike: 1200,
                right: OptionRight::Call,
            },
            dec!(0.1),
        ),
    ]
}

/// No fees: the verdicts turn on the margin alone.
fn fees(spec: &ValidatedSpec) -> FeeSchedule {
    let basis = if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
        FeeBasis::UnderlyingCapped { cap: dec!(0.125) }
    } else {
        FeeBasis::Notional
    };
    FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis,
    }
}

/// The index and the linear marks at 1221.93, the call's at 50.
fn prices(id: InstrumentId) -> FillPrices {
    FillPrices {
        index: dec!(1221.93),
        mark: Some(if id == CALL { dec!(50) } else { dec!(1221.93) }),
    }
}

struct Run {
    venue: LedgeredExchange<Gate>,
    seq: u64,
}

/// `A` holds `usdc` and nothing else; `B` is rich. The M2 aggregates are
/// on: in debug builds each of their answers is compared with the full
/// path (ADR 0018).
fn run(rule: MarginRule, usdc: i128) -> Run {
    let mut gate = Gate::new(MarginParams::default(), None).with_rule(rule);
    gate.set_admission_aggregates(true);
    let (clock, _setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(25), false);
    let mut ledger = Ledger::new(
        CashQuantum::MICRO,
        &[A, B],
        specs()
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
                (A, CashQ(usdc), BaseQ(0)),
                (B, CashQ(1_000_000_000 * USDC), BaseQ(0)),
            ],
        })
        .unwrap();
    let mut venue = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    for s in specs() {
        venue.list(s, Ticks(1_000), STPMode::CancelTaker).unwrap();
    }
    Run { venue, seq: 0 }
}

impl Run {
    fn command(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) -> CoreInput {
        self.seq += 1;
        CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(A.get())),
            account: A,
            cl_ord_id: ClOrdId(self.seq),
            instrument: id,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        }))
    }

    /// `A`'s GTC limit order.
    fn limit(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) -> Vec<CoreOutput> {
        let input = self.command(id, side, price, qty);
        let t = SimTime::from_millis(self.seq).unwrap();
        self.venue.apply_admitted(Seq(self.seq), t, &input, prices)
    }

    /// The two figures the gate compares for that order, without it.
    fn figures(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) -> AdmissionFigures {
        let input = self.command(id, side, price, qty);
        self.venue.admission_figures(&input, prices).unwrap()
    }
}

fn refused(out: &[CoreOutput]) -> bool {
    matches!(
        out,
        [CoreOutput::Rejected {
            reason: RejectReason::Admission(AdmissionReject::InsufficientCollateral),
            ..
        }]
    )
}

fn accepted(out: &[CoreOutput]) -> bool {
    out.iter().any(|o| matches!(o, CoreOutput::Accepted { .. }))
}

/// `pct` % of the QA mark, in ticks, rounded down.
const fn at(pct: u128) -> u128 {
    MARK * pct / 100
}

/// The sound rules, and the one kept for replay.
const SOUND: [MarginRule; 3] = [MarginRule::M2V2, MarginRule::M2V3, MarginRule::M2V4];

/// The QA scenario as reported: under `xynthex-m2/1` every far order of
/// 1,000,000 lots is admitted with 10 M USDC (and one 9 % from the mark is
/// refused), so the replayed rule is unchanged.
#[test]
fn qa_n25_reproduces_under_the_replayed_m2_1() {
    let mut r = run(MarginRule::M2, 10_000_000 * USDC);
    for pct in [91, 95] {
        assert!(refused(&r.limit(PERP, Side::Buy, at(pct), QTY)), "{pct} %");
    }
    for pct in [109, 105] {
        assert!(
            refused(&r.limit(PERP, Side::Sell, at(pct) + 1, QTY)),
            "{pct} %"
        );
    }
    // Admitted: eight orders, 8,000,000 lots, about 9,000 M USDC.
    for pct in [90, 85, 50] {
        assert!(accepted(&r.limit(PERP, Side::Buy, at(pct), QTY)), "{pct} %");
    }
    for pct in [110, 111, 120] {
        assert!(
            accepted(&r.limit(PERP, Side::Sell, at(pct) + 1, QTY)),
            "{pct} %"
        );
    }
    assert!(accepted(&r.limit(PERP, Side::Buy, at(50), QTY)));
    assert!(accepted(&r.limit(PERP, Side::Sell, at(120) + 1, QTY)));
}

/// The QA scenario under the sound rules: 1,000,000 lots need about
/// 122 M USDC of initial margin at the mark whatever the limit, so every
/// one of them is refused with 10 M USDC, buys at 90 % and 50 % and sells
/// at 110 % and 120 % of the mark included.
#[test]
fn qa_n25_far_orders_of_max_qty_are_refused() {
    for rule in SOUND {
        let mut r = run(rule.clone(), 10_000_000 * USDC);
        for pct in [99, 95, 91, 90, 85, 50, 10] {
            assert!(
                refused(&r.limit(PERP, Side::Buy, at(pct), QTY)),
                "{rule:?} buy {pct} %"
            );
        }
        for pct in [101, 105, 109, 110, 111, 120, 200] {
            assert!(
                refused(&r.limit(PERP, Side::Sell, at(pct) + 1, QTY)),
                "{rule:?} sell {pct} %"
            );
        }
        // The requirement is the initial margin at the mark, not less:
        // 10 % of 1,000,000 * 1221.93.
        let f = r.figures(PERP, Side::Buy, at(50), QTY);
        assert_eq!(f.required, 122_193_000 * USDC, "{rule:?}");
        assert_eq!(f.available, 10_000_000 * USDC, "{rule:?}");
        let f = r.figures(PERP, Side::Sell, at(120), QTY);
        assert_eq!(f.required, 122_193_000 * USDC, "{rule:?}");
        assert_eq!(f.available, 10_000_000 * USDC, "{rule:?}");
    }
}

/// Each resting order takes its initial margin: with 10 M USDC, buys of
/// 8,000 lots at half the mark (977,544 USDC each at the mark) raise the
/// requirement by that much each, the available figure never grows (no
/// credit for the limit under the mark), ten rest and the eleventh is
/// refused. An unfavourable limit adds its loss: a bid over the mark
/// takes `limit - mark` more, so the available figure falls.
#[test]
fn qa_n25_each_resting_order_raises_the_requirement() {
    for rule in SOUND {
        let mut r = run(rule.clone(), 10_000_000 * USDC);
        let step = 977_544 * USDC;
        for k in 0..10_i128 {
            let f = r.figures(PERP, Side::Buy, at(50), 8_000);
            assert_eq!(f.required, (k + 1) * step, "{rule:?} order {k}");
            assert_eq!(f.available, 10_000_000 * USDC, "{rule:?} order {k}");
            assert!(
                accepted(&r.limit(PERP, Side::Buy, at(50), 8_000)),
                "{rule:?} order {k}"
            );
        }
        assert!(
            refused(&r.limit(PERP, Side::Buy, at(50), 8_000)),
            "{rule:?}"
        );
        // The sells take their own extreme: the larger side binds, and a
        // sell at 120 % adds nothing for its limit.
        let f = r.figures(PERP, Side::Sell, at(120), 8_000);
        assert_eq!(f.required, 10 * step, "{rule:?}");
        assert_eq!(f.available, 10_000_000 * USDC, "{rule:?}");
        // A bid 1 % over the mark loses 12.21 USDC a lot when it fills.
        let f = r.figures(PERP, Side::Buy, MARK + 1_221, 1_000);
        assert_eq!(f.required, 10 * step + 122_193 * USDC, "{rule:?}");
        assert_eq!(f.available, 10_000_000 * USDC - 12_210 * USDC, "{rule:?}");
    }
}

/// The dated future follows the same rule as the perpetual (0.01 XYZ a
/// lot): 1,000,000 lots at 50 % or 120 % of the mark need 1,221,930 USDC,
/// refused with 1 M USDC, where `xynthex-m2/1` admits them.
#[test]
fn qa_n25_holds_on_the_future() {
    let mut old = run(MarginRule::M2, 1_000_000 * USDC);
    assert!(accepted(&old.limit(FUT, Side::Buy, at(50), QTY)));
    assert!(accepted(&old.limit(FUT, Side::Sell, at(120) + 1, QTY)));
    for rule in SOUND {
        let mut r = run(rule.clone(), 1_000_000 * USDC);
        assert!(refused(&r.limit(FUT, Side::Buy, at(50), QTY)), "{rule:?}");
        assert!(
            refused(&r.limit(FUT, Side::Sell, at(120) + 1, QTY)),
            "{rule:?}"
        );
        let f = r.figures(FUT, Side::Buy, at(50), QTY);
        assert_eq!(f.required, 1_221_930 * USDC, "{rule:?}");
    }
}

/// A short option sold far over its mark gets no credit for the premium
/// over the mark: the 1200 call marked at 50 sold at 250 needs its short
/// margin, `0.1 * max(15 % * I - OTM, 10 % * I)` = 18.32895 USDC a lot.
/// `xynthex-m2/1` counts 20 USDC a lot of premium over the mark as
/// collateral, more than the margin, so any size passes there.
#[test]
fn qa_n25_holds_on_a_short_option() {
    let mut old = run(MarginRule::M2, 100_000 * USDC);
    assert!(accepted(&old.limit(CALL, Side::Sell, 25_000, QTY)));
    for rule in SOUND {
        let mut r = run(rule.clone(), 100_000 * USDC);
        assert!(refused(&r.limit(CALL, Side::Sell, 25_000, QTY)), "{rule:?}");
        let f = r.figures(CALL, Side::Sell, 25_000, QTY);
        assert_eq!(f.required, 18_328_950 * USDC, "{rule:?}");
        assert_eq!(f.available, 100_000 * USDC, "{rule:?}");
        // What 100,000 USDC carries: 5,455 lots, not 5,456.
        assert!(
            accepted(&r.limit(CALL, Side::Sell, 25_000, 5_455)),
            "{rule:?}"
        );
        assert!(refused(&r.limit(CALL, Side::Sell, 25_000, 1)), "{rule:?}");
    }
}
