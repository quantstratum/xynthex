//! Admission (XM2-11, CORE 8.3, ECON 11.2).

use orderbook_rs::STPMode;
use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Ledger, LedgerInput};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif};
use xynthex_core::outputs::{AdmissionReject, CoreOutput, RejectReason};
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::risk::{Gate, RateLimit};
use xynthex_core::router::Router;
use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const CALL: InstrumentId = InstrumentId(2);
const FUT: InstrumentId = InstrumentId(3);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const USDC: i128 = 1_000_000;

fn spec(id: InstrumentId, kind: InstrumentKind, lot: Decimal) -> ValidatedSpec {
    let dated = matches!(kind, InstrumentKind::Option { .. } | InstrumentKind::Future).then(|| {
        DatedTerms {
            expiry: SimTime::from_millis(10_000_000).unwrap(),
            listing_time: SimTime(0),
            settlement_window: SimDuration::from_millis(1_000).unwrap(),
            date_key: None,
        }
    });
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
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn specs() -> Vec<ValidatedSpec> {
    vec![
        spec(SPOT, InstrumentKind::Spot, dec!(0.001)),
        spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
        spec(
            CALL,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Call,
            },
            Decimal::ONE,
        ),
        spec(FUT, InstrumentKind::Future, Decimal::ONE),
    ]
}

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

struct Run {
    venue: LedgeredExchange<Gate>,
    seq: u64,
    /// The call's mark: 5, or 50 for the deep call of the open question.
    call_mark: Decimal,
    /// The call's mark at the last input, to report a mark write.
    sent_mark: Decimal,
}

fn run(usdc: i128, xyz: i128, rate: Option<RateLimit>) -> Run {
    run_under(
        usdc,
        xyz,
        rate,
        Gate::new(MarginParams::default(), rate),
        &[],
    )
}

/// A run with `gate`, where `A` first holds `holds` (instrument, signed
/// lots, price in ticks), taken from `B` outside the book.
fn run_under(
    usdc: i128,
    xyz: i128,
    rate: Option<RateLimit>,
    gate: Gate,
    holds: &[(InstrumentId, i64, u128)],
) -> Run {
    let _ = rate;
    // Every admission test runs with the M2 aggregates on (ADR 0018); in
    // debug builds each of their answers is compared with the full path.
    let mut gate = gate;
    gate.set_admission_aggregates(true);
    let (clock, _setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(1), false);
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
                (A, CashQ(usdc), BaseQ(xyz)),
                (B, CashQ(1_000_000 * USDC), BaseQ(1_000_000)),
            ],
        })
        .unwrap();
    for (n, (id, q, price)) in holds.iter().enumerate() {
        hold(&mut ledger, n as u64 + 1, *id, *q, *price);
    }
    let mut venue = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    for s in specs() {
        venue.list(s, Ticks(1_000), STPMode::CancelTaker).unwrap();
    }
    Run {
        venue,
        seq: 0,
        call_mark: dec!(5),
        sent_mark: dec!(5),
    }
}

fn prices(id: InstrumentId) -> FillPrices {
    let mark = match id {
        PERP => Some(dec!(100)),
        CALL => Some(dec!(5)),
        _ => Some(dec!(100)),
    };
    FillPrices {
        index: dec!(100),
        mark,
    }
}

impl Run {
    fn send(&mut self, t_ms: u64, command: OrderCommand) -> Vec<CoreOutput> {
        self.seq += 1;
        let t = SimTime::from_millis(t_ms).unwrap();
        let call_mark = self.call_mark;
        if call_mark != self.sent_mark {
            self.sent_mark = call_mark;
            self.venue.mark_written(CALL);
        }
        let prices = move |id| {
            let mut p = prices(id);
            if id == CALL {
                p.mark = Some(call_mark);
            }
            p
        };
        self.venue
            .apply_admitted(Seq(self.seq), t, &CoreInput::Order(command), prices)
    }
    fn limit(
        &mut self,
        account: AccountId,
        id: InstrumentId,
        side: Side,
        price: u128,
        qty: u64,
    ) -> Vec<CoreOutput> {
        let seq = self.seq + 1;
        self.send(
            seq,
            OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Agent(AgentId(account.get())),
                account,
                cl_ord_id: ClOrdId(seq),
                instrument: id,
                side,
                qty: Lots(qty),
                kind: OrderKind::Limit {
                    price: Ticks(price),
                    tif: Tif::Gtc,
                },
            }),
        )
    }
}

fn refused(out: &[CoreOutput], why: AdmissionReject) -> bool {
    matches!(out, [CoreOutput::Rejected { reason: RejectReason::Admission(r), .. }] if *r == why)
}

fn accepted(out: &[CoreOutput]) -> bool {
    out.iter().any(|o| matches!(o, CoreOutput::Accepted { .. }))
}

