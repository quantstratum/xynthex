//! The full listing at `t_0` (XM3-06): ids in the ECON 3.1 order, a seed
//! mark per instrument, symbols from the run calendar, and every book
//! tradable from `t_0 + 1 ns`.

use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::calendar::{Calendar, CalendarError, StrikeParams, days_from_civil};
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::Ledger;
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::listing::{GridListing, ListingPlanError, Template};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{
    IndexSource, MarkBranch, ReferenceEngine, ReferenceParams, VolSurface,
};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_core::venue::{Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, Lots, OptionRight, PublicationDecimals, Seq, SimDuration, SimTime, Ticks,
};

const MM: AccountId = AccountId(1);
const MS: u64 = 1_000_000;
const H: u64 = 3_600_000 * MS;
const DAY: u64 = 24 * H;

fn dur_s(s: u64) -> SimDuration {
    SimDuration(s * 1_000 * MS)
}

fn template(m: Decimal, lot: Decimal, fees: FeeSchedule) -> Template {
    Template {
        contract_size: m,
        tick: dec!(0.01),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        collar: Ticks(1_000),
        fees,
    }
}

fn linear() -> FeeSchedule {
    FeeSchedule {
        maker_bps: dec!(-1),
        taker_bps: dec!(5),
        basis: FeeBasis::Notional,
    }
}

fn grid(calendar: Calendar) -> GridListing {
    GridListing {
        calendar,
        strikes: StrikeParams::default(),
        second_weekly: true,
        window: SimDuration(30 * 60_000 * MS),
        near_at_start: false,
        window_starts: std::collections::BTreeMap::new(),
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        spot: template(Decimal::ONE, dec!(0.001), linear()),
        future: template(dec!(0.01), Decimal::ONE, linear()),
        perpetual: template(dec!(0.01), Decimal::ONE, linear()),
        option: template(
            dec!(0.1),
            Decimal::ONE,
            FeeSchedule {
                maker_bps: dec!(3),
                taker_bps: dec!(3),
                basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
            },
        ),
        cash_quantum: CashQuantum::MICRO,
    }
}

fn real() -> Calendar {
    Calendar::real(SimDuration(8 * H), SimDuration(H))
}

/// Lists at `t0` and returns the venue, the setter and the listing outputs.
fn list_at(
    g: GridListing,
    t0: SimTime,
    perp: InstrumentId,
) -> (Venue, xynthex_core::BookClockSetter, Vec<VenueOutput>) {
    let (clock, mut setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(306), false);
    let ledger = Ledger::new(CashQuantum::MICRO, &[MM], Vec::new()).unwrap();
    let gate = Gate::new(MarginParams::default(), None);
    let exchange = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    let refs = ReferenceEngine::new(ReferenceParams {
        decimals: PublicationDecimals::default(),
        source: IndexSource::Fundamental,
        initial_index: dec!(1000),
        index_interval: dur_s(1),
        mark_interval: dur_s(1),
        option_mark_interval: dur_s(1),
        fixing_interval: dur_s(1),
        r: dec!(0.04),
        q: Decimal::ZERO,
        mark_max_spread_bps: dec!(100),
        impact_qty: Lots(1),
        half_life: dur_s(300),
        fut_max_basis: dec!(0.05),
        perp_max_basis: dec!(0.03),
        vol: VolSurface {
            sigma_base: dec!(0.8),
            a: dec!(-0.1),
            c: dec!(0.5),
            f_min: dec!(0.5),
            f_max: dec!(3),
            tau_ref: dur_s(30 * 86_400),
            beta: Decimal::ZERO,
        },
        vol_source: xynthex_core::book_vol::VolSource::Fundamental,
    })
    .unwrap();
    let funding = FundingEngine::new(
        FundingParams {
            interval: dur_s(8 * 3_600),
            premium_interval: dur_s(60),
            impact_qty: Lots(1),
            r: dec!(0.04),
            q: Decimal::ZERO,
            c1: dec!(0.0005),
            cap: dec!(0.0075),
        },
        &[perp],
    )
    .unwrap();
    let mut v = Venue::new(
        exchange,
        refs,
        funding,
        MarginParams::default(),
        PublicationDecimals::default(),
        vec![MM],
    )
    .with_grid(g);
    let mut out = Vec::new();
    for (seq, input) in [
        VenueInput::Fundamental(dec!(1000)),
        VenueInput::Step(VenueStep::Index),
        VenueInput::Step(VenueStep::GridListing),
    ]
    .into_iter()
    .enumerate()
    {
        setter.set(t0).unwrap();
        let o = v.apply(Seq(seq as u64 + 1), t0, &input);
        assert!(!o.iter().any(VenueOutput::is_fatal), "{o:?}");
        out = o;
    }
    (v, setter, out)
}

