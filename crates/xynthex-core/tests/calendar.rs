//! ECON 3.6, 3.7 and 3.9 fixtures and properties (XM3-06).

use proptest::prelude::*;
use rust_decimal_macros::dec;
use xynthex_core::calendar::{
    Calendar, CalendarError, Grid, Owned, Rule, StrikeParams, days_from_civil, grid_at,
    initial_grid, yyyymmdd,
};
use xynthex_types::{SimDuration, SimTime};

const H: u64 = 3_600_000_000_000;
const DAY: u64 = 24 * H;

fn real() -> Calendar {
    Calendar::real(SimDuration(8 * H), SimDuration(H))
}

fn at(y: i64, m: u32, d: u32, ns_in_day: u64) -> SimTime {
    SimTime(u64::try_from(days_from_civil(y, m, d)).unwrap() * DAY + ns_in_day)
}

fn dates(v: &[Owned]) -> Vec<(String, Rule)> {
    v.iter().map(|o| (yyyymmdd(o.day), o.rule)).collect()
}

fn ds(v: &[&str], r: Rule) -> Vec<(String, Rule)> {
    v.iter().map(|s| ((*s).to_owned(), r)).collect()
}

#[test]
fn example_start_of_day() {
    let g = initial_grid(&real(), at(2027, 1, 1, 0), true).unwrap();
    let mut want = ds(&["20270101", "20270102"], Rule::Daily);
    want.extend(ds(&["20270108", "20270115"], Rule::Weekly));
    want.extend(ds(&["20270129", "20270226"], Rule::Monthly));
    want.extend(ds(&["20270326", "20270625"], Rule::Quarterly));
    assert_eq!(dates(&g.options), want);
    let mut fut = ds(&["20270101", "20270108"], Rule::Weekly);
    fut.extend(ds(&["20270129"], Rule::Monthly));
    fut.extend(ds(&["20270326", "20270625"], Rule::Quarterly));
    assert_eq!(dates(&g.futures), fut);
}

#[test]
fn example_just_before_an_expiry() {
    let opts = |g: &Grid| {
        g.option_days()
            .into_iter()
            .map(yyyymmdd)
            .collect::<Vec<_>>()
    };
    let futs = |g: &Grid| {
        g.future_days()
            .into_iter()
            .map(yyyymmdd)
            .collect::<Vec<_>>()
    };
    let g = initial_grid(&real(), at(2027, 1, 1, 7 * H + 59 * 60_000_000_000), true).unwrap();
    assert_eq!(
        opts(&g),
        [
            "20270102", "20270103", "20270108", "20270115", "20270129", "20270226", "20270326",
            "20270625"
        ]
    );
    assert_eq!(
        futs(&g),
        ["20270108", "20270115", "20270129", "20270326", "20270625"]
    );
    // A cut-off equal to an expiry instant excludes it: 07:00 gives the same.
    let same = initial_grid(&real(), at(2027, 1, 1, 7 * H), true).unwrap();
    assert_eq!(same, g);
}

#[test]
fn example_one_date_three_futures_rules() {
    let g = initial_grid(&real(), at(2027, 3, 25, 9 * H), true).unwrap();
    let mut fut = ds(&["20270326", "20270402"], Rule::Weekly);
    fut.extend(ds(&["20270430"], Rule::Monthly));
    fut.extend(ds(&["20270625", "20270924"], Rule::Quarterly));
    assert_eq!(dates(&g.futures), fut);
}

#[test]
fn one_weekly_future_gives_four() {
    let g = initial_grid(&real(), at(2027, 1, 1, 0), false).unwrap();
    assert_eq!(g.futures.len(), 4);
}

fn check(g: &Grid, futures: usize) -> Result<(), TestCaseError> {
    let o = g.option_days();
    prop_assert_eq!(o.len(), 8);
    prop_assert!(o.windows(2).all(|w| w[0] < w[1]));
    let f = g.future_days();
    prop_assert_eq!(f.len(), futures);
    prop_assert!(f.windows(2).all(|w| w[0] < w[1]));
    prop_assert!(f.iter().all(|d| o.contains(d)));
    for r in Rule::ALL {
        prop_assert_eq!(g.options.iter().filter(|x| x.rule == r).count(), 2);
    }
    Ok(())
}