#[test]
fn a_spot_buy_needs_cash_with_resting_buys_reserved() {
    // 100 USDC; one lot of 0.001 XYZ at 100 costs 0.1 USDC.
    let mut r = run(100 * USDC, 0, None);
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 10_000, 600)));
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 10_000, 400)));
    assert!(refused(
        &r.limit(A, SPOT, Side::Buy, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

#[test]
fn a_spot_sell_needs_the_xyz() {
    let mut r = run(0, 5, None);
    assert!(accepted(&r.limit(A, SPOT, Side::Sell, 10_000, 3)));
    assert!(refused(
        &r.limit(A, SPOT, Side::Sell, 10_000, 3),
        AdmissionReject::InsufficientCollateral
    ));
    assert!(accepted(&r.limit(A, SPOT, Side::Sell, 10_000, 2)));
}

#[test]
fn a_long_option_needs_its_premium() {
    let mut r = run(10 * USDC, 0, None);
    assert!(refused(
        &r.limit(A, CALL, Side::Buy, 600, 2),
        AdmissionReject::InsufficientCollateral
    ));
    assert!(accepted(&r.limit(A, CALL, Side::Buy, 500, 2)));
}

#[test]
fn a_perp_opening_needs_margin_and_a_reduction_does_not() {
    // 15 USDC: IM of one lot at 100 is 10.
    let mut r = run(15 * USDC, 0, None);
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 10_000, 1)));
    // A resting buy counts as filled: a second lot needs 20.
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
    // Fill the first lot.
    assert!(accepted(&r.limit(B, PERP, Side::Sell, 10_000, 1)));
    assert_eq!(r.venue.ledger().position(A, PERP).q, 1);
    // A sell of the whole position is reducing; it rests (no bid).
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_000, 1)));
    // Beyond that reservation a sell opens a short: one lot fits the IM of
    // 10, the next would need 20.
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_000, 1)));
    assert!(refused(
        &r.limit(A, PERP, Side::Sell, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

#[test]
fn a_replace_is_checked_as_the_order_it_becomes() {
    let mut r = run(10 * USDC, 0, None);
    assert!(accepted(&r.limit(A, CALL, Side::Buy, 100, 1)));
    let bigger = OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Agent(AgentId(1)),
        order: OrderId(1),
        price: Ticks(100),
        qty: Lots(11),
    });
    // Refused by the hook inside the order flow: the canonical replace
    // reject, and the order keeps its shape.
    assert!(matches!(
        r.send(50, bigger).as_slice(),
        [CoreOutput::ReplaceRejected {
            reason: xynthex_core::outputs::ReplaceReject::Admission(
                AdmissionReject::InsufficientCollateral
            ),
            ..
        }]
    ));
    let ok = OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Agent(AgentId(1)),
        order: OrderId(1),
        price: Ticks(100),
        qty: Lots(10),
    });
    assert!(
        r.send(51, ok)
            .iter()
            .any(|o| matches!(o, CoreOutput::Replaced { .. }))
    );
}

#[test]
fn the_rate_limit_counts_commands_in_simulated_time() {
    let limit = RateLimit {
        window: SimDuration::from_millis(10).unwrap(),
        max_orders: 2,
    };
    let mut r = run(1_000 * USDC, 0, Some(limit));
    let order = |cl| {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: A,
            cl_ord_id: ClOrdId(cl),
            instrument: SPOT,
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(1),
                tif: Tif::Gtc,
            },
        })
    };
    assert!(accepted(&r.send(0, order(1))));
    assert!(accepted(&r.send(5, order(2))));
    assert!(refused(&r.send(9, order(3)), AdmissionReject::RateLimited));
    assert!(accepted(&r.send(10, order(4))));
}

/// Spot buys and long option purchases share the one USDC balance.
#[test]
fn cash_is_reserved_across_spot_and_long_options() {
    let mut r = run(10 * USDC, 0, None);
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 10_000, 100)));
    assert!(refused(
        &r.limit(A, CALL, Side::Buy, 500, 2),
        AdmissionReject::InsufficientCollateral
    ));
}

/// A Default account cannot open a cash-funded spot buy (ECON 11.2):
/// `ReduceOnly`, not `InsufficientCollateral` (XM6-20).
#[test]
fn a_default_account_cannot_buy_spot() {
    let mut r = run(20 * USDC, 0, None);
    // A sells one call at 5 to B; its mark then rises to 100: equity < 0.
    assert!(accepted(&r.limit(B, CALL, Side::Buy, 500, 1)));
    assert!(accepted(&r.limit(A, CALL, Side::Sell, 500, 1)));
    let high = |id: InstrumentId| {
        let mut p = prices(id);
        if id == CALL {
            p.mark = Some(dec!(100));
        }
        p
    };
    r.seq += 1;
    let buy = OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(1)),
        account: A,
        cl_ord_id: ClOrdId(500),
        instrument: SPOT,
        side: Side::Buy,
        qty: Lots(1),
        kind: OrderKind::Limit {
            price: Ticks(10_000),
            tif: Tif::Gtc,
        },
    });
    let out = r.venue.apply_admitted(
        Seq(r.seq),
        SimTime::from_millis(r.seq).unwrap(),
        &CoreInput::Order(buy),
        high,
    );
    assert!(refused(&out, AdmissionReject::ReduceOnly));
}

/// An admission reject still consumes the ClOrdId (CORE 8.3).
#[test]
fn an_admission_reject_consumes_the_cl_ord_id() {
    let mut r = run(USDC, 0, None);
    let order = |price| {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: A,
            cl_ord_id: ClOrdId(77),
            instrument: CALL,
            side: Side::Buy,
            qty: Lots(5),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        })
    };
    assert!(refused(
        &r.send(1, order(500)),
        AdmissionReject::InsufficientCollateral
    ));
    let again = r.send(2, order(1));
    assert!(matches!(
        again.as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::DuplicateClOrdId,
            ..
        }]
    ));
}

/// A replace by another owner is refused before it touches the owner's rate
/// budget.
#[test]
fn an_unauthorised_replace_does_not_spend_the_owners_rate_budget() {
    let limit = RateLimit {
        window: SimDuration::from_millis(100).unwrap(),
        max_orders: 2,
    };
    let mut r = run(1_000 * USDC, 0, Some(limit));
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 1, 1)));
    let hijack = OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Agent(AgentId(2)),
        order: OrderId(1),
        price: Ticks(2),
        qty: Lots(1),
    });
    assert!(
        r.send(3, hijack)
            .iter()
            .any(|o| matches!(o, CoreOutput::ReplaceRejected { .. }))
    );
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 1, 1)));
}