fn day_ms(y: i64, m: u32, d: u32, ms_in_day: u64) -> SimTime {
    SimTime(u64::try_from(days_from_civil(y, m, d)).unwrap() * DAY + ms_in_day * MS)
}

#[test]
fn full_listing_ids_marks_and_symbols() {
    let t0 = day_ms(2027, 1, 1, 0);
    let (v, mut setter, out) = list_at(grid(real()), t0, InstrumentId(6));
    let router = v.exchange().exchange().router();
    // 1 spot + 5 futures + 1 perp + 8 chains x 40 strikes x 2.
    assert_eq!(router.len(), 647);
    let specs: Vec<_> = (0..647_u32)
        .map(|i| {
            v.exchange()
                .ledger()
                .instrument_spec(InstrumentId(i))
                .unwrap()
                .spec()
                .clone()
        })
        .collect();
    // ECON 3.1 order: spot, futures by expiry, perp, options by (expiry,
    // strike, call before put).
    assert_eq!(specs[0].kind, InstrumentKind::Spot);
    assert!(specs[1..6].iter().all(|s| s.kind == InstrumentKind::Future));
    assert_eq!(specs[6].kind, InstrumentKind::Perpetual);
    let fut: Vec<_> = specs[1..6].iter().map(|s| s.symbol.clone()).collect();
    assert_eq!(
        fut,
        [
            "XYZ-20270101",
            "XYZ-20270108",
            "XYZ-20270129",
            "XYZ-20270326",
            "XYZ-20270625"
        ]
    );
    let key = |s: &xynthex_types::InstrumentSpec| match s.kind {
        InstrumentKind::Option { strike, right } => {
            (s.dated.unwrap().expiry, strike, right == OptionRight::Put)
        }
        _ => unreachable!(),
    };
    let opts: Vec<_> = specs[7..].iter().map(key).collect();
    assert!(opts.windows(2).all(|w| w[0] < w[1]));
    let mut symbols: Vec<_> = specs.iter().map(|s| s.symbol.clone()).collect();
    symbols.sort();
    symbols.dedup();
    assert_eq!(symbols.len(), 647);
    // Every future's expiry is an option expiry.
    for f in &specs[1..6] {
        assert!(opts.iter().any(|o| o.0 == f.dated.unwrap().expiry));
    }
    // The 2027-01-29 chain: 28 days ahead, d = 25, centred on F_model.
    let jan29: Vec<u64> = specs[7..]
        .iter()
        .filter(|s| s.symbol.starts_with("XYZ-20270129-") && s.symbol.ends_with("-C"))
        .map(|s| key(s).1)
        .collect();
    assert_eq!(jan29.len(), 40);
    assert!(jan29.windows(2).all(|w| w[1] == w[0] + 25));
    // One seed mark per instrument, in id order.
    let seeds: Vec<InstrumentId> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Mark(m) if m.branch == MarkBranch::Seed => Some(m.instrument),
            _ => None,
        })
        .collect();
    assert_eq!(seeds, (0..647).map(InstrumentId).collect::<Vec<_>>());
    // The set is taped: one Listed output per instrument, each before its
    // seed mark.
    let listed: Vec<InstrumentId> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Listed(s, _, _) => Some(s.spec().id),
            _ => None,
        })
        .collect();
    assert_eq!(listed, (0..647).map(InstrumentId).collect::<Vec<_>>());
    for (i, o) in out.iter().enumerate() {
        if let VenueOutput::Mark(m) = o {
            assert!(
                matches!(&out[i - 1], VenueOutput::Listed(s, _, _) if s.spec().id == m.instrument)
            );
        }
    }
    // Tradable from t_0 + 1 ns: an option order rests.
    let mut v = v;
    let t1 = SimTime(t0.0 + 1);
    setter.set(t1).unwrap();
    let o = v.apply(
        Seq(10),
        t1,
        &VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: MM,
            cl_ord_id: ClOrdId(1),
            instrument: InstrumentId(646),
            side: Side::Sell,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(1_000_000),
                tif: Tif::Gtc,
            },
        }))),
    );
    assert!(
        o.iter()
            .any(|x| matches!(x, VenueOutput::Core(CoreOutput::Accepted { .. }))),
        "{o:?}"
    );
}

