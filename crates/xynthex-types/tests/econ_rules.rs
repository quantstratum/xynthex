//! ECON 2.1 and 2.2 rules 1 to 6, ECON 3.1 spec validation and CORE 3.1
//! time, with hand-checked fixtures (values checked with Python's
//! `decimal` at 80 digits).

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use rust_decimal_macros::dec;
use xynthex_types::{
    AssetCode, BaseQ, CashQ, CashQuantum, DatedTerms, Decimal, Exact, Factor, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, PosLots, PublicationDecimals,
    PublishedValue, SimDuration, SimTime, Ticks, TypesError, publish, publish_mean, round_fee,
    round_flow, round_margin_up, round_option_mm_up,
};

const C_Q: CashQuantum = CashQuantum::MICRO;

fn xyz() -> AssetCode {
    AssetCode::new("XYZ").unwrap()
}
fn usdc() -> AssetCode {
    AssetCode::new("USDC").unwrap()
}
fn ms(x: u64) -> SimTime {
    SimTime::from_millis(x).unwrap()
}
/// 2027-03-26T08:00:00Z, a Friday quarterly expiry.
fn expiry() -> SimTime {
    ms(1_806_048_000_000)
}
fn dated() -> Option<DatedTerms> {
    Some(DatedTerms {
        expiry: expiry(),
        listing_time: ms(1_798_761_600_000),
        settlement_window: SimDuration::from_millis(30 * 60 * 1000).unwrap(),
        date_key: None,
    })
}

fn spec(
    kind: InstrumentKind,
    symbol: &str,
    m: Decimal,
    tick: Decimal,
    lot: Decimal,
) -> InstrumentSpec {
    InstrumentSpec {
        id: InstrumentId(0),
        symbol: symbol.to_owned(),
        kind,
        underlying: xyz(),
        quote: usdc(),
        settlement: usdc(),
        contract_size: m,
        tick,
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: if kind.is_dated() { dated() } else { None },
    }
}

fn spot() -> InstrumentSpec {
    spec(
        InstrumentKind::Spot,
        "XYZ-USDC",
        dec!(1),
        dec!(0.01),
        dec!(0.001),
    )
}
fn future() -> InstrumentSpec {
    spec(
        InstrumentKind::Future,
        "XYZ-20270326",
        dec!(0.01),
        dec!(0.01),
        dec!(1),
    )
}
fn perp() -> InstrumentSpec {
    spec(
        InstrumentKind::Perpetual,
        "XYZ-PERP",
        dec!(0.01),
        dec!(0.01),
        dec!(1),
    )
}
fn call() -> InstrumentSpec {
    spec(
        InstrumentKind::Option {
            strike: 1000,
            right: OptionRight::Call,
        },
        "XYZ-20270326-1000-C",
        dec!(0.1),
        dec!(0.01),
        dec!(1),
    )
}

fn exact(terms: &[&[Factor]]) -> Exact {
    Exact::sum_of_products(terms, "test").unwrap()
}
fn d(x: Decimal) -> Factor {
    Factor::Dec(x)
}
const BPS: Decimal = dec!(0.0001);

// ---------------------------------------------------------------- rule 1

#[test]
fn rule1_default_k_cash() {
    assert_eq!(spot().validate(C_Q).unwrap().k_cash(), 10);
    assert_eq!(future().validate(C_Q).unwrap().k_cash(), 100);
    assert_eq!(perp().validate(C_Q).unwrap().k_cash(), 100);
    assert_eq!(call().validate(C_Q).unwrap().k_cash(), 1000);
}

