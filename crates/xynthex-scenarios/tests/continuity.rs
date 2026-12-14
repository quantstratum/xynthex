//! Soft continuity on the scenario (XM9-M1a): a continued start is on the
//! schedule grid, so option marks are published and the options maker
//! quotes in the continued run, after a stop at an instant off the whole
//! second and after an expiry skip; a listed expiry, not any 08:00, moves
//! the start; the strike chain is centred and scaled on the carried index.

use std::path::{Path, PathBuf};

use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{RFullConfig, fresh_venue, initial_listing, run_with_mode};
use xynthex_scenarios::serve::{
    AFTER_EXPIRY, CARRY_FILE, Carry, Continued, ServeConfig, continue_from_carry, parse_config,
    scenario_identity,
};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{Decimal, SimDuration, SimTime};

const SEC: u64 = 1_000_000_000;
const MIN: u64 = 60 * SEC;

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("continuity-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `seconds` preset of `length` seconds asking to continue from the
/// carry in `runs`, light enough to run in a test.
fn config(runs: &Path, length: u64) -> ServeConfig {
    let mut cfg = parse_config(&format!(
        r#"{{ "run_dir": "{}", "speed": "1", "runs_dir": "{}", "continue": true,
  "scenario": {{ "preset": "seconds", "seed": 7, "length": {length} }},
  "gateway": {{ "secrets": {{ "100": "s3cr3t" }} }} }}"#,
        runs.join("run").display(),
        runs.display()
    ))
    .unwrap();
    let s = &mut cfg.scenario;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    cfg
}

fn write_carry(runs: &Path, cfg: &ServeConfig, t: SimTime, index: Decimal) -> Carry {
    let carry = Carry {
        t,
        index,
        fundamental: index,
        preset: "seconds".to_owned(),
        identity: scenario_identity("seconds", &cfg.scenario),
    };
    carry.write(&runs.join(CARRY_FILE)).unwrap();
    carry
}

/// The next day's expiry instant after the preset's start.
fn next_day_expiry(s: &RFullConfig) -> SimTime {
    let cal = s.calendar;
    cal.expiry(cal.day_of(s.start).unwrap() + 1).unwrap()
}

/// A run that ended at an instant off the whole second (an operator stop)
/// hands on a start rounded up to the schedule grid: the continued run
/// starts at the carried index, publishes option marks and the options
/// maker quotes.
#[test]
fn a_continued_run_after_an_off_grid_stop_quotes_options() {
    let runs = runs_dir("off-grid");
    let first = config(&runs, 5);
    let live = run_with_mode(&first.scenario, &mut Afap, false);
    assert!(live.requotes > 0, "the first run quotes options");
    let final_t = live.results.as_ref().and_then(|r| r.final_t).unwrap();
    // As after a stop 0.4 s past the last whole second.
    let stopped = SimTime(final_t.0 + 400_000_000);
    let index = live.venue.references().index();
    let carry = write_carry(&runs, &first, stopped, index);

    let mut second = config(&runs, 5);
    let (continued, warnings) = continue_from_carry(&mut second);
    assert!(warnings.is_empty(), "{warnings:?}");
    let start = second.scenario.start;
    assert_eq!(continued, Continued::Carried(carry, start));
    let grid = second.scenario.schedule_grid();
    assert_eq!(grid, SimDuration(MIN), "the premium sample's minute");
    assert_eq!(start.0 % grid.0, 0);
    assert!(start > stopped && start.0 - stopped.0 < grid.0);
    // Its first published index is the first run's last.
    assert_eq!(second.scenario.fundamental.s0, index);
    assert_eq!(fresh_venue(&second.scenario).0.references().index(), index);
    let live = run_with_mode(&second.scenario, &mut Afap, false);
    assert!(live.requotes > 0, "the continued run quotes options");
}