/// Cash spent on spot buys gives no collateral, so it and the margin of a
/// perp share one budget, in either order of arrival.
#[test]
fn cash_and_margin_share_one_budget_in_either_order() {
    let mut r = run(10 * USDC, 0, None);
    assert!(accepted(&r.limit(A, SPOT, Side::Buy, 10_000, 100)));
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
    let mut r = run(10 * USDC, 0, None);
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 10_000, 1)));
    assert!(refused(
        &r.limit(A, SPOT, Side::Buy, 10_000, 100),
        AdmissionReject::InsufficientCollateral
    ));
    // The perp's IM takes the whole 10 USDC: not even one lot of spot fits.
    assert!(refused(
        &r.limit(A, SPOT, Side::Buy, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

/// Without a prepared verdict the gate admits nothing.
#[test]
fn the_gate_fails_closed_without_a_verdict() {
    let mut r = run(0, 0, None);
    r.seq += 1;
    let buy = OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(1)),
        account: A,
        cl_ord_id: ClOrdId(900),
        instrument: CALL,
        side: Side::Buy,
        qty: Lots(1),
        kind: OrderKind::Limit {
            price: Ticks(500),
            tif: Tif::Gtc,
        },
    });
    let out = r.venue.apply(
        Seq(r.seq),
        SimTime::from_millis(r.seq).unwrap(),
        &CoreInput::Order(buy),
        prices,
    );
    assert!(matches!(
        out.as_slice(),
        [CoreOutput::Rejected {
            reason: RejectReason::Admission(AdmissionReject::Other(_)),
            ..
        }]
    ));
}

// ---- XM3-13: admission under `xynthex-scenario-pm/1` ----

fn pm_gate(deep: bool) -> Gate {
    let pm = PmParams::default();
    // A call of delta 0.5 around 5, or a deep one around 50, as the venue
    // would set them at its mark.
    let base = if deep { dec!(50) } else { dec!(5) };
    let delta = if deep { dec!(100) } else { dec!(50) };
    let values = pm
        .points()
        .into_iter()
        .map(|(x, v)| ((x, v), (base + delta * x + dec!(2) * v).max(Decimal::ZERO)))
        .collect();
    Gate::new(MarginParams::default(), None)
        .with_rule(MarginRule::ScenarioPm(pm))
        .with_scenarios(std::iter::once((CALL, values)).collect())
}

fn run_pm(usdc: i128, holds: &[(InstrumentId, i64, u128)]) -> Run {
    run_under(usdc, 0, None, pm_gate(false), holds)
}

/// `A` takes `q` lots of `id` from `B` at `price` ticks, outside the book.
fn hold(ledger: &mut Ledger, n: u64, id: InstrumentId, q: i64, price: u128) {
    use xynthex_core::ledger::{Fill, Side as LedgerSide};
    use xynthex_types::{ExecId, TradeId};
    let seq = Seq(n);
    ledger
        .apply(&LedgerInput::Fill(Fill {
            seq,
            t: SimTime(1),
            trade: TradeId(1_000 + n),
            maker_exec: ExecId { seq, index: 0 },
            taker_exec: ExecId { seq, index: 1 },
            instrument: id,
            maker: B,
            taker: A,
            aggressor: if q > 0 {
                LedgerSide::Buy
            } else {
                LedgerSide::Sell
            },
            price: Ticks(price),
            quantity: Lots(q.unsigned_abs()),
            index: dec!(100),
            mark: Some(dec!(100)),
            maker_leg: None,
            taker_leg: None,
        }))
        .unwrap();
}

/// The perp test above, restated under the scenario rule: one lot at 100
/// needs 10 (`-Qc * M * m * x` at `x = -0.10`), a resting buy counts as
/// filled at its limit, a reduction needs nothing, and a short beyond the
/// reservation pays its loss at `x = 0.10` plus the bound `G_adm`.
#[test]
fn under_the_scenario_rule_a_perp_opening_needs_margin_and_a_reduction_does_not() {
    let mut r = run_pm(15 * USDC, &[]);
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 10_000, 1)));
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
    assert!(accepted(&r.limit(B, PERP, Side::Sell, 10_000, 1)));
    assert_eq!(r.venue.ledger().position(A, PERP).q, 1);
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_000, 1)));
    // Long 1, two sells of 1: at x = 0.10, -10 + 10 + 10 = 10, plus G_adm
    // = 0.01 * (300 - max(0, 100 - 200)) = 3: 13 <= 15.
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_000, 1)));
    // A third sell: 20 + 0.01 * 400 = 24 > 15.
    assert!(refused(
        &r.limit(A, PERP, Side::Sell, 10_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

/// The ECON 11.2 required test, restated for the rule: collateral 40, im
/// 100 and mm 50 (20 lots at 100). Halving the position passes as
/// risk-reducing; the same size on the other side opens risk and is
/// refused, the account being `ReduceOnly`.
#[test]
fn the_econ_11_2_required_test_under_the_scenario_rule() {
    let mut r = run_pm(40 * USDC, &[(PERP, 20, 10_000)]);
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_100, 10)));
    assert_eq!(
        r.venue.exchange().admission().state(A),
        Some(xynthex_core::ledger::collateral::AccountState::ReduceOnly)
    );
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 9_000, 10),
        AdmissionReject::ReduceOnly
    ));
}

/// The ECON 11.2 required test under the M2 rule (`xynthex-m2/1`), at
/// the linear site of the gate (XM6-20): collateral 40, IM 100 and mm 50
/// (10 lots at 100), so the account is `ReduceOnly`. Halving the position
/// is risk reducing and accepted; the same size on the other side opens
/// risk and is refused with `ReduceOnly`, not `InsufficientCollateral`.
#[test]
fn the_econ_11_2_required_test_under_the_m2_rule() {
    let mut r = run_under(
        40 * USDC,
        0,
        None,
        Gate::new(MarginParams::default(), None),
        &[(PERP, 10, 10_000)],
    );
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 10_000, 5)));
    assert_eq!(
        r.venue.exchange().admission().state(A),
        Some(xynthex_core::ledger::collateral::AccountState::ReduceOnly)
    );
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 9_000, 5),
        AdmissionReject::ReduceOnly
    ));
}

