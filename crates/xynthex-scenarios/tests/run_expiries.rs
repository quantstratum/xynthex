//! ADR 0025: a `serve` preset run holds the expiries in its span.
//!
//! 1. A run continued to two minutes before a Friday's 08:00 UTC, from a
//!    carry that records no settlement window (an older build wrote it),
//!    keeps its carried start, lists that expiry at `t_0` with its
//!    settlement window cut to `(t_0, T]`, settles the expiring weekly
//!    future and the daily
//!    options at the TWAP of the 120 fixings taken inside the run, lists
//!    the next expiry at `T` so trading continues, and its record replays
//!    and re-simulates to its hashes (the verification of the previous
//!    run).
//! 2. With a window short enough that the takers trade the expiring
//!    future before it opens, its open positions are closed at the
//!    settlement price, each realised against its basis, with no position
//!    or order left on the expired books; the record verifies too.
//! 3. A run that ends before an expiry less than an hour ahead lists it
//!    (with its full window when it fits) and does not reach it; any other
//!    preset keeps the hour of listing lead.
//! 4. ADR 0025 addendum: a settlement window that opens in one run and
//!    closes two runs later keeps its full extent; each run carries the
//!    samples fixed so far (`carry.json`, then the manifest's carry
//!    block), the settlement is the TWAP of every sample of the window,
//!    and each run replays, re-simulates and restores from a checkpoint
//!    inside the window to its hashes. A start a stop left off the grid
//!    fixes the samples between at the carried index.

use std::path::{Path, PathBuf};

use xynthex_core::lifecycle::ExpiryRecord;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::router::InstrumentStatus;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{
    HostOptions, RFullRun, initial_listing, replay_split, run_with_hub,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    CARRY_VERSION_WINDOWS, RFULL_CONFIG_SCHEMA_MARKET_FAIR, fingerprint_input,
    read_unverified_inputs, replay_any, resim, rfull_config_of, write_rfull_run,
};
use xynthex_scenarios::serve::{
    CARRY_FILE, Carry, Continued, ServeConfig, carry_of, continue_from_carry, parse_config,
    scenario_identity,
};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{Decimal, OptionRight, SimDuration, SimTime, ValidatedSpec};

const SEC: u64 = 1_000_000_000;
const MIN: u64 = 60 * SEC;

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("run-expiries-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `seconds` preset of `length` seconds continuing from the carry in
/// `runs`, light enough for a test, with the parity arbitrageur on (it
/// rolls to the next chain).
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
    s.noise_traders = 4;
    s.strikes.count = 2;
    // The hosted market has none since ADR 0035: it follows the roll here.
    cfg.scenario.arbitrageur = true;
    cfg
}

/// The Friday 08:00 UTC of the preset's first week (it starts on Monday
/// 2027-01-04): the first weekly future and the daily options settle.
fn friday(cfg: &ServeConfig) -> SimTime {
    let cal = cfg.scenario.calendar;
    cal.expiry(cal.day_of(cfg.scenario.start).unwrap() + 4)
        .unwrap()
}

/// The outputs of a run, by input.
#[derive(Default)]
struct Outputs(Vec<(SimTime, Vec<VenueOutput>)>);

impl HubSink<Out> for Outputs {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.0
            .push((t, outputs.iter().map(|Out(o)| o.clone()).collect()));
        Ok(())
    }
}

impl Outputs {
    fn expiries(&self) -> Vec<(SimTime, ExpiryRecord)> {
        self.0
            .iter()
            .flat_map(|(t, outs)| {
                outs.iter().filter_map(move |o| match o {
                    VenueOutput::Expiry(e) => Some((*t, e.clone())),
                    _ => None,
                })
            })
            .collect()
    }

    fn listed_at(&self, at: SimTime) -> Vec<ValidatedSpec> {
        self.0
            .iter()
            .filter(|(t, _)| *t == at)
            .flat_map(|(_, outs)| {
                outs.iter().filter_map(|o| match o {
                    VenueOutput::Listed(spec, _, _) => Some(spec.clone()),
                    _ => None,
                })
            })
            .collect()
    }