#[test]
fn rule1_non_integer_k_cash_is_rejected() {
    // 0.01 * 0.00001 / 1e-6 = 0.1.
    let mut s = spot();
    s.lot = dec!(0.00001);
    assert_eq!(
        s.validate(C_Q),
        Err(TypesError::InvalidSpec {
            field: "k_cash",
            reason: "tick * lot * contract size / c_q must be a positive integer",
        })
    );
    // 0.015 * 1 * 0.01 / 1e-6 = 150 is fine; with c_q = 1e-2 it is 0.015.
    let mut f = future();
    f.tick = dec!(0.015);
    assert_eq!(f.clone().validate(C_Q).unwrap().k_cash(), 150);
    assert!(f.validate(CashQuantum::new(dec!(0.01)).unwrap()).is_err());
}

#[test]
fn rule1_trade_cash_is_exact() {
    let f = future().validate(C_Q).unwrap();
    // 101.50 for 100 lots: 10150 * 100 * 100 quanta = 101.5 USDC.
    let p = Ticks::from_price(dec!(101.50), dec!(0.01)).unwrap();
    assert_eq!(p, Ticks(10150));
    assert_eq!(f.cash(p, Lots(100)).unwrap(), CashQ(101_500_000));
}

fn unit_k_cash() -> xynthex_types::ValidatedSpec {
    // tick 1e-6, lot 1, M 1: k_cash = 1.
    let s = spec(
        InstrumentKind::Spot,
        "XYZ-USDC",
        dec!(1),
        dec!(0.000001),
        dec!(1),
    );
    let v = s.validate(C_Q).unwrap();
    assert_eq!(v.k_cash(), 1);
    v
}

#[test]
fn rule1_cash_at_the_i128_limit() {
    let v = unit_k_cash();
    let max = u128::try_from(i128::MAX).unwrap();
    assert_eq!(v.cash(Ticks(max), Lots(1)).unwrap(), CashQ(i128::MAX));
    assert_eq!(
        v.cash(Ticks(max + 1), Lots(1)),
        Err(TypesError::Overflow { op: "cash" })
    );
    assert_eq!(
        v.cash(Ticks(u128::MAX), Lots(u64::MAX)),
        Err(TypesError::Overflow { op: "cash" })
    );
}

// ---------------------------------------------------------------- rule 2

#[test]
fn rule2_fees_truncate_toward_zero() {
    // Future taker 5 bps of 101.5 USDC (101_500_000 quanta): 0.05075.
    let fee = exact(&[&[Factor::Int(101_500_000), d(C_Q.value()), d(dec!(5)), d(BPS)]]);
    assert_eq!(round_fee(&fee, C_Q).unwrap(), CashQ(50_750));
    // 3 bps of 101.4037 is 0.03042111: truncated to 30421 quanta.
    let fee = exact(&[&[d(dec!(3)), d(BPS), d(dec!(101.4037))]]);
    assert_eq!(round_fee(&fee, C_Q).unwrap(), CashQ(30_421));
    // A maker rebate of -1 bps of 101.4037 (-0.01014037) truncates toward
    // zero, to -10140 quanta.
    let rebate = exact(&[&[d(dec!(-1)), d(BPS), d(dec!(101.4037))]]);
    assert_eq!(round_fee(&rebate, C_Q).unwrap(), CashQ(-10_140));
}

#[test]
fn rule2_underlying_capped_min_is_compared_exactly() {
    // 10 option contracts of 0.1 XYZ: 3 bps of the index notional against
    // 12.5 % of the premium (ECON 10.4).
    let on_underlying = exact(&[&[
        d(dec!(3)),
        d(BPS),
        d(dec!(101.4037)),
        Factor::UInt(10),
        d(dec!(0.1)),
    ]]);
    let fee_at = |premium: Decimal| {
        let capped = exact(&[&[d(dec!(0.125)), d(premium), Factor::UInt(10), d(dec!(0.1))]]);
        let min = if capped.compare(&on_underlying).unwrap().is_lt() {
            capped
        } else {
            on_underlying
        };
        round_fee(&min, C_Q).unwrap()
    };
    assert_eq!(fee_at(dec!(6.10)), CashQ(30_421));
    // A deep out-of-the-money premium of 0.05: the cap binds at 0.00625.
    assert_eq!(fee_at(dec!(0.05)), CashQ(6_250));
}