/// A flat account selling a call pays its scenario loss at the limit and
/// `F_adm`: at the limit 5 the worst value is 5 + 5 + 0.5, a loss of 5.5,
/// and `F_adm = 0.01 * 100`; 6.5 per lot.
#[test]
fn under_the_scenario_rule_an_option_sell_pays_its_loss_and_the_short_floor() {
    let mut r = run_pm(13 * USDC, &[]);
    assert!(accepted(&r.limit(A, CALL, Side::Sell, 500, 2)));
    assert!(refused(
        &r.limit(A, CALL, Side::Sell, 500, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

/// XM3-13b, the amended bound (ADR 0014 section 6): `D_adm`, the
/// collateral the fills lose at their limits, now bounds the figure from
/// below. The XM3-13 open question: an account with 1 USDC, long 10 deep
/// calls (scenario values 39.5 to 60.5), buying one perp at 200 against a
/// mark of 100. The scenario term is still 0 (the long calls absorb the
/// loss), but `D_adm = 200 - 100 = 100` exceeds the collateral of 1: refused.
/// Before the amendment it was admitted and left the account `ReduceOnly`
/// with collateral -99.
#[test]
fn a_losing_fill_absorbed_by_long_option_credit_is_refused() {
    // The buy at twice the mark is beyond the price band (ADR 0027): the
    // admission is tested without it.
    let gate = pm_gate(true).without_price_band();
    let mut r = run_under(USDC, 0, None, gate, &[(CALL, 10, 0)]);
    r.call_mark = dec!(50);
    assert!(accepted(&r.limit(B, PERP, Side::Sell, 20_000, 1)));
    assert!(refused(
        &r.limit(A, PERP, Side::Buy, 20_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
    assert_eq!(r.venue.ledger().position(A, PERP).q, 0);
    // At the mark, the same buy loses nothing to collateral and passes.
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 10_000, 1)));
}

/// XM3-13b, the amended risk-reducing exception: selling a long option
/// within the position passes the ECON 11.2 per-instrument test, but under
/// netting it removes the credit that backed the short perps. Filled alone
/// at 0.01 it raises requirement minus collateral (im 0 to 100, collateral
/// up 0.1), so it takes the normal test and, the account being short of
/// it, is refused. Before the amendment it was admitted and left im 100
/// against collateral 10.1. The price is beyond the option's band (ADR
/// 0027), so the admission is tested without it.
#[test]
fn selling_the_long_option_credit_is_not_risk_reducing() {
    let mut r = run_under(
        10 * USDC,
        0,
        None,
        pm_gate(true).without_price_band(),
        &[(CALL, 10, 0), (PERP, -10, 10_000)],
    );
    r.call_mark = dec!(50);
    assert!(accepted(&r.limit(B, CALL, Side::Buy, 1, 10)));
    assert!(refused(
        &r.limit(A, CALL, Side::Sell, 1, 10),
        AdmissionReject::InsufficientCollateral
    ));
    assert_eq!(r.venue.ledger().position(A, CALL).q, 10);
}

/// The reviewer's probe: an option buy at its mark into `ReduceOnly`. Cash
/// 60, short one perp opened at 50 against a mark of 100 (collateral 10),
/// buys one deep call at its mark of 50. The premium leaves collateral
/// (the long counts zero) while its full value offsets `R_s`, so before
/// the amendment the clamp at 0 admitted it, leaving collateral -40; M2
/// refuses it. `D_adm = 50 > 10`: refused under the amended bound too.
#[test]
fn an_option_buy_at_its_mark_into_reduce_only_is_refused() {
    let mut r = run_under(60 * USDC, 0, None, pm_gate(true), &[(PERP, -1, 5_000)]);
    r.call_mark = dec!(50);
    assert!(accepted(&r.limit(B, CALL, Side::Sell, 5_000, 1)));
    assert!(refused(
        &r.limit(A, CALL, Side::Buy, 5_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
    let mut m2 = run_under(
        60 * USDC,
        0,
        None,
        Gate::new(MarginParams::default(), None),
        &[(PERP, -1, 5_000)],
    );
    m2.call_mark = dec!(50);
    assert!(accepted(&m2.limit(B, CALL, Side::Sell, 5_000, 1)));
    assert!(refused(
        &m2.limit(A, CALL, Side::Buy, 5_000, 1),
        AdmissionReject::InsufficientCollateral
    ));
}

/// A plain reduction of a naked position, inside the scenario range,
/// passes in any state if the account can pay for it: long 20 perps at 100
/// with collateral 40 is `ReduceOnly` (mm 100); selling 10 at 97, a loss of
/// 30 to collateral but within the -10 % move, lowers requirement minus
/// collateral (200 - 40 to 100 - (40 - 30)) and is admitted; selling 10 at
/// 85, beyond the range, does not and is refused with `ReduceOnly`
/// (XM6-20). Selling 10 at 95 lowers it too, but loses 50 of a collateral
/// of 40: it was admitted and left the account 10 in debt to whoever
/// bought (QA N32), and is refused.
#[test]
fn a_plain_reduction_inside_the_scenario_range_passes_in_any_state() {
    // The sell at 85 is beyond the price band (ADR 0027): the admission is
    // tested without it.
    let gate = pm_gate(false).without_price_band();
    let mut r = run_under(40 * USDC, 0, None, gate, &[(PERP, 20, 10_000)]);
    assert!(refused(
        &r.limit(A, PERP, Side::Sell, 8_500, 10),
        AdmissionReject::ReduceOnly
    ));
    assert_eq!(
        r.venue.exchange().admission().state(A),
        Some(xynthex_core::ledger::collateral::AccountState::ReduceOnly)
    );
    assert!(refused(
        &r.limit(A, PERP, Side::Sell, 9_500, 10),
        AdmissionReject::InsufficientCollateral
    ));
    assert!(accepted(&r.limit(A, PERP, Side::Sell, 9_700, 10)));
}

/// A credit sale split into two orders. Long 10 deep calls
/// against 10 short perps, cash 10. The first sell of 5 at 0.01 rests (no
/// bid) and is exempt: the 5 calls left still cover the perps. The second,
/// judged with the first resting, would leave no cover once both fill, so
/// it takes the normal test and is refused; the account stays `Healthy`.
/// Tested without the price band, which the price is beyond.
#[test]
fn a_split_credit_sale_is_refused_on_its_second_order() {
    let mut r = run_under(
        10 * USDC,
        0,
        None,
        pm_gate(true).without_price_band(),
        &[(CALL, 10, 0), (PERP, -10, 10_000)],
    );
    r.call_mark = dec!(50);
    assert!(accepted(&r.limit(A, CALL, Side::Sell, 1, 5)));
    assert!(refused(
        &r.limit(A, CALL, Side::Sell, 1, 5),
        AdmissionReject::InsufficientCollateral
    ));
    assert_eq!(
        r.venue.exchange().admission().state(A),
        Some(xynthex_core::ledger::collateral::AccountState::Healthy)
    );
}

/// A reduction that removes the cover of a resting order. Long
/// 10 perps, cash 130; a resting sell of 20 deep calls at their mark is
/// admitted (figure 110 + `F_adm` 20 = 130). Closing the perps at the mark
/// would leave the call sale uncovered (230 against 130), so it is not
/// exempt and is refused; the account stays `Healthy`.
#[test]
fn a_reduction_that_uncovers_a_resting_order_is_refused() {
    let mut r = run_under(130 * USDC, 0, None, pm_gate(true), &[(PERP, 10, 10_000)]);
    r.call_mark = dec!(50);
    assert!(accepted(&r.limit(A, CALL, Side::Sell, 5_000, 20)));
    assert!(refused(
        &r.limit(A, PERP, Side::Sell, 10_000, 10),
        AdmissionReject::InsufficientCollateral
    ));
    assert_eq!(
        r.venue.exchange().admission().state(A),
        Some(xynthex_core::ledger::collateral::AccountState::Healthy)
    );
}

/// XM4-07b: an external session's orders pass the same rate limit as an
/// agent's. It is kept per owner, so each session has its own window.
#[test]
fn a_session_has_the_same_rate_limit_per_owner() {
    use xynthex_types::SessionId;
    let limit = RateLimit {
        window: SimDuration::from_millis(10).unwrap(),
        max_orders: 2,
    };
    let mut r = run(1_000 * USDC, 0, Some(limit));
    let order = |s, cl| {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(SessionId(s)),
            account: A,
            cl_ord_id: ClOrdId(cl),
            instrument: SPOT,
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(1),
                tif: Tif::Gtc,
            },
        })
    };
    assert!(accepted(&r.send(0, order(1, 1))));
    assert!(accepted(&r.send(5, order(1, 2))));
    assert!(refused(
        &r.send(9, order(1, 3)),
        AdmissionReject::RateLimited
    ));
    assert!(accepted(&r.send(9, order(2, 1))));
    assert!(accepted(&r.send(10, order(1, 4))));
}

fn accepted_id(out: &[CoreOutput]) -> OrderId {
    out.iter()
        .find_map(|o| match o {
            CoreOutput::Accepted { order, .. } => Some(*order),
            _ => None,
        })
        .expect("an accepted order")
}

/// The incremental scenario records' oracle across a partial fill and a
/// cancel (`docs/design/margin-incremental.md` step 1a): under the
/// scenario rule, `A`'s resting perp buy of 5 is partly filled by `B`'s
/// sell of 2, then cancelled. Every admission is an evaluation site whose
/// oracle (debug builds) asserts each record, `A`'s included, equal to a
/// fresh read: the record must see the leaves 3 after the fill (the fill's
/// resize is journaled) and no order after the cancel.
#[test]
fn the_records_follow_a_partial_fill_and_a_cancel() {
    use xynthex_core::orders::CancelOrder;
    let before = xynthex_core::scenario_incremental::oracle_checks();
    let mut r = run_pm(1_000 * USDC, &[]);
    let resting = accepted_id(&r.limit(A, PERP, Side::Buy, 10_000, 5));
    // `B`'s admission checks `A`'s record too, right after `A`'s order
    // rested; the fill then resizes it to 3.
    assert!(accepted(&r.limit(B, PERP, Side::Sell, 10_000, 2)));
    assert_eq!(r.venue.ledger().position(A, PERP).q, 2);
    assert_eq!(
        r.venue.exchange().table().get(resting).map(|e| e.leaves),
        Some(Lots(3))
    );
    // An admission of each account after the fill: the oracle reads the
    // resized order in `A`'s record.
    assert!(accepted(&r.limit(B, PERP, Side::Sell, 10_400, 1)));
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 9_000, 1)));
    let seq = r.seq + 1;
    let _ = r.send(
        seq,
        OrderCommand::Cancel(CancelOrder {
            owner: Owner::Agent(AgentId(A.get())),
            order: resting,
        }),
    );
    assert!(r.venue.exchange().table().get(resting).is_none());
    assert!(accepted(&r.limit(A, PERP, Side::Buy, 9_000, 1)));
    if cfg!(debug_assertions) {
        assert!(
            xynthex_core::scenario_incremental::oracle_checks() >= before + 5,
            "the oracle ran at every admission"
        );
    }
}

/// One input of the ADR 0018 property test.
#[derive(Debug, Clone)]
enum Step {
    /// A new order: account `A`, instrument, buy, price in ticks, lots,
    /// IOC.
    New(bool, u8, bool, u128, u64, bool),
    /// Cancels the n-th live order of the table (modulo its size).
    Cancel(usize),
    /// Replaces the n-th live order with a price and a size.
    Replace(usize, u128, u64),
    /// Sets the mark of an instrument, in ticks, or removes it.
    Mark(u8, Option<u128>),
    /// Sets the index, in ticks.
    Index(u128),
    /// Compares the sums of `A` (or `B`) with a recomputation.
    Sums(bool),
}

const INSTRUMENTS: u8 = 4;

fn step() -> impl proptest::strategy::Strategy<Value = Step> {
    use proptest::prelude::*;
    let price = prop_oneof![300_u128..1_500, 8_000_u128..12_000];
    prop_oneof![
        8 => (any::<bool>(), 0_u8..INSTRUMENTS, any::<bool>(), price.clone(), 1_u64..30, any::<bool>())
            .prop_map(|(a, i, b, p, q, ioc)| Step::New(a, i, b, p, q, ioc)),
        2 => (0_usize..64).prop_map(Step::Cancel),
        2 => (0_usize..64, price, 1_u64..30).prop_map(|(n, p, q)| Step::Replace(n, p, q)),
        1 => (0_u8..INSTRUMENTS, prop_oneof![9 => (300_u128..12_000).prop_map(Some), 1 => Just(None)])
            .prop_map(|(i, m)| Step::Mark(i, m)),
        1 => (8_000_u128..12_000).prop_map(Step::Index),
        2 => any::<bool>().prop_map(Step::Sums),
    ]
}

/// `(RES, DV, IM)` from the record and from a recomputation.
type Sums = [(i128, i128, i128); 2];

/// A run of the property test: the venue and the published prices.
struct Driven {
    venue: LedgeredExchange<Gate>,
    seq: u64,
    index: Decimal,
    marks: [Option<Decimal>; INSTRUMENTS as usize],
}

impl Driven {
    fn with_rule(on: bool, usdc: i128, xyz: i128, rule: MarginRule) -> Self {
        let gate = Gate::new(MarginParams::default(), None).with_rule(rule);
        let Run { mut venue, .. } = run_under(usdc, xyz, None, gate, &[]);
        venue.set_admission_aggregates(on);
        Self {
            venue,
            seq: 0,
            index: dec!(100),
            marks: [
                Some(dec!(100)),
                Some(dec!(100)),
                Some(dec!(5)),
                Some(dec!(100)),
            ],
        }
    }

    fn prices(&self) -> impl Fn(InstrumentId) -> FillPrices + Copy + use<> {
        let (index, marks) = (self.index, self.marks);
        move |id: InstrumentId| FillPrices {
            index,
            mark: marks.get(id.0 as usize).copied().flatten(),
        }
    }

    /// The outputs of `step`, and the sums it compared, if any.
    fn apply(&mut self, step: &Step) -> (Vec<CoreOutput>, Option<Sums>) {
        let ticks = |t: u128| Decimal::from(t) / dec!(100);
        let command = match *step {
            Step::Mark(i, m) => {
                self.marks[usize::from(i)] = m.map(ticks);
                self.venue.mark_written(InstrumentId(u32::from(i)));
                return (Vec::new(), None);
            }
            Step::Index(x) => {
                self.index = ticks(x);
                return (Vec::new(), None);
            }
            Step::Sums(a) => {
                let prices = self.prices();
                let sums = self.venue.admission_sums(if a { A } else { B }, prices);
                return (Vec::new(), sums);
            }
            Step::New(a, i, buy, price, qty, ioc) => {
                let account = if a { A } else { B };
                self.seq += 1;
                OrderCommand::New(NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: Owner::Agent(AgentId(account.get())),
                    account,
                    cl_ord_id: ClOrdId(self.seq),
                    instrument: InstrumentId(u32::from(i)),
                    side: if buy { Side::Buy } else { Side::Sell },
                    qty: Lots(qty),
                    kind: OrderKind::Limit {
                        price: Ticks(price),
                        tif: if ioc { Tif::Ioc } else { Tif::Gtc },
                    },
                })
            }
            Step::Cancel(n) | Step::Replace(n, ..) => {
                let table = self.venue.exchange().table();
                if table.is_empty() {
                    return (Vec::new(), None);
                }
                let e = *table.iter().nth(n % table.len()).unwrap();
                match *step {
                    Step::Replace(_, price, qty) => OrderCommand::Replace(ReplaceOrder {
                        owner: e.owner,
                        order: e.id,
                        price: Ticks(price),
                        qty: Lots(qty),
                    }),
                    _ => OrderCommand::Cancel(xynthex_core::orders::CancelOrder {
                        owner: e.owner,
                        order: e.id,
                    }),
                }
            }
        };
        self.seq += 1;
        let prices = self.prices();
        let out = self.venue.apply_admitted(
            Seq(self.seq),
            SimTime::from_millis(self.seq).unwrap(),
            &CoreInput::Order(command),
            prices,
        );
        (out, None)
    }
}