    fn fills_after(&self, at: SimTime) -> bool {
        self.0.iter().any(|(t, outs)| {
            *t > at
                && outs
                    .iter()
                    .any(|o| matches!(o, VenueOutput::Core(CoreOutput::Fill(_))))
        })
    }
}

/// `round_half_even(q * lot * M * value / c_q)`: the cash of `q` lots at
/// `value`, in micro USDC quanta.
fn cash(spec: &ValidatedSpec, q: i64, value: Decimal) -> i128 {
    let s = spec.spec();
    let v = Decimal::from(q) * s.lot * s.contract_size * value * Decimal::from(1_000_000);
    v.round_dp_with_strategy(0, rust_decimal::RoundingStrategy::MidpointNearestEven)
        .try_into()
        .unwrap()
}

/// Continues `cfg` from a carry at `carried` in `runs`: the start is kept.
fn continued(runs: &Path, cfg: &mut ServeConfig, carried: SimTime) {
    let carry = Carry {
        t: carried,
        index: Decimal::ONE_THOUSAND,
        fundamental: Decimal::ONE_THOUSAND,
        preset: "seconds".to_owned(),
        identity: scenario_identity("seconds", &cfg.scenario),
        windows: None,
    };
    carry.write(&runs.join(CARRY_FILE)).unwrap();
    let (how, warnings) = continue_from_carry(cfg);
    assert!(warnings.is_empty(), "{warnings:?}");
    // No skip: the run keeps its carried start and holds the expiry.
    assert_eq!(how, Continued::Carried(carry, carried));
}