/// A run whose listing holds an expiry before its end starts after that
/// expiry, on the grid, and its options are marked and quoted.
#[test]
fn a_run_after_an_expiry_skip_quotes_options() {
    let runs = runs_dir("expiry");
    let probe = config(&runs, 7200);
    let expiry = next_day_expiry(&probe.scenario);
    // 90 minutes before the expiry, past the hour of listing lead, a two
    // hour run would list it and reach it.
    let carried = SimTime(expiry.0 - 90 * MIN + 400_000_000);
    let carry = write_carry(&runs, &probe, carried, Decimal::new(10_123, 1));
    let mut cfg = config(&runs, 7200);
    let (continued, _) = continue_from_carry(&mut cfg);
    let start = SimTime(expiry.0 + MIN);
    const { assert!(AFTER_EXPIRY.0 < MIN) };
    assert_eq!(continued, Continued::AfterExpiry(carry, start));
    assert_eq!(cfg.scenario.start, start);
    assert!(cfg.scenario.validate_serve().is_ok());
    // A shorter run from that start is enough to see the options quoted.
    cfg.scenario.measured = SimDuration(5 * SEC);
    let live = run_with_mode(&cfg.scenario, &mut Afap, false);
    assert!(live.requotes > 0, "the run after the skip quotes options");
}

/// Only a listed expiry moves the start: a 20 minute run carried to ten
/// minutes before 08:00 lists the next day's expiry and runs through.
#[test]
fn an_unlisted_expiry_does_not_move_the_start() {
    let runs = runs_dir("unlisted");
    let probe = config(&runs, 1200);
    let expiry = next_day_expiry(&probe.scenario);
    let carried = SimTime(expiry.0 - 10 * MIN);
    let carry = write_carry(&runs, &probe, carried, Decimal::ONE_THOUSAND);
    let mut cfg = config(&runs, 1200);
    assert_eq!(
        continue_from_carry(&mut cfg).0,
        Continued::Carried(carry, carried)
    );
    assert!(cfg.scenario.end() > expiry);
}

/// A start off the mark grid is refused, so a bad start falls back loudly
/// instead of running without option marks.
#[test]
fn a_start_off_the_mark_grid_is_refused() {
    let mut s = RFullConfig::seconds(7, 60);
    assert!(s.validate().is_ok());
    s.start = SimTime(s.start.0 + 1_000_000);
    assert_eq!(s.validate(), Err("start: off the mark grid"));
}

/// The listed strikes bracket the carried index, and the chain keeps its
/// width relative to it (`strikes.s0` follows the index).
#[test]
fn the_strikes_are_centred_on_the_carried_index() {
    let runs = runs_dir("strikes");
    // The preset's full chain.
    let full = RFullConfig::seconds(7, 60).strikes;
    let mut base = config(&runs, 60);
    base.scenario.strikes = full.clone();
    let index = Decimal::from(1500);
    write_carry(&runs, &base, base.scenario.start, index);
    let mut cfg = config(&runs, 60);
    cfg.scenario.strikes = full;
    assert!(matches!(
        continue_from_carry(&mut cfg).0,
        Continued::Carried(..)
    ));
    assert_eq!(cfg.scenario.strikes.s0, index);
    let span = |s: &RFullConfig| {
        let strikes: Vec<u64> = initial_listing(s)
            .iter()
            .filter_map(|(v, _)| match v.spec().kind {
                InstrumentKind::Option { strike, .. } => Some(strike),
                _ => None,
            })
            .collect();
        (
            *strikes.iter().min().unwrap(),
            *strikes.iter().max().unwrap(),
        )
    };
    let (lo0, hi0) = span(&base.scenario);
    let (lo, hi) = span(&cfg.scenario);
    // The base chain brackets 1,000 and the continued one 1,500, in the
    // same units: the ratio of the centres is the ratio of the values.
    let mid = |lo: u64, hi: u64| (lo + hi) as f64 / 2.0;
    let ratio = mid(lo, hi) / mid(lo0, hi0);
    assert!((ratio - 1.5).abs() < 0.05, "centre ratio {ratio}");
    assert!(lo as f64 / mid(lo0, hi0) < 1.5 && hi as f64 / mid(lo0, hi0) > 1.5);
    // The relative width is kept.
    let width = |lo: u64, hi: u64| (hi - lo) as f64 / mid(lo, hi);
    let (w0, w) = (width(lo0, hi0), width(lo, hi));
    assert!((w / w0 - 1.0).abs() < 0.05, "width {w} against {w0}");
}