/// Runs `steps` on the venue with the aggregates and on the one without,
/// comparing each input's outputs and every sums probe; returns the
/// counters of the first.
fn drive(usdc: i128, xyz: i128, steps: &[Step]) -> xynthex_core::m2_aggregates::M2Stats {
    drive_with(MarginRule::M2, usdc, xyz, steps)
}

fn drive_with(
    rule: MarginRule,
    usdc: i128,
    xyz: i128,
    steps: &[Step],
) -> xynthex_core::m2_aggregates::M2Stats {
    let (mut on, mut off) = (
        Driven::with_rule(true, usdc, xyz, rule.clone()),
        Driven::with_rule(false, usdc, xyz, rule),
    );
    for s in steps {
        let (a, sums) = on.apply(s);
        let (b, none) = off.apply(s);
        assert_eq!(a, b, "step {s:?}");
        assert_eq!(none, None);
        if let Some([record, fresh]) = sums {
            assert_eq!(record, fresh, "RES, DV, IM at step {s:?}");
        }
    }
    assert_eq!(
        off.venue.exchange().admission().admission_stats().answered,
        0
    );
    on.venue.exchange().admission().admission_stats()
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// ADR 0018 section 5: over random inputs on spot, perp, a dated
    /// future and an option (new orders, IOC orders, cancels, replaces,
    /// fills that take positions through zero on both sides, mark writes
    /// and removals, index changes), under endowments tight enough that
    /// the spot XYZ, the cash and the margin bind, the venue with the M2
    /// aggregates gives the outputs of the venue without them (the full
    /// path), and each record's `RES`, `DV` and `IM` equal a record built
    /// from scratch: in release builds too. In debug builds each answer is
    /// also compared with the full path inside the check.
    #[test]
    fn the_m2_aggregates_equal_the_full_recomputation(
        usdc in proptest::prop_oneof![1_i128..3_000, 3_000_i128..100_000],
        xyz in 0_i128..80,
        steps in proptest::collection::vec(step(), 1..160),
    ) {
        drive(usdc * USDC, xyz, &steps);
    }

    /// Same parity invariant under `xynthex-m2/2`: fast aggregates equal
    /// `pre_trade_figures_v2` across random order flows, fills, and mark
    /// updates.
    #[test]
    fn the_m2_v2_aggregates_equal_the_full_recomputation(
        usdc in proptest::prop_oneof![1_i128..3_000, 3_000_i128..100_000],
        xyz in 0_i128..80,
        steps in proptest::collection::vec(step(), 1..160),
    ) {
        drive_with(MarginRule::M2V2, usdc * USDC, xyz, &steps);
    }

    /// Same parity under `xynthex-m2/4`: the loss test of a risk-reducing
    /// order gives the same verdict and the same clipped limit from the
    /// aggregates and from the full path (QA N32).
    #[test]
    fn the_m2_v4_aggregates_equal_the_full_recomputation(
        usdc in proptest::prop_oneof![1_i128..3_000, 3_000_i128..100_000],
        xyz in 0_i128..80,
        steps in proptest::collection::vec(step(), 1..160),
    ) {
        drive_with(MarginRule::M2V4, usdc * USDC, xyz, &steps);
    }
}

