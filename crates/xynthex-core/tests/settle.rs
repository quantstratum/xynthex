//! Settlement and exercise in the ledger (ECON 9 steps 3 to 5): futures
//! close against the CCP at `A_T`, options pay their exercise cash strictly
//! in the money, every amount is rounded once per account and the CCP
//! absorbs the residual, and a settled instrument takes nothing more.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use rust_decimal_macros::dec;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{
    Asset, Cause, Fill, Ledger, LedgerAccount, LedgerError, LedgerInput, PositionSide, Refs,
    SettlementRow, Side, replay_journal,
};
use xynthex_types::{
    AccountId, AssetCode, CashQ, CashQuantum, DatedTerms, Decimal, ExecId, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq, SimDuration, SimTime,
    Ticks, TradeId, ValidatedSpec,
};

const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const C: AccountId = AccountId(7);
const SPOT: InstrumentId = InstrumentId(0);
const FUT: InstrumentId = InstrumentId(1);
const PERP: InstrumentId = InstrumentId(2);
const CALL: InstrumentId = InstrumentId(3);
const PUT: InstrumentId = InstrumentId(4);
const FUT10: InstrumentId = InstrumentId(5);
const C_Q: CashQuantum = CashQuantum::MICRO;

fn ms(x: u64) -> SimTime {
    SimTime::from_millis(x).unwrap()
}
fn expiry() -> SimTime {
    ms(1_806_048_000_000)
}