// ---------------------------------------------------------------- rule 3

#[test]
fn rule3_publication_rounds_half_to_even_once() {
    let dp = PublicationDecimals::default();
    let p = |x: Decimal, v| publish(&exact(&[&[d(x)]]), v, &dp).unwrap();
    assert_eq!(
        p(dec!(101.2345675), PublishedValue::Index),
        dec!(101.234568)
    );
    assert_eq!(p(dec!(101.2345665), PublishedValue::Mark), dec!(101.234566));
    assert_eq!(p(dec!(0.0000005), PublishedValue::Forward), dec!(0));
    assert_eq!(
        p(dec!(0.00012345675), PublishedValue::FundingRate),
        dec!(0.0001234568)
    );
    assert_eq!(
        p(dec!(-0.00012345665), PublishedValue::FundingRate),
        dec!(-0.0001234566)
    );
    // An option mark from a product of published values, rounded once.
    let mark = exact(&[&[d(dec!(0.9900498337491680535739059772)), d(dec!(6.123456))]]);
    assert_eq!(
        publish(&mark, PublishedValue::Mark, &dp).unwrap(),
        dec!(6.062527)
    );
}

#[test]
fn rule3_settlement_price_is_the_mean_rounded_once() {
    let dp = PublicationDecimals::default();
    let sum = exact(&[
        &[d(dec!(101.234567))],
        &[d(dec!(101.234568))],
        &[d(dec!(101.234570))],
    ]);
    // 303.703705 / 3 = 101.2345683333...
    assert_eq!(
        publish_mean(&sum, 3, PublishedValue::SettlementPrice, &dp).unwrap(),
        dec!(101.234568)
    );
    // A tie at the 7th place: 100.0000015 goes to the even 100.000002.
    let sum = exact(&[&[d(dec!(100.000001))], &[d(dec!(100.000002))]]);
    assert_eq!(
        publish_mean(&sum, 2, PublishedValue::SettlementPrice, &dp).unwrap(),
        dec!(100.000002)
    );
    assert!(publish_mean(&sum, 0, PublishedValue::SettlementPrice, &dp).is_err());
}

#[test]
fn rule3_decimals_are_declared_and_bounded() {
    let dp = PublicationDecimals::default();
    assert_eq!(dp.of(PublishedValue::Index), 6);
    assert_eq!(dp.of(PublishedValue::Fixing), 6);
    assert_eq!(dp.of(PublishedValue::SettlementPrice), 6);
    assert_eq!(dp.of(PublishedValue::Mark), 6);
    assert_eq!(dp.of(PublishedValue::Forward), 6);
    assert_eq!(dp.of(PublishedValue::FundingRate), 10);
    let over = PublicationDecimals {
        mark: 29,
        ..PublicationDecimals::default()
    };
    assert!(over.validate().is_err());
    // An override of the index decimals moves the fixings and A_T with it.
    let eight = PublicationDecimals {
        index: 8,
        ..PublicationDecimals::default()
    };
    assert_eq!(eight.of(PublishedValue::SettlementPrice), 8);
}

// ---------------------------------------------------------------- rule 4

#[test]
fn rule4_flows_round_half_to_even_per_account() {
    // Funding of a short 3 contracts of 0.01 at mark 101.234567, rate
    // 0.0001234567: -0.000374942567032467 -> -375 quanta.
    let flow = exact(&[&[
        Factor::Int(-3),
        d(dec!(0.01)),
        d(dec!(101.234567)),
        d(dec!(0.0001234567)),
    ]]);
    assert_eq!(round_flow(&flow, C_Q).unwrap(), CashQ(-375));
    let f = |x: Decimal| round_flow(&exact(&[&[d(x)]]), C_Q).unwrap();
    assert_eq!(f(dec!(0.0000005)), CashQ(0));
    assert_eq!(f(dec!(0.0000015)), CashQ(2));
    assert_eq!(f(dec!(-0.0000025)), CashQ(-2));
}