/// The record answers the checks of an ordinary flow (no fallback), and
/// it is built once per account; a check right after an index or mark
/// write takes the full path (deferred).
#[test]
fn the_m2_aggregates_answer_an_ordinary_flow() {
    let mut steps = Vec::new();
    for k in 0..40_u128 {
        steps.push(Step::New(true, 1, k % 2 == 0, 9_000 + k * 50, 3, false));
        steps.push(Step::New(true, 2, k % 2 == 1, 400 + k * 10, 2, false));
        steps.push(Step::New(false, 1, k % 2 == 1, 9_500 + k * 30, 2, false));
        steps.push(Step::New(true, 3, k % 2 == 0, 9_800 + k * 20, 1, false));
        if k % 7 == 0 {
            steps.push(Step::Mark(1, Some(9_900 + k)));
            steps.push(Step::Index(10_000 + k));
        }
        steps.push(Step::Sums(k % 2 == 0));
    }
    let stats = drive(1_000_000 * USDC, 1_000_000, &steps);
    assert_eq!(stats.fallbacks, 0, "{stats:?}");
    assert!(stats.deferred >= 2, "{stats:?}");
    assert!(stats.answered >= 120, "{stats:?}");
}

/// Ladders of up to 200 orders a side on spot, the perpetual, the option and
/// the future, moved one order at a time as a maker moves them, filled by
/// the other account, cancelled and marked, in several writes between two
/// checks: the sums the record keeps are those of a walk over every order,
/// and every verdict that of the venue without the record.
#[test]
fn the_sums_of_deep_ladders_equal_a_walk_over_every_order() {
    for (rule, seed) in [(MarginRule::M2V2, 7_u64), (MarginRule::M2V4, 11)] {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64 ^ seed;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let price = |i: u8, off: u64, buy: bool| {
            let mid = if i == 2 { 500 } else { 10_000 };
            let off = u128::from(off);
            if buy { mid - off } else { mid + off }
        };
        let mut steps = Vec::new();
        for k in 0..1_600_u64 {
            let i = u8::try_from(k % 4).unwrap();
            let buy = k % 8 < 4;
            let off = 1 + k / 8;
            steps.push(Step::New(
                true,
                i,
                buy,
                price(i, off, buy),
                1 + next(3),
                false,
            ));
        }
        steps.push(Step::Sums(true));
        for _ in 0..6_000 {
            let i = u8::try_from(next(4)).unwrap();
            let n = usize::try_from(next(4_000)).unwrap();
            steps.push(match next(40) {
                0..=23 => {
                    let (off, buy) = (1 + next(200), next(2) == 0);
                    Step::Replace(n, price(i, off, buy), 1 + next(4))
                }
                24..=27 => Step::Cancel(n),
                // The other account takes some of the ladder.
                28..=32 => {
                    let buy = next(2) == 0;
                    Step::New(false, i, buy, price(i, 30, !buy), 1 + next(12), true)
                }
                33..=36 => {
                    let buy = next(2) == 0;
                    Step::New(
                        true,
                        i,
                        buy,
                        price(i, 1 + next(200), buy),
                        1 + next(3),
                        false,
                    )
                }
                37 => Step::Mark(i, Some(price(i, next(60), next(2) == 0))),
                38 => Step::Index(9_900 + u128::from(next(200))),
                _ => Step::Sums(next(4) > 0),
            });
        }
        let stats = drive_with(rule, 60_000 * USDC, 3_000, &steps);
        assert!(stats.answered > 3_000, "{stats:?}");
    }
}

