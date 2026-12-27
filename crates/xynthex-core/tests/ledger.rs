//! Ledger fixtures (ECON 10) and the contracts of XM2-07: zero sum after
//! every input, mandatory debits, atomic inputs, one application per fill,
//! fees once per side, and replay.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use rust_decimal_macros::dec;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{
    AdlClose, AdlLine, Asset, CarriedLegs, CarriedPosition, Cause, CcpFlow, Fill, JournalEntry,
    Ledger, LedgerAccount, LedgerError, LedgerInput, PositionSide, Refs, Side, replay_journal,
};
use xynthex_types::{
    AccountId, AssetCode, BaseQ, CashQ, CashQuantum, DatedTerms, Decimal, Exact, ExecId, Factor,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq,
    SimDuration, SimTime, Ticks, TradeId, ValidatedSpec,
};

const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const C: AccountId = AccountId(7);
const SPOT: InstrumentId = InstrumentId(0);
const FUT: InstrumentId = InstrumentId(1);
const CALL: InstrumentId = InstrumentId(3);
const FUT10: InstrumentId = InstrumentId(4);
const C_Q: CashQuantum = CashQuantum::MICRO;

fn ms(x: u64) -> SimTime {
    SimTime::from_millis(x).unwrap()
}
fn expiry() -> SimTime {
    ms(1_806_048_000_000)
}

