//! Perpetual funding (XM2-12, ECON 15).

use orderbook_rs::STPMode;
use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::funding::{FundingEngine, FundingError, FundingParams};
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Asset, Ledger, LedgerAccount};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::router::Router;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, Seq, SimDuration, SimTime, Ticks, ValidatedSpec,
};

const PERP: InstrumentId = InstrumentId(0);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const C: AccountId = AccountId(3);

fn dur(s: u64) -> SimDuration {
    SimDuration::from_millis(s * 1_000).unwrap()
}

fn spec() -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id: PERP,
        symbol: String::new(),
        kind: InstrumentKind::Perpetual,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000),
        fee_schedule: FeeScheduleId(0),
        dated: None,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn params() -> FundingParams {
    FundingParams {
        interval: dur(8 * 3_600),
        premium_interval: dur(60),
        impact_qty: Lots(1),
        r: dec!(0.04),
        q: Decimal::ZERO,
        c1: dec!(0.0005),
        cap: dec!(0.0075),
    }
}

fn venue() -> LedgeredExchange<AdmitAll> {
    let (clock, _setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(1), false);
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let ledger = Ledger::new(CashQuantum::MICRO, &[A, B, C], vec![(spec(), fees)]).unwrap();
    let mut v = LedgeredExchange::new(Exchange::new(router, AdmitAll), ledger).unwrap();
    v.list(spec(), Ticks(1_000), STPMode::CancelTaker).unwrap();
    v
}

fn order(
    v: &mut LedgeredExchange<AdmitAll>,
    n: u64,
    account: AccountId,
    side: Side,
    price: u128,
    qty: u64,
) {
    let o = NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(account.get())),
        account,
        cl_ord_id: ClOrdId(n),
        instrument: PERP,
        side,
        qty: Lots(qty),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif: Tif::Gtc,
        },
    };
    let prices = |_| FillPrices {
        index: dec!(100),
        mark: None,
    };
    v.apply(
        Seq(n),
        SimTime(0),
        &CoreInput::Order(OrderCommand::New(o)),
        prices,
    );
}

#[test]
fn with_no_sample_the_perp_funds_at_the_interest_rate() {
    let v = venue();
    let mut f = FundingEngine::new(params(), &[PERP]).unwrap();
    let r = f
        .fund(v.ledger(), PERP, Seq(1), SimTime(0), dec!(100))
        .unwrap();
    assert_eq!((r.premium, r.valid_samples), (Decimal::ZERO, 0));
    // 0.04 * 8 / 8760.
    assert_eq!(r.rate, dec!(0.0000365297));
}

#[test]
fn the_premium_is_clamped_and_capped_and_longs_pay_shorts() {
    let mut v = venue();
    // A long 2 and B short 2 at 100; C rests a tight book above the index.
    order(&mut v, 1, B, Side::Sell, 10_000, 2);
    order(&mut v, 2, A, Side::Buy, 10_000, 2);
    order(&mut v, 3, C, Side::Buy, 10_100, 1);
    order(&mut v, 4, C, Side::Sell, 10_120, 1);
    let mut f = FundingEngine::new(params(), &[PERP]).unwrap();
    // IBP 101 over an index of 100: P = 0.01; capped at 0.0075.
    f.sample(v.exchange().router(), dec!(100)).unwrap();
    let r = f
        .fund(v.ledger(), PERP, Seq(5), SimTime(0), dec!(100))
        .unwrap();
    assert_eq!((r.premium, r.valid_samples), (dec!(0.01), 1));
    assert_eq!(r.rate, dec!(0.0075));
    let mut ledger = v.ledger().clone();
    let cash = |l: &Ledger, a| {
        l.balance(LedgerAccount::Participant(a), Asset::Quote)
            .unwrap()
    };
    let (a0, b0) = (cash(&ledger, A), cash(&ledger, B));
    ledger.apply(&r.input).unwrap();
    // 2 * 100 * 0.0075 = 1.5 USDC from the long to the short.
    assert_eq!(cash(&ledger, A) - a0, -1_500_000);
    assert_eq!(cash(&ledger, B) - b0, 1_500_000);
    ledger.check_zero_sum().unwrap();
    // The next interval starts empty.
    let again = f
        .fund(&ledger, PERP, Seq(6), SimTime(0), dec!(100))
        .unwrap();
    assert_eq!(again.valid_samples, 0);
}

#[test]
fn a_sample_without_impact_depth_is_invalid() {
    let mut v = venue();
    order(&mut v, 1, C, Side::Buy, 10_000, 1);
    let mut f = FundingEngine::new(params(), &[PERP]).unwrap();
    f.sample(v.exchange().router(), dec!(100)).unwrap();
    let r = f
        .fund(v.ledger(), PERP, Seq(2), SimTime(0), dec!(100))
        .unwrap();
    assert_eq!(r.valid_samples, 0);
}

