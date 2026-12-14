//! ECON 3.8 rolls (XM3-07): the worked examples, the invariants over 400
//! days of lifecycle alone, the stateful cascade against the stateless grid,
//! and the calendar equivalence of exit gate item 1.

use proptest::prelude::*;
use xynthex_core::calendar::{
    Calendar, Grid, Rule, days_from_civil, grid_at, initial_grid, yyyymmdd,
};
use xynthex_core::roll::{RollRecord, cascade, roll};
use xynthex_types::{SimDuration, SimTime};

const S: u64 = 1_000_000_000;
const H: u64 = 3_600 * S;
const DAY: u64 = 24 * H;

fn real() -> Calendar {
    Calendar::real(SimDuration(8 * H), SimDuration(H))
}

fn at(y: i64, m: u32, d: u32, ns: u64) -> SimTime {
    SimTime(u64::try_from(days_from_civil(y, m, d)).unwrap() * DAY + ns)
}

/// The grid just before the 08:00 settlement of a date: the cut-off one
/// nanosecond before it.
fn before(y: i64, m: u32, d: u32) -> Grid {
    grid_at(&real(), SimTime(at(y, m, d, 8 * H).0 - 1), true).unwrap()
}

fn ds(v: &Grid, rule: Rule, options: bool) -> Vec<String> {
    let side = if options { &v.options } else { &v.futures };
    side.iter()
        .filter(|o| o.rule == rule)
        .map(|o| yyyymmdd(o.day))
        .collect()
}

#[test]
fn example_a_a_wednesday_cascades_to_q() {
    let g = before(2027, 1, 13);
    let (rec, after) = roll(&real(), &g, true).unwrap();
    assert_eq!(yyyymmdd(rec.settled), "20270113");
    assert_eq!(rec.class, Rule::Daily);
    assert_eq!(rec.option.cascade, Rule::ALL.to_vec());
    assert_eq!(yyyymmdd(rec.option.day), "20270924");
    assert_eq!(rec.option.rule, Rule::Quarterly);
    assert!(rec.future.is_none());
    assert_eq!(ds(&after, Rule::Daily, true), ["20270114", "20270115"]);
    assert_eq!(ds(&after, Rule::Weekly, true), ["20270122", "20270129"]);
    assert_eq!(ds(&after, Rule::Monthly, true), ["20270226", "20270326"]);
    assert_eq!(ds(&after, Rule::Quarterly, true), ["20270625", "20270924"]);
}

#[test]
fn example_b_the_quarterly_roll() {
    let g = before(2027, 3, 26);
    let (rec, _) = roll(&real(), &g, true).unwrap();
    assert_eq!(rec.class, Rule::Quarterly);
    assert_eq!(rec.option.cascade, vec![Rule::Daily]);
    assert_eq!(yyyymmdd(rec.option.day), "20270328");
    assert_eq!(rec.option.rule, Rule::Daily);
    let f = rec.future.unwrap();
    assert_eq!(yyyymmdd(f.day), "20270409");
    assert_eq!(f.rule, Rule::Weekly);
    // The quarterly replacements were listed earlier: the chain on
    // 2027-01-13 (example A) and the future on 2027-02-12.
    let (rec, _) = roll(&real(), &before(2027, 2, 12), true).unwrap();
    let f = rec.future.unwrap();
    assert_eq!(
        (yyyymmdd(f.day), f.rule),
        ("20270924".to_owned(), Rule::Quarterly)
    );
    let (rec, _) = roll(&real(), &before(2027, 4, 14), true).unwrap();
    assert_eq!(yyyymmdd(rec.option.day), "20271231");
    let (rec, _) = roll(&real(), &before(2027, 5, 14), true).unwrap();
    assert_eq!(yyyymmdd(rec.future.unwrap().day), "20271231");
}

#[test]
fn example_c_a_monthly_future() {
    let g = before(2027, 1, 15);
    assert_eq!(ds(&g, Rule::Weekly, false), ["20270115", "20270122"]);
    let (rec, after) = roll(&real(), &g, true).unwrap();
    let f = rec.future.unwrap();
    assert_eq!(
        (yyyymmdd(f.day), f.rule),
        ("20270226".to_owned(), Rule::Monthly)
    );
    assert!(after.option_days().contains(&f.day));
}