proptest! {
    #[test]
    fn grid_counts_over_start_hours(hour in 0_u64..(400 * 24), second in any::<bool>()) {
        let t0 = SimTime(at(2027, 1, 1, 0).0 + hour * H);
        check(&initial_grid(&real(), t0, second).unwrap(), if second { 5 } else { 4 })?;
    }
}

#[test]
fn grid_counts_around_the_cut_off() {
    let cal = real();
    for day in 0..400_u64 {
        let expiry = at(2027, 1, 1, 8 * H).0 + day * DAY;
        let cut = expiry - H;
        for t0 in [cut - 1_000_000, cut, cut + 1_000_000] {
            let g = initial_grid(&cal, SimTime(t0), true).unwrap();
            check(&g, 5).unwrap();
            let first = g.option_days()[0];
            assert!(cal.expiry(first).unwrap().0 > t0 + H);
        }
    }
}

#[test]
fn compressed_calendar_dates() {
    // The R-M3 calendar: 120 s days from 2027-12-30 at t_0.
    let t0 = SimTime(1_000_000_000_000);
    let cal = Calendar {
        day: SimDuration(120_000_000_000),
        anchor_instant: t0,
        anchor_day: days_from_civil(2027, 12, 30),
        expiry_time_of_day: SimDuration(40_000_000_000),
        min_listing_lead: SimDuration(30_000_000_000),
    };
    cal.validate_run(
        t0,
        SimDuration(30_000_000_000),
        SimDuration(1_000_000_000),
        SimDuration(1_000_000_000),
    )
    .unwrap();
    let g = initial_grid(&cal, t0, true).unwrap();
    let q: Vec<String> = g
        .options
        .iter()
        .filter(|o| o.rule == Rule::Quarterly)
        .map(|o| yyyymmdd(o.day))
        .collect();
    // 2027-12-31 is quarterly but one of the next two dailies, so `D`
    // owns it and `Q` extends (ECON 3.6).
    assert_eq!(q, ["20280331", "20280630"]);
    assert!(
        g.options
            .iter()
            .any(|o| yyyymmdd(o.day) == "20271231" && o.rule == Rule::Daily)
    );
    assert_eq!(
        Rule::class_of(days_from_civil(2027, 12, 31)),
        Rule::Quarterly
    );
    // Symbols take the calendar date: one per expiry, all distinct.
    let mut s: Vec<String> = g.option_days().into_iter().map(yyyymmdd).collect();
    s.dedup();
    assert_eq!(s.len(), 8);
    assert_eq!(
        cal.expiry(cal.anchor_day).unwrap(),
        SimTime(t0.0 + 40_000_000_000)
    );
}