/// A line without a mark does not answer: `A` rests a future bid and the
/// future's mark is removed (its collateral view, over positions only,
/// still answers), so its checks take the full path until the mark is
/// back, with equal outputs.
#[test]
fn a_line_without_a_mark_takes_the_full_path() {
    let steps = [
        Step::New(true, 3, true, 10_000, 2, false),
        Step::Mark(3, None),
        Step::New(true, 1, true, 9_000, 1, false),
        Step::New(true, 1, true, 9_000, 1, false),
        Step::Sums(true),
        Step::Mark(3, Some(10_100)),
        Step::New(true, 1, true, 9_000, 1, false),
        Step::New(true, 1, true, 9_000, 1, false),
        Step::Sums(true),
    ];
    let stats = drive(1_000_000 * USDC, 0, &steps);
    assert!(stats.fallbacks >= 1, "{stats:?}");
    assert!(stats.answered >= 1, "{stats:?}");
}

/// An account whose collateral alone reaches `2^126` takes the full path
/// (ADR 0018 section 4), with equal outputs.
#[test]
fn the_bound_sends_a_check_to_the_full_path() {
    let steps = [
        Step::New(true, 1, true, 9_000, 1, false),
        Step::New(true, 1, true, 9_000, 1, false),
        Step::New(true, 0, false, 9_000, 1, false),
    ];
    let stats = drive(1_i128 << 126, 10, &steps);
    assert_eq!(stats.answered, 0, "{stats:?}");
    assert!(stats.fallbacks >= 2, "{stats:?}");
}