#[test]
fn rule4_flows_beyond_96_bits_fit_i128() {
    // 2^100 quanta: no Decimal mantissa holds it, an i128 does.
    let big = 1i128 << 100;
    let flow = exact(&[&[Factor::Int(big), d(C_Q.value())]]);
    assert_eq!(round_flow(&flow, C_Q).unwrap(), CashQ(big));
    let flow = exact(&[&[Factor::Int(i128::MIN), d(C_Q.value())]]);
    assert_eq!(round_flow(&flow, C_Q).unwrap(), CashQ(i128::MIN));
    let over = u128::try_from(i128::MAX).unwrap() + 1;
    let flow = exact(&[&[Factor::UInt(over), d(C_Q.value())]]);
    assert_eq!(
        round_flow(&flow, C_Q),
        Err(TypesError::Overflow { op: "round_flow" })
    );
}

// ---------------------------------------------------------------- rule 5

#[test]
fn rule5_overflow_is_an_error() {
    assert!(CashQ(i128::MIN).checked_abs().is_err());
    assert!(CashQ(i128::MIN).checked_neg().is_err());
    assert_eq!(
        CashQ(i128::MIN + 1).checked_abs().unwrap(),
        CashQ(i128::MAX)
    );
    assert!(CashQ(i128::MAX).checked_add(CashQ(1)).is_err());
    assert!(BaseQ(i128::MIN).checked_sub(BaseQ(1)).is_err());
    assert!(Ticks(u128::MAX).checked_add(Ticks(1)).is_err());
    assert!(Lots(0).checked_sub(Lots(1)).is_err());
    assert!(PosLots(i64::MIN).checked_neg().is_err());
    // Lots to positions.
    assert_eq!(Lots(5).to_long().unwrap(), PosLots(5));
    assert!(Lots(u64::MAX).to_long().is_err());
    assert_eq!(Lots(1 << 63).to_short().unwrap(), PosLots(i64::MIN));
    assert!(Lots((1 << 63) + 1).to_short().is_err());
    assert_eq!(PosLots(i64::MIN).unsigned_abs(), Lots(1 << 63));
}

#[test]
fn rule5_decimal_conversions_are_exact() {
    assert_eq!(Ticks(10150).to_price(dec!(0.01)).unwrap(), dec!(101.5));
    assert!(Ticks::from_price(dec!(101.505), dec!(0.01)).is_err());
    assert!(Ticks::from_price(dec!(-1), dec!(0.01)).is_err());
    assert_eq!(
        Lots::from_quantity(dec!(1.5), dec!(0.001)).unwrap(),
        Lots(1500)
    );
    assert_eq!(Lots(1500).to_quantity(dec!(0.001)).unwrap(), dec!(1.5));
    assert!(Lots::from_quantity(dec!(0.0015), dec!(0.001)).is_err());
    // A tick count beyond a Decimal mantissa has no exact price.
    assert!(Ticks(u128::MAX).to_price(dec!(0.01)).is_err());
}

// ---------------------------------------------------------------- rule 6