fn spec(
    id: InstrumentId,
    kind: InstrumentKind,
    symbol: &str,
    m: Decimal,
    tick: Decimal,
    lot: Decimal,
    c_q: CashQuantum,
) -> ValidatedSpec {
    InstrumentSpec {
        id,
        symbol: symbol.to_owned(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: m,
        tick,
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
    .validate(c_q)
    .unwrap()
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

fn instruments() -> Vec<(ValidatedSpec, FeeSchedule)> {
    let call = InstrumentKind::Option {
        strike: 100,
        right: OptionRight::Call,
    };
    vec![
        (
            spec(
                SPOT,
                InstrumentKind::Spot,
                "XYZ-USDC",
                dec!(1),
                dec!(0.01),
                dec!(0.001),
                C_Q,
            ),
            linear(),
        ),
        (
            spec(
                FUT,
                InstrumentKind::Future,
                "XYZ-20270326",
                dec!(0.01),
                dec!(0.01),
                dec!(1),
                C_Q,
            ),
            linear(),
        ),
        (
            spec(
                CALL,
                call,
                "XYZ-20270326-100-C",
                dec!(0.1),
                dec!(0.01),
                dec!(1),
                C_Q,
            ),
            option_fees(),
        ),
        (
            spec(
                FUT10,
                InstrumentKind::Perpetual,
                "XYZ-PERP",
                dec!(1),
                dec!(0.01),
                dec!(10),
                C_Q,
            ),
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

fn bal(l: &Ledger, account: LedgerAccount, asset: Asset) -> i128 {
    l.balance(account, asset).unwrap()
}
fn p(id: AccountId) -> LedgerAccount {
    LedgerAccount::Participant(id)
}

#[test]
fn endowments_come_from_external() {
    let mut l = ledger();
    let out = l
        .apply(&LedgerInput::Endowment {
            seq: Seq(1),
            t: ms(0),
            grants: vec![
                (A, CashQ(1_000_000_000), BaseQ(10_000)),
                (B, CashQ(5), BaseQ(0)),
            ],
        })
        .unwrap();
    assert_eq!(out.entries.len(), 3);
    assert_eq!(bal(&l, p(A), Asset::Quote), 1_000_000_000);
    assert_eq!(bal(&l, p(A), Asset::Base), 10_000);
    assert_eq!(
        bal(&l, LedgerAccount::External, Asset::Quote),
        -1_000_000_005
    );
    l.check_zero_sum().unwrap();
    assert!(
        l.apply(&LedgerInput::Endowment {
            seq: Seq(2),
            t: ms(0),
            grants: vec![(A, CashQ(-1), BaseQ(0))],
        })
        .is_err()
    );
}

#[test]
fn spot_fill_is_delivery_versus_payment_with_fees() {
    let mut l = ledger();
    // A takes 2 XYZ (2000 lots) at 100.00 from B: 200 USDC.
    let out = l
        .apply(&fill(1, SPOT, B, A, Side::Buy, 10_000, 2_000))
        .unwrap();
    let r = out.fill.unwrap();
    assert_eq!(r.cash, 200_000_000);
    // Taker 5 bps: 0.1 USDC; maker -1 bps: a 0.02 USDC rebate.
    assert_eq!((r.taker_fee, r.maker_fee), (100_000, -20_000));
    let kinds: Vec<(Cause, Asset, LedgerAccount, LedgerAccount, i128)> = out
        .entries
        .iter()
        .map(|e| (e.cause, e.asset, e.debit, e.credit, e.amount))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (Cause::SpotTrade, Asset::Quote, p(A), p(B), 200_000_000),
            (Cause::SpotTrade, Asset::Base, p(B), p(A), 2_000),
            (
                Cause::Rebate,
                Asset::Quote,
                LedgerAccount::Fees,
                p(B),
                20_000
            ),
            (Cause::Fee, Asset::Quote, p(A), LedgerAccount::Fees, 100_000),
        ]
    );
    // Mandatory debits: A and B had no endowment and go negative.
    assert_eq!(bal(&l, p(A), Asset::Quote), -200_100_000);
    assert_eq!(bal(&l, p(B), Asset::Base), -2_000);
    assert_eq!(
        l.negative_balances(),
        vec![(A, Asset::Quote, -200_100_000), (B, Asset::Base, -2_000)]
    );
    assert_eq!(bal(&l, LedgerAccount::Fees, Asset::Quote), 80_000);
    l.check_zero_sum().unwrap();
    let a = l.position(A, SPOT);
    assert_eq!((a.q, a.basis, a.fees), (2_000, 200_000_000, 100_000));
}

#[test]
fn future_open_reduce_and_flip_realise_against_the_ccp() {
    let mut l = ledger();
    // A buys 3 at 100.00 from B: no cash at the fill.
    let out = l.apply(&fill(1, FUT, B, A, Side::Buy, 10_000, 3)).unwrap();
    assert!(out.entries.iter().all(|e| e.cause != Cause::Realise));
    assert_eq!(l.position(A, FUT).basis, 3_000_000);
    // A sells 2 at 101.00 to C: releases 2/3 of the basis, realises +0.02.
    let out = l.apply(&fill(2, FUT, C, A, Side::Sell, 10_100, 2)).unwrap();
    assert_eq!(out.fill.as_ref().unwrap().taker_realised, 20_000);
    assert!(out.entries.contains(&JournalEntry {
        seq: Seq(2),
        t: ms(1_798_761_700_000),
        cause: Cause::Realise,
        asset: Asset::Quote,
        debit: LedgerAccount::Ccp,
        credit: p(A),
        amount: 20_000,
        refs: Refs::Fill {
            trade: TradeId(2),
            exec: ExecId {
                seq: Seq(2),
                index: 1
            },
            instrument: FUT,
        },
    }));
    assert_eq!(
        (l.position(A, FUT).q, l.position(A, FUT).basis),
        (1, 1_000_000)
    );
    // A sells 3 at 99.00 to C: closes 1 (the whole basis, -0.01) and opens
    // a short of 2 at 99.00.
    let out = l.apply(&fill(3, FUT, C, A, Side::Sell, 9_900, 3)).unwrap();
    assert_eq!(out.fill.as_ref().unwrap().taker_realised, -10_000);
    let a = l.position(A, FUT);
    assert_eq!((a.q, a.basis, a.realised), (-2, -1_980_000, 10_000));
    l.check_zero_sum().unwrap();
}

#[test]
fn released_basis_rounds_half_to_even() {
    let mut l = ledger();
    l.apply(&fill(1, FUT, B, A, Side::Buy, 10_000, 1)).unwrap();
    l.apply(&fill(2, FUT, B, A, Side::Buy, 10_001, 2)).unwrap();
    assert_eq!(l.position(A, FUT).basis, 3_000_200);
    // Selling 1 of 3 releases round_half_even(3_000_200 / 3) = 1_000_067.
    let out = l.apply(&fill(3, FUT, B, A, Side::Sell, 10_000, 1)).unwrap();
    assert_eq!(out.fill.unwrap().taker_realised, 1_000_000 - 1_000_067);
    assert_eq!(l.position(A, FUT).basis, 3_000_200 - 1_000_067);
}

#[test]
fn fee_is_computed_once_on_the_original_fill_of_a_flip() {
    // c_q = 1, tick 1, lot 1, M 1: k_cash = 1. A long 1 sells 3 at 1 with
    // a 4000 bps taker fee: trunc(3 * 0.4) = 1, never 0 + 0 from the parts.
    let c_q = CashQuantum::new(dec!(1)).unwrap();
    let s = spec(
        SPOT,
        InstrumentKind::Spot,
        "XYZ-USDC",
        dec!(1),
        dec!(1),
        dec!(1),
        c_q,
    );
    let fees = FeeSchedule {
        maker_bps: dec!(0),
        taker_bps: dec!(4000),
        basis: FeeBasis::Notional,
    };
    let mut l = Ledger::new(c_q, &[A, B], vec![(s, fees)]).unwrap();
    l.apply(&fill(1, SPOT, B, A, Side::Buy, 1, 1)).unwrap();
    let out = l.apply(&fill(2, SPOT, B, A, Side::Sell, 1, 3)).unwrap();
    assert_eq!(out.fill.unwrap().taker_fee, 1);
    assert_eq!(l.position(A, SPOT).q, -2);
}

#[test]
fn option_premium_and_capped_fee() {
    let mut l = ledger();
    // A buys 10 calls at 6.10 from B: premium 6.1 USDC; 3 bps of the
    // underlying (101.4037 * 1 XYZ) = 0.03042111 truncated to 30421 on each
    // side, below the 12.5 % premium cap.
    let out = l.apply(&fill(1, CALL, B, A, Side::Buy, 610, 10)).unwrap();
    let r = out.fill.unwrap();
    assert_eq!(
        (r.cash, r.maker_fee, r.taker_fee),
        (6_100_000, 30_421, 30_421)
    );
    assert_eq!(out.entries[0].cause, Cause::Premium);
    // A deep out-of-the-money premium of 0.05: the cap binds at 0.00625.
    let out = l.apply(&fill(2, CALL, B, C, Side::Buy, 5, 10)).unwrap();
    assert_eq!(out.fill.unwrap().taker_fee, 6_250);
    l.check_zero_sum().unwrap();
}

/// feat/arb-packages: an account on a taker tier pays the tier's rate
/// when it takes and the rate is lower, on the instrument's own basis (an
/// option's cap included); as maker, and every other account, it pays the
/// schedule. A tier above the schedule changes nothing. An unknown account
/// or a rate out of range is refused.
#[test]
fn a_taker_tier_lowers_only_its_accounts_taker_fees() {
    let mut l = ledger();
    l.set_taker_tier(A, dec!(1)).unwrap();
    l.set_taker_tier(C, dec!(9)).unwrap();
    assert_eq!(l.taker_tier(A), Some(dec!(1)));
    assert_eq!(l.taker_tier(B), None);
    // A takes 2 XYZ of spot at 100.00: 1 bp of 200 USDC is 0.02 USDC; B's
    // rebate is the schedule's.
    let r = l
        .apply(&fill(1, SPOT, B, A, Side::Buy, 10_000, 2_000))
        .unwrap()
        .fill
        .unwrap();
    assert_eq!((r.taker_fee, r.maker_fee), (20_000, -20_000));
    // B takes from A: 5 bps, and A's maker rebate.
    let r = l
        .apply(&fill(2, SPOT, A, B, Side::Sell, 10_000, 2_000))
        .unwrap()
        .fill
        .unwrap();
    assert_eq!((r.taker_fee, r.maker_fee), (100_000, -20_000));
    // C's tier is above the schedule: 5 bps.
    let r = l
        .apply(&fill(3, SPOT, B, C, Side::Buy, 10_000, 2_000))
        .unwrap()
        .fill
        .unwrap();
    assert_eq!(r.taker_fee, 100_000);
    // An option: 1 bp of the underlying (101.4037 * 1 XYZ), truncated, and
    // the cap still binds on a deep out-of-the-money premium.
    let r = l
        .apply(&fill(4, CALL, B, A, Side::Buy, 610, 10))
        .unwrap()
        .fill
        .unwrap();
    assert_eq!((r.taker_fee, r.maker_fee), (10_140, 30_421));
    let r = l
        .apply(&fill(5, CALL, B, A, Side::Buy, 1, 10))
        .unwrap()
        .fill
        .unwrap();
    assert_eq!(r.taker_fee, 1_250);
    l.check_zero_sum().unwrap();
    assert!(l.set_taker_tier(AccountId(99), dec!(1)).is_err());
    assert!(l.set_taker_tier(A, dec!(-1)).is_err());
    assert!(l.set_taker_tier(A, dec!(10_001)).is_err());
}

#[test]
fn upnl_uses_contracts_with_a_lot_of_ten() {
    // ECON 10.3 required test: lot 10, Q = 1, M = 1, mark 100: Qc = 10 and
    // the notional is 1000 USDC.
    let mut l = ledger();
    l.apply(&fill(1, FUT10, B, A, Side::Buy, 9_900, 1)).unwrap();
    assert_eq!(l.position(A, FUT10).basis, 990_000_000);
    assert_eq!(l.upnl(A, FUT10, dec!(100)).unwrap(), CashQ(10_000_000));
    assert_eq!(l.upnl(B, FUT10, dec!(100)).unwrap(), CashQ(-10_000_000));
}

#[test]
fn a_fill_applies_once() {
    let mut l = ledger();
    let f = fill(1, FUT, B, A, Side::Buy, 10_000, 3);
    l.apply(&f).unwrap();
    let before = l.clone();
    let again = l.apply(&f).unwrap();
    assert!(again.duplicate && again.entries.is_empty());
    assert_eq!(l, before);
    let conflicting = fill(1, FUT, B, A, Side::Buy, 10_000, 4);
    assert_eq!(
        l.apply(&conflicting),
        Err(LedgerError::ConflictingFill(TradeId(1)))
    );
    assert_eq!(l, before);
}

/// The duplicate guard keeps a watermark (section 3.4 of the continuous
/// market design): a fill of an earlier input below it is refused as
/// stale, and only the current input's fills are kept for comparison.
#[test]
fn a_fill_below_the_watermark_is_stale() {
    let mut l = ledger();
    l.apply(&fill(1, FUT, B, A, Side::Buy, 10_000, 3)).unwrap();
    l.apply(&fill(2, FUT, B, A, Side::Buy, 10_000, 3)).unwrap();
    assert_eq!(l.applied_watermark(), Some(TradeId(2)));
    // Trade 1 is of input 1; the current input is 2.
    let older = fill(1, FUT, B, A, Side::Buy, 10_000, 3);
    let before = l.clone();
    assert_eq!(l.apply(&older), Err(LedgerError::StaleFill(TradeId(1))));
    assert_eq!(l, before);
}

#[test]
fn invalid_fills_change_nothing() {
    let mut l = ledger();
    let before = l.clone();
    assert_eq!(
        l.apply(&fill(1, FUT, A, A, Side::Buy, 10_000, 1)),
        Err(LedgerError::SelfTrade(TradeId(1)))
    );
    assert_eq!(
        l.apply(&fill(2, FUT, B, AccountId(99), Side::Buy, 10_000, 1)),
        Err(LedgerError::UnknownAccount(AccountId(99)))
    );
    assert_eq!(
        l.apply(&fill(3, InstrumentId(42), B, A, Side::Buy, 10_000, 1)),
        Err(LedgerError::UnknownInstrument(InstrumentId(42)))
    );
    // Cash beyond i128.
    assert!(
        l.apply(&fill(4, FUT, B, A, Side::Buy, u128::MAX, 1))
            .is_err()
    );
    assert_eq!(l, before);
}

#[test]
fn an_overflow_in_the_middle_of_an_input_leaves_no_trace() {
    let mut l = ledger();
    let before = l.clone();
    let huge =
        Exact::product(&[Factor::UInt(u128::MAX), Factor::Dec(dec!(0.000001))], "t").unwrap();
    let flows = LedgerInput::CcpFlows {
        seq: Seq(1),
        t: ms(0),
        cause: Cause::Funding,
        refs: Refs::FundingInstant(ms(0)),
        flows: vec![
            CcpFlow {
                account: A,
                instrument: None,
                amount: Exact::product(&[Factor::Dec(dec!(1))], "t").unwrap(),
                long: None,
            },
            CcpFlow {
                account: B,
                instrument: None,
                amount: huge,
                long: None,
            },
        ],
    };
    assert!(l.apply(&flows).is_err());
    assert_eq!(l, before);
}

#[test]
fn ccp_flows_round_per_account_and_the_ccp_absorbs_the_residual() {
    let mut l = ledger();
    let flow = |account, x: Decimal| CcpFlow {
        account,
        instrument: Some(FUT),
        amount: Exact::product(&[Factor::Dec(x)], "t").unwrap(),
        long: None,
    };
    // 0.0000015 each rounds half to even to 2 quanta: the CCP pays 4 for an
    // exact total of 3, a residual of 1 quantum.
    let out = l
        .apply(&LedgerInput::CcpFlows {
            seq: Seq(1),
            t: ms(0),
            cause: Cause::Funding,
            refs: Refs::FundingInstant(ms(0)),
            flows: vec![
                flow(A, dec!(0.0000015)),
                flow(B, dec!(0.0000015)),
                flow(C, dec!(-0.0000025)),
            ],
        })
        .unwrap();
    assert_eq!(out.entries.len(), 3);
    assert_eq!(bal(&l, p(A), Asset::Quote), 2);
    assert_eq!(bal(&l, p(C), Asset::Quote), -2);
    assert_eq!(bal(&l, LedgerAccount::Ccp, Asset::Quote), -2);
    assert_eq!(l.position(A, FUT).funding, 2);
    l.check_zero_sum().unwrap();
    assert!(
        l.apply(&LedgerInput::CcpFlows {
            seq: Seq(2),
            t: ms(0),
            cause: Cause::Fee,
            refs: Refs::FundingInstant(ms(0)),
            flows: vec![],
        })
        .is_err()
    );
}

#[test]
fn fee_schedules_are_validated() {
    let call = InstrumentKind::Option {
        strike: 100,
        right: OptionRight::Call,
    };
    let bad = |f: FeeSchedule, k| f.validate(k).is_err();
    assert!(bad(option_fees(), InstrumentKind::Future));
    assert!(bad(linear(), call));
    assert!(bad(
        FeeSchedule {
            maker_bps: dec!(-1),
            ..option_fees()
        },
        call
    ));
    assert!(bad(
        FeeSchedule {
            basis: FeeBasis::UnderlyingCapped { cap: dec!(1.5) },
            ..option_fees()
        },
        call
    ));
    assert!(bad(
        FeeSchedule {
            taker_bps: dec!(10001),
            ..linear()
        },
        InstrumentKind::Spot
    ));
    assert!(Ledger::new(C_Q, &[A, A], instruments()).is_err());
}

// --------------------------------------------------------------- property

#[test]
fn property_zero_sum_and_replay_after_every_input() {
    let accounts = [A, B, C];
    let ids = [SPOT, FUT, CALL, FUT10];
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 200,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[11; 32]),
    );
    let step = (
        0usize..3,
        0usize..3,
        0usize..4,
        any::<bool>(),
        1u128..20_000,
        1u64..50,
    );
    runner
        .run(&proptest::collection::vec(step, 1..40), |steps| {
            let mut l = ledger();
            let mut inputs = vec![LedgerInput::Endowment {
                seq: Seq(0),
                t: ms(0),
                grants: vec![
                    (A, CashQ(1_000_000_000), BaseQ(1_000)),
                    (B, CashQ(50), BaseQ(0)),
                ],
            }];
            let mut journal = l.apply(&inputs[0]).unwrap().entries;
            for (i, (m, t, inst, buy, price, n)) in steps.into_iter().enumerate() {
                if m == t {
                    continue;
                }
                let side = if buy { Side::Buy } else { Side::Sell };
                let trade = u64::try_from(i).unwrap() + 1;
                let input = fill(trade, ids[inst], accounts[m], accounts[t], side, price, n);
                let out = l.apply(&input).unwrap();
                journal.extend(out.entries);
                inputs.push(input);
                l.check_zero_sum().unwrap();
                // Funding now and then.
                if i % 7 == 3 {
                    let flows = LedgerInput::CcpFlows {
                        seq: Seq(1000 + trade),
                        t: ms(0),
                        cause: Cause::Funding,
                        refs: Refs::FundingInstant(ms(0)),
                        flows: accounts
                            .iter()
                            .map(|a| CcpFlow {
                                account: *a,
                                instrument: Some(FUT),
                                amount: Exact::product(
                                    &[
                                        Factor::Int(i128::from(l.position(*a, FUT).q)),
                                        Factor::Dec(dec!(-0.00000123)),
                                    ],
                                    "t",
                                )
                                .unwrap(),
                                long: None,
                            })
                            .collect(),
                    };
                    journal.extend(l.apply(&flows).unwrap().entries);
                    inputs.push(flows);
                    l.check_zero_sum().unwrap();
                }
            }
            // The journal rebuilds the balances of every account it names.
            let from_journal = replay_journal(&journal).unwrap();
            for (account, b) in l.balances() {
                prop_assert_eq!(from_journal.get(&account).copied().unwrap_or([0, 0]), b);
            }
            // The canonical inputs rebuild the whole state.
            let replayed = Ledger::replay(C_Q, &accounts, instruments(), &inputs).unwrap();
            prop_assert_eq!(replayed, l);
            Ok(())
        })
        .unwrap();
}

#[test]
fn journal_replay_applies_each_input_atomically_near_max() {
    // Two funding flows of +2 and -2 quanta on an account at i128::MAX - 1:
    // the input is valid (the balance ends at MAX - 1), although applying
    // its entries one by one would pass i128::MAX.
    let mut l = ledger();
    let mut journal = l
        .apply(&LedgerInput::Endowment {
            seq: Seq(1),
            t: ms(0),
            grants: vec![(A, CashQ(i128::MAX - 1), BaseQ(0))],
        })
        .unwrap()
        .entries;
    let flow = |x: Decimal| CcpFlow {
        account: A,
        instrument: None,
        amount: Exact::product(&[Factor::Dec(x)], "t").unwrap(),
        long: None,
    };
    journal.extend(
        l.apply(&LedgerInput::CcpFlows {
            seq: Seq(2),
            t: ms(0),
            cause: Cause::Funding,
            refs: Refs::FundingInstant(ms(0)),
            flows: vec![flow(dec!(0.000002)), flow(dec!(-0.000002))],
        })
        .unwrap()
        .entries,
    );
    assert_eq!(bal(&l, p(A), Asset::Quote), i128::MAX - 1);
    l.check_zero_sum().unwrap();
    let replayed = replay_journal(&journal).unwrap();
    assert_eq!(replayed[&p(A)], [i128::MAX - 1, 0]);
    assert_eq!(replayed[&LedgerAccount::External], [-(i128::MAX - 1), 0]);
}

#[test]
fn closing_an_i64_min_position_does_not_overflow() {
    let zero = FeeSchedule {
        maker_bps: dec!(0),
        taker_bps: dec!(0),
        basis: FeeBasis::Notional,
    };
    let mut raw = spec(
        FUT,
        InstrumentKind::Future,
        "XYZ-20270326",
        dec!(0.01),
        dec!(0.01),
        dec!(1),
        C_Q,
    )
    .spec()
    .clone();
    raw.max_qty = Lots(u64::MAX);
    let mut l = Ledger::new(C_Q, &[A, B, C], vec![(raw.validate(C_Q).unwrap(), zero)]).unwrap();
    let max = u64::try_from(i64::MAX).unwrap();
    // A sells i64::MAX to B, then 1 to C: A is at i64::MIN.
    l.apply(&fill(1, FUT, B, A, Side::Sell, 1, max)).unwrap();
    l.apply(&fill(2, FUT, C, A, Side::Sell, 1, 1)).unwrap();
    assert_eq!(l.position(A, FUT).q, i64::MIN);
    // A buys 2^63 from B: B goes from i64::MAX to -1 and A back to 0.
    l.apply(&fill(3, FUT, B, A, Side::Buy, 1, 1 << 63)).unwrap();
    assert_eq!(
        (
            l.position(A, FUT).q,
            l.position(B, FUT).q,
            l.position(C, FUT).q
        ),
        (0, -1, 1)
    );
    l.check_zero_sum().unwrap();
}

// ── Collateral (XM2-08, ECON 11) ─────────────────────────────────────────

mod collateral {
    use super::*;
    use xynthex_core::ledger::collateral::{
        AccountState, MarginParams, OrderRisk, PreTrade, Prices, Resting,
    };

    struct Marks(Decimal, Vec<(InstrumentId, Decimal)>);

    impl Prices for Marks {
        fn index(&self) -> Decimal {
            self.0
        }
        fn mark(&self, id: InstrumentId) -> Option<Decimal> {
            self.1.iter().find(|(i, _)| *i == id).map(|(_, m)| *m)
        }
    }

    fn endow(l: &mut Ledger, a: AccountId, usdc: i128) {
        l.apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: ms(1_798_761_600_000),
            grants: vec![(a, CashQ(usdc), BaseQ(0))],
        })
        .unwrap();
    }

    const USDC: i128 = 1_000_000;

    /// ECON 10.3 and 11.2: `lot = 10`, `Q = 1`, `M = 1`, mark 100 is a
    /// notional of 1000 and an IM of 100 at 10 %.
    #[test]
    fn margin_is_built_on_contracts_and_rounded_up_per_position() {
        let mut l = ledger();
        l.apply(&fill(1, FUT10, B, A, Side::Buy, 10_000, 1))
            .unwrap();
        let p = MarginParams::default();
        let view = l
            .collateral_view(A, &Marks(dec!(100), vec![(FUT10, dec!(100))]), &p, None)
            .unwrap();
        assert_eq!((view.im, view.mm), (100 * USDC, 50 * USDC));
        // 10 * 33.3333333 * 10 % = 33.333333 3: up, once, to 33.333334.
        let view = l
            .collateral_view(
                A,
                &Marks(dec!(100), vec![(FUT10, dec!(33.3333333))]),
                &p,
                None,
            )
            .unwrap();
        assert_eq!((view.im, view.mm), (33_333_334, 16_666_667));
    }

    /// The ECON 11.2 required test: collateral 40, IM 100. Halving the
    /// position is accepted as risk-reducing; the same size on the other
    /// side opens risk and is rejected.
    #[test]
    fn a_risk_reducing_order_needs_no_margin_and_an_opening_one_does() {
        let mut l = ledger();
        // Two lots of 10 at 50: notional 1000, IM 100, taker fee 0.5.
        endow(&mut l, A, 40 * USDC + USDC / 2);
        l.apply(&fill(1, FUT10, B, A, Side::Buy, 5_000, 2)).unwrap();
        let p = MarginParams::default();
        let marks = Marks(dec!(100), vec![(FUT10, dec!(50))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        assert_eq!((view.collateral, view.im), (40 * USDC, 100 * USDC));
        let half = OrderRisk {
            instrument: FUT10,
            side: Side::Sell,
            qty: 1,
            price: Ticks(10_000),
        };
        let more = OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 1,
            price: Ticks(10_000),
        };
        let check = |o| {
            l.pre_trade(&view, &o, &Resting::default(), CashQ(0), &marks, &p)
                .unwrap()
        };
        assert_eq!(check(half), PreTrade::RiskReducing);
        assert_eq!(view.state, AccountState::ReduceOnly);
        assert_eq!(check(more), PreTrade::ReduceOnly);
        // A reservation by resting reducing orders shrinks the room.
        assert!(!l.is_risk_reducing(A, &half, 2).unwrap());
        // Selling more than the position would flip it: not reducing.
        let flip = OrderRisk {
            instrument: FUT10,
            side: Side::Sell,
            qty: 3,
            price: Ticks(10_000),
        };
        assert!(!l.is_risk_reducing(A, &flip, 0).unwrap());
    }

    #[test]
    fn a_healthy_account_is_checked_with_resting_orders_and_the_fee() {
        let mut l = ledger();
        endow(&mut l, A, 150 * USDC);
        let p = MarginParams::default();
        let marks = Marks(dec!(100), vec![(FUT10, dec!(100))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        assert_eq!(view.state, AccountState::Healthy);
        let one = OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 1,
            price: Ticks(10_000),
        };
        let check = |resting: &[OrderRisk], fee| {
            l.pre_trade(
                &view,
                &one,
                &Resting {
                    reducing: 0,
                    increasing: resting,
                },
                CashQ(fee),
                &marks,
                &p,
            )
            .unwrap()
        };
        assert_eq!(check(&[], 0), PreTrade::Covered);
        assert_eq!(check(&[], 51 * USDC), PreTrade::InsufficientCollateral);
        assert_eq!(check(&[one], 0), PreTrade::InsufficientCollateral);
    }

    /// A buy-back of a short option is risk-reducing (ECON 11.2); a buy with
    /// no short opens a long and is not.
    #[test]
    fn buying_back_a_short_option_reduces_risk() {
        let mut l = ledger();
        l.apply(&fill(1, CALL, B, A, Side::Sell, 500, 3)).unwrap();
        let buy = OrderRisk {
            instrument: CALL,
            side: Side::Buy,
            qty: 3,
            price: Ticks(500),
        };
        assert!(l.is_risk_reducing(A, &buy, 0).unwrap());
        assert!(!l.is_risk_reducing(B, &buy, 0).unwrap());
    }

    /// The fill itself moves collateral: buying above the mark loses the
    /// difference at once, and an option sale adds its premium and its
    /// mark as a liability.
    #[test]
    fn the_pre_trade_rule_counts_the_fill_in_collateral() {
        let mut l = ledger();
        endow(&mut l, A, 150 * USDC);
        let p = MarginParams::default();
        let marks = Marks(dec!(100), vec![(FUT10, dec!(100)), (CALL, dec!(5))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        let rest = Resting::default();
        let at = |ticks| OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 1,
            price: Ticks(ticks),
        };
        // IM 100: at the mark, 150 covers; 6 above it the loss of 60 does not.
        assert_eq!(
            l.pre_trade(&view, &at(10_000), &rest, CashQ(0), &marks, &p)
                .unwrap(),
            PreTrade::Covered
        );
        assert_eq!(
            l.pre_trade(&view, &at(10_600), &rest, CashQ(0), &marks, &p)
                .unwrap(),
            PreTrade::InsufficientCollateral
        );
        // Selling 3 calls at 5 when the mark is 5: premium 1.5 in, liability
        // 1.5 out, so collateral is unchanged and only the margin is added.
        let sell = OrderRisk {
            instrument: CALL,
            side: Side::Sell,
            qty: 3,
            price: Ticks(500),
        };
        assert_eq!(
            l.pre_trade(&view, &sell, &rest, CashQ(0), &marks, &p)
                .unwrap(),
            PreTrade::Covered
        );
    }

    /// The projection rounds positions, not increments: two lots of FUT at
    /// one tick, each valued at 0.6 quanta at the mark, are 1.2 quanta, so
    /// 1 quantum, not 2. It must agree with the view after the real fill.
    #[test]
    fn the_projection_rounds_the_position_as_the_ledger_does() {
        let mut l = ledger();
        endow(&mut l, A, 199);
        l.apply(&fill(1, FUT, B, A, Side::Buy, 1, 1)).unwrap();
        let p = MarginParams::default();
        let marks = Marks(dec!(100), vec![(FUT, dec!(0.00006))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        let more = OrderRisk {
            instrument: FUT,
            side: Side::Buy,
            qty: 1,
            price: Ticks(1),
        };
        let projected = l
            .pre_trade(&view, &more, &Resting::default(), CashQ(0), &marks, &p)
            .unwrap();
        l.apply(&fill(2, FUT, B, A, Side::Buy, 1, 1)).unwrap();
        let after = l.collateral_view(A, &marks, &p, None).unwrap();
        let real = if after.collateral >= after.im {
            PreTrade::Covered
        } else {
            PreTrade::InsufficientCollateral
        };
        assert_eq!(projected, real);
        // The same with the first lot as a resting order instead of a fill.
        let mut l = ledger();
        endow(&mut l, A, 199);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        let rest = [more];
        let projected = l
            .pre_trade(
                &view,
                &more,
                &Resting {
                    reducing: 0,
                    increasing: &rest,
                },
                CashQ(0),
                &marks,
                &p,
            )
            .unwrap();
        assert_eq!(projected, real);
    }

    /// A short option: `|Qc| * M * max(15 % * I - OTM, 10 % * I)`, mm 75 %
    /// of the exact im, and its mark deducted from collateral.
    #[test]
    fn a_short_option_is_margined_on_the_index() {
        let mut l = ledger();
        endow(&mut l, A, 100 * USDC);
        l.apply(&fill(1, CALL, B, A, Side::Sell, 500, 3)).unwrap();
        let p = MarginParams::default();
        // Call 100, I = 95: OTM 5, so max(14.25 - 5, 9.5) = 9.5, times 3 * 0.1.
        let marks = Marks(dec!(95), vec![(CALL, dec!(2))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();
        assert_eq!((view.im, view.mm), (2_850_000, 2_137_500));
        let cash = view.cash_usdc;
        assert_eq!(view.collateral, cash - 600_000);
        assert_eq!(view.equity, cash - 600_000);
    }

    #[test]
    fn negative_cash_is_default_with_its_debt_until_cash_and_mm_recover() {
        let mut l = ledger();
        endow(&mut l, A, USDC);
        l.apply(&fill(1, FUT10, B, A, Side::Buy, 10_000, 1))
            .unwrap();
        // A reduction at a loss pays the realised amount from cash.
        l.apply(&fill(2, FUT10, B, A, Side::Sell, 9_000, 1))
            .unwrap();
        let p = MarginParams::default();
        let view = l
            .collateral_view(A, &Marks(dec!(100), vec![]), &p, None)
            .unwrap();
        assert!(view.cash_usdc < 0);
        assert_eq!(view.state, AccountState::Default);
        assert_eq!(view.debt, -view.cash_usdc);
        l.check_zero_sum().unwrap();
    }

    /// XM3-18b: the memoised terms give the same views, verdicts, fees and
    /// fill cash as a ledger with an empty memo (a clone), over random
    /// sequences of fills, marks, indices and resting orders.
    #[test]
    fn memoised_admission_equals_the_full_recomputation() {
        let p = MarginParams::default();
        let ids = [FUT10, FUT, CALL];
        let mut runner = TestRunner::new(Config {
            cases: 64,
            ..Config::default()
        });
        let step = (
            0_usize..3,
            any::<bool>(),
            1_u64..5,
            1_u128..20_000,
            90_u32..110,
            prop::collection::vec((0_usize..3, any::<bool>(), 1_u64..4, 1_u128..20_000), 0..6),
        );
        runner
            .run(&prop::collection::vec(step, 1..12), |steps| {
                let mut l = ledger();
                endow(&mut l, A, 1_000_000 * USDC);
                endow(&mut l, B, 1_000_000 * USDC);
                for (n, (inst, buy, qty, price, mark, resting)) in steps.into_iter().enumerate() {
                    let id = ids[inst];
                    let side = if buy { Side::Buy } else { Side::Sell };
                    let trade = u64::try_from(n).unwrap() + 1;
                    let _ = l.apply(&fill(trade, id, B, A, side, price, qty));
                    let m = Decimal::from(mark);
                    let marks = Marks(m, ids.iter().map(|i| (*i, m)).collect());
                    let increasing: Vec<OrderRisk> = resting
                        .iter()
                        .map(|(i, b, q, pr)| OrderRisk {
                            instrument: ids[*i],
                            side: if *b { Side::Buy } else { Side::Sell },
                            qty: *q,
                            price: Ticks(*pr),
                        })
                        .collect();
                    let order = OrderRisk {
                        instrument: id,
                        side,
                        qty,
                        price: Ticks(price),
                    };
                    let rest = Resting {
                        reducing: 0,
                        increasing: &increasing,
                    };
                    // Twice on the warm ledger (the second from its memo),
                    // once on a cold clone.
                    for _ in 0..2 {
                        let cold = l.clone();
                        let warm_view = l.collateral_view(A, &marks, &p, None);
                        let cold_view = cold.collateral_view(A, &marks, &p, None);
                        prop_assert_eq!(&warm_view, &cold_view);
                        if let Ok(view) = warm_view {
                            prop_assert_eq!(
                                l.pre_trade(&view, &order, &rest, CashQ(0), &marks, &p),
                                cold.pre_trade(&view, &order, &rest, CashQ(0), &marks, &p)
                            );
                        }
                        prop_assert_eq!(
                            l.max_fee(id, Ticks(price), Lots(qty), m),
                            cold.max_fee(id, Ticks(price), Lots(qty), m)
                        );
                        prop_assert_eq!(
                            l.order_cash(id, Ticks(price), Lots(qty)),
                            cold.order_cash(id, Ticks(price), Lots(qty))
                        );
                    }
                }
                Ok(())
            })
            .unwrap();
    }

    /// XM3-10, ADR 0014 section 7: margin-rs `linear-im/1` and the core
    /// agree per position at the default rates, including marks that do not
    /// round evenly to the cash quantum.
    #[test]
    fn linear_im_v1_agrees_with_the_core_per_position() {
        use xynthex_core::margin_view::{MarginView, PositionLine, linear_im_v1};
        let p = MarginParams::default();
        let mut runner = TestRunner::new(Config {
            cases: 128,
            ..Config::default()
        });
        let case = (
            1_u64..50,
            any::<bool>(),
            1_u64..50,
            any::<bool>(),
            1_i64..100_000_000,
            1_i64..100_000_000,
        );
        runner
            .run(&case, |(q1, b1, q2, b2, m1, m2)| {
                let mut l = ledger();
                endow(&mut l, A, 1_000_000_000 * USDC);
                endow(&mut l, B, 1_000_000_000 * USDC);
                let side = |b: bool| if b { Side::Buy } else { Side::Sell };
                l.apply(&fill(1, FUT, B, A, side(b1), 10_000, q1)).unwrap();
                l.apply(&fill(2, FUT10, B, A, side(b2), 10_000, q2))
                    .unwrap();
                // Marks with seven decimals: `M * lot * mark * rate` rarely
                // lands on the cash quantum.
                let mark1 = Decimal::new(m1, 7);
                let mark2 = Decimal::new(m2, 7);
                let marks = Marks(dec!(100), vec![(FUT, mark1), (FUT10, mark2)]);
                let core = l.position_margins(A, &marks, &p).unwrap();
                let view = l.collateral_view(A, &marks, &p, None).unwrap();
                let positions = l
                    .positions()
                    .iter()
                    .filter(|((a, _), pos)| *a == A && pos.q != 0)
                    .map(|((_, id), pos)| {
                        let spec = l.instrument_spec(*id).unwrap().spec();
                        PositionLine {
                            instrument: *id,
                            kind: spec.kind,
                            contracts: Decimal::from(pos.q) * spec.lot,
                            multiplier: spec.contract_size,
                            mark: Some(if *id == FUT { mark1 } else { mark2 }),
                            basis: pos.basis,
                        }
                    })
                    .collect();
                let mv = MarginView {
                    seq: Seq(2),
                    view,
                    positions,
                    reservations: Vec::new(),
                };
                let theirs = linear_im_v1(&mv, 6).unwrap();
                prop_assert_eq!(theirs.positions.len(), core.len());
                let quanta = |d: Decimal| (d * Decimal::from(USDC)).normalize();
                for ((id, im, mm), pr) in core.iter().zip(&theirs.positions) {
                    prop_assert_eq!(pr.instrument.as_str(), format!("{:010}", id.get()));
                    prop_assert_eq!(quanta(pr.initial), Decimal::from(*im));
                    prop_assert_eq!(quanta(pr.maintenance), Decimal::from(*mm));
                }
                prop_assert_eq!(quanta(theirs.initial), Decimal::from(mv.view.im));
                prop_assert_eq!(quanta(theirs.maintenance), Decimal::from(mv.view.mm));
                Ok(())
            })
            .unwrap();
    }

    /// Fixed-width ids: margin-rs's string order is the numeric order.
    #[test]
    fn id_order_equals_string_order() {
        use xynthex_core::margin_view::id_string;
        let mut runner = TestRunner::new(Config::default());
        runner
            .run(&(any::<u32>(), any::<u32>()), |(a, b)| {
                prop_assert_eq!(a.cmp(&b), id_string(a).cmp(&id_string(b)));
                Ok(())
            })
            .unwrap();
    }

    /// Regression under `xynthex-m2/2`: at `q = 0`, resting `Buy 10` and `Sell 10`
    /// at the mark must require IM for `10` lots (not net to `0` as `xynthex-m2/1`
    /// does). Also verifies disjoint worst IM and worst mark-to-limit loss subsets
    /// and short-option buy-back flip bounds.
    #[test]
    fn m2_v2_bounds_extremes_and_per_order_losses_without_netting() {
        let mut l = ledger();
        // FUT10: lot=10, M=1, tick=0.01 -> 1 lot IM at mark=100 is 100 USDC.
        // 10 lots IM = 1,000 USDC; 20 lots IM = 2,000 USDC.
        endow(&mut l, A, 1_500 * USDC);
        let p = MarginParams::default();
        let marks = Marks(dec!(100), vec![(FUT10, dec!(100)), (CALL, dec!(5))]);
        let view = l.collateral_view(A, &marks, &p, None).unwrap();

        let buy10 = OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 10,
            price: Ticks(10_000),
        };
        let sell10 = OrderRisk {
            instrument: FUT10,
            side: Side::Sell,
            qty: 10,
            price: Ticks(10_000),
        };
        let resting_buy10 = Resting {
            reducing: 0,
            increasing: &[buy10],
        };
        // Historical xynthex-m2/1 nets 10 - 10 = 0 -> IM = 0.
        assert_eq!(
            l.pre_trade_figures(&view, &sell10, &resting_buy10, CashQ(0), &marks, &p)
                .unwrap(),
            (1_500 * USDC, 0)
        );
        // xynthex-m2/2 bounds max(im(0), im(10), im(-10)) = im(10) = 1,000 USDC.
        assert_eq!(
            l.pre_trade_figures_v2(&view, &sell10, &resting_buy10, CashQ(0), &marks, &p)
                .unwrap(),
            (1_500 * USDC, 1_000 * USDC)
        );
        assert_eq!(
            l.pre_trade_v2(&view, &sell10, &resting_buy10, CashQ(0), &marks, &p)
                .unwrap(),
            PreTrade::Covered
        );

        // With collateral 999 USDC (below im(10)), xynthex-m2/2 refuses Sell 10.
        let mut tight = ledger();
        endow(&mut tight, A, 999 * USDC);
        let tight_view = tight.collateral_view(A, &marks, &p, None).unwrap();
        assert_eq!(
            tight
                .pre_trade_v2(&tight_view, &sell10, &resting_buy10, CashQ(0), &marks, &p)
                .unwrap(),
            PreTrade::InsufficientCollateral
        );

        // Disjoint worst IM and worst mark-to-limit loss (FUT10 lot = 10 XYZ):
        // Buy 10 at 105 (50 USDC/lot loss = 500 USDC) and Sell 20 at 110 (passive
        // sell above mark would gain 2,000 USDC if filled; must NOT offset buy loss).
        // Worst IM = im(-20) = 2,000 USDC; worst loss = 500 USDC.
        let mut big = ledger();
        endow(&mut big, A, 2_100 * USDC);
        let big_view = big.collateral_view(A, &marks, &p, None).unwrap();
        let buy10_high = OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 10,
            price: Ticks(10_500),
        };
        let sell20_high = OrderRisk {
            instrument: FUT10,
            side: Side::Sell,
            qty: 20,
            price: Ticks(11_000),
        };
        let (avail, im) = big
            .pre_trade_figures_v2(
                &big_view,
                &sell20_high,
                &Resting {
                    reducing: 0,
                    increasing: &[buy10_high],
                },
                CashQ(0),
                &marks,
                &p,
            )
            .unwrap();
        assert_eq!(avail, 1_600 * USDC);
        assert_eq!(im, 2_000 * USDC);

        // Opposite case: passive Buy 20 below mark (90) does NOT offset aggressive
        // Sell 10 below mark (95, loss = 500 USDC).
        let buy20_low = OrderRisk {
            instrument: FUT10,
            side: Side::Buy,
            qty: 20,
            price: Ticks(9_000),
        };
        let sell10_low = OrderRisk {
            instrument: FUT10,
            side: Side::Sell,
            qty: 10,
            price: Ticks(9_500),
        };
        let (avail_s, im_s) = big
            .pre_trade_figures_v2(
                &big_view,
                &sell10_low,
                &Resting {
                    reducing: 0,
                    increasing: &[buy20_low],
                },
                CashQ(0),
                &marks,
                &p,
            )
            .unwrap();
        assert_eq!(avail_s, 1_600 * USDC);
        assert_eq!(im_s, 2_000 * USDC);

        // Short option buy-back flip: q = -5 CALL at mark 5 (value per lot = 0.5 USDC,
        // 5 lots = 2.5 USDC). Two resting Buy 5 at price 5 (cash = 2.5 USDC each):
        // individually d_o = 0, but together buys = 10 > |q| = 5 and flip_loss = 2.5 USDC.
        let mut opt = ledger();
        endow(&mut opt, A, 50 * USDC);
        opt.apply(&fill(1, CALL, B, A, Side::Sell, 500, 5)).unwrap();
        let opt_view = opt.collateral_view(A, &marks, &p, None).unwrap();
        let buy5_call = OrderRisk {
            instrument: CALL,
            side: Side::Buy,
            qty: 5,
            price: Ticks(500),
        };
        let (avail_opt, im_opt) = opt
            .pre_trade_figures_v2(
                &opt_view,
                &buy5_call,
                &Resting {
                    reducing: 0,
                    increasing: &[buy5_call],
                },
                CashQ(0),
                &marks,
                &p,
            )
            .unwrap();
        let expected_flip_loss = 2_500_000;
        assert_eq!(avail_opt, opt_view.collateral - expected_flip_loss);
        assert_eq!(im_opt, opt_view.im);
    }
}

/// XM8-18: an account's positions are read as one key range of the
/// ledger. Through random fills between accounts with ids on both sides
/// of each other, the positions the views see are exactly those a full
/// scan filtered by account finds, in the same order.
#[test]
fn an_accounts_positions_are_its_range_of_the_ledger() {
    use xynthex_core::ledger::collateral::{MarginParams, Prices};
    struct Flat;
    impl Prices for Flat {
        fn index(&self) -> Decimal {
            dec!(100)
        }
        fn mark(&self, _: InstrumentId) -> Option<Decimal> {
            Some(dec!(100))
        }
    }
    let accounts = [A, B, C];
    let ids = [FUT, CALL, FUT10];
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 200,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[18; 32]),
    );
    let step = (0usize..3, 0usize..3, 0usize..3, any::<bool>(), 1u64..20);
    runner
        .run(&proptest::collection::vec(step, 1..40), |steps| {
            let mut l = ledger();
            l.apply(&LedgerInput::Endowment {
                seq: Seq(0),
                t: ms(0),
                grants: accounts
                    .iter()
                    .map(|a| (*a, CashQ(1_000_000_000_000), BaseQ(1_000)))
                    .collect(),
            })
            .unwrap();
            for (i, (m, t, inst, buy, n)) in steps.into_iter().enumerate() {
                if m == t {
                    continue;
                }
                let side = if buy { Side::Buy } else { Side::Sell };
                let trade = u64::try_from(i).unwrap() + 1;
                l.apply(&fill(
                    trade,
                    ids[inst],
                    accounts[m],
                    accounts[t],
                    side,
                    10_000,
                    n,
                ))
                .unwrap();
            }
            for account in accounts.into_iter().chain([AccountId(4)]) {
                let ranged: Vec<InstrumentId> = l
                    .position_margins(account, &Flat, &MarginParams::default())
                    .unwrap()
                    .into_iter()
                    .map(|(id, _, _)| id)
                    .collect();
                let scanned: Vec<InstrumentId> = l
                    .positions()
                    .iter()
                    .filter(|((a, _), p)| *a == account && p.q != 0)
                    .map(|((_, id), _)| *id)
                    .collect();
                prop_assert_eq!(ranged, scanned, "account {:?}", account);
            }
            Ok(())
        })
        .unwrap();
}

/// ADR 0026: a position carried from the previous run is the position its
/// fills built (lots and basis), with counters at zero, and moves no cash:
/// a later reduction realises against its basis as if the fills were in
/// this run. A flat, doubled, unknown or settled carry is refused.
#[test]
fn a_carried_position_realises_as_the_fills_that_built_it() {
    let carry = |q: i64, basis: i128, instrument: InstrumentId| LedgerInput::Carry {
        seq: Seq(1),
        t: ms(1_798_761_700_000),
        position: CarriedPosition {
            account: A,
            instrument,
            q,
            basis,
        },
    };
    let mut l = ledger();
    let before = l.balances();
    let out = l.apply(&carry(3, 3_000_000, FUT)).unwrap();
    assert!(out.entries.is_empty(), "no cash moves");
    assert_eq!(l.balances(), before);
    let a = l.position(A, FUT);
    assert_eq!((a.q, a.basis, a.realised, a.fees), (3, 3_000_000, 0, 0));
    // As in `future_open_reduce_and_flip_realise_against_the_ccp`: A sells
    // 2 at 101.00 and realises +0.02.
    let out = l.apply(&fill(2, FUT, C, A, Side::Sell, 10_100, 2)).unwrap();
    assert_eq!(out.fill.as_ref().unwrap().taker_realised, 20_000);
    assert_eq!(
        (l.position(A, FUT).q, l.position(A, FUT).basis),
        (1, 1_000_000)
    );
    l.check_zero_sum().unwrap();
    // Refused, and nothing changes.
    let snapshot = l.clone();
    assert!(l.apply(&carry(0, 0, SPOT)).is_err(), "flat");
    assert!(
        l.apply(&carry(1, 100, FUT)).is_err(),
        "over an open position"
    );
    assert!(matches!(
        l.apply(&carry(1, 100, InstrumentId(99))),
        Err(LedgerError::UnknownInstrument(_))
    ));
    assert!(l.same_state(&snapshot));
}

/// ADR 0028: whatever the fills, funding, ADL closes and settlements, the
/// legs of a hedged account add up to its net position (size, fees, funding
/// and `realised - basis`, to the quantum), neither leg changes sign, and the
/// balances and net positions are those of a one way account.
#[test]
fn property_the_legs_add_up_and_the_net_ledger_is_the_one_way_one() {
    let accounts = [A, B, C];
    let ids = [SPOT, FUT, CALL, FUT10];
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 300,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[28; 32]),
    );
    let step = (
        0usize..3,
        0usize..3,
        0usize..4,
        any::<bool>(),
        1u128..20_000,
        1u64..50,
        0u8..3,
    );
    let named = |k: u8| match k {
        0 => None,
        1 => Some(PositionSide::Long),
        _ => Some(PositionSide::Short),
    };
    runner
        .run(&proptest::collection::vec(step, 1..60), |steps| {
            let mut hedged = ledger();
            hedged.set_hedged(A, true).unwrap();
            hedged.set_hedged(B, true).unwrap();
            let mut one_way = ledger();
            let adds_up = |hedged: &Ledger, one_way: &Ledger| {
                hedged.check_zero_sum().unwrap();
                assert_eq!(hedged.balances(), one_way.balances());
                assert_eq!(hedged.positions(), one_way.positions());
                for account in [A, B] {
                    for id in [FUT, CALL, FUT10] {
                        let net = hedged.position(account, id);
                        let l = hedged.legs(account, id);
                        assert!(l.long.q >= 0 && l.short.q <= 0, "{l:?}");
                        assert_eq!(l.long.q + l.short.q, net.q);
                        assert_eq!(l.long.fees + l.short.fees, net.fees);
                        assert_eq!(l.long.funding + l.short.funding, net.funding);
                        assert_eq!(
                            l.long.realised - l.long.basis + l.short.realised - l.short.basis,
                            net.realised - net.basis
                        );
                        for leg in [l.long, l.short] {
                            assert!(leg.q != 0 || leg.basis == 0, "{leg:?}");
                        }
                    }
                    assert!(!hedged.all_legs().contains_key(&(account, SPOT)));
                }
                assert!(hedged.all_legs().keys().all(|(a, _)| *a != C));
            };
            for (i, (m, t, inst, buy, price, n, leg)) in steps.into_iter().enumerate() {
                if m == t {
                    continue;
                }
                let side = if buy { Side::Buy } else { Side::Sell };
                let trade = u64::try_from(i).unwrap() + 1;
                let plain = fill(trade, ids[inst], accounts[m], accounts[t], side, price, n);
                let LedgerInput::Fill(f) = plain.clone() else {
                    unreachable!()
                };
                let with_legs = LedgerInput::Fill(Fill {
                    maker_leg: named(leg),
                    taker_leg: named((leg + 1) % 3),
                    ..f
                });
                hedged.apply(&with_legs).unwrap();
                one_way.apply(&plain).unwrap();
                adds_up(&hedged, &one_way);
                if i % 5 == 3 {
                    let rate = |q: i64| {
                        Exact::product(
                            &[Factor::Int(-i128::from(q)), Factor::Dec(dec!(0.00000123))],
                            "t",
                        )
                        .unwrap()
                    };
                    let flows = LedgerInput::CcpFlows {
                        seq: Seq(1000 + trade),
                        t: ms(0),
                        cause: Cause::Funding,
                        refs: Refs::FundingInstant(ms(0)),
                        flows: accounts
                            .iter()
                            .map(|a| CcpFlow {
                                account: *a,
                                instrument: Some(FUT10),
                                amount: rate(hedged.position(*a, FUT10).q),
                                long: hedged
                                    .is_hedged(*a)
                                    .then(|| rate(hedged.legs(*a, FUT10).long.q)),
                            })
                            .collect(),
                    };
                    hedged.apply(&flows).unwrap();
                    one_way.apply(&flows).unwrap();
                    adds_up(&hedged, &one_way);
                }
                let q = hedged.position(A, FUT).q;
                if i % 7 == 5 && q != 0 {
                    let cash = i128::from(q.signum()) * 1_234_567;
                    let adl = LedgerInput::Adl {
                        seq: Seq(2000 + trade),
                        t: ms(0),
                        closes: vec![AdlClose {
                            instrument: FUT,
                            lines: vec![AdlLine {
                                account: A,
                                exec: ExecId {
                                    seq: Seq(2000 + trade),
                                    index: 0,
                                },
                                lots: q.unsigned_abs().div_ceil(2),
                                cash,
                            }],
                        }],
                        top_up: (A, 0),
                    };
                    hedged.apply(&adl).unwrap();
                    one_way.apply(&adl).unwrap();
                    adds_up(&hedged, &one_way);
                }
            }
            for id in [FUT, CALL] {
                let settle = LedgerInput::Settle {
                    seq: Seq(9000),
                    t: expiry(),
                    instrument: id,
                    expiry: expiry(),
                    price: dec!(103.337),
                };
                hedged.apply(&settle).unwrap();
                one_way.apply(&settle).unwrap();
                adds_up(&hedged, &one_way);
                assert!(hedged.legs(A, id).is_flat());
            }
            Ok(())
        })
        .unwrap();
}

/// ADR 0028: the pair of the ADR's example. A short of 1 opened at 110 over a
/// long of 1 from 100 books its 10 at once on the net position; the legs show
/// nothing realised. Closing either leg realises that leg's own result.
#[test]
fn a_matched_pair_realises_leg_by_leg() {
    let mut l = ledger();
    l.set_hedged(A, true).unwrap();
    let trade = |l: &mut Ledger, id: u64, side: Side, price: u128, leg: PositionSide| {
        let LedgerInput::Fill(f) = fill(id, FUT10, C, A, side, price, 1) else {
            unreachable!()
        };
        l.apply(&LedgerInput::Fill(Fill {
            taker_leg: Some(leg),
            ..f
        }))
        .unwrap();
    };
    trade(&mut l, 1, Side::Buy, 10_000, PositionSide::Long);
    trade(&mut l, 2, Side::Sell, 11_000, PositionSide::Short);
    // One lot is 10 XYZ: 10 USDC a unit is 100 USDC.
    let gain = 100_000_000;
    assert_eq!(l.position(A, FUT10).q, 0);
    assert_eq!(l.position(A, FUT10).realised, gain);
    let legs = l.legs(A, FUT10);
    assert_eq!((legs.long.q, legs.short.q), (1, -1));
    assert_eq!((legs.long.realised, legs.short.realised), (0, 0));
    assert!(
        l.set_hedged(A, false).is_err(),
        "a matched pair is an open position"
    );
    // The long closes at 120: it made 20 a unit; the short is untouched.
    trade(&mut l, 3, Side::Sell, 12_000, PositionSide::Long);
    let legs = l.legs(A, FUT10);
    assert_eq!((legs.long.q, legs.short.q), (0, -1));
    assert_eq!((legs.long.realised, legs.short.realised), (2 * gain, 0));
    // The short closes at 105: it made 5 a unit.
    trade(&mut l, 4, Side::Buy, 10_500, PositionSide::Short);
    let legs = l.legs(A, FUT10);
    assert!(legs.is_flat());
    assert_eq!(legs.short.realised, gain / 2);
    l.set_hedged(A, false).unwrap();
    assert!(l.all_legs().is_empty());
}

/// ADR 0028: carried legs need a hedged account, the net position they add
/// up to, and the sign of each side; a matched pair has no net position.
#[test]
fn carried_legs_must_add_up_to_the_carried_position() {
    let mut l = ledger();
    let carry = |instrument, long, short| LedgerInput::CarryLegs {
        seq: Seq(1),
        t: ms(1_798_761_700_000),
        legs: CarriedLegs {
            account: A,
            instrument,
            long,
            short,
        },
    };
    assert!(l.apply(&carry(FUT, (2, 5), (-2, -7))).is_err(), "one way");
    l.set_hedged(A, true).unwrap();
    l.apply(&carry(FUT, (2, 5), (-2, -7))).unwrap();
    assert!(l.holds_derivatives(A));
    for bad in [
        carry(FUT, (2, 5), (-2, -7)),
        carry(FUT10, (3, 5), (-2, -7)),
        carry(FUT10, (-1, 5), (1, -7)),
        carry(FUT10, (0, 0), (0, 0)),
    ] {
        assert!(l.apply(&bad).is_err(), "{bad:?}");
    }
    let legs = l.legs(A, FUT);
    assert_eq!((legs.long.q, legs.long.basis), (2, 5));
    assert_eq!((legs.short.q, legs.short.basis), (-2, -7));
}