#[test]
fn rejections() {
    let ms = 1_000_000;
    let w = SimDuration(30 * 60_000 * ms);
    let delta = SimDuration(1_000 * ms);
    let base = real();
    let t0 = at(2027, 1, 1, 0);
    let bad = |c: Calendar| {
        c.validate_run(t0, w, delta, SimDuration(1_000_000_000))
            .unwrap_err()
    };
    assert_eq!(
        bad(Calendar {
            day: SimDuration(DAY + 1),
            ..base
        }),
        CalendarError::NotWholeMs("calendar.day")
    );
    assert_eq!(
        bad(Calendar {
            anchor_instant: SimTime(1),
            day: SimDuration(120_000 * ms),
            ..base
        }),
        CalendarError::NotWholeMs("calendar.anchor_instant")
    );
    assert_eq!(
        bad(Calendar {
            expiry_time_of_day: SimDuration(1),
            ..base
        }),
        CalendarError::NotWholeMs("expiry_time_of_day")
    );
    assert_eq!(
        bad(Calendar {
            min_listing_lead: SimDuration(1),
            ..base
        }),
        CalendarError::NotWholeMs("min_listing_lead")
    );
    assert_eq!(
        bad(Calendar {
            day: SimDuration(0),
            ..base
        }),
        CalendarError::ZeroDay
    );
    assert_eq!(
        bad(Calendar {
            expiry_time_of_day: SimDuration(DAY),
            ..base
        }),
        CalendarError::TimeOfDay
    );
    assert_eq!(
        bad(Calendar {
            anchor_day: 1,
            ..base
        }),
        CalendarError::RealDayAnchor
    );
    let late = Calendar {
        day: SimDuration(120_000 * ms),
        anchor_instant: SimTime(t0.0 + DAY),
        anchor_day: 0,
        expiry_time_of_day: SimDuration(40_000 * ms),
        min_listing_lead: SimDuration(30_000 * ms),
    };
    assert_eq!(
        late.validate_run(
            t0,
            SimDuration(30_000 * ms),
            delta,
            SimDuration(1_000_000_000)
        )
        .unwrap_err(),
        CalendarError::StartBeforeAnchor
    );
    assert_eq!(
        bad(Calendar {
            min_listing_lead: SimDuration(60_000 * ms),
            ..base
        }),
        CalendarError::WindowTooLong("min_listing_lead")
    );
    let short = Calendar {
        day: SimDuration(60_000 * ms),
        anchor_instant: t0,
        anchor_day: 0,
        expiry_time_of_day: SimDuration(0),
        min_listing_lead: SimDuration(10 * 60_000 * ms),
    };
    assert_eq!(
        short
            .validate_run(
                t0,
                SimDuration(3 * 60_000 * ms),
                delta,
                SimDuration(1_000_000_000)
            )
            .unwrap_err(),
        CalendarError::WindowTooLong("2 * calendar.day")
    );
    assert_eq!(
        // 28 min is a multiple of 7 min, which does not divide a day.
        base.validate_run(
            t0,
            SimDuration(28 * 60_000 * ms),
            SimDuration(7 * 60_000 * ms),
            SimDuration(1_000_000_000)
        )
        .unwrap_err(),
        CalendarError::Alignment
    );
    let far = Calendar {
        anchor_day: 2_932_897,
        ..short
    };
    assert_eq!(far.validate().unwrap_err(), CalendarError::OutOfRange);
    // A grid reaching year 10000 halts.
    let end = Calendar {
        anchor_day: 2_932_890,
        ..short
    };
    assert_eq!(
        grid_at(&end, t0, true).unwrap_err(),
        CalendarError::OutOfRange
    );
}

/// ECON 3.7: the spacing snaps `S_0 * bps / 10 000` to the nearest round
/// step in ratio, so a chain listed at any `S_0` (a continued run's
/// carried index) has round strikes; `S_0 = 1000` keeps 10, 25 and 50.
#[test]
fn the_spacing_snaps_to_a_round_step() {
    use xynthex_core::calendar::nice_spacing;
    for (raw, step) in [
        (dec!(0.4), 1),
        (dec!(1), 1),
        (dec!(1.41), 1),
        (dec!(1.42), 2),
        (dec!(2.5), 2),
        (dec!(3.17), 5),
        (dec!(10), 10),
        (dec!(10.5), 10),
        (dec!(11), 10),
        (dec!(14.14), 10),
        (dec!(14.15), 20),
        (dec!(15), 20),
        (dec!(22.36), 20),
        (dec!(22.37), 25),
        (dec!(26.25), 25),
        (dec!(27.5), 25),
        (dec!(35.35), 25),
        (dec!(35.36), 50),
        (dec!(37.5), 50),
        (dec!(55), 50),
        (dec!(75), 100),
        (dec!(240), 250),
        (dec!(1000), 1000),
    ] {
        assert_eq!(nice_spacing(raw), Some(step), "{raw}");
    }
    assert_eq!(nice_spacing(dec!(1e27)), None, "overflows");
    let at = |s0| StrikeParams {
        s0,
        ..StrikeParams::default()
    };
    let steps = |p: &StrikeParams| [7, 8, 36].map(|days| p.spacing(days).unwrap());
    assert_eq!(steps(&at(dec!(1000))), [10, 25, 50]);
    // An index of 1,100 used to give 11, 28 and 55.
    assert_eq!(steps(&at(dec!(1100))), [10, 25, 50]);
    assert_eq!(steps(&at(dec!(1500))), [20, 50, 100]);
    assert_eq!(steps(&at(dec!(1050.3))), [10, 25, 50]);
    assert_eq!(steps(&at(dec!(100))), [1, 2, 5]);
    // The chain QA saw at step 11 (836 ... 1265) lists round strikes.
    let g = at(dec!(1100)).listing_grid(dec!(1050), 10).unwrap();
    assert_eq!((g[0], g[39], g.len()), (860, 1250, 40));
    assert!(g.iter().all(|k| k % 10 == 0));
}

