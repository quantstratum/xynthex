//! Reference prices (XM2-09): index, fixings, marks and seeds (ECON 4, 5, 7).

use orderbook_rs::STPMode;
use rust_decimal::MathematicalOps;
use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::reference::{
    ForwardRule, FuturesBasis, IndexSource, MarkBranch, MarkEvent, MarkForward, ReferenceEngine,
    ReferenceError, ReferenceParams, VolSurface,
};
use xynthex_core::router::{ImpactError, Router};
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, PublicationDecimals, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const FUT: InstrumentId = InstrumentId(2);
/// Expiry: 1 hour after the epoch of these tests, plus a 3 s window.
const EXPIRY_S: u64 = 3_600;

fn sec(s: u64) -> SimTime {
    SimTime::from_millis(s * 1_000).unwrap()
}
fn dur(s: u64) -> SimDuration {
    SimDuration::from_millis(s * 1_000).unwrap()
}

fn spec(id: InstrumentId, kind: InstrumentKind) -> ValidatedSpec {
    let dated = (kind == InstrumentKind::Future).then(|| DatedTerms {
        expiry: sec(EXPIRY_S),
        listing_time: sec(0),
        settlement_window: dur(3),
        date_key: None,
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
        lot: dec!(0.001),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn params(source: IndexSource) -> ReferenceParams {
    ReferenceParams {
        decimals: PublicationDecimals::default(),
        source,
        initial_index: dec!(100),
        index_interval: dur(1),
        mark_interval: dur(1),
        option_mark_interval: dur(1),
        fixing_interval: dur(1),
        r: Decimal::ZERO,
        q: Decimal::ZERO,
        mark_max_spread_bps: dec!(100),
        impact_qty: Lots(10),
        half_life: dur(1),
        fut_max_basis: dec!(0.05),
        perp_max_basis: dec!(0.03),
        vol: VolSurface {
            sigma_base: dec!(0.8),
            a: dec!(-0.1),
            c: dec!(0.5),
            f_min: dec!(0.5),
            f_max: dec!(3),
            tau_ref: dur(30 * 86_400),
            beta: Decimal::ZERO,
        },
        vol_source: xynthex_core::book_vol::VolSource::Fundamental,
    }
}

struct Venue {
    ex: Exchange<AdmitAll>,
    seq: u64,
}

fn venue() -> Venue {
    let (clock, _setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(1), false);
    for (id, kind) in [
        (SPOT, InstrumentKind::Spot),
        (PERP, InstrumentKind::Perpetual),
        (FUT, InstrumentKind::Future),
    ] {
        router
            .list(spec(id, kind), Ticks(100_000), STPMode::None)
            .unwrap();
    }
    Venue {
        ex: Exchange::new(router, AdmitAll),
        seq: 0,
    }
}

impl Venue {
    /// Rests `qty` lots at `price` ticks.
    fn rest(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) {
        self.seq += 1;
        let order = NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: AccountId(1),
            cl_ord_id: ClOrdId(self.seq),
            instrument: id,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        };
        let input = CoreInput::Order(OrderCommand::New(order));
        self.ex.apply(Seq(self.seq), SimTime(0), &input);
    }
}

fn engine() -> ReferenceEngine {
    ReferenceEngine::new(params(IndexSource::Fundamental)).unwrap()
}

#[test]
fn the_fundamental_source_publishes_s_t_rounded_half_to_even() {
    let v = venue();
    let mut e = engine();
    let up = e
        .update_index(sec(1), Some(dec!(100.0000005)), v.ex.router())
        .unwrap();
    assert_eq!(up.value, dec!(100.000000));
    assert!(!up.stale);
    let up = e
        .update_index(sec(2), Some(dec!(100.0000015)), v.ex.router())
        .unwrap();
    assert_eq!(up.value, dec!(100.000002));
    assert!(matches!(
        e.update_index(sec(3), None, v.ex.router()),
        Err(ReferenceError::InvalidParam(_))
    ));
}

#[test]
fn the_spot_source_is_stale_without_a_tight_book_and_clamps_moves() {
    let mut v = venue();
    let source = IndexSource::SpotBook {
        spot: SPOT,
        max_spread_bps: dec!(50),
        max_move_bps: Some(dec!(10)),
    };
    let mut e = ReferenceEngine::new(params(source)).unwrap();
    // No book: stale.
    let up = e.update_index(sec(1), None, v.ex.router()).unwrap();
    assert!(up.stale);
    assert_eq!((up.value, up.stale_count), (dec!(100), 1));
    // Spread of 100 bps: too wide.
    v.rest(SPOT, Side::Buy, 9_950, 1);
    v.rest(SPOT, Side::Sell, 10_050, 1);
    assert!(e.update_index(sec(2), None, v.ex.router()).unwrap().stale);
    // Mid 101, clamped to +10 bps of 100.
    let mut v = venue();
    v.rest(SPOT, Side::Buy, 10_090, 1);
    v.rest(SPOT, Side::Sell, 10_110, 1);
    let up = e.update_index(sec(3), None, v.ex.router()).unwrap();
    assert!(!up.stale);
    assert_eq!(up.value, dec!(100.1));
}

#[test]
fn fixings_run_over_the_open_closed_window_and_give_a_t() {
    let v = venue();
    let mut e = engine();
    let future = spec(FUT, InstrumentKind::Future);
    e.list(&future, sec(0)).unwrap();
    let router = v.ex.router();
    // T - W itself is not a sample.
    e.update_index(sec(EXPIRY_S - 3), Some(dec!(1)), router)
        .unwrap();
    assert!(e.fix(sec(EXPIRY_S - 3)).unwrap().is_empty());
    let mut last = None;
    for (s, value) in [(2, dec!(100)), (1, dec!(101)), (0, dec!(103))] {
        let t = sec(EXPIRY_S - s);
        e.update_index(t, Some(value), router).unwrap();
        let fixed = e.fix(t).unwrap();
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].value, value);
        last = Some(fixed[0].k);
    }
    assert_eq!(last, Some(3));
    let window = e.fixings(sec(EXPIRY_S)).unwrap();
    assert_eq!((window.fixed_count(), window.open_count()), (3, 0));
    // (100 + 101 + 103) / 3 = 101.3333..., rounded once.
    let a_t = window.settlement(&PublicationDecimals::default()).unwrap();
    assert_eq!(a_t, Some(dec!(101.333333)));
    // At the last fixing the future's mark is A_T exactly.
    let marks = e.marks(sec(EXPIRY_S), router).unwrap();
    let mark = marks.iter().find(|m| m.instrument == FUT).unwrap();
    assert_eq!(
        (mark.value, mark.branch),
        (dec!(101.333333), MarkBranch::Settled)
    );
}

