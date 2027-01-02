//! Soft continuity on the scenario (XM9-M1a): a continued start is on the
//! schedule grid, so option marks are published and the options maker
//! quotes in the continued run, after a stop at an instant off the whole
//! second and after an expiry skip; a listed expiry, not any 08:00, moves
//! the start; the strike chain is centred and scaled on the carried index.
//! A funding instant on a run boundary is paid once (QA item 58).

use std::path::{Path, PathBuf};

use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{
    HostOptions, RFullConfig, RFullRun, fresh_venue, initial_listing, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_FAIR, fingerprint_input, replay_any, resim, write_rfull_run,
};
use xynthex_scenarios::serve::{
    AFTER_EXPIRY, CARRY_FILE, Carry, Continued, ServeConfig, continue_from_carry, parse_config,
    run_funding, scenario_identity,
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
        windows: None,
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

/// A run that does not roll (any preset but `seconds` and `short`, ADR
/// 0025) whose listing holds an expiry before its end starts after that
/// expiry, on the grid, and its options are marked and quoted. The
/// presets that roll keep the carried start (`tests/run_expiries.rs`).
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
    cfg.scenario.allow_roll = false;
    // As the presets that do not roll: no taker profile nor market maker of
    // several books, and so no transient impact (recorded beside the population's desks).
    // A maker with a weight of the fair price and the basis rule of the futures
    // need the roll too (ADR 0035).
    cfg.scenario.market = Some(xynthex_scenarios::rfull::MarketProfile::LAYERED);
    cfg.scenario.futures_basis = None;
    cfg.scenario.takers = None;
    cfg.scenario.desks = Vec::new();
    cfg.scenario.feedback = xynthex_driver::fundamental::Feedback::Exogenous;
    cfg.scenario.impact_half_life = None;
    cfg.scenario.impact_level_cap = None;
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

/// Without the roll only a listed expiry moves the start: a 20 minute run
/// carried to ten minutes before 08:00 lists the next day's expiry and
/// runs through. With the roll (ADR 0025) the start never moves.
#[test]
fn an_unlisted_expiry_does_not_move_the_start() {
    let runs = runs_dir("unlisted");
    let probe = config(&runs, 1200);
    let expiry = next_day_expiry(&probe.scenario);
    let carried = SimTime(expiry.0 - 10 * MIN);
    let carry = write_carry(&runs, &probe, carried, Decimal::ONE_THOUSAND);
    let mut cfg = config(&runs, 1200);
    cfg.scenario.allow_roll = false;
    // As the presets that do not roll: no taker profile nor market maker of
    // several books, and so no transient impact (recorded beside the population's desks).
    // A maker with a weight of the fair price and the basis rule of the futures
    // need the roll too (ADR 0035).
    cfg.scenario.market = Some(xynthex_scenarios::rfull::MarketProfile::LAYERED);
    cfg.scenario.futures_basis = None;
    cfg.scenario.takers = None;
    cfg.scenario.desks = Vec::new();
    cfg.scenario.feedback = xynthex_driver::fundamental::Feedback::Exogenous;
    cfg.scenario.impact_half_life = None;
    cfg.scenario.impact_level_cap = None;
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
/// width relative to it (`strikes.s0` follows the index) up to the snap
/// of its spacing to a round step (ECON 3.7): within a factor of
/// `sqrt(2)`. At 1,500 the steps are 20, 50 and 100 (10, 25 and 50 at
/// 1,000), so each chain is 4/3 as wide relatively.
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
    // Each expiry's chain: its lowest and highest strike, nearest expiry
    // first.
    let chains = |s: &RFullConfig| {
        let mut by: std::collections::BTreeMap<SimTime, (u64, u64)> =
            std::collections::BTreeMap::new();
        for (v, _) in initial_listing(s) {
            if let (InstrumentKind::Option { strike, .. }, Some(d)) =
                (v.spec().kind, v.spec().dated)
            {
                let e = by.entry(d.expiry).or_insert((strike, strike));
                e.0 = e.0.min(strike);
                e.1 = e.1.max(strike);
            }
        }
        by.into_values().collect::<Vec<_>>()
    };
    let (base_chains, chains) = (chains(&base.scenario), chains(&cfg.scenario));
    assert_eq!(base_chains.len(), chains.len());
    // The nearest chain brackets 1,000 in the base run and 1,500 in the
    // continued one: the ratio of the centres is the ratio of the values.
    // (A wide chain is cut at its lowest positive strike, so its centre
    // says nothing.)
    let mid = |(lo, hi): (u64, u64)| (lo + hi) as f64 / 2.0;
    let ratio = mid(chains[0]) / mid(base_chains[0]);
    assert!((ratio - 1.5).abs() < 0.05, "centre ratio {ratio}");
    assert!(chains[0].0 < 1500 && chains[0].1 > 1500, "{:?}", chains[0]);
    // Each chain keeps its spacing relative to the value, up to the round
    // step: `d / S_0` within a factor of `sqrt(2)`.
    let count = u64::from(cfg.scenario.strikes.count - 1);
    for (b, c) in base_chains.iter().zip(&chains) {
        let (d0, d) = ((b.1 - b.0) / count, (c.1 - c.0) / count);
        let r = (d as f64 / 1500.0) / (d0 as f64 / 1000.0);
        assert!(
            r < std::f64::consts::SQRT_2 && r > 1.0 / std::f64::consts::SQRT_2,
            "step {d} against {d0}"
        );
    }
    // Every listed strike is on a round step.
    for (v, _) in initial_listing(&cfg.scenario) {
        if let InstrumentKind::Option { strike, .. } = v.spec().kind {
            assert_eq!(strike % 10, 0, "{strike}");
        }
    }
}

/// The funding instants a run publishes.
#[derive(Default)]
struct Fundings(Vec<SimTime>);

impl HubSink<Out> for Fundings {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Funding(_) = o {
                self.0.push(t);
            }
        }
        Ok(())
    }
}