#[test]
fn strike_examples() {
    let p = StrikeParams::default();
    p.validate().unwrap();
    assert_eq!(p.spacing(7).unwrap(), 10);
    assert_eq!(p.spacing(8).unwrap(), 25);
    assert_eq!(p.spacing(35).unwrap(), 25);
    assert_eq!(p.spacing(36).unwrap(), 50);
    let g = p.listing_grid(dec!(1000), 10).unwrap();
    assert_eq!((g[0], g[39], g.len()), (810, 1200, 40));
    assert_eq!(g.iter().filter(|k| **k <= 1000).count(), 20);
    let g = p.listing_grid(dec!(999.999999), 10).unwrap();
    assert_eq!((g[0], g[39]), (800, 1190));
    let g = p.listing_grid(dec!(870), 50).unwrap();
    assert_eq!((g[0], g[39]), (50, 2000));
    let g = p.listing_grid(dec!(1003.10), 25).unwrap();
    assert_eq!((g[0], g[39]), (525, 1500));
}

#[test]
fn strike_rejections() {
    let bad = |p: StrikeParams| p.validate().unwrap_err();
    let p = StrikeParams::default;
    assert!(matches!(
        bad(StrikeParams { count: 3, ..p() }),
        CalendarError::Strikes(_)
    ));
    assert!(matches!(
        bad(StrikeParams { count: 0, ..p() }),
        CalendarError::Strikes(_)
    ));
    assert!(matches!(
        bad(StrikeParams {
            spacing_bps: vec![100, 250],
            ..p()
        }),
        CalendarError::Strikes(_)
    ));
    assert!(matches!(
        bad(StrikeParams {
            spacing_days: vec![35, 7],
            ..p()
        }),
        CalendarError::Strikes(_)
    ));
    assert!(matches!(
        bad(StrikeParams {
            spacing_bps: vec![0, 250, 500],
            ..p()
        }),
        CalendarError::Strikes(_)
    ));
    assert!(matches!(
        bad(StrikeParams { s0: dec!(0), ..p() }),
        CalendarError::Strikes(_)
    ));
    assert!(p().listing_grid(dec!(1e20), 10).is_err());
    let cal = real();
    p().validate_with(&cal).unwrap();
    StrikeParams {
        refresh_interval: None,
        ..p()
    }
    .validate_with(&cal)
    .unwrap();
    StrikeParams {
        refresh_interval: Some(SimDuration(H)),
        ..p()
    }
    .validate_with(&cal)
    .unwrap();
    for bad in [0, 1, 7 * H] {
        assert!(matches!(
            StrikeParams {
                refresh_interval: Some(SimDuration(bad)),
                ..p()
            }
            .validate_with(&cal),
            Err(CalendarError::Strikes(_))
        ));
    }
}

proptest! {
    #[test]
    fn listing_grid_is_n_positive_multiples(c in 0_u64..10_000_000, d in 1_u64..5_000, half in 1_u32..50) {
        let p = StrikeParams { count: 2 * half, ..StrikeParams::default() };
        let g = p.listing_grid(rust_decimal::Decimal::from(c), d).unwrap();
        prop_assert_eq!(g.len(), (2 * half) as usize);
        prop_assert!(g.iter().all(|k| *k > 0 && k % d == 0));
        prop_assert!(g.windows(2).all(|w| w[1] == w[0] + d));
    }
}

#[test]
fn shared_month_end_gives_five_futures() {
    // 2026-01-27 07:30: 30 Jan is the first weekly and the month end. The
    // X-M2 grid listed it once and gave 3 futures; the rule of ECON 3.6
    // lets `M` and `Q` extend, so there are 5.
    let t0 = SimTime(1_769_499_000_000_000_000);
    let g = initial_grid(&real(), t0, true).unwrap();
    let o: Vec<String> = g.option_days().into_iter().map(yyyymmdd).collect();
    assert_eq!(
        o,
        [
            "20260128", "20260129", "20260130", "20260206", "20260227", "20260327", "20260626",
            "20260925"
        ]
    );
    let f: Vec<String> = g.future_days().into_iter().map(yyyymmdd).collect();
    assert_eq!(
        f,
        ["20260130", "20260206", "20260227", "20260327", "20260626"]
    );
}