fn raw(
    id: InstrumentId,
    kind: InstrumentKind,
    symbol: &str,
    m: Decimal,
    lot: Decimal,
) -> InstrumentSpec {
    InstrumentSpec {
        id,
        symbol: symbol.to_owned(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: m,
        tick: dec!(0.01),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: kind.is_dated().then(|| DatedTerms {
            expiry: expiry(),
            listing_time: ms(1_798_761_600_000),
            settlement_window: SimDuration::from_millis(1_800_000).unwrap(),
            date_key: None,
        }),
    }
}

fn linear() -> FeeSchedule {
    FeeSchedule {
        maker_bps: dec!(-1),
        taker_bps: dec!(5),
        basis: FeeBasis::Notional,
    }
}
fn option_fees() -> FeeSchedule {
    FeeSchedule {
        maker_bps: dec!(3),
        taker_bps: dec!(3),
        basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
    }
}

fn option(strike: u64, right: OptionRight) -> InstrumentKind {
    InstrumentKind::Option { strike, right }
}

fn instruments() -> Vec<(ValidatedSpec, FeeSchedule)> {
    let v = |s: InstrumentSpec| s.validate(C_Q).unwrap();
    vec![
        (
            v(raw(
                SPOT,
                InstrumentKind::Spot,
                "XYZ-USDC",
                dec!(1),
                dec!(0.001),
            )),
            linear(),
        ),
        // k_cash = 0.01 * 1 * 0.01 / 1e-6 = 100 quanta.
        (
            v(raw(
                FUT,
                InstrumentKind::Future,
                "XYZ-20270326",
                dec!(0.01),
                dec!(1),
            )),
            linear(),
        ),
        (
            v(raw(
                PERP,
                InstrumentKind::Perpetual,
                "XYZ-PERP",
                dec!(1),
                dec!(1),
            )),
            linear(),
        ),
        // k_cash = 0.01 * 1 * 0.1 / 1e-6 = 1000 quanta.
        (
            v(raw(
                CALL,
                option(100, OptionRight::Call),
                "XYZ-20270326-100-C",
                dec!(0.1),
                dec!(1),
            )),
            option_fees(),
        ),
        (
            v(raw(
                PUT,
                option(100, OptionRight::Put),
                "XYZ-20270326-100-P",
                dec!(0.1),
                dec!(1),
            )),
            option_fees(),
        ),
        // lot = 10, M = 1 (ECON 10.3): k_cash = 0.01 * 10 * 1 / 1e-6 = 100_000.
        (
            v(raw(
                FUT10,
                InstrumentKind::Future,
                "XYZ-20270326",
                dec!(1),
                dec!(10),
            )),
            linear(),
        ),
    ]
}

fn ledger() -> Ledger {
    Ledger::new(C_Q, &[A, B, C], instruments()).unwrap()
}

fn fill(
    trade: u64,
    instrument: InstrumentId,
    maker: AccountId,
    taker: AccountId,
    aggressor: Side,
    p: u128,
    n: u64,
) -> LedgerInput {
    LedgerInput::Fill(Fill {
        seq: Seq(trade),
        t: ms(1_798_761_700_000),
        trade: TradeId(trade),
        maker_exec: ExecId {
            seq: Seq(trade),
            index: 0,
        },
        taker_exec: ExecId {
            seq: Seq(trade),
            index: 1,
        },
        instrument,
        maker,
        taker,
        aggressor,
        price: Ticks(p),
        quantity: Lots(n),
        index: dec!(101.4037),
        mark: Some(dec!(100)),
        maker_leg: None,
        taker_leg: None,
    })
}

fn settle(seq: u64, instrument: InstrumentId, price: Decimal) -> LedgerInput {
    LedgerInput::Settle {
        seq: Seq(seq),
        t: expiry(),
        instrument,
        expiry: expiry(),
        price,
    }
}

fn quote(l: &Ledger, account: LedgerAccount) -> i128 {
    l.balance(account, Asset::Quote).unwrap()
}
fn p(id: AccountId) -> LedgerAccount {
    LedgerAccount::Participant(id)
}

/// Applies `input` and checks the ledger still sums to zero.
fn apply(l: &mut Ledger, input: &LedgerInput) -> xynthex_core::ledger::Applied {
    let out = l.apply(input).unwrap();
    l.check_zero_sum().unwrap();
    out
}

/// ADR 0028: a settlement tells each open leg of a hedged account, a
/// matched pair's included, and the legs' amounts are what the ledger earned
/// since they opened: the net row leaves out what the crossing realised.
#[test]
fn a_settlement_tells_each_open_leg_of_a_hedged_account() {
    let trade = |l: &mut Ledger, id, instrument, side, price, n, leg| {
        let LedgerInput::Fill(f) = fill(id, instrument, B, A, side, price, n) else {
            unreachable!()
        };
        apply(
            l,
            &LedgerInput::Fill(Fill {
                taker_leg: Some(leg),
                ..f
            }),
        );
    };
    let told = |out: &xynthex_core::ledger::Applied| -> Vec<_> {
        out.settled_legs
            .iter()
            .map(|s| (s.account, s.leg, s.q, s.transfer, s.realised))
            .collect()
    };
    use PositionSide::{Long, Short};
    // One lot is 10 XYZ. A long of 2 from 100 and a short of 1 from 110.
    let mut l = ledger();
    l.set_hedged(A, true).unwrap();
    trade(&mut l, 1, FUT10, Side::Buy, 10_000, 2, Long);
    trade(&mut l, 2, FUT10, Side::Sell, 11_000, 1, Short);
    let crossed = l.position(A, FUT10).realised;
    assert_eq!(crossed, 100_000_000);
    let out = apply(&mut l, &settle(3, FUT10, dec!(120)));
    let usdc = 1_000_000;
    assert_eq!(
        told(&out),
        [
            (A, Long, 2, 400 * usdc, 400 * usdc),
            (A, Short, -1, -100 * usdc, -100 * usdc),
        ]
    );
    let net = out.settlement.unwrap().rows[0];
    assert_eq!((net.account, net.q, net.transfer), (A, 1, 200 * usdc));
    assert_eq!(crossed + net.transfer, 300 * usdc, "what the legs earned");
    assert_eq!(l.legs(A, FUT10).long.realised, 400 * usdc);

    // A matched pair: no net row, two legs.
    let mut l = ledger();
    l.set_hedged(A, true).unwrap();
    trade(&mut l, 1, FUT10, Side::Buy, 10_000, 1, Long);
    trade(&mut l, 2, FUT10, Side::Sell, 11_000, 1, Short);
    let out = apply(&mut l, &settle(3, FUT10, dec!(120)));
    assert_eq!(
        told(&out),
        [
            (A, Long, 1, 200 * usdc, 200 * usdc),
            (A, Short, -1, -100 * usdc, -100 * usdc),
        ]
    );
    let rows = out.settlement.unwrap().rows;
    assert!(rows.iter().all(|r| r.account != A), "{rows:?}");

    // An option's leg is told its exercise cash, as a net position is: 10
    // USDC a unit in the money, 0.1 XYZ a contract.
    let mut l = ledger();
    l.set_hedged(A, true).unwrap();
    trade(&mut l, 1, CALL, Side::Buy, 300, 2, Long);
    trade(&mut l, 2, CALL, Side::Sell, 400, 1, Short);
    let out = apply(&mut l, &settle(3, CALL, dec!(110)));
    let cash: Vec<_> = out.settled_legs.iter().map(|s| s.transfer).collect();
    assert_eq!(cash, [2 * usdc, -usdc]);
    let premium: Vec<_> = out
        .settled_legs
        .iter()
        .map(|s| s.transfer - s.realised)
        .collect();
    assert_eq!(premium, [600_000, -400_000], "the bases");

    // A one way account has none.
    let mut l = ledger();
    apply(&mut l, &fill(1, FUT10, B, A, Side::Buy, 10_000, 1));
    let out = apply(&mut l, &settle(2, FUT10, dec!(120)));
    assert!(out.settled_legs.is_empty());
}

#[test]
fn a_future_settles_on_contracts_with_a_lot_of_ten() {
    let mut l = ledger();
    // A buys 1 lot (10 contracts, M = 1) at 100.00 from B: basis 1000 USDC.
    apply(&mut l, &fill(1, FUT10, B, A, Side::Buy, 10_000, 1));
    assert_eq!(l.position(A, FUT10).basis, 1_000_000_000);
    let out = apply(&mut l, &settle(2, FUT10, dec!(101.234567)));
    // Value at A_T: 10 * 1 * 101.234567 = 1012.34567 USDC.
    let record = out.settlement.unwrap();
    assert_eq!(
        record.rows,
        vec![
            SettlementRow {
                account: A,
                q: 1,
                basis: 1_000_000_000,
                transfer: 12_345_670,
                realised: 12_345_670,
            },
            SettlementRow {
                account: B,
                q: -1,
                basis: -1_000_000_000,
                transfer: -12_345_670,
                realised: -12_345_670,
            },
        ]
    );
    let entries: Vec<_> = out
        .entries
        .iter()
        .map(|e| (e.cause, e.debit, e.credit, e.amount, e.refs))
        .collect();
    let refs = Refs::Settlement {
        instrument: FUT10,
        expiry: expiry(),
    };
    assert_eq!(
        entries,
        vec![
            (
                Cause::FuturesSettlement,
                LedgerAccount::Ccp,
                p(A),
                12_345_670,
                refs
            ),
            (
                Cause::FuturesSettlement,
                p(B),
                LedgerAccount::Ccp,
                12_345_670,
                refs
            ),
        ]
    );
    for id in [A, B] {
        let pos = l.position(id, FUT10);
        assert_eq!((pos.q, pos.basis), (0, 0));
    }
    assert_eq!(l.settlement(FUT10), Some(&record));
    // The closed positions need no mark: upnl is zero at any price.
    for mark in [dec!(0.000001), dec!(101.234567), dec!(5000)] {
        assert_eq!(l.upnl(A, FUT10, mark).unwrap(), CashQ(0));
        assert_eq!(l.upnl(B, FUT10, mark).unwrap(), CashQ(0));
    }
}

#[test]
fn one_settlement_price_per_underlying_and_expiry() {
    let mut l = ledger();
    apply(&mut l, &fill(1, FUT, B, A, Side::Buy, 10_000, 1));
    apply(&mut l, &fill(2, CALL, B, A, Side::Buy, 250, 1));
    apply(&mut l, &settle(3, FUT, dec!(100.5)));
    let before = l.clone();
    assert!(matches!(
        l.apply(&settle(4, CALL, dec!(100.4))),
        Err(LedgerError::InvalidInput { .. })
    ));
    assert_eq!(l, before);
    // The same A_T is accepted; 0.1 * 0.5 = 0.05 USDC.
    let out = apply(&mut l, &settle(4, CALL, dec!(100.5)));
    assert_eq!(out.settlement.unwrap().rows[0].transfer, 50_000);
}

#[test]
fn nothing_trades_at_or_after_the_expiry() {
    let mut l = ledger();
    let at =
        |trade, t: SimTime, instrument| match fill(trade, instrument, B, A, Side::Buy, 10_000, 1) {
            LedgerInput::Fill(f) => LedgerInput::Fill(Fill { t, ..f }),
            _ => unreachable!(),
        };
    let before = l.clone();
    for t in [expiry(), ms(1_806_048_000_001)] {
        assert_eq!(
            l.apply(&at(1, t, FUT)),
            Err(LedgerError::InstrumentExpired(FUT))
        );
    }
    assert_eq!(l, before);
    // Undated instruments trade at any time; the future up to just before T.
    apply(&mut l, &at(2, expiry(), PERP));
    apply(&mut l, &at(3, ms(1_806_047_999_999), FUT));
}

#[test]
fn realised_accumulates_and_the_ccp_absorbs_the_rounding_residual() {
    let mut l = ledger();
    // A +2 from B, +1 from C at 100.00; then A sells 1 to B at 101.00.
    apply(&mut l, &fill(1, FUT, B, A, Side::Buy, 10_000, 2));
    apply(&mut l, &fill(2, FUT, C, A, Side::Buy, 10_000, 1));
    apply(&mut l, &fill(3, FUT, A, B, Side::Buy, 10_100, 1));
    let a = l.position(A, FUT);
    assert_eq!((a.q, a.basis, a.realised), (2, 2_000_000, 10_000));
    let fees_before: Vec<i128> = [A, B, C].iter().map(|x| l.position(*x, FUT).fees).collect();
    let ccp_before = quote(&l, LedgerAccount::Ccp);
    let b_before = quote(&l, p(B));
    // A_T = 100.00015: one lot is worth 1.0000015 USDC = 1_000_001.5 quanta.
    let out = apply(&mut l, &settle(4, FUT, dec!(100.00015)));
    let rows: Vec<(AccountId, i128, i128)> = out
        .settlement
        .unwrap()
        .rows
        .iter()
        .map(|r| (r.account, r.transfer, r.realised))
        .collect();
    // A: 2_000_003 exact; B and C: -1_000_001.5 rounds half to even to
    // -1_000_002, against a basis of -1_000_000.
    assert_eq!(rows, vec![(A, 3, 3), (B, -2, -2), (C, -2, -2)]);
    // The participants receive -1 in all; the CCP keeps the residual.
    assert_eq!(quote(&l, LedgerAccount::Ccp) - ccp_before, 1);
    // Realised is incremented; fees and funding are untouched.
    assert_eq!(l.position(A, FUT).realised, 10_003);
    assert_eq!(l.position(B, FUT).realised, -10_002);
    let fees_after: Vec<i128> = [A, B, C].iter().map(|x| l.position(*x, FUT).fees).collect();
    assert_eq!(fees_before, fees_after);
    // Mandatory debits: nobody was endowed, the losses are booked anyway.
    // B is already negative (fee and realised loss) and is debited again.
    assert_eq!((b_before, quote(&l, p(B))), (-10_305, -10_307));
    assert!(
        l.negative_balances()
            .iter()
            .any(|(id, asset, _)| *id == B && *asset == Asset::Quote)
    );
}

#[test]
fn a_call_in_the_money_pays_its_exercise_cash_and_releases_the_basis() {
    let mut l = ledger();
    // A buys 3 calls at 2.50 from B: premium 3 * 250 * 1000 = 750_000.
    apply(&mut l, &fill(1, CALL, B, A, Side::Buy, 250, 3));
    let (a_cash, b_cash) = (quote(&l, p(A)), quote(&l, p(B)));
    let out = apply(&mut l, &settle(2, CALL, dec!(103.456789)));
    // 3 * 0.1 * 3.456789 = 1.0370367 USDC, half to even 1_037_037 quanta.
    let rows = out.settlement.unwrap().rows;
    assert_eq!(
        rows.iter()
            .map(|r| (r.account, r.transfer, r.realised))
            .collect::<Vec<_>>(),
        vec![(A, 1_037_037, 287_037), (B, -1_037_037, -287_037)]
    );
    assert!(out.entries.iter().all(|e| e.cause == Cause::Exercise));
    // Only the exercise cash moves; the premium is not transferred again.
    assert_eq!(quote(&l, p(A)) - a_cash, 1_037_037);
    assert_eq!(quote(&l, p(B)) - b_cash, -1_037_037);
    assert_eq!(l.position(A, CALL).realised, 287_037);
}

#[test]
fn a_put_in_the_money_pays_and_out_of_the_money_options_expire_worthless() {
    // Put, A_T = 97.5: 2 * 0.1 * 2.5 = 0.5 USDC.
    let mut l = ledger();
    apply(&mut l, &fill(1, PUT, B, A, Side::Buy, 120, 2));
    let rows = apply(&mut l, &settle(2, PUT, dec!(97.5)))
        .settlement
        .unwrap()
        .rows;
    assert_eq!(
        rows.iter()
            .map(|r| (r.account, r.transfer, r.realised))
            .collect::<Vec<_>>(),
        vec![(A, 500_000, 260_000), (B, -500_000, -260_000)]
    );

    // At the money (A_T = K) and out of the money: no cash, the whole basis
    // is released as a loss for the holder and a gain for the writer.
    for (instrument, price) in [
        (CALL, dec!(100)),
        (CALL, dec!(99.999999)),
        (PUT, dec!(100)),
        (PUT, dec!(100.000001)),
    ] {
        let mut l = ledger();
        apply(&mut l, &fill(1, instrument, B, A, Side::Buy, 250, 3));
        let before = l.balances();
        let out = apply(&mut l, &settle(2, instrument, price));
        assert!(out.entries.is_empty());
        assert_eq!(l.balances(), before);
        let rows = out.settlement.unwrap().rows;
        assert_eq!(
            rows.iter()
                .map(|r| (r.account, r.transfer, r.realised))
                .collect::<Vec<_>>(),
            vec![(A, 0, -750_000), (B, 0, 750_000)]
        );
        assert_eq!(l.position(A, instrument).q, 0);
        assert_eq!(l.position(A, instrument).realised, -750_000);
    }
}

#[test]
fn invalid_settlements_change_nothing() {
    let mut l = ledger();
    apply(&mut l, &fill(1, FUT, B, A, Side::Buy, 10_000, 1));
    let before = l.clone();
    let invalid = |r: Result<_, LedgerError>| matches!(r, Err(LedgerError::InvalidInput { .. }));
    assert!(invalid(l.apply(&settle(2, SPOT, dec!(100)))));
    assert!(invalid(l.apply(&settle(2, PERP, dec!(100)))));
    assert!(invalid(l.apply(&settle(2, FUT, dec!(0)))));
    assert!(invalid(l.apply(&settle(2, FUT, dec!(-1)))));
    let early = LedgerInput::Settle {
        seq: Seq(2),
        t: ms(1_806_047_999_999),
        instrument: FUT,
        expiry: expiry(),
        price: dec!(100),
    };
    assert!(invalid(l.apply(&early)));
    let other_expiry = LedgerInput::Settle {
        seq: Seq(2),
        t: ms(1_806_048_000_001),
        instrument: FUT,
        expiry: ms(1_806_048_000_001),
        price: dec!(100),
    };
    assert!(invalid(l.apply(&other_expiry)));
    assert_eq!(
        l.apply(&settle(2, InstrumentId(99), dec!(100))),
        Err(LedgerError::UnknownInstrument(InstrumentId(99)))
    );
    assert_eq!(l, before);
    // CCP flows carry funding only.
    assert!(invalid(l.apply(&LedgerInput::CcpFlows {
        seq: Seq(2),
        t: expiry(),
        cause: Cause::FuturesSettlement,
        refs: Refs::Settlement {
            instrument: FUT,
            expiry: expiry()
        },
        flows: vec![],
    })));
    assert_eq!(l, before);
}

#[test]
fn a_settled_instrument_takes_no_fill_and_no_second_settlement() {
    let mut l = ledger();
    // Settling without positions still closes the instrument.
    let out = apply(&mut l, &settle(1, CALL, dec!(120)));
    assert!(out.entries.is_empty());
    assert!(out.settlement.unwrap().rows.is_empty());
    let after = l.clone();
    assert_eq!(
        l.apply(&settle(2, CALL, dec!(120))),
        Err(LedgerError::InstrumentSettled(CALL))
    );
    assert_eq!(
        l.apply(&fill(3, CALL, B, A, Side::Buy, 250, 1)),
        Err(LedgerError::InstrumentSettled(CALL))
    );
    assert_eq!(l, after);
    // Other instruments are unaffected.
    apply(&mut l, &fill(4, PUT, B, A, Side::Buy, 250, 1));
}

#[test]
fn an_overflow_on_a_later_account_leaves_no_trace_and_can_be_retried() {
    let zero = FeeSchedule {
        maker_bps: dec!(0),
        taker_bps: dec!(0),
        basis: FeeBasis::Notional,
    };
    let mut big = raw(
        FUT,
        InstrumentKind::Future,
        "XYZ-20270326",
        dec!(0.01),
        dec!(1),
    );
    big.max_qty = Lots(u64::MAX);
    let mut l = Ledger::new(C_Q, &[A, B, C], vec![(big.validate(C_Q).unwrap(), zero)]).unwrap();
    let max = u64::try_from(i64::MAX).unwrap();
    apply(&mut l, &fill(1, FUT, C, B, Side::Buy, 1, max));
    apply(&mut l, &fill(2, FUT, C, A, Side::Buy, 1, 1));
    let before = l.clone();
    // A (first in account order) settles fine at 1e20; B's value
    // i64::MAX * 0.01 * 1e20 USDC does not fit an i128 of quanta.
    let huge = Decimal::from(100_000_000_000_000_000_000u128);
    assert!(matches!(
        l.apply(&settle(3, FUT, huge)),
        Err(LedgerError::Types(_))
    ));
    assert_eq!(l, before);
    assert!(l.settlement(FUT).is_none());
    // The same instrument settles afterwards at a price that fits.
    let out = apply(&mut l, &settle(3, FUT, dec!(0.02)));
    assert_eq!(out.settlement.unwrap().rows.len(), 3);
    assert_eq!(l.position(C, FUT).q, 0);
}

#[test]
fn replay_rebuilds_the_settlements() {
    let mut l = ledger();
    let inputs = vec![
        LedgerInput::Endowment {
            seq: Seq(0),
            t: ms(0),
            grants: vec![(A, CashQ(10_000_000), xynthex_types::BaseQ(0))],
        },
        fill(1, FUT, B, A, Side::Buy, 10_000, 2),
        fill(2, CALL, A, C, Side::Buy, 250, 1),
        settle(3, FUT, dec!(104.000015)),
        settle(4, CALL, dec!(104.000015)),
    ];
    let mut journal = Vec::new();
    for input in &inputs {
        journal.extend(apply(&mut l, input).entries);
    }
    let replayed = Ledger::replay(C_Q, &[A, B, C], instruments(), &inputs).unwrap();
    assert_eq!(replayed, l);
    assert_eq!(replayed.settlement(CALL), l.settlement(CALL));
    let from_journal = replay_journal(&journal).unwrap();
    for (account, b) in l.balances() {
        assert_eq!(from_journal.get(&account).copied().unwrap_or([0, 0]), b);
    }
    let mut replayed = replayed;
    assert_eq!(
        replayed.apply(&fill(5, FUT, B, A, Side::Buy, 10_000, 1)),
        Err(LedgerError::InstrumentSettled(FUT))
    );
    assert_eq!(
        replayed.apply(&settle(6, CALL, dec!(104.000015))),
        Err(LedgerError::InstrumentSettled(CALL))
    );
}

#[test]
fn property_settlement_closes_every_position_and_sums_to_zero() {
    let accounts = [A, B, C];
    let ids = [FUT, CALL, PUT, FUT10];
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 200,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[23; 32]),
    );
    let step = (
        0usize..3,
        0usize..3,
        0usize..4,
        any::<bool>(),
        1u128..20_000,
        1u64..50,
    );
    let strategy = (proptest::collection::vec(step, 1..40), 1i64..2_000_000_000);
    runner
        .run(&strategy, |(steps, at)| {
            let mut l = ledger();
            let mut inputs = Vec::new();
            let mut journal = Vec::new();
            for (i, (m, t, inst, buy, price, n)) in steps.into_iter().enumerate() {
                if m == t {
                    continue;
                }
                let side = if buy { Side::Buy } else { Side::Sell };
                let trade = u64::try_from(i).unwrap() + 1;
                let input = fill(trade, ids[inst], accounts[m], accounts[t], side, price, n);
                journal.extend(l.apply(&input).unwrap().entries);
                inputs.push(input);
            }
            // A_T with up to 6 decimals, 0.000001 to 2000.
            let price = Decimal::new(at, 6);
            for (k, id) in ids.iter().enumerate() {
                let input = settle(1_000 + u64::try_from(k).unwrap(), *id, price);
                let out = l.apply(&input).unwrap();
                l.check_zero_sum().unwrap();
                // The CCP receives exactly the opposite of the rows.
                let paid: i128 = out
                    .settlement
                    .unwrap()
                    .rows
                    .iter()
                    .map(|r| r.transfer)
                    .sum();
                let to_ccp: i128 = out
                    .entries
                    .iter()
                    .map(|e| match (e.debit, e.credit) {
                        (LedgerAccount::Ccp, _) => -e.amount,
                        (_, LedgerAccount::Ccp) => e.amount,
                        _ => 0,
                    })
                    .sum();
                prop_assert_eq!(paid, -to_ccp);
                journal.extend(out.entries);
                inputs.push(input);
            }
            for ((_, inst), pos) in l.positions() {
                if ids.contains(inst) {
                    prop_assert_eq!((pos.q, pos.basis), (0, 0));
                }
            }
            let from_journal = replay_journal(&journal).unwrap();
            for (account, b) in l.balances() {
                prop_assert_eq!(from_journal.get(&account).copied().unwrap_or([0, 0]), b);
            }
            let replayed = Ledger::replay(C_Q, &accounts, instruments(), &inputs).unwrap();
            prop_assert_eq!(replayed, l);
            Ok(())
        })
        .unwrap();
}