#[test]
fn rule6_margin_rounds_up_per_position_with_exact_sums() {
    // A long future: im 10 % and mm 5 % of 7 * 0.01 * 101.234567.
    let im = exact(&[&[
        d(dec!(0.10)),
        Factor::Int(7),
        d(dec!(0.01)),
        d(dec!(101.234567)),
    ]]);
    let mm = exact(&[&[
        d(dec!(0.05)),
        Factor::Int(7),
        d(dec!(0.01)),
        d(dec!(101.234567)),
    ]]);
    assert_eq!(round_margin_up(&im, C_Q).unwrap(), CashQ(708_642));
    assert_eq!(round_margin_up(&mm, C_Q).unwrap(), CashQ(354_321));
    // Two positions of 0.0000011 each: 2 + 2 = 4 quanta per position, where
    // rounding the account total once would give 3.
    let small = exact(&[&[d(dec!(0.0000011))]]);
    let per_position = round_margin_up(&small, C_Q)
        .unwrap()
        .checked_add(round_margin_up(&small, C_Q).unwrap())
        .unwrap();
    assert_eq!(per_position, CashQ(4));
    let total = exact(&[&[d(dec!(0.0000011))], &[d(dec!(0.0000011))]]);
    assert_eq!(round_margin_up(&total, C_Q).unwrap(), CashQ(3));
}

#[test]
fn rule6_short_option_mm_is_75_percent_of_the_exact_im() {
    // im 0.0000011 rounds up to 2 quanta; mm is 0.75 * 0.0000011 =
    // 0.000000825, up to 1 quantum, not 0.75 * 2 = 1.5 -> 2.
    let im = exact(&[&[d(dec!(0.0000011))]]);
    assert_eq!(round_margin_up(&im, C_Q).unwrap(), CashQ(2));
    assert_eq!(round_option_mm_up(&im, C_Q).unwrap(), CashQ(1));
}

#[test]
fn rule6_negative_margin_is_an_error() {
    let neg = exact(&[&[d(dec!(-0.000001))]]);
    assert_eq!(
        round_margin_up(&neg, C_Q),
        Err(TypesError::Negative {
            op: "round_margin_up"
        })
    );
}

// ---------------------------------------------------------------- ECON 3.1

fn invalid(s: InstrumentSpec) -> &'static str {
    match s.validate(C_Q) {
        Err(TypesError::InvalidSpec { field, .. }) => field,
        other => panic!("expected InvalidSpec, got {other:?}"),
    }
}

#[test]
fn spec_validation() {
    let mut s = spot();
    s.contract_size = dec!(2);
    assert_eq!(invalid(s), "contract size");
    let mut s = future();
    s.tick = dec!(0);
    assert_eq!(invalid(s), "tick");
    let mut s = future();
    s.min_qty = Lots(0);
    assert_eq!(invalid(s), "min_qty");
    let mut s = future();
    s.max_qty = Lots(0);
    assert_eq!(invalid(s), "max_qty");
    let mut s = future();
    s.quote = xyz();
    assert_eq!(invalid(s), "quote");
    let mut s = future();
    s.settlement = xyz();
    assert_eq!(invalid(s), "settlement");
    let mut s = future();
    s.dated = None;
    assert_eq!(invalid(s), "expiry");
    let mut s = perp();
    s.dated = dated();
    assert_eq!(invalid(s), "expiry");
    let mut s = call();
    s.kind = InstrumentKind::Option {
        strike: 0,
        right: OptionRight::Call,
    };
    s.symbol = "XYZ-20270326-0-C".to_owned();
    assert_eq!(invalid(s), "strike");
    assert!(CashQuantum::new(dec!(0.000005)).is_err());
    assert!(CashQuantum::new(dec!(0)).is_err());
    assert_eq!(CashQuantum::new(dec!(0.000001)).unwrap(), C_Q);
}

#[test]
fn dated_terms_validation() {
    let with = |f: fn(&mut DatedTerms)| {
        let mut s = future();
        let mut t = s.dated.unwrap();
        f(&mut t);
        s.dated = Some(t);
        invalid(s)
    };
    assert_eq!(with(|t| t.expiry = SimTime(t.expiry.0 + 1)), "expiry");
    assert_eq!(
        with(|t| t.listing_time = SimTime(t.listing_time.0 + 1)),
        "listing time"
    );
    assert_eq!(
        with(|t| t.settlement_window = SimDuration(1)),
        "settlement window"
    );
    assert_eq!(with(|t| t.listing_time = t.expiry), "listing time");
    assert_eq!(
        with(|t| t.settlement_window = SimDuration(0)),
        "settlement window"
    );
    assert_eq!(
        with(|t| t.settlement_window = t
            .expiry
            .since(t.listing_time)
            .map(|l| SimDuration(l.0 + 1_000_000))
            .unwrap()),
        "settlement window"
    );
}