/// Runs `cfg`, checks the settlement of `expiry` in it (one, at `T`, at
/// the TWAP of its fixings, every row closed at that price), the listing
/// at the roll, trading after it, and the verification of the record.
/// Returns the settlement and the number of future and option rows.
fn run_and_verify(runs: &Path, cfg: &ServeConfig, expiry: SimTime) -> (ExpiryRecord, usize, usize) {
    let s = &cfg.scenario;
    assert!(s.rolls_in_run() && s.follows_grid() && s.arbitrageur);
    assert!(s.start < expiry && expiry < s.end());
    s.validate_serve().unwrap();
    let mut hub = Outputs::default();
    let live: RFullRun = run_with_hub(s, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    assert_eq!(live.cycles.fatal, None);
    let venue = &live.venue;
    let ledger = venue.exchange().ledger();
    ledger.check_zero_sum().unwrap();

    let expiries = hub.expiries();
    assert_eq!(expiries.len(), 1, "one settlement");
    let (at, record) = expiries.into_iter().next().unwrap();
    assert_eq!((at, record.expiry), (expiry, expiry));
    let n = usize::try_from(record.samples).unwrap();
    assert_eq!(record.fixings.len(), n);
    let mean = record.fixings.iter().copied().sum::<Decimal>() / Decimal::from(record.samples);
    assert!(
        (record.price - mean).abs() <= Decimal::new(1, 6),
        "{} against {mean}",
        record.price
    );
    let (mut futures, mut options) = (0, 0);
    for r in &record.settlements {
        assert_eq!(r.price, record.price);
        let spec = ledger.instrument_spec(r.instrument).unwrap();
        assert_eq!(spec.spec().dated.unwrap().expiry, expiry);
        for row in &r.rows {
            assert_ne!(row.q, 0);
            match spec.spec().kind {
                InstrumentKind::Future => {
                    futures += 1;
                    let value = cash(spec, row.q, record.price);
                    assert_eq!(row.realised, value - row.basis, "{row:?}");
                    assert_eq!(row.transfer, row.realised, "{row:?}");
                }
                InstrumentKind::Option { strike, right } => {
                    options += 1;
                    let k = Decimal::from(strike);
                    let intrinsic = match right {
                        OptionRight::Call => (record.price - k).max(Decimal::ZERO),
                        OptionRight::Put => (k - record.price).max(Decimal::ZERO),
                    };
                    assert_eq!(row.transfer, cash(spec, row.q, intrinsic), "{row:?}");
                }
                _ => panic!("an undated instrument settled"),
            }
        }
    }
    // Every instrument of the expiry is expired and settled, its book
    // released: no order rests on it.
    let router = venue.exchange().exchange().router();
    let expired: Vec<_> = router
        .slots()
        .filter(|slot| slot.spec.spec().dated.is_some_and(|d| d.expiry == expiry))
        .collect();
    assert!(!expired.is_empty());
    for slot in &expired {
        assert_eq!(slot.status, InstrumentStatus::Expired);
        assert!(ledger.settlement(slot.spec.spec().id).is_some());
    }
    // The next expiry is listed at T with the full window, and trading
    // goes on.
    let after = hub.listed_at(expiry);
    assert!(!after.is_empty(), "a listing at the roll");
    assert!(after.iter().all(|v| {
        v.spec()
            .dated
            .is_some_and(|d| d.expiry > expiry && d.settlement_window == s.window)
    }));
    assert_eq!(live.cycles.rolls.len(), 1, "{:?}", live.cycles.rolls);
    assert!(hub.fills_after(expiry), "trading after the settlement");

    // The verification: the record replays and re-simulates to its hashes.
    let dir = runs.join("recorded");
    let m = write_rfull_run(&dir, s, &live, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
    replay_any(&dir, &fingerprint_input(), false).unwrap();
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
    (record, futures, options)
}

#[test]
fn a_run_inside_the_window_settles_at_the_twap_of_its_fixings() {
    let runs = runs_dir("cut");
    // Two minutes before Friday's expiry, inside its 30 minute window, for
    // two and a half minutes.
    let mut cfg = config(&runs, 150);
    let expiry = friday(&cfg);
    let carried = SimTime(expiry.0 - 2 * MIN);
    continued(&runs, &mut cfg, carried);

    // The listing at t_0 holds the expiry, two minutes ahead (inside the
    // hour of listing lead), its window cut to (t_0, T]; the later ones
    // keep the full window.
    let listed = initial_listing(&cfg.scenario);
    let expiring: Vec<&ValidatedSpec> = listed
        .iter()
        .map(|(v, _)| v)
        .filter(|v| v.spec().dated.is_some_and(|d| d.expiry == expiry))
        .collect();
    let has = |f: fn(&InstrumentKind) -> bool| expiring.iter().any(|v| f(&v.spec().kind));
    assert!(has(|k| *k == InstrumentKind::Future));
    assert!(has(|k| matches!(k, InstrumentKind::Option { .. })));
    for v in &expiring {
        let w = v.spec().dated.unwrap().settlement_window;
        assert_eq!(w, SimDuration(2 * MIN), "{}", v.spec().symbol);
    }
    let window = cfg.scenario.window;
    assert!(listed.iter().all(|(v, _)| {
        v.spec()
            .dated
            .is_none_or(|d| d.expiry == expiry || d.settlement_window == window)
    }));

    let (record, _, _) = run_and_verify(&runs, &cfg, expiry);
    // One fixing a second over (t_0, T].
    assert_eq!(record.samples, 120);
}

#[test]
fn open_positions_on_the_expiry_are_closed_at_the_settlement_price() {
    let runs = runs_dir("positions");
    // A one minute window: the takers trade the expiring future for the
    // first minute, then drop it, and its maker holds the other side to
    // the settlement.
    let mut cfg = config(&runs, 150);
    cfg.scenario.window = SimDuration(MIN);
    let expiry = friday(&cfg);
    continued(&runs, &mut cfg, SimTime(expiry.0 - 2 * MIN));
    let (record, futures, _) = run_and_verify(&runs, &cfg, expiry);
    assert_eq!(record.samples, 60);
    assert!(futures > 0, "the expiring future had open positions");
}

#[test]
fn a_run_before_an_expiry_lists_it_and_does_not_settle_it() {
    let runs = runs_dir("before");
    let mut cfg = config(&runs, 60);
    let cal = cfg.scenario.calendar;
    let expiry = cal
        .expiry(cal.day_of(cfg.scenario.start).unwrap() + 1)
        .unwrap();
    cfg.scenario.start = SimTime(expiry.0 - 45 * MIN);
    cfg.scenario.validate_serve().unwrap();
    let listed = initial_listing(&cfg.scenario);
    let near: Vec<_> = listed
        .iter()
        .filter(|(v, _)| v.spec().dated.is_some_and(|d| d.expiry == expiry))
        .collect();
    assert!(!near.is_empty());
    assert!(
        near.iter()
            .all(|(v, _)| v.spec().dated.unwrap().settlement_window == SimDuration(30 * MIN))
    );
    // Without the roll (any other preset) the lead holds: not listed.
    let mut plain = cfg.scenario.clone();
    plain.allow_roll = false;
    plain.takers = None;
    plain.arbitrageur = false;
    assert!(!plain.rolls_in_run());
    assert!(
        initial_listing(&plain)
            .iter()
            .all(|(v, _)| v.spec().dated.is_none_or(|d| d.expiry != expiry))
    );
}

impl Outputs {
    /// The fixings of `expiry`, `(k, value)`, in order.
    fn fixings(&self, expiry: SimTime) -> Vec<(u64, Decimal)> {
        self.0
            .iter()
            .flat_map(|(_, outs)| outs.iter())
            .filter_map(|o| match o {
                VenueOutput::Fixing(f) if f.expiry == expiry => Some((f.k, f.value)),
                _ => None,
            })
            .collect()
    }
}

/// Runs `cfg` to its end (AFAP), with every output; its record replays,
/// re-simulates, and replays through a checkpoint at `cut`, to its hashes.
fn run_recorded(runs: &Path, name: &str, cfg: &ServeConfig, cut: SimTime) -> (RFullRun, Outputs) {
    let s = &cfg.scenario;
    s.validate_serve().unwrap();
    let mut hub = Outputs::default();
    let live: RFullRun = run_with_hub(s, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    assert_eq!(live.cycles.fatal, None);
    live.venue.exchange().ledger().check_zero_sum().unwrap();
    let dir = runs.join(name);
    let m = write_rfull_run(&dir, s, &live, fingerprint_input()).unwrap();
    // The configuration, carried windows included, reads back from the
    // manifest.
    let back = rfull_config_of(&m).unwrap();
    assert_eq!(back.carried_fixings, s.carried_fixings);
    replay_any(&dir, &fingerprint_input(), false).unwrap();
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.clone().unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
    // A checkpoint inside the window restores the carried samples.
    let recorded = read_unverified_inputs(&dir).unwrap();
    let mut writer = xynthex_tape::TapeWriter::new(Vec::new(), None, Vec::new(), false);
    let (_, cuts) = replay_split(s, &recorded, &[cut], &mut writer).unwrap();
    assert_eq!(cuts.len(), 1);
    assert_eq!(cuts[0].before, cuts[0].after);
    assert_eq!(writer.seal().unwrap().output_hash, results.output_hash);
    (live, hub)
}

/// Writes the carry `serve` writes at the end of `live` and continues a
/// `length` second run of the same scenario from it.
fn next_run(runs: &Path, prev: &ServeConfig, live: &RFullRun, length: u64) -> ServeConfig {
    let carry = carry_of("seconds", &prev.scenario, live).unwrap();
    carry.write(&runs.join(CARRY_FILE)).unwrap();
    let mut cfg = config(runs, length);
    cfg.scenario.window = prev.scenario.window;
    let (how, warnings) = continue_from_carry(&mut cfg);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(matches!(how, Continued::Carried(..)), "{how:?}");
    cfg
}

#[test]
fn a_window_across_run_changes_settles_at_the_twap_of_all_of_it() {
    let runs = runs_dir("across");
    // A five minute window; three runs of two, two and three minutes,
    // the first from a minute before the window opens.
    let mut first = config(&runs, 2 * 60);
    first.scenario.window = SimDuration(5 * MIN);
    let window = first.scenario.window;
    let expiry = friday(&first);
    let open = SimTime(expiry.0 - window.0);
    first.scenario.start = SimTime(open.0 - MIN);
    let (live, one) = run_recorded(&runs, "one", &first, SimTime(open.0 + 30 * SEC));
    // A run fixes from one second after its start to one second before
    // its end: the first run fixed samples 1 to 59.
    let fixed_one = one.fixings(expiry);
    assert!(fixed_one.iter().map(|(k, _)| *k).eq(1..=59));
    let index_one = live.venue.references().index();

    // The second run carries them and its start's own sample, its initial
    // index (the first run's last): 60. The expiry keeps its full window,
    // its true start, and its listing time is that start.
    let second = next_run(&runs, &first, &live, 2 * 60);
    assert_eq!(second.scenario.start, SimTime(open.0 + MIN));
    let carried = &second.scenario.carried_fixings;
    assert_eq!(carried.len(), 1, "{carried:?}");
    assert_eq!(
        (carried[0].expiry, carried[0].start, carried[0].count),
        (expiry, open, 60)
    );
    let sum_one: Decimal = fixed_one.iter().map(|(_, v)| *v).sum();
    assert_eq!(carried[0].sum, sum_one + index_one);
    for (v, _) in initial_listing(&second.scenario)
        .iter()
        .filter(|(v, _)| v.spec().dated.is_some_and(|d| d.expiry == expiry))
    {
        let d = v.spec().dated.unwrap();
        assert_eq!(d.settlement_window, window, "{}", v.spec().symbol);
        assert_eq!(d.listing_time, open, "{}", v.spec().symbol);
    }
    let m = xynthex_scenarios::run_files::rfull_manifest(&second.scenario, fingerprint_input())
        .unwrap();
    assert_eq!(m.carry.map(|b| b.version), Some(CARRY_VERSION_WINDOWS));
    let (live, two) = run_recorded(&runs, "two", &second, SimTime(open.0 + 90 * SEC));
    assert!(two.expiries().is_empty());
    let fixed_two = two.fixings(expiry);
    assert!(fixed_two.iter().map(|(k, _)| *k).eq(61..=179));
    let index_two = live.venue.references().index();

    // The third run carries both runs' samples, across two run changes,
    // and settles.
    let third = next_run(&runs, &second, &live, 3 * 60);
    let carried = &third.scenario.carried_fixings;
    assert_eq!(carried[0].count, 180);
    let sum_two: Decimal = fixed_two.iter().map(|(_, v)| *v).sum();
    assert_eq!(carried[0].sum, sum_one + index_one + sum_two + index_two);
    let (_, three) = run_recorded(&runs, "three", &third, SimTime(open.0 + 210 * SEC));
    let fixed_three = three.fixings(expiry);
    assert!(fixed_three.iter().map(|(k, _)| *k).eq(181..=300));
    let expiries = three.expiries();
    assert_eq!(expiries.len(), 1);
    let (at, record) = &expiries[0];
    assert_eq!((*at, record.expiry), (expiry, expiry));
    assert_eq!(record.samples, 300);
    assert_eq!(record.fixings.len(), 120);
    assert_eq!(record.carried, Some((180, carried[0].sum)));
    // A_T: every sample of the window, the start samples at their run's
    // initial index, the exact sum over 300, rounded once.
    let mut all: Vec<Decimal> = fixed_one.iter().map(|(_, v)| *v).collect();
    all.push(index_one);
    all.extend(fixed_two.iter().map(|(_, v)| *v));
    all.push(index_two);
    all.extend(fixed_three.iter().map(|(_, v)| *v));
    assert_eq!(all.len(), 300);
    let terms: Vec<[xynthex_types::Factor; 1]> = all
        .iter()
        .map(|v| [xynthex_types::Factor::Dec(*v)])
        .collect();
    let refs: Vec<&[xynthex_types::Factor]> = terms.iter().map(|t| t.as_slice()).collect();
    let sum = xynthex_types::Exact::sum_of_products(&refs, "A_T").unwrap();
    let want = xynthex_types::publish_mean(
        &sum,
        300,
        xynthex_types::PublishedValue::SettlementPrice,
        &xynthex_scenarios::rm2::constants().decimals,
    )
    .unwrap();
    assert_eq!(record.price, want);
    for r in &record.settlements {
        assert_eq!(r.price, record.price);
    }
}

/// A run that stopped inside the window, off the schedule grid: the next
/// one starts at the next grid instant, and the samples between the last
/// fixing and that start are the index the run ended at. A carry that
/// does not end where it says is cut, with a warning.
#[test]
fn a_stop_inside_the_window_fixes_the_gap_at_the_carried_index() {
    use xynthex_core::reference::CarriedFixings;
    let runs = runs_dir("gap");
    let mut cfg = config(&runs, 2 * 60);
    let expiry = friday(&cfg);
    let open = SimTime(expiry.0 - cfg.scenario.window.0);
    let grid = cfg.scenario.schedule_grid().0;
    // Stopped 10 min and 20.5 s into the window, its last fixing 20 s
    // before.
    let stopped = SimTime(open.0 + 10 * MIN + 20 * SEC + 500_000_000);
    let index = Decimal::new(1_012_345_678, 6);
    let fixed = CarriedFixings {
        expiry,
        start: open,
        count: 600,
        sum: Decimal::from(600_000),
    };
    let carry = Carry {
        t: stopped,
        index,
        fundamental: index,
        preset: "seconds".to_owned(),
        identity: scenario_identity("seconds", &cfg.scenario),
        windows: Some(vec![fixed]),
    };
    carry.write(&runs.join(CARRY_FILE)).unwrap();
    let (how, warnings) = continue_from_carry(&mut cfg);
    let start = cfg.scenario.start;
    assert_eq!(how, Continued::Carried(carry.clone(), start));
    assert!(start.0 > stopped.0 && start.0.is_multiple_of(grid));
    let gap = (start.0 - open.0) / SEC - 600;
    assert!(gap > 0);
    assert_eq!(
        cfg.scenario.carried_fixings,
        vec![CarriedFixings {
            count: 600 + gap,
            sum: Decimal::from(600_000) + Decimal::from(gap) * index,
            ..fixed
        }]
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("fixed at the carried index")),
        "{warnings:?}"
    );
    // The definitions keep the full window.
    assert!(
        initial_listing(&cfg.scenario)
            .iter()
            .filter_map(|(v, _)| v.spec().dated)
            .filter(|d| d.expiry == expiry)
            .all(|d| d.settlement_window == SimDuration(30 * MIN) && d.listing_time == open)
    );

    // Carried samples that end after the start: cut to the run.
    let mut cfg = config(&runs, 2 * 60);
    let late = Carry {
        windows: Some(vec![CarriedFixings {
            count: 2_000,
            ..fixed
        }]),
        ..carry
    };
    late.write(&runs.join(CARRY_FILE)).unwrap();
    let (_, warnings) = continue_from_carry(&mut cfg);
    assert!(cfg.scenario.carried_fixings.is_empty());
    assert!(
        warnings.iter().any(|w| w.contains("is cut to this run")),
        "{warnings:?}"
    );
    let start = cfg.scenario.start;
    assert!(
        initial_listing(&cfg.scenario)
            .iter()
            .filter_map(|(v, _)| v.spec().dated)
            .filter(|d| d.expiry == expiry)
            .all(|d| d.settlement_window == SimDuration(expiry.0 - start.0))
    );
}