/// Steps the lifecycle alone from `t0` for `days` calendar days and
/// returns the roll records, checking the invariants after every roll.
fn step(cal: &Calendar, t0: SimTime, days: i64, second: bool) -> Vec<RollRecord> {
    let mut g = initial_grid(cal, t0, second).unwrap();
    let end = cal.day_of(t0).unwrap() + days;
    let mut out = Vec::new();
    while g.option_days()[0] <= end {
        let settled = g.option_days()[0];
        let (rec, after) = roll(cal, &g, second).unwrap();
        assert_eq!(after.options.len(), 8);
        assert_eq!(after.futures.len(), if second { 5 } else { 4 });
        // The stateful cascade gives the stateless grid.
        let mut a = cascade(&g.options, &Rule::ALL, settled);
        let mut b = after.options.clone();
        a.sort_by_key(|o| o.day);
        b.sort_by_key(|o| o.day);
        assert_eq!(a, b, "options at {}", yyyymmdd(settled));
        if rec.future.is_some() {
            let rules = [Rule::Weekly, Rule::Monthly, Rule::Quarterly];
            let mut a = cascade(&g.futures, &rules, settled);
            let mut b = after.futures.clone();
            a.sort_by_key(|o| o.day);
            b.sort_by_key(|o| o.day);
            assert_eq!(a, b, "futures at {}", yyyymmdd(settled));
        }
        out.push(rec);
        g = after;
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn four_hundred_days_of_rolls(hour in 0_u64..(7 * 24), second in any::<bool>()) {
        let t0 = SimTime(at(2027, 1, 1, 0).0 + hour * H);
        let recs = step(&real(), t0, 400, second);
        prop_assert!(recs.len() >= 399);
        // A future settles exactly on the first weekly futures date: only
        // on Fridays.
        for r in &recs {
            prop_assert_eq!(r.future.is_some(), r.class != Rule::Daily);
        }
    }
}

/// The R-M3 calendar anchored on the calendar date of `n`.
fn compressed(n: i64, t0: SimTime) -> Calendar {
    Calendar {
        day: SimDuration(120 * S),
        anchor_instant: t0,
        anchor_day: n,
        expiry_time_of_day: SimDuration(40 * S),
        min_listing_lead: SimDuration(30 * S),
    }
}

type Seq = Vec<(String, Rule, Rule, Option<Rule>)>;

fn sequence(recs: &[RollRecord]) -> Seq {
    recs.iter()
        .map(|r| {
            (
                yyyymmdd(r.settled),
                r.class,
                r.option.rule,
                r.future.as_ref().map(|f| f.rule),
            )
        })
        .collect()
}

/// Exit gate item 1 (ECON 3.8 "calendar equivalence"): the lifecycle alone,
/// 92 calendar days from starts at 00:00, at `T(n) - min_listing_lead` and
/// 1 ms either side of it, on each of the seven weekdays, gives the same
/// rule sequence on the real calendar and on the R-M3 calendar.
#[test]
fn real_and_compressed_calendars_give_the_same_rule_sequence() {
    let ms = 1_000_000;
    let start = days_from_civil(2027, 12, 27);
    for k in 0..7 {
        let n = start + k;
        let real_day = SimTime(u64::try_from(n).unwrap() * DAY);
        let c0 = SimTime(1_000_000 * S);
        let cal = compressed(n, c0);
        for (real_off, comp_off) in [
            (0, 0),
            (7 * H - ms, 10 * S - ms),
            (7 * H, 10 * S),
            (7 * H + ms, 10 * S + ms),
        ] {
            let a = sequence(&step(&real(), SimTime(real_day.0 + real_off), 92, true));
            let b = sequence(&step(&cal, SimTime(c0.0 + comp_off), 92, true));
            assert!(!a.is_empty());
            assert_eq!(a, b, "{} offset {real_off}", yyyymmdd(n));
        }
    }
}

/// ECON 3.8 invariant: a run that starts late lists, from
/// `s_2 + min_listing_lead` on, what an earlier run has rolled into.
#[test]
fn a_late_start_joins_the_earlier_run() {
    let cal = real();
    let s1 = at(2027, 1, 1, 0);
    let s2 = SimTime(s1.0 + 10 * DAY + 5 * H);
    let mut g1 = initial_grid(&cal, s1, true).unwrap();
    let g2 = initial_grid(&cal, s2, true).unwrap();
    while cal.expiry(g1.option_days()[0]).unwrap().0 <= s2.0 + H {
        g1 = roll(&cal, &g1, true).unwrap().1;
    }
    assert_eq!(g1.option_days(), g2.option_days());
    assert_eq!(g1.future_days(), g2.future_days());
}