#[test]
fn symbols_must_be_canonical() {
    for s in [spot(), future(), perp(), call()] {
        let canon = s.canonical_symbol().unwrap();
        assert_eq!(canon, s.symbol);
        assert!(s.validate(C_Q).is_ok());
    }
    let mut put = call();
    put.kind = InstrumentKind::Option {
        strike: 1000,
        right: OptionRight::Put,
    };
    assert_eq!(invalid(put.clone()), "symbol");
    put.symbol = "XYZ-20270326-1000-P".to_owned();
    assert!(put.validate(C_Q).is_ok());
    // A symbol whose date disagrees with the expiry is rejected even though
    // it has the right shape.
    let mut f = future();
    f.symbol = "XYZ-20270327".to_owned();
    assert_eq!(invalid(f), "symbol");
    assert!(AssetCode::new("xyz").is_err());
    assert!(AssetCode::new("").is_err());
    assert!(AssetCode::new("ABCDEFGHIJKLM").is_err());
}

// ------------------------------------------------------------- properties

fn runner() -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases: 2_000,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[7; 32]),
    )
}

#[test]
fn property_flow_matches_decimal_half_even() {
    // Products of two small decimals are exact in Decimal; rounding them
    // once must agree with rust_decimal's own half-even rounding.
    runner()
        .run(
            &(
                -10_000_000i64..10_000_000,
                0u32..8,
                -10_000_000i64..10_000_000,
                0u32..8,
            ),
            |(a, sa, b, sb)| {
                let (x, y) = (Decimal::new(a, sa), Decimal::new(b, sb));
                let got = round_flow(&exact(&[&[d(x), d(y)]]), C_Q).unwrap();
                let want = (x * y)
                    .round_dp_with_strategy(6, rust_decimal::RoundingStrategy::MidpointNearestEven);
                prop_assert_eq!(
                    Decimal::try_from_i128_with_scale(got.get(), 6).unwrap(),
                    want
                );
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn property_fee_truncation_is_symmetric() {
    runner()
        .run(&(0i64..1_000_000_000_000, 0u32..12), |(a, s)| {
            let x = Decimal::new(a, s);
            let pos = round_fee(&exact(&[&[d(x)]]), C_Q).unwrap();
            let neg = round_fee(&exact(&[&[d(-x)]]), C_Q).unwrap();
            prop_assert_eq!(neg, pos.checked_neg().unwrap());
            Ok(())
        })
        .unwrap();
}

#[test]
fn property_cash_is_the_integer_product() {
    let v = future().validate(C_Q).unwrap();
    runner()
        .run(
            &(0u128..1_000_000_000_000, 0u64..1_000_000_000),
            |(p, n)| {
                let want = i128::try_from(p * u128::from(n) * 100).unwrap();
                prop_assert_eq!(v.cash(Ticks(p), Lots(n)).unwrap(), CashQ(want));
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn property_mean_matches_integer_half_even() {
    // Samples in micro units: the mean rounded half to even to 6 places is
    // the integer quotient rounded half to even.
    let dp = PublicationDecimals::default();
    runner()
        .run(
            &(proptest::collection::vec(0i64..1_000_000_000_000, 1..50)),
            |samples| {
                let terms: Vec<Vec<Factor>> = samples
                    .iter()
                    .map(|s| vec![d(Decimal::new(*s, 6))])
                    .collect();
                let refs: Vec<&[Factor]> = terms.iter().map(Vec::as_slice).collect();
                let sum = Exact::sum_of_products(&refs, "t").unwrap();
                let n = i128::try_from(samples.len()).unwrap();
                let total: i128 = samples.iter().map(|s| i128::from(*s)).sum();
                let (q, r) = (total / n, total % n);
                let up = 2 * r > n || (2 * r == n && q % 2 == 1);
                let want = Decimal::new(i64::try_from(q + i128::from(up)).unwrap(), 6);
                let got = publish_mean(
                    &sum,
                    u128::try_from(n).unwrap(),
                    PublishedValue::SettlementPrice,
                    &dp,
                )
                .unwrap();
                prop_assert_eq!(got, want);
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn symbol_dates_follow_the_utc_calendar() {
    // A leap day expiry at 08:00 UTC, and the last millisecond of a day.
    let mut c = call();
    let mut t = c.dated.unwrap();
    t.expiry = ms(1_835_395_200_000 + 8 * 3_600_000);
    c.dated = Some(t);
    assert_eq!(c.canonical_symbol().unwrap(), "XYZ-20280229-1000-C");
    t.expiry = ms(1_835_481_600_000 - 1);
    c.dated = Some(t);
    assert_eq!(c.canonical_symbol().unwrap(), "XYZ-20280229-1000-C");
    t.expiry = ms(1_835_481_600_000);
    c.dated = Some(t);
    assert_eq!(c.canonical_symbol().unwrap(), "XYZ-20280301-1000-C");
}

#[test]
fn tick_counts_beyond_a_decimal_mantissa_round_trip() {
    // 10 on a grid of 1e-28 is 10^29 ticks: more than 96 bits, fits u128.
    let tick = dec!(0.0000000000000000000000000001);
    let t = Ticks::from_price(dec!(10), tick).unwrap();
    assert_eq!(t, Ticks(100_000_000_000_000_000_000_000_000_000));
    assert_eq!(t.to_price(tick).unwrap(), dec!(10));
    // Decimal::MAX on the same grid needs more than 128 bits.
    assert!(matches!(
        Ticks::from_price(Decimal::MAX, tick),
        Err(TypesError::Overflow { .. })
    ));
    // Lots: the quotient must also fit u64.
    let lot = dec!(0.0000000001);
    assert_eq!(
        Lots::from_quantity(dec!(1000000000), lot).unwrap(),
        Lots(10_000_000_000_000_000_000)
    );
    assert!(matches!(
        Lots::from_quantity(dec!(10000000000), lot),
        Err(TypesError::Overflow { .. })
    ));
    // Off the grid by the last place.
    assert!(matches!(
        Ticks::from_price(dec!(10.000000000000000000000000001), dec!(0.01)),
        Err(TypesError::InvalidSpec { .. })
    ));
}

#[test]
fn grid_counts_at_the_integer_limits() {
    // u64::MAX lots round trip: the quantity's mantissa is u64::MAX.
    let lot = dec!(0.001);
    let q = Lots(u64::MAX).to_quantity(lot).unwrap();
    assert_eq!(Lots::from_quantity(q, lot).unwrap(), Lots(u64::MAX));
    // The largest tick counts a Decimal price can give: Decimal::MAX on a
    // grid of 1 and of 1e-9 (about 7.9e37 ticks, over 96 bits, under u128).
    let t = Ticks::from_price(Decimal::MAX, dec!(1)).unwrap();
    assert_eq!(t.to_price(dec!(1)).unwrap(), Decimal::MAX);
    let tick = dec!(0.000000001);
    let t = Ticks::from_price(Decimal::MAX, tick).unwrap();
    assert_eq!(t, Ticks(79_228_162_514_264_337_593_543_950_335_000_000_000));
    assert_eq!(t.to_price(tick).unwrap(), Decimal::MAX);
    // u128::MAX ticks have no Decimal price: its mantissa would need 128
    // bits, so the conversion reports it instead of rounding.
    assert!(Ticks(u128::MAX).to_price(dec!(1)).is_err());
}