/// ADR 0025 addendum: a window carried across runs. Run one fixes the
/// first sample (100) and ends; the engine of run two, started from it
/// at the next instant, fixes the other two and settles at the TWAP of
/// all three, as one run would; a third run started after the second
/// sample does the same. A listing at an instant the carried samples do
/// not end at is refused.
#[test]
fn a_window_carried_across_runs_settles_at_the_twap_of_all_of_it() {
    use xynthex_core::reference::CarriedFixings;
    let v = venue();
    let router = v.ex.router();
    let future = spec(FUT, InstrumentKind::Future);
    let start = sec(EXPIRY_S - 3);
    // Run one, from the window's start: the first sample.
    let mut one = engine();
    one.list(&future, start).unwrap();
    one.update_index(sec(EXPIRY_S - 2), Some(dec!(100)), router)
        .unwrap();
    assert_eq!(one.fix(sec(EXPIRY_S - 2)).unwrap()[0].k, 1);
    let open: Vec<_> = one.windows().collect();
    assert_eq!(open.len(), 1);
    let carried = CarriedFixings {
        expiry: open[0].expiry(),
        start: open[0].start(),
        count: open[0].fixed_count(),
        sum: open[0].exact_sum().unwrap(),
    };
    assert_eq!(
        carried,
        CarriedFixings {
            expiry: sec(EXPIRY_S),
            start,
            count: 1,
            sum: dec!(100),
        }
    );
    // Run two, from that instant.
    let mut two = engine().with_carried_fixings(&[carried]).unwrap();
    two.list(&future, sec(EXPIRY_S - 2)).unwrap();
    let window = two.fixings(sec(EXPIRY_S)).unwrap();
    assert_eq!((window.fixed_count(), window.open_count()), (1, 2));
    two.update_index(sec(EXPIRY_S - 1), Some(dec!(101)), router)
        .unwrap();
    // The run's first sample is the window's second.
    assert_eq!(two.fix(sec(EXPIRY_S - 1)).unwrap()[0].k, 2);
    let after_two = two.windows().next().unwrap();
    let third = CarriedFixings {
        count: after_two.fixed_count(),
        sum: after_two.exact_sum().unwrap(),
        ..carried
    };
    assert_eq!((third.count, third.sum), (2, dec!(201)));
    two.update_index(sec(EXPIRY_S), Some(dec!(103)), router)
        .unwrap();
    assert_eq!(two.fix(sec(EXPIRY_S)).unwrap()[0].k, 3);
    let decimals = PublicationDecimals::default();
    let window = two.fixings(sec(EXPIRY_S)).unwrap();
    assert_eq!(window.fixed(), &[dec!(101), dec!(103)]);
    assert_eq!(window.carried(), (1, dec!(100)));
    // (100 + 101 + 103) / 3, as one run settles it.
    assert_eq!(
        window.settlement(&decimals).unwrap(),
        Some(dec!(101.333333))
    );
    let marks = two.marks(sec(EXPIRY_S), router).unwrap();
    let mark = marks.iter().find(|m| m.instrument == FUT).unwrap();
    assert_eq!(
        (mark.value, mark.branch),
        (dec!(101.333333), MarkBranch::Settled)
    );
    // Run three, after the second sample: across three runs.
    let mut three = engine().with_carried_fixings(&[third]).unwrap();
    three.list(&future, sec(EXPIRY_S - 1)).unwrap();
    three
        .update_index(sec(EXPIRY_S), Some(dec!(103)), router)
        .unwrap();
    assert_eq!(three.fix(sec(EXPIRY_S)).unwrap()[0].k, 3);
    assert_eq!(
        three
            .fixings(sec(EXPIRY_S))
            .unwrap()
            .settlement(&decimals)
            .unwrap(),
        Some(dec!(101.333333))
    );
    // A listing the carried samples do not end at, and two entries of one
    // expiry, are refused.
    let mut off = engine().with_carried_fixings(&[carried]).unwrap();
    assert!(matches!(
        off.list(&future, sec(EXPIRY_S - 1)),
        Err(ReferenceError::InvalidParam(_))
    ));
    assert!(engine().with_carried_fixings(&[carried, third]).is_err());
    assert!(
        engine()
            .with_carried_fixings(&[CarriedFixings {
                count: 0,
                ..carried
            }])
            .is_err()
    );
}

#[test]
fn a_skipped_fixing_halts() {
    let v = venue();
    let mut e = engine();
    e.list(&spec(FUT, InstrumentKind::Future), sec(0)).unwrap();
    e.update_index(sec(EXPIRY_S - 1), Some(dec!(100)), v.ex.router())
        .unwrap();
    assert!(matches!(
        e.fix(sec(EXPIRY_S - 1)),
        Err(ReferenceError::FixingOrder {
            got: 2,
            expected: 1,
            ..
        })
    ));
}

#[test]
fn seeds_read_no_book_and_use_the_rule_3_forward() {
    let mut p = params(IndexSource::Fundamental);
    p.r = dec!(0.1);
    let mut e = ReferenceEngine::new(p).unwrap();
    let seed = e
        .list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
        .unwrap()
        .unwrap();
    assert_eq!((seed.value, seed.branch), (dec!(100), MarkBranch::Seed));
    let seed = e
        .list(&spec(FUT, InstrumentKind::Future), sec(0))
        .unwrap()
        .unwrap();
    assert_eq!(seed.branch, MarkBranch::Seed);
    // Mean of 100 * exp(0.1 * tau) at T-2 s, T-1 s and T: about T-1 s.
    // Reference: 100 * exp(0.1 * 3599 / 31536000) = 100.001141...
    assert_eq!(seed.value, dec!(100.001141));
}

#[test]
fn the_perp_basis_is_an_ema_of_valid_samples_clamped() {
    let mut v = venue();
    let mut e = engine();
    e.list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
        .unwrap();
    // No book: the index, with no sample.
    let m = e.marks(sec(1), v.ex.router()).unwrap()[0];
    assert_eq!((m.value, m.branch), (dec!(100), MarkBranch::Model));
    // Impact mid 100.5 at the top; half-life = interval, so alpha = 1/2.
    v.rest(PERP, Side::Buy, 10_040, 10);
    v.rest(PERP, Side::Sell, 10_060, 10);
    let m = e.marks(sec(2), v.ex.router()).unwrap()[0];
    assert_eq!((m.value, m.branch), (dec!(100.25), MarkBranch::Basis));
    // Too little depth for 10 lots on one side is invalid: B unchanged.
    let mut thin = venue();
    let mut e2 = engine();
    e2.list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
        .unwrap();
    thin.rest(PERP, Side::Buy, 10_040, 9);
    thin.rest(PERP, Side::Sell, 10_060, 10);
    let m = e2.marks(sec(1), thin.ex.router()).unwrap()[0];
    assert_eq!((m.value, m.branch), (dec!(100), MarkBranch::Model));
}

#[test]
fn the_impact_price_weights_the_levels_it_walks() {
    let mut v = venue();
    v.rest(PERP, Side::Sell, 10_000, 5);
    v.rest(PERP, Side::Sell, 10_010, 5);
    let book = &v.ex.router().slot(PERP).unwrap().book;
    assert_eq!(
        book.impact_ticks(Side::Buy, Lots(10)).unwrap(),
        Some(dec!(10005))
    );
    assert_eq!(book.impact_ticks(Side::Buy, Lots(11)).unwrap(), None);
    assert_eq!(book.impact_ticks(Side::Sell, Lots(1)).unwrap(), None);
}

#[test]
fn an_impact_price_needs_only_the_average_to_fit() {
    let mut v = venue();
    let price = 10_u128.pow(25);
    v.rest(PERP, Side::Sell, price, 1_000_000);
    let book = &v.ex.router().slot(PERP).unwrap().book;
    assert_eq!(
        book.impact_ticks(Side::Buy, Lots(1_000_000)).unwrap(),
        Some(Decimal::from_i128_with_scale(10_i128.pow(25), 0))
    );
}