#[test]
fn start_just_before_an_expiry() {
    // 07:59: the 2027-01-01 date is not listed.
    let t0 = day_ms(2027, 1, 1, 7 * 3_600_000 + 59 * 60_000);
    let (v, _, _) = list_at(grid(real()), t0, InstrumentId(6));
    let first = v
        .exchange()
        .ledger()
        .instrument_spec(InstrumentId(1))
        .unwrap();
    assert_eq!(first.spec().symbol, "XYZ-20270108");
    assert_eq!(v.exchange().exchange().router().len(), 647);
}

#[test]
fn compressed_calendar_symbols_are_calendar_dates() {
    let t0 = SimTime(1_000_000 * MS);
    let cal = Calendar {
        day: dur_s(120),
        anchor_instant: t0,
        anchor_day: days_from_civil(2027, 12, 30),
        expiry_time_of_day: dur_s(40),
        min_listing_lead: dur_s(30),
    };
    let mut g = grid(cal);
    g.window = dur_s(30);
    // The default refresh interval is one calendar day (ECON 3.9).
    g.strikes.refresh_interval = Some(cal.day);
    g.validate(t0, dur_s(1), dur_s(1)).unwrap();
    let (v, _, _) = list_at(g, t0, InstrumentId(6));
    let specs: Vec<_> = (0..647_u32)
        .map(|i| {
            v.exchange()
                .ledger()
                .instrument_spec(InstrumentId(i))
                .unwrap()
                .spec()
                .clone()
        })
        .collect();
    assert_eq!(specs[1].symbol, "XYZ-20271231");
    let mut dates: Vec<String> = specs[1..6].iter().map(|s| s.symbol.clone()).collect();
    dates.dedup();
    assert_eq!(dates.len(), 5);
    // The expiry instant is on the compressed clock; the key is the date.
    let d = specs[1].dated.unwrap();
    assert_eq!(d.expiry, SimTime(t0.0 + 120_000 * MS + 40_000 * MS));
    assert_eq!(d.key().yyyymmdd(), "20271231");
}

#[test]
fn grid_validation_before_the_run() {
    let t0 = day_ms(2027, 1, 1, 0);
    let delta = dur_s(1);
    grid(real()).validate(t0, delta, delta).unwrap();
    let mut long = grid(real());
    long.window = SimDuration(2 * H);
    assert!(matches!(
        long.validate(t0, delta, delta),
        Err(ListingPlanError::Calendar(CalendarError::WindowTooLong(_)))
    ));
    let mut odd = grid(real());
    odd.strikes.count = 41;
    assert!(matches!(
        odd.validate(t0, delta, delta),
        Err(ListingPlanError::Calendar(CalendarError::Strikes(_)))
    ));
}

#[test]
fn listing_before_a_date_shared_by_three_rules() {
    // 2027-03-25 09:00: 2027-03-26 is weekly, monthly and quarterly.
    let t0 = day_ms(2027, 3, 25, 9 * 3_600_000);
    let (v, _, _) = list_at(grid(real()), t0, InstrumentId(6));
    let fut: Vec<String> = (1..6_u32)
        .map(|i| {
            v.exchange()
                .ledger()
                .instrument_spec(InstrumentId(i))
                .unwrap()
                .spec()
                .symbol
                .clone()
        })
        .collect();
    assert_eq!(
        fut,
        [
            "XYZ-20270326",
            "XYZ-20270402",
            "XYZ-20270430",
            "XYZ-20270625",
            "XYZ-20270924"
        ]
    );
}