/// A recorded run of `cfg` and the instants it funded at.
fn run_funded(cfg: &RFullConfig) -> (RFullRun, Vec<SimTime>) {
    let mut hub = Fundings::default();
    let live = run_with_hub(cfg, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    (live, hub.0)
}

/// The run's record replays and re-simulates to its hashes, at version 25
/// (the preset has a roster of makers, with a weight of the fair price, around the bound on a shortfall and the slippage cap of options, one of them on the options with its
/// hedge, and a taker population with its market activity, its arbitrage
/// desks' terms and its value agents, and the bounded transient order flow
/// impact).
fn replays(runs: &Path, name: &str, cfg: &RFullConfig, live: &RFullRun) {
    let dir = runs.join(name);
    let m = write_rfull_run(&dir, cfg, live, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
    assert!(
        replay_any(&dir, &fingerprint_input(), false).is_ok(),
        "{name}"
    );
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash, "{name}");
    assert_eq!(r.output_hash, results.output_hash, "{name}");
}

/// QA item 58: a run's stop comes first at its end instant, so the live
/// preset (20 minute runs from 09:00, ending on 16:00, 00:00 and 08:00)
/// never paid a funding instant on its end, and the run continued from it
/// starts on that instant, which it skipped too. A run that ends on 16:00
/// pays nothing; the next one, continued through `continue_from_carry`,
/// starts on 16:00 and pays it once, at its first mark one second in;
/// both records replay and re-simulate. An early stop in the last minute
/// before 16:00 starts the next run on 16:00 as well, with the same terms.
#[test]
fn a_funding_instant_on_a_run_end_is_paid_once_by_the_next_run() {
    const H: u64 = 8 * 3_600 * SEC;
    let runs = runs_dir("funding-boundary");
    // The first run: the preset with a declared start 10 s before 16:00,
    // so it ends on it.
    let mut first = config(&runs, 10);
    let g = SimTime((first.scenario.start.0 / H + 1) * H);
    first.scenario.start = SimTime(g.0 - 10 * SEC);
    first.scenario.validate_serve().unwrap();
    assert!(
        first.scenario.funding_on_grid,
        "the preset funds on the grid"
    );
    assert_eq!(first.scenario.end(), g, "it ends on 16:00");
    let terms = run_funding(&first.scenario).unwrap();
    assert_eq!(terms.first, g, "announced for its end");
    let (live, funded) = run_funded(&first.scenario);
    assert!(
        funded.is_empty(),
        "the stop comes first at 16:00: {funded:?}"
    );
    let final_t = live.results.as_ref().and_then(|r| r.final_t).unwrap();
    assert!(final_t <= g && g.0 - final_t.0 < MIN, "{final_t:?}");
    let index = live.venue.references().index();
    let carry = write_carry(&runs, &first, final_t, index);
    replays(&runs, "first", &first.scenario, &live);

    // The next run continues from the carry: it starts on 16:00 and pays
    // it at 16:00:01, once.
    let mut second = config(&runs, 10);
    let (continued, warnings) = continue_from_carry(&mut second);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(continued, Continued::Carried(carry, g));
    assert_eq!(second.scenario.start, g);
    let terms = run_funding(&second.scenario).unwrap();
    assert_eq!(terms.first, SimTime(g.0 + SEC), "one second in");
    assert_eq!(terms.next_after(terms.first), Some(SimTime(g.0 + H)));
    let (live, funded) = run_funded(&second.scenario);
    assert_eq!(funded, vec![SimTime(g.0 + SEC)]);
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    replays(&runs, "second", &second.scenario, &live);

    // An early stop half a second before 16:00: the next run starts on it
    // and pays it the same way.
    write_carry(&runs, &first, SimTime(g.0 - SEC / 2), index);
    let mut early = config(&runs, 10);
    let _ = continue_from_carry(&mut early);
    assert_eq!(early.scenario.start, g);
    assert_eq!(
        run_funding(&early.scenario).unwrap().first,
        SimTime(g.0 + SEC)
    );

    // Never twice: a run continued after the instant was paid (here after
    // the second run) starts past it and announces the next one.
    write_carry(&runs, &first, SimTime(g.0 + 10 * SEC), index);
    let mut after = config(&runs, 10);
    let _ = continue_from_carry(&mut after);
    assert_eq!(after.scenario.start, SimTime(g.0 + MIN));
    assert_eq!(
        run_funding(&after.scenario).unwrap().first,
        SimTime(g.0 + H)
    );
}