#[test]
fn an_impact_price_that_does_not_fit_is_an_error_not_missing_depth() {
    let mut v = venue();
    // The average is above the 96 bits of a Decimal.
    let price = 10_u128.pow(30);
    v.rest(PERP, Side::Sell, price, 10);
    let book = &v.ex.router().slot(PERP).unwrap().book;
    assert_eq!(book.best_ask(), Some(Ticks(price)));
    assert_eq!(
        book.impact_ticks(Side::Buy, Lots(10)),
        Err(ImpactError::Overflow)
    );
}

#[test]
fn a_book_price_above_a_decimal_is_an_error_on_every_path() {
    let mut v = venue();
    let price = 10_u128.pow(30);
    for id in [SPOT, PERP] {
        v.rest(id, Side::Buy, price, 10);
        v.rest(id, Side::Sell, price + 1, 10);
    }
    let mut e = engine();
    e.list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
        .unwrap();
    assert_eq!(
        e.marks(sec(1), v.ex.router()),
        Err(ReferenceError::Arithmetic("ticks"))
    );
    let source = IndexSource::SpotBook {
        spot: SPOT,
        max_spread_bps: dec!(50),
        max_move_bps: None,
    };
    let mut e = ReferenceEngine::new(params(source)).unwrap();
    assert_eq!(
        e.update_index(sec(1), None, v.ex.router()).map(|u| u.value),
        Err(ReferenceError::Arithmetic("ticks"))
    );
}

#[test]
fn the_basis_clamp_holds() {
    let mut v = venue();
    let mut p = params(IndexSource::Fundamental);
    // A wide limit keeps a book far from the index valid.
    p.mark_max_spread_bps = dec!(10000);
    p.perp_max_basis = dec!(0.01);
    let mut e = ReferenceEngine::new(p).unwrap();
    e.list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
        .unwrap();
    v.rest(PERP, Side::Buy, 19_000, 10);
    v.rest(PERP, Side::Sell, 19_100, 10);
    let m = e.marks(sec(1), v.ex.router()).unwrap()[0];
    assert_eq!(m.value, dec!(101));
}

/// ADR 0035: the basis average of the futures has a half life of its own, and
/// the perpetual keeps that of the parameters. Without it both are the same.
#[test]
fn the_futures_follow_their_books_with_a_half_life_of_their_own() {
    let mut v = venue();
    for id in [FUT, PERP] {
        v.rest(id, Side::Buy, 10_040, 10);
        v.rest(id, Side::Sell, 10_060, 10);
    }
    let rule = |h, max, max_step| FuturesBasis {
        half_life: dur(h),
        max,
        max_step,
    };
    let wide = |h| rule(h, dec!(0.05), dec!(0.05));
    let marks = |r: Option<FuturesBasis>| {
        let mut p = params(IndexSource::Fundamental);
        p.half_life = dur(60);
        let mut e = ReferenceEngine::new(p).unwrap();
        if let Some(r) = r {
            e = e.with_futures_basis(r).unwrap();
        }
        e.list(&spec(FUT, InstrumentKind::Future), sec(0)).unwrap();
        e.list(&spec(PERP, InstrumentKind::Perpetual), sec(0))
            .unwrap();
        let m = e.marks(sec(1), v.ex.router()).unwrap();
        let of = |id| m.iter().find(|m| m.instrument == id).unwrap().value;
        (of(FUT), of(PERP))
    };
    let (future, perpetual) = marks(None);
    assert_eq!(future, perpetual);
    assert_eq!(marks(Some(wide(60))), (future, perpetual));
    // One half life later the mark is half way to the middle of the book.
    assert_eq!(marks(Some(wide(1))), (dec!(100.25), perpetual));
    // No further at one mark than the step, nor from the forward than the most.
    let step = rule(1, dec!(0.05), dec!(0.001));
    assert_eq!(marks(Some(step)), (dec!(100.1), perpetual));
    let most = rule(1, dec!(0.002), dec!(0.05));
    assert_eq!(marks(Some(most)), (dec!(100.2), perpetual));
    assert!(perpetual < dec!(100.01));
    for bad in [
        rule(0, dec!(1), dec!(1)),
        rule(1, dec!(0), dec!(1)),
        rule(1, dec!(1), dec!(0)),
    ] {
        let e = ReferenceEngine::new(params(IndexSource::Fundamental)).unwrap();
        assert_eq!(
            e.with_futures_basis(bad).err(),
            Some(ReferenceError::InvalidParam("futures basis"))
        );
    }
}

#[test]
fn a_half_life_too_short_for_the_software_exp_is_an_error_at_load() {
    let mut p = params(IndexSource::Fundamental);
    p.half_life = SimDuration::from_millis(1).unwrap();
    assert!(matches!(
        ReferenceEngine::new(p),
        Err(ReferenceError::Arithmetic("exp"))
    ));
}

#[test]
fn a_window_that_does_not_fit_delta_is_refused() {
    let mut p = params(IndexSource::Fundamental);
    p.fixing_interval = dur(2);
    let mut e = ReferenceEngine::new(p).unwrap();
    assert!(matches!(
        e.list(&spec(FUT, InstrumentKind::Future), sec(0)),
        Err(ReferenceError::InvalidParam(_))
    ));
}

// ── Option marks (XM2-10, ECON 6) ───────────────────────────────────────

fn future_at(id: InstrumentId, expiry: SimTime, window: u64) -> ValidatedSpec {
    dated(id, InstrumentKind::Future, expiry, window)
}

fn option_at(
    id: InstrumentId,
    strike: u64,
    right: OptionRight,
    expiry: SimTime,
    window: u64,
) -> ValidatedSpec {
    dated(id, InstrumentKind::Option { strike, right }, expiry, window)
}