/// Gate-level regression for `xynthex-m2/2` on both full and incremental paths:
/// 1. At `q = 0`, resting `Buy 10` + submitting `Sell 10` at mark requires
///    IM for `10` lots (`100 USDC`, not `0`).
/// 2. With `100 USDC`, resting `Buy 10` then submitting `Sell 11` at mark is
///    rejected (`InsufficientCollateral`: `im(-11) = 110 USDC > 100 USDC`),
///    whereas `xynthex-m2/1` would net `10 - 11 = -1` (`10 USDC`) and accept it.
/// 3. Disjoint worst IM (`Sell 20` above mark) and worst collateral loss
///    (`Buy 10` above mark) are neither netted nor offset, with exact parity
///    between `pre_trade_figures_v2` and `m2_aggregates`.
#[test]
fn the_m2_v2_opposite_sides_do_not_net_im_or_loss() {
    // Instrument 1 (PERP): mark=100 (10_000 ticks), lot=1, M=1 -> 1 lot IM = 10 USDC,
    // 10 lots IM = 100 USDC, 11 lots IM = 110 USDC, 20 lots IM = 200 USDC. Fees are 0.
    let sell10_at_mark = [
        Step::New(true, 1, true, 10_000, 10, false),
        Step::New(true, 1, false, 10_000, 10, false),
        Step::Sums(true),
    ];
    let stats_pass = drive_with(MarginRule::M2V2, 100 * USDC, 0, &sell10_at_mark);
    assert!(stats_pass.answered >= 2, "{stats_pass:?}");

    // Check exact figures for q = 0, resting Buy 10 + Sell 10 at mark: required IM = 100 USDC.
    let mut fig_bal = Driven::with_rule(true, 100 * USDC, 0, MarginRule::M2V2);
    fig_bal.apply(&sell10_at_mark[0]);
    let sell10_cmd = CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(A.get())),
        account: A,
        cl_ord_id: ClOrdId(98),
        instrument: InstrumentId(1),
        side: Side::Sell,
        qty: Lots(10),
        kind: OrderKind::Limit {
            price: Ticks(10_000),
            tif: Tif::Gtc,
        },
    }));
    let figs_bal = fig_bal
        .venue
        .admission_figures(&sell10_cmd, fig_bal.prices())
        .unwrap();
    assert_eq!(figs_bal.required, 100 * USDC);
    assert_eq!(figs_bal.available, 100 * USDC);

    // With 100 USDC: Buy 10 passes (IM 100), then Sell 11 at 12_000 (non-crossing,
    // IM(-11) = 110 USDC > 100 USDC) MUST be rejected under xynthex-m2/2.
    let steps_tight = [
        Step::New(true, 1, true, 10_000, 10, false),
        Step::New(true, 1, false, 12_000, 11, false),
        Step::Sums(true),
    ];
    let mut reject_on = Driven::with_rule(true, 100 * USDC, 0, MarginRule::M2V2);
    let (out_buy, _) = reject_on.apply(&steps_tight[0]);
    assert!(
        out_buy
            .iter()
            .any(|o| matches!(o, CoreOutput::Accepted { .. })),
        "{out_buy:?}"
    );
    let (out_sell, _) = reject_on.apply(&steps_tight[1]);
    assert!(
        out_sell.iter().any(|o| matches!(
            o,
            CoreOutput::Rejected {
                reason: RejectReason::Admission(AdmissionReject::InsufficientCollateral),
                ..
            }
        )),
        "{out_sell:?}"
    );
    let stats_tight = drive_with(MarginRule::M2V2, 100 * USDC, 0, &steps_tight);
    assert!(stats_tight.answered >= 2, "{stats_tight:?}");

    // Disjoint worst IM (Sell 20 -> IM 200 USDC) and worst loss (Buy 10 at 10_500 -> loss 50 USDC).
    // If Buy 10 is at 10_500 (loss = 50) and Sell 20 is at 11_000 (would gain 200 if filled),
    // available must be collateral - 50, and IM = 200 USDC.
    let disjoint_steps = [
        Step::New(true, 1, true, 10_500, 10, false),
        Step::New(true, 1, false, 11_000, 20, false),
        Step::Sums(true),
    ];
    let stats_disjoint = drive_with(MarginRule::M2V2, 300 * USDC, 0, &disjoint_steps);
    assert!(stats_disjoint.answered >= 2, "{stats_disjoint:?}");

    // Verify exact `admission_figures` on the disjoint case against expected (available, im).
    let mut fig_check = Driven::with_rule(true, 300 * USDC, 0, MarginRule::M2V2);
    fig_check.apply(&disjoint_steps[0]);
    let sell20_cmd = CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(A.get())),
        account: A,
        cl_ord_id: ClOrdId(99),
        instrument: InstrumentId(1),
        side: Side::Sell,
        qty: Lots(20),
        kind: OrderKind::Limit {
            price: Ticks(11_000),
            tif: Tif::Gtc,
        },
    }));
    let figs = fig_check
        .venue
        .admission_figures(&sell20_cmd, fig_check.prices())
        .unwrap();
    // Buy 10 at 10_500 (mark 10_000): loss = 10 * (105 - 100) = 50 USDC; fees = 0.
    // available = 300 - 50 = 250 USDC; required IM = im(-20) = 200 USDC.
    assert_eq!(figs.required, 200 * USDC);
    assert_eq!(figs.available, 250 * USDC);
}
