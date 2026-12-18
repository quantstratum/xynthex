//! ADR 0025: a `serve` preset run holds the expiries in its span.
//!
//! 1. A run continued to two minutes before a Friday's 08:00 UTC keeps its
//!    carried start, lists that expiry at `t_0` with its settlement window
//!    cut to `(t_0, T]`, settles the expiring weekly future and the daily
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

use std::path::{Path, PathBuf};

use xynthex_core::lifecycle::ExpiryRecord;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::router::InstrumentStatus;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{HostOptions, RFullRun, initial_listing, run_with_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_TAKERS, fingerprint_input, replay_any, resim, write_rfull_run,
};
use xynthex_scenarios::serve::{
    CARRY_FILE, Carry, Continued, ServeConfig, continue_from_carry, parse_config, scenario_identity,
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
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_TAKERS);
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