fn dated(id: InstrumentId, kind: InstrumentKind, expiry: SimTime, window: u64) -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
        lot: dec!(0.001),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: Some(DatedTerms {
            expiry,
            listing_time: sec(0),
            settlement_window: dur(window),
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

/// A venue with one future book per spec, listed in order.
fn book_venue(specs: &[ValidatedSpec]) -> Venue {
    let (clock, _setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(1), false);
    for spec in specs {
        router
            .list(spec.clone(), Ticks(100_000), STPMode::None)
            .unwrap();
    }
    Venue {
        ex: Exchange::new(router, AdmitAll),
        seq: 0,
    }
}

const OPT: InstrumentId = InstrumentId(10);
const OPT_P: InstrumentId = InstrumentId(11);

fn find(marks: &[MarkEvent], id: InstrumentId) -> MarkEvent {
    *marks.iter().find(|m| m.instrument == id).unwrap()
}

/// The ECON 6.5 required case: `F' = -20`, `K' = -10`, `m/N = 1/2`. Branch 1
/// gives call 0 and put `5 * D`; branch 2 would wrongly give call `-5 * D`.
#[test]
fn the_branch_order_is_no_forward_before_certain() {
    let expiry = sec(1_000);
    let fut = future_at(InstrumentId(0), expiry, 4);
    let mut v = book_venue(std::slice::from_ref(&fut));
    let mut p = params(IndexSource::Fundamental);
    p.fixing_interval = dur(2);
    p.fut_max_basis = dec!(1000);
    p.mark_max_spread_bps = dec!(1000000);
    let mut e = ReferenceEngine::new(p).unwrap();
    e.list(&fut, sec(0)).unwrap();
    for (id, right) in [(OPT, OptionRight::Call), (OPT_P, OptionRight::Put)] {
        e.list(&option_at(id, 100, right, expiry, 4), sec(0))
            .unwrap();
    }
    // First of N = 2 samples: 210.
    e.update_index(sec(998), Some(dec!(210)), v.ex.router())
        .unwrap();
    e.fix(sec(998)).unwrap();
    e.update_index(sec(999), Some(dec!(10)), v.ex.router())
        .unwrap();
    // F_model = (210 + 10) / 2 = 110, and an impact mid of 80 gives mark 95.
    v.rest(InstrumentId(0), Side::Buy, 7_999, 10);
    v.rest(InstrumentId(0), Side::Sell, 8_001, 10);
    let marks = e.marks(sec(999), v.ex.router()).unwrap();
    assert_eq!(find(&marks, InstrumentId(0)).value, dec!(95));
    let call = find(&marks, OPT);
    let put = find(&marks, OPT_P);
    assert_eq!(call.forward.unwrap().rule, ForwardRule::SameExpiry);
    assert_eq!(
        (call.value, call.branch),
        (dec!(0), MarkBranch::OptionNoForward)
    );
    assert_eq!(
        (put.value, put.branch),
        (dec!(5), MarkBranch::OptionNoForward)
    );
}

#[test]
fn a_negative_open_strike_is_certainly_in_the_money() {
    let expiry = sec(1_000);
    let mut p = params(IndexSource::Fundamental);
    p.fixing_interval = dur(2);
    let mut e = ReferenceEngine::new(p).unwrap();
    let v = book_venue(&[]);
    for (id, right) in [(OPT, OptionRight::Call), (OPT_P, OptionRight::Put)] {
        e.list(&option_at(id, 10, right, expiry, 4), sec(0))
            .unwrap();
    }
    // K' = 2 * 10 - 100 = -80, and F_A = 100.
    e.update_index(sec(998), Some(dec!(100)), v.ex.router())
        .unwrap();
    e.fix(sec(998)).unwrap();
    let marks = e.marks(sec(999), v.ex.router()).unwrap();
    let (call, put) = (find(&marks, OPT), find(&marks, OPT_P));
    assert_eq!(
        (call.value, call.branch),
        (dec!(90), MarkBranch::OptionCertain)
    );
    assert_eq!(
        (put.value, put.branch),
        (dec!(0), MarkBranch::OptionCertain)
    );
}

#[test]
fn after_the_last_sample_the_mark_is_the_payoff_on_a_t() {
    let expiry = sec(1_000);
    let mut e = ReferenceEngine::new(params(IndexSource::Fundamental)).unwrap();
    let v = book_venue(&[]);
    e.list(&option_at(OPT, 100, OptionRight::Call, expiry, 2), sec(0))
        .unwrap();
    for (s, value) in [(999, dec!(104)), (1_000, dec!(106))] {
        e.update_index(sec(s), Some(value), v.ex.router()).unwrap();
        e.fix(sec(s)).unwrap();
    }
    let mark = e.marks(sec(1_000), v.ex.router()).unwrap()[0];
    assert_eq!(
        (mark.value, mark.branch),
        (dec!(5), MarkBranch::OptionSettled)
    );
    assert!(e.marks(sec(1_001), v.ex.router()).unwrap().is_empty());
}

/// `C - P = D * (F_A - K)` for every strike, up to the rounding of two marks.
#[test]
fn published_marks_satisfy_parity() {
    let expiry = sec(86_400 * 30);
    let mut p = params(IndexSource::Fundamental);
    p.r = dec!(0.04);
    let mut e = ReferenceEngine::new(p).unwrap();
    let v = book_venue(&[]);
    let t = sec(0);
    let strikes = [60_u64, 90, 100, 110, 180];
    for (n, strike) in strikes.iter().enumerate() {
        let n = u32::try_from(n).unwrap();
        for (i, right) in [OptionRight::Call, OptionRight::Put]
            .into_iter()
            .enumerate()
        {
            let id = InstrumentId(n * 2 + u32::try_from(i).unwrap());
            let seed = e
                .list(&option_at(id, *strike, right, expiry, 1_800), t)
                .unwrap()
                .unwrap();
            assert_eq!(seed.branch, MarkBranch::Seed);
            assert!(matches!(
                seed.forward.unwrap().rule,
                ForwardRule::Carry { excluded: 0 }
            ));
        }
    }
    let marks = e.marks(t, v.ex.router()).unwrap();
    let discount = (dec!(-0.04) * dec!(30) / dec!(365)).exp();
    for (n, strike) in strikes.iter().enumerate() {
        let n = u32::try_from(n).unwrap();
        let (call, put) = (
            find(&marks, InstrumentId(n * 2)),
            find(&marks, InstrumentId(n * 2 + 1)),
        );
        assert_eq!(call.branch, MarkBranch::OptionBlack76);
        let forward = call.forward.unwrap().value;
        let parity = discount * (forward - Decimal::from(*strike));
        assert!(
            ((call.value - put.value) - parity).abs() <= dec!(0.00001),
            "strike {strike}"
        );
    }
}

/// Rule 2: an option before the future interpolates from `(0, 0)` to the knot.
#[test]
fn an_expiry_before_a_listed_future_interpolates_the_carry() {
    let far = sec(1_000);
    let fut = future_at(InstrumentId(0), far, 2);
    let mut v = book_venue(std::slice::from_ref(&fut));
    let mut e = ReferenceEngine::new(params(IndexSource::Fundamental)).unwrap();
    e.list(&fut, sec(0)).unwrap();
    e.list(&option_at(OPT, 100, OptionRight::Call, sec(500), 2), sec(0))
        .unwrap();
    // Impact mid 110: half the step, so a future mark of 105.
    v.rest(InstrumentId(0), Side::Buy, 10_999, 10);
    v.rest(InstrumentId(0), Side::Sell, 11_001, 10);
    let marks = e.marks(sec(0), v.ex.router()).unwrap();
    assert_eq!(find(&marks, InstrumentId(0)).value, dec!(105));
    let forward = find(&marks, OPT).forward.unwrap();
    assert_eq!(
        forward.rule,
        ForwardRule::Interpolated {
            fallback_samples: 0,
            excluded: 0,
            t_last: far,
        }
    );
    // 100 * 1.05^(499.5 / 999.5).
    let want = dec!(100) * (dec!(1.05).ln() * dec!(499.5) / dec!(999.5)).exp();
    assert!(
        (forward.value - want).abs() < dec!(0.00001),
        "{}",
        forward.value
    );
}

/// The options of one mark event share the discount and the term of their
/// expiry, and a call and a put the kernel of their strike: each gets the
/// value it has alone on the venue, before and inside its window.
#[test]
fn a_mark_is_the_same_alone_and_with_the_rest_of_its_chain() {
    let mut chain = Vec::new();
    for (expiry, window) in [(500, 2), (500, 2), (900, 3), (4_000, 60)] {
        for strike in [90, 100, 110] {
            for right in [OptionRight::Call, OptionRight::Put] {
                let id = InstrumentId(10 + u32::try_from(chain.len()).unwrap());
                chain.push(option_at(id, strike, right, sec(expiry), window));
            }
        }
    }
    let marks_of = |specs: &[ValidatedSpec], t: u64| {
        let v = book_venue(&[]);
        let mut p = params(IndexSource::Fundamental);
        p.r = dec!(0.07);
        p.vol.beta = dec!(-0.2);
        let mut e = ReferenceEngine::new(p).unwrap();
        for spec in specs {
            e.list(spec, sec(0)).unwrap();
        }
        for s in 1..=t {
            e.update_index(sec(s), Some(dec!(101)), v.ex.router())
                .unwrap();
            e.fix(sec(s)).unwrap();
        }
        e.marks(sec(t), v.ex.router()).unwrap()
    };
    for t in [1, 499, 898] {
        let all = marks_of(&chain, t);
        assert!(all.len() >= 12, "{}", all.len());
        for m in &all {
            let own = chain.iter().find(|s| s.spec().id == m.instrument).unwrap();
            assert_eq!(marks_of(std::slice::from_ref(own), t), [*m]);
        }
    }
}

/// ECON 6.3 required tests. The later future `FAR` has its open-part forward
/// below zero: `(60 * 50.5 - 48 * 100) / 12 < 0`.
fn excluded_setup(with_near: bool) -> (Vec<MarkEvent>, MarkForward) {
    let t = 2_000;
    let far = future_at(InstrumentId(0), sec(t + 12), 60);
    let near = future_at(InstrumentId(1), sec(t + 10), 8);
    let mut specs = vec![far.clone()];
    if with_near {
        specs.push(near.clone());
    }
    let mut v = book_venue(&specs);
    let mut p = params(IndexSource::Fundamental);
    p.fut_max_basis = dec!(1000);
    let mut e = ReferenceEngine::new(p).unwrap();
    for spec in &specs {
        e.list(spec, sec(0)).unwrap();
    }
    e.list(
        &option_at(OPT, 100, OptionRight::Call, sec(t + 9), 3),
        sec(0),
    )
    .unwrap();
    for s in (t - 47)..=t {
        e.update_index(sec(s), Some(dec!(100)), v.ex.router())
            .unwrap();
        assert_eq!(e.fix(sec(s)).unwrap().len(), 1);
    }
    v.rest(InstrumentId(0), Side::Buy, 99, 10);
    v.rest(InstrumentId(0), Side::Sell, 101, 10);
    let marks = e.marks(sec(t), v.ex.router()).unwrap();
    let forward = find(&marks, OPT).forward.unwrap();
    (marks, forward)
}

#[test]
fn every_future_invalid_falls_back_to_rule_3() {
    let (marks, forward) = excluded_setup(false);
    assert_eq!(find(&marks, InstrumentId(0)).value, dec!(50.5));
    assert_eq!(forward.rule, ForwardRule::Carry { excluded: 1 });
    assert_eq!(forward.value, dec!(100));
}

#[test]
fn a_last_future_invalid_uses_the_earlier_knot_and_the_per_sample_fallback() {
    let (_, forward) = excluded_setup(true);
    // Option samples at tau 7, 8 and 9 s are past u_last = 6.5 s.
    assert_eq!(
        forward.rule,
        ForwardRule::Interpolated {
            fallback_samples: 3,
            excluded: 1,
            t_last: sec(2_010),
        }
    );
    assert_eq!(forward.value, dec!(100));
}

/// ECON 8.3: `tau_eff`, forward and final mark in canonical `Decimal`
/// serialization, compared in both CI jobs, across the branches.
#[test]
fn golden_marks() {
    let expiry = sec(86_400 * 30);
    let mut p = params(IndexSource::Fundamental);
    p.r = dec!(0.04);
    let v = book_venue(&[]);
    let mut e = ReferenceEngine::new(p).unwrap();
    // ATM, deep ITM, deep OTM, tau_eff close to 0, K' <= 0, and settled.
    let mut listed = Vec::new();
    for (n, (strike, right)) in [
        (100, OptionRight::Call),
        (100, OptionRight::Put),
        (40, OptionRight::Call),
        (400, OptionRight::Call),
    ]
    .into_iter()
    .enumerate()
    {
        let id = InstrumentId(u32::try_from(n).unwrap());
        e.list(&option_at(id, strike, right, expiry, 1_800), sec(0))
            .unwrap();
        listed.push(id);
    }
    let near = sec(10_000);
    let (close, certain, settled) = (InstrumentId(20), InstrumentId(21), InstrumentId(22));
    e.list(&option_at(close, 100, OptionRight::Call, near, 2), sec(0))
        .unwrap();
    e.list(&option_at(certain, 10, OptionRight::Call, near, 2), sec(0))
        .unwrap();
    e.list(
        &option_at(settled, 100, OptionRight::Put, sec(9_999), 1),
        sec(0),
    )
    .unwrap();
    let mut got = Vec::new();
    let t0 = e.fixings(expiry).unwrap().tau_eff(sec(0)).unwrap();
    got.push(format!("tau_eff {t0}"));
    for m in e.marks(sec(0), v.ex.router()).unwrap() {
        got.push(format!(
            "{} {} {:?} {}",
            m.instrument,
            m.value,
            m.branch,
            m.forward.unwrap().value
        ));
    }
    e.update_index(sec(9_999), Some(dec!(101.5)), v.ex.router())
        .unwrap();
    e.fix(sec(9_999)).unwrap();
    let close_tau = e.fixings(near).unwrap().tau_eff(sec(9_999)).unwrap();
    got.push(format!("tau_eff {close_tau}"));
    for m in e.marks(sec(9_999), v.ex.router()).unwrap() {
        if [close, certain, settled].contains(&m.instrument) {
            got.push(format!(
                "{} {} {:?} {}",
                m.instrument,
                m.value,
                m.branch,
                m.forward.unwrap().value
            ));
        }
    }
    assert_eq!(got, GOLDEN_MARKS);
}

/// ADR 0014 section 6 and section 7 (XM3-13): the scenario values of the
/// options of [`golden_marks`] on the default grids, bit for bit on both
/// targets. Each line is an option and its values at the 21 distinct
/// points `(x, v)` of both grids, ascending; the point `(0, 0)` is the
/// mark itself. The settled option and the certain one do not move with
/// `v`; the settled one moves with neither.
#[test]
fn golden_scenario_values() {
    use xynthex_core::scenario_margin::PmParams;
    let expiry = sec(86_400 * 30);
    let mut p = params(IndexSource::Fundamental);
    p.r = dec!(0.04);
    let v = book_venue(&[]);
    let mut e = ReferenceEngine::new(p).unwrap();
    for (n, (strike, right)) in [
        (100, OptionRight::Call),
        (100, OptionRight::Put),
        (40, OptionRight::Call),
        (400, OptionRight::Call),
    ]
    .into_iter()
    .enumerate()
    {
        let id = InstrumentId(u32::try_from(n).unwrap());
        e.list(&option_at(id, strike, right, expiry, 1_800), sec(0))
            .unwrap();
    }
    let near = sec(10_000);
    let (close, certain, settled) = (InstrumentId(20), InstrumentId(21), InstrumentId(22));
    e.list(&option_at(close, 100, OptionRight::Call, near, 2), sec(0))
        .unwrap();
    e.list(&option_at(certain, 10, OptionRight::Call, near, 2), sec(0))
        .unwrap();
    e.list(
        &option_at(settled, 100, OptionRight::Put, sec(9_999), 1),
        sec(0),
    )
    .unwrap();
    let points = PmParams::default().points();
    assert_eq!(points.len(), 21);
    let zero = points
        .iter()
        .position(|p| *p == (Decimal::ZERO, Decimal::ZERO))
        .unwrap();
    let line = |e: &ReferenceEngine, m: &MarkEvent| {
        let values = e.scenario_values(m, &points).unwrap();
        assert_eq!(values[zero], m.value, "(0, 0) is the mark");
        let values: Vec<String> = values.iter().map(ToString::to_string).collect();
        format!("{} {}", m.instrument, values.join(" "))
    };
    let mut got = Vec::new();
    for m in e.marks(sec(0), v.ex.router()).unwrap() {
        got.push(line(&e, &m));
    }
    e.update_index(sec(9_999), Some(dec!(101.5)), v.ex.router())
        .unwrap();
    e.fix(sec(9_999)).unwrap();
    for m in e.marks(sec(9_999), v.ex.router()).unwrap() {
        if [close, certain, settled].contains(&m.instrument) {
            got.push(line(&e, &m));
        }
    }
    assert_eq!(got, GOLDEN_SCENARIO_VALUES);
}

const GOLDEN_SCENARIO_VALUES: [&str; 10] = [
    "0 2.772650 4.662231 6.647379 4.593496 6.744622 8.913862 5.726964 7.957013 10.185215 7.008691 9.280771 11.545517 8.434335 10.712248 12.991708 9.996903 12.246781 14.520285 13.495146 15.602646 17.808970",
    "1 12.444525 14.334106 16.319254 9.265377 11.416503 13.585743 7.898848 10.128896 12.357099 6.680578 8.952658 11.217404 5.606224 7.884137 10.163598 4.668796 6.918673 9.192177 3.167044 5.274544 7.480868",
    "2 50.134961 50.197250 50.432103 55.132968 55.173511 55.353970 57.632409 57.665108 57.823140 60.132024 60.158399 60.296730 62.631758 62.653039 62.774088 65.131575 65.148751 65.254659 70.131359 70.142568 70.223628",
    "3 0.000011 0.003417 0.060341 0.000027 0.005886 0.087882 0.000041 0.007602 0.104932 0.000062 0.009722 0.124470 0.000092 0.012319 0.146738 0.000134 0.015475 0.171985 0.000272 0.023832 0.232458",
    "20 0.000000 0.000000 0.000000 0.000000 0.000054 0.001007 0.003154 0.021304 0.061531 0.426858 0.568930 0.711001 2.505087 2.525517 2.569223 5.001269 5.001382 5.002960 10.001268 10.001268 10.001268",
    "21 80.000126 80.000126 80.000126 85.000126 85.000126 85.000126 87.500126 87.500126 87.500126 90.000126 90.000126 90.000126 92.500126 92.500126 92.500126 95.000126 95.000126 95.000126 100.000126 100.000126 100.000126",
    "22 9.998732 9.998732 9.998732 4.998732 4.998786 4.999739 2.501886 2.520035 2.560260 0.425585 0.567655 0.709724 0.003819 0.024248 0.067951 0.000001 0.000114 0.001692 0.000000 0.000000 0.000000",
    "20 0 0 0 0 0 0 0 0 0 1.500000 1.500000 1.500000 4.037500 4.037500 4.037500 6.575000 6.575000 6.575000 11.650000 11.650000 11.650000",
    "21 81.350000 81.350000 81.350000 86.425000 86.425000 86.425000 88.962500 88.962500 88.962500 91.500000 91.500000 91.500000 94.037500 94.037500 94.037500 96.575000 96.575000 96.575000 101.650000 101.650000 101.650000",
    "22 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0",
];

const GOLDEN_MARKS: [&str; 12] = [
    "tau_eff 0.0821537449293693744480147322",
    "0 9.280771 OptionBlack76 100.329194",
    "1 8.952658 OptionBlack76 100.329194",
    "2 60.158399 OptionBlack76 100.329194",
    "3 0.009722 OptionBlack76 100.329194",
    "20 0.568930 OptionBlack76 100.001268",
    "21 90.000126 OptionBlack76 100.001268",
    "22 0.567655 OptionBlack76 100.001268",
    "tau_eff 0.0000000317097919837645865043",
    "20 1.500000 OptionBlack76 101.500000",
    "21 91.500000 OptionCertain 101.500000",
    "22 0 OptionSettled 101.5",
];

/// ECON 6.3 test (a) with five futures (XM3-08): every future past its
/// last sample (`m = 0`), so no knot is left and the expiry takes rule 3.
#[test]
fn five_futures_all_invalid_fall_back_to_rule_3() {
    let t = 100;
    let futures: Vec<ValidatedSpec> = (0..5_u32)
        .map(|k| future_at(InstrumentId(k), sec(t - 10 + 2 * u64::from(k)), 1))
        .collect();
    let v = book_venue(&futures);
    let mut e = ReferenceEngine::new(params(IndexSource::Fundamental)).unwrap();
    for f in &futures {
        e.list(f, sec(0)).unwrap();
    }
    e.list(
        &option_at(OPT, 100, OptionRight::Call, sec(t + 100), 2),
        sec(0),
    )
    .unwrap();
    for s in 1..=t {
        e.update_index(sec(s), Some(dec!(100)), v.ex.router())
            .unwrap();
        e.fix(sec(s)).unwrap();
    }
    let marks = e.marks(sec(t), v.ex.router()).unwrap();
    let forward = find(&marks, OPT).forward.unwrap();
    assert_eq!(forward.rule, ForwardRule::Carry { excluded: 0 });
    assert_eq!(e.forwards().len(), 1);
}

/// ECON 6.3 test (b) with five futures (XM3-08): the last listed future is
/// invalid (`F' <= 0`); `T_last` and `u_last` come from the valid knot with
/// the largest abscissa, and later samples take the per-sample fallback.
#[test]
fn five_futures_last_invalid_uses_the_last_valid_knot() {
    let t = 2_000;
    let far = future_at(InstrumentId(0), sec(t + 12), 60);
    // Valid knots at u = 2.5, 4.5, 5.5 and 6.5 s (no book: model marks);
    // the last one is the future at t + 10, after the option's expiry.
    let near: Vec<ValidatedSpec> = [(t + 3, 2), (t + 5, 2), (t + 6, 2), (t + 10, 8)]
        .into_iter()
        .zip(1_u32..)
        .map(|((e, w), id)| future_at(InstrumentId(id), sec(e), w))
        .collect();
    let mut specs = vec![far.clone()];
    specs.extend(near.iter().cloned());
    let mut v = book_venue(&specs);
    let mut p = params(IndexSource::Fundamental);
    p.fut_max_basis = dec!(1000);
    let mut e = ReferenceEngine::new(p).unwrap();
    for spec in &specs {
        e.list(spec, sec(0)).unwrap();
    }
    e.list(
        &option_at(OPT, 100, OptionRight::Call, sec(t + 9), 3),
        sec(0),
    )
    .unwrap();
    for s in (t - 47)..=t {
        e.update_index(sec(s), Some(dec!(100)), v.ex.router())
            .unwrap();
        e.fix(sec(s)).unwrap();
    }
    v.rest(InstrumentId(0), Side::Buy, 99, 10);
    v.rest(InstrumentId(0), Side::Sell, 101, 10);
    let marks = e.marks(sec(t), v.ex.router()).unwrap();
    let forward = find(&marks, OPT).forward.unwrap();
    // Option samples at tau 7, 8 and 9 s are past u_last = 6.5 s.
    assert_eq!(
        forward.rule,
        ForwardRule::Interpolated {
            fallback_samples: 3,
            excluded: 1,
            t_last: sec(t + 10),
        }
    );
}

mod book {
    //! The `book` vol source in the engine (ECON 6.6.7 tests 4, 6 to 9).
    use super::*;
    use xynthex_core::book_vol::{BookVolParams, Fallback, VolBranch, VolSource};
    use xynthex_kernels::b76::prices;

    const EXPIRY_S: u64 = 86_400 * 30;
    const STRIKES: [u64; 7] = [70, 80, 90, 100, 110, 120, 130];

    fn call_id(n: usize) -> InstrumentId {
        InstrumentId(2 * u32::try_from(n).unwrap())
    }
    fn put_id(n: usize) -> InstrumentId {
        InstrumentId(1 + 2 * u32::try_from(n).unwrap())
    }

    fn specs() -> Vec<ValidatedSpec> {
        let mut out = Vec::new();
        for (n, k) in STRIKES.iter().enumerate() {
            out.push(option_at(
                call_id(n),
                *k,
                OptionRight::Call,
                sec(EXPIRY_S),
                1_800,
            ));
            out.push(option_at(
                put_id(n),
                *k,
                OptionRight::Put,
                sec(EXPIRY_S),
                1_800,
            ));
        }
        out
    }

    /// A venue with the chain listed and the engine on `book`; `quote`
    /// rests a bid and an ask around the Black-76 price at `sigma` on the
    /// out of the money side of each strike it names.
    fn setup(sigma: Decimal, quoted: &[usize]) -> (Venue, ReferenceEngine) {
        let specs = specs();
        let mut v = book_venue(&specs);
        let mut p = params(IndexSource::Fundamental);
        p.vol_source = VolSource::Book(BookVolParams::default());
        let mut e = ReferenceEngine::new(p).unwrap();
        for s in &specs {
            e.list(s, sec(0)).unwrap();
        }
        let tau = Decimal::from(EXPIRY_S) / Decimal::from(31_536_000_u64);
        for n in quoted {
            let k = Decimal::from(STRIKES[*n]);
            let (c, put) = prices(dec!(100), k, sigma, tau).unwrap();
            let (id, price) = if k >= dec!(100) {
                (call_id(*n), c)
            } else {
                (put_id(*n), put)
            };
            // Ticks of 0.01 around the price, 1 % apart.
            let ticks = (price * dec!(100)).round();
            let half = (ticks * dec!(0.005)).round().max(Decimal::ONE);
            let to = |d: Decimal| u128::try_from(d).unwrap();
            v.rest(id, Side::Buy, to(ticks - half), 5);
            v.rest(id, Side::Sell, to(ticks + half), 5);
        }
        (v, e)
    }

    fn sigma_of(e: &ReferenceEngine, marks: &[MarkEvent], n: usize) -> Decimal {
        let _ = e;
        find(marks, call_id(n)).value
    }

    #[test]
    fn a_quoted_chain_is_marked_from_its_book() {
        let (v, mut e) = setup(dec!(0.5), &[0, 1, 2, 3, 4, 5, 6]);
        let marks = e.marks(sec(0), v.ex.router()).unwrap();
        let events = e.vol_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].branch, VolBranch::Book, "{:?}", events[0]);
        // The 70 put is worth about 2.5 ticks: its 2-tick spread is above 10 %
        // of the mid, so that book is not valid (ECON 6.6.1 item 2) and the
        // flat wing covers the strike.
        assert_eq!((events[0].observations, events[0].usable), (6, 6));
        // Parity holds strike by strike (ECON 6.6.7 test 8): r = 0, so
        // C - P = F_A - K.
        for (n, k) in STRIKES.iter().enumerate() {
            let c = find(&marks, call_id(n)).value;
            let p = find(&marks, put_id(n)).value;
            let gap = (c - p - (dec!(100) - Decimal::from(*k))).abs();
            assert!(gap <= dec!(0.0001), "K={k}: {c} - {p}");
        }
        // The fundamental surface would mark the 100 call at sigma 0.8;
        // the book at about 0.5.
        let tau = Decimal::from(EXPIRY_S) / Decimal::from(31_536_000_u64);
        let (at_half, _) = prices(dec!(100), dec!(100), dec!(0.5), tau).unwrap();
        let (at_base, _) = prices(dec!(100), dec!(100), dec!(0.8), tau).unwrap();
        let ours = sigma_of(&e, &marks, 3);
        assert!((ours - at_half).abs() < (ours - at_base).abs(), "{ours}");
    }

    #[test]
    fn too_few_strikes_or_one_side_fall_back() {
        // Two strikes only: below the quorum of 3.
        let (v, mut e) = setup(dec!(0.5), &[3, 4]);
        e.marks(sec(0), v.ex.router()).unwrap();
        assert_eq!(
            e.vol_events()[0].branch,
            VolBranch::Fallback(Fallback::Quorum)
        );
        // Three strikes all at or above F_A: none below, still Quorum.
        let (v, mut e) = setup(dec!(0.5), &[3, 4, 5]);
        e.marks(sec(0), v.ex.router()).unwrap();
        assert_eq!(
            e.vol_events()[0].branch,
            VolBranch::Fallback(Fallback::Quorum)
        );
    }

    #[test]
    fn an_invalid_book_leaves_no_observation() {
        let specs = specs();
        let mut v = book_venue(&specs);
        let mut p = params(IndexSource::Fundamental);
        p.vol_source = VolSource::Book(BookVolParams::default());
        let mut e = ReferenceEngine::new(p).unwrap();
        for s in &specs {
            e.list(s, sec(0)).unwrap();
        }
        // One side only on the 100 call; a 20 % spread on the 110 call.
        v.rest(call_id(3), Side::Buy, 900, 5);
        v.rest(call_id(4), Side::Buy, 500, 5);
        v.rest(call_id(4), Side::Sell, 600, 5);
        e.marks(sec(0), v.ex.router()).unwrap();
        let ev = e.vol_events()[0];
        assert_eq!((ev.observations, ev.usable), (0, 0));
        assert_eq!(ev.failures, [0, 0, 0]);
    }

    #[test]
    fn a_target_below_its_bounds_is_counted() {
        let specs = specs();
        let mut v = book_venue(&specs);
        let mut p = params(IndexSource::Fundamental);
        p.vol_source = VolSource::Book(BookVolParams::default());
        let mut e = ReferenceEngine::new(p).unwrap();
        for s in &specs {
            e.list(s, sec(0)).unwrap();
        }
        // The 130 call at 30.00 to 30.10: above its upper bound F' = 100?
        // No: below it, but at a mid of 30.05 the 70 put (upper bound 70)
        // is fine; quote the 130 call above F' instead: 100.10 to 100.20.
        v.rest(call_id(6), Side::Buy, 10_010, 5);
        v.rest(call_id(6), Side::Sell, 10_020, 5);
        e.marks(sec(0), v.ex.router()).unwrap();
        assert_eq!(e.vol_events()[0].failures, [1, 0, 0]);
    }

    /// A golden of the book marks: the published values of the run of
    /// `a_quoted_chain_is_marked_from_its_book`, compared in both CI jobs.
    #[test]
    fn golden_book_marks() {
        let (v, mut e) = setup(dec!(0.5), &[0, 1, 2, 3, 4, 5, 6]);
        let marks = e.marks(sec(0), v.ex.router()).unwrap();
        let text: Vec<String> = marks
            .iter()
            .map(|m| format!("{} {}", m.instrument.get(), m.value))
            .collect();
        println!("{text:?}");
        assert_eq!(text.join(";"), GOLDEN);
    }

    const GOLDEN: &str = "0 30.024993;1 0.024993;2 20.330000;3 0.330000;4 11.830000;5 1.830000;6 5.710000;7 5.710000;8 2.280000;9 12.280000;10 0.760000;11 20.760000;12 0.220000;13 30.220000";

    /// Two chains, 30 and 60 days: the far one quoted at a lower total
    /// variance fails the calendar check against the near one; with the
    /// near one below its quorum it is not a `T_p`, and the far one passes.
    #[test]
    fn the_calendar_check_and_the_previous_accepted_expiry() {
        let far_s = 2 * EXPIRY_S;
        let mut specs = specs();
        for (n, k) in STRIKES.iter().enumerate() {
            let base = 14 + 2 * u32::try_from(n).unwrap();
            specs.push(option_at(
                InstrumentId(base),
                *k,
                OptionRight::Call,
                sec(far_s),
                1_800,
            ));
            specs.push(option_at(
                InstrumentId(base + 1),
                *k,
                OptionRight::Put,
                sec(far_s),
                1_800,
            ));
        }
        let run = |near_quoted: &[usize]| {
            let mut v = book_venue(&specs);
            let mut p = params(IndexSource::Fundamental);
            p.vol_source = VolSource::Book(BookVolParams::default());
            let mut e = ReferenceEngine::new(p).unwrap();
            for s in &specs {
                e.list(s, sec(0)).unwrap();
            }
            let quote = |v: &mut Venue, first: u32, days: u64, sigma: Decimal, which: &[usize]| {
                let tau = Decimal::from(days) / Decimal::from(31_536_000_u64);
                for n in which {
                    let k = Decimal::from(STRIKES[*n]);
                    let (c, put) = prices(dec!(100), k, sigma, tau).unwrap();
                    let call = k >= dec!(100);
                    let id =
                        InstrumentId(first + 2 * u32::try_from(*n).unwrap() + u32::from(!call));
                    let price = if call { c } else { put };
                    let ticks = (price * dec!(100)).round();
                    let half = (ticks * dec!(0.005)).round().max(Decimal::ONE);
                    let to = |d: Decimal| u128::try_from(d).unwrap();
                    v.rest(id, Side::Buy, to(ticks - half), 5);
                    v.rest(id, Side::Sell, to(ticks + half), 5);
                }
            };
            quote(&mut v, 0, EXPIRY_S, dec!(0.5), near_quoted);
            quote(&mut v, 14, far_s, dec!(0.3), &[1, 2, 3, 4, 5]);
            e.marks(sec(0), v.ex.router()).unwrap();
            e.vol_events().iter().map(|e| e.branch).collect::<Vec<_>>()
        };
        let both = run(&[1, 2, 3, 4, 5]);
        assert_eq!(both[0], VolBranch::Book);
        assert!(
            matches!(both[1], VolBranch::Fallback(Fallback::Calendar(_))),
            "{both:?}"
        );
        let near_fails = run(&[3, 4]);
        assert_eq!(
            near_fails,
            [VolBranch::Fallback(Fallback::Quorum), VolBranch::Book]
        );
    }

    /// A venue and a `book` engine with parameters `p`, the chain listed.
    fn bare(p: BookVolParams) -> (Venue, ReferenceEngine) {
        let specs = specs();
        let v = book_venue(&specs);
        let mut params = params(IndexSource::Fundamental);
        params.vol_source = VolSource::Book(p);
        let mut e = ReferenceEngine::new(params).unwrap();
        for s in &specs {
            e.list(s, sec(0)).unwrap();
        }
        (v, e)
    }

    /// ECON 6.6.7 test 4: a top of book below `min_qty` on either side is
    /// not a valid book.
    #[test]
    fn a_size_below_min_qty_is_not_a_valid_book() {
        let (mut v, mut e) = bare(BookVolParams {
            min_qty: Lots(10),
            ..BookVolParams::default()
        });
        // The 110 call at 5.00 to 5.04, 5 lots a side: below 10.
        v.rest(call_id(4), Side::Buy, 500, 5);
        v.rest(call_id(4), Side::Sell, 504, 5);
        e.marks(sec(0), v.ex.router()).unwrap();
        assert_eq!(e.vol_events()[0].observations, 0);
        // With 10 lots on each side the same book is observed.
        v.rest(call_id(4), Side::Buy, 500, 5);
        v.rest(call_id(4), Side::Sell, 504, 5);
        e.marks(sec(1), v.ex.router()).unwrap();
        assert_eq!(e.vol_events()[0].observations, 1);
    }

    /// ECON 6.6.7 test 4: a target below its intrinsic value plus
    /// `min_time_value * F'` is a `Bounds` failure.
    #[test]
    fn a_target_below_the_time_value_floor_is_refused() {
        // A floor of 1 % of F' = 1.00: the 130 call at 0.50 is below it.
        let (mut v, mut e) = bare(BookVolParams {
            min_time_value: dec!(0.01),
            ..BookVolParams::default()
        });
        v.rest(call_id(6), Side::Buy, 49, 5);
        v.rest(call_id(6), Side::Sell, 51, 5);
        e.marks(sec(0), v.ex.router()).unwrap();
        let ev = e.vol_events()[0];
        assert_eq!((ev.observations, ev.failures), (0, [1, 0, 0]));
    }

    /// ECON 6.6.7 test 4: at `K = F_A` the call is the observed side.
    #[test]
    fn the_tie_at_the_forward_observes_the_call() {
        // F_A = 100 (r = q = 0): the 100 strike. Only its put is quoted:
        // not the observed side, no observation.
        let (mut v, mut e) = bare(BookVolParams::default());
        v.rest(put_id(3), Side::Buy, 900, 5);
        v.rest(put_id(3), Side::Sell, 906, 5);
        e.marks(sec(0), v.ex.router()).unwrap();
        assert_eq!(e.vol_events()[0].observations, 0);
        // Its call quoted: one observation.
        v.rest(call_id(3), Side::Buy, 900, 5);
        v.rest(call_id(3), Side::Sell, 906, 5);
        e.marks(sec(1), v.ex.router()).unwrap();
        assert_eq!(e.vol_events()[0].observations, 1);
    }
}