#[test]
fn funding_instants_are_on_the_utc_grid() {
    let f = FundingEngine::new(params(), &[PERP]).unwrap();
    // 2026-01-27 07:30 UTC: next is 08:00.
    let t0 = SimTime::from_millis(1_769_499_000_000).unwrap();
    let first = f.first_instant(t0).unwrap();
    assert_eq!(first, SimTime::from_millis(1_769_500_800_000).unwrap());
    assert!(f.is_funding_instant(first) && f.is_sample_instant(first));
    let mut p = params();
    p.premium_interval = dur(7);
    assert!(matches!(
        FundingEngine::new(p, &[PERP]),
        Err(FundingError::InvalidParam(_))
    ));
}

#[test]
fn only_a_listed_perpetual_funds() {
    let v = venue();
    let missing = InstrumentId(7);
    let mut f = FundingEngine::new(params(), &[missing]).unwrap();
    assert_eq!(
        f.fund(v.ledger(), missing, Seq(1), SimTime(0), dec!(100))
            .unwrap_err(),
        FundingError::Book(missing)
    );
    assert_eq!(
        f.sample(v.exchange().router(), dec!(100)).unwrap_err(),
        FundingError::Book(missing)
    );
}

/// A dated future is refused at both boundaries.
#[test]
fn a_dated_future_does_not_fund() {
    let mut future = spec();
    let mut raw = future.spec().clone();
    raw.kind = InstrumentKind::Future;
    raw.dated = Some(xynthex_types::DatedTerms {
        expiry: SimTime::from_millis(10_000_000).unwrap(),
        listing_time: SimTime(0),
        settlement_window: dur(60),
        date_key: None,
    });
    raw.symbol = raw.canonical_symbol().unwrap();
    future = raw.validate(CashQuantum::MICRO).unwrap();
    let (clock, _setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(1), false);
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let ledger = Ledger::new(CashQuantum::MICRO, &[A, B], vec![(future.clone(), fees)]).unwrap();
    let mut v = LedgeredExchange::new(Exchange::new(router, AdmitAll), ledger).unwrap();
    v.list(future, Ticks(1_000), STPMode::CancelTaker).unwrap();
    let mut f = FundingEngine::new(params(), &[PERP]).unwrap();
    assert_eq!(
        f.fund(v.ledger(), PERP, Seq(1), SimTime(0), dec!(100))
            .unwrap_err(),
        FundingError::Book(PERP)
    );
    assert_eq!(
        f.sample(v.exchange().router(), dec!(100)).unwrap_err(),
        FundingError::Book(PERP)
    );
}

/// QA item 10: the edge's predicted rate uses the venue's own formula.
/// `premium_sample` and `rate_of` are what `sample` and `fund` compute,
/// so a prediction from the same premium is the rate a funding event
/// would publish.
#[test]
fn the_shared_formula_is_the_funding_events() {
    use xynthex_core::funding::{premium_sample, rate_of};
    // ECON 15.1: IBP 101 over an index of 100, the ask above it.
    assert_eq!(
        premium_sample(dec!(101), dec!(101.2), dec!(100)).unwrap(),
        dec!(0.01)
    );
    // Both impact prices inside the index: no premium.
    assert_eq!(
        premium_sample(dec!(99.5), dec!(100.5), dec!(100)).unwrap(),
        Decimal::ZERO
    );
    // IAP below the index: a negative premium.
    assert_eq!(
        premium_sample(dec!(98), dec!(99), dec!(100)).unwrap(),
        dec!(-0.01)
    );
    assert_eq!(
        premium_sample(dec!(1), dec!(1), Decimal::ZERO),
        Err(FundingError::InvalidParam("index"))
    );
    // ECON 15.2, as the two funding tests above: the interest alone, and
    // a premium clamped at c_1 then capped.
    let (interest, rate) = rate_of(&params(), Decimal::ZERO).unwrap();
    assert_eq!(rate, dec!(0.0000365297));
    assert_eq!(rate, interest.round_dp(10));
    assert_eq!(rate_of(&params(), dec!(0.01)).unwrap().1, dec!(0.0075));
    // c_1 binds, the cap does not: P + (i - P) clamped at -0.0005.
    assert_eq!(rate_of(&params(), dec!(0.002)).unwrap().1, dec!(0.0015));
    // And a funding event with that one sample publishes the same rate.
    let mut v = venue();
    order(&mut v, 1, C, Side::Buy, 10_100, 1);
    order(&mut v, 2, C, Side::Sell, 10_120, 1);
    let mut f = FundingEngine::new(params(), &[PERP]).unwrap();
    f.sample(v.exchange().router(), dec!(100)).unwrap();
    let r = f
        .fund(v.ledger(), PERP, Seq(3), SimTime(0), dec!(100))
        .unwrap();
    assert_eq!(
        (r.interest, r.rate),
        rate_of(
            &params(),
            premium_sample(dec!(101), dec!(101.2), dec!(100)).unwrap()
        )
        .unwrap()
    );
}
