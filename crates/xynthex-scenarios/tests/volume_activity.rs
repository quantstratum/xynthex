//! The market activity of the live taker population
//! (feat/volume-activity): the `serve` presets' profile has one, a run
//! with it records it (fundamental block version 16), reads back to its
//! configuration, replays, re-simulates and replays through two
//! checkpoints to its hashes; it changes the takers' flow and is the same
//! in every run of the same seed; a profile without it keeps version 15
//! and the flow of the base rates.

use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::activity::ActivitySpec;
use xynthex_scenarios::rfull::{Counting, MarketProfile, RFullConfig, replay_split, run_with_mode};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY, RFULL_CONFIG_SCHEMA_MARKET_POPULATION, fingerprint_input,
    replay_any, resim, rfull_config_of, rfull_manifest, write_rfull_run,
};
use xynthex_scenarios::serve::scenario_identity;
use xynthex_scenarios::takers::TakerProfile;
use xynthex_types::SimTime;

#[path = "support/mod.rs"]
mod support;

const MS: u64 = 1_000_000;
const SEC: u64 = 1_000 * MS;

/// The `seconds` preset as `serve` builds it, over `seconds`, with two
/// strikes a chain (fewer option books, the linear books unchanged), and
/// its arbitrageurs without the desks' terms (feat/arb-packages, version
/// 17, `tests/arb_packages.rs`): the activity alone, at version 16.
fn live(seed: u64, seconds: u64) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile {
            arbitrage: None,
            ..TakerProfile::live()
        });
    cfg.strikes.count = 2;
    cfg
}

/// The same run with the base rates: the profile without its activity.
fn flat(cfg: &RFullConfig) -> RFullConfig {
    let mut cfg = cfg.clone();
    if let Some(t) = cfg.takers.as_mut() {
        t.activity = None;
    }
    cfg
}

#[test]
fn the_live_profile_has_the_activity() {
    let p = TakerProfile::live();
    assert_eq!(p.activity, Some(ActivitySpec::live()));
    p.validate().unwrap();
    let a = ActivitySpec::live();
    // A ten minute regime, a modest season of mean 1, a one minute
    // excitation.
    assert_eq!(a.process.half_life_ns, 600 * SEC);
    assert_eq!(a.process.excite_half_life_ns, 60 * SEC);
    let hours = a.process.hourly_milli;
    assert_eq!(hours.iter().map(|h| u32::from(*h)).sum::<u32>(), 24_000);
    assert!(hours.iter().all(|h| (700..=1_300).contains(h)), "{hours:?}");
    assert_eq!(hours.iter().max(), Some(&hours[8]), "the settlement hour");
    // A bad activity is refused with the profile.
    let mut bad = p.clone();
    if let Some(a) = bad.activity.as_mut() {
        a.process.hourly_milli[0] += 1;
    }
    assert_eq!(bad.validate(), Err("takers.activity"));
    let mut bad = p;
    if let Some(a) = bad.activity.as_mut() {
        a.perp_lots = 0;
    }
    assert_eq!(bad.validate(), Err("takers.activity"));
}

/// The activity is in the record (version 16), not in the continuity
/// identity: the run after a deploy continues the carry of the run
/// before it. Without it the record is version 15, byte for byte that of
/// the profile before feat/volume-activity: the version 16 block starts
/// with it.
#[test]
fn the_activity_is_recorded_at_version_16_only() {
    let cfg = live(7, 6);
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    let base = flat(&cfg);
    let b = rfull_manifest(&base, fingerprint_input()).unwrap();
    assert_eq!(b.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
    assert_eq!(rfull_config_of(&b).unwrap(), base);
    assert!(m.fundamental.bytes.starts_with(&b.fundamental.bytes));
    assert!(m.fundamental.bytes.len() > b.fundamental.bytes.len());
    assert_eq!(m.initial_config, b.initial_config);
    assert_eq!(m.agents, b.agents);
    assert_ne!(m.run.run_id, b.run.run_id);
    assert_eq!(
        scenario_identity("seconds", &cfg),
        scenario_identity("seconds", &base)
    );
}

/// A short live run with the activity: no noise order is late, the
/// activity is read and excited, the run records it, replays,
/// re-simulates and replays through two checkpoints to its hashes, and a
/// second run of the same seed is the same run.
#[test]
fn a_live_run_with_the_activity_replays_resimulates_and_restores() {
    let cfg = live(7, 6);
    let run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.fatal, None);
    assert_eq!(run.noise_late, 0);
    let a = run.activity.expect("the activity's counts");
    assert!(a.rates > 10 && a.samples >= 5, "{a:?}");
    let dir = support::RunDir::new("volume-activity");
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_ACTIVITY);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
    // Through two checkpoints: between two marks, and just after one.
    let recorded = run.recorded.as_deref().unwrap();
    let t0 = recorded[0].1.t.0;
    let cuts = [SimTime(t0 + 2 * SEC + 400 * MS), SimTime(t0 + 4 * SEC)];
    let mut writer = xynthex_tape::writer::TapeWriter::new(
        Counting::default(),
        None,
        Counting::default(),
        false,
    );
    let (_, done) = replay_split(&cfg, recorded, &cuts, &mut writer).unwrap();
    assert_eq!(done.len(), 2);
    for cut in &done {
        assert_eq!(cut.before, cut.after, "digest at {:?}", cut.t_end);
    }
    let sealed = writer.seal().unwrap();
    assert_eq!(sealed.input_hash, run.tape.input_hash);
    assert_eq!(sealed.output_hash, run.tape.output_hash);
    // The same seed is the same run.
    let again = run_with_mode(&cfg, &mut Afap, false);
    assert_eq!(again.tape.input_hash, run.tape.input_hash);
    assert_eq!(again.tape.output_hash, run.tape.output_hash);
    assert_eq!(again.activity, run.activity);
}

/// The activity changes the takers' flow; without it the run has no
/// activity and keeps the base rates.
#[test]
fn the_activity_changes_the_flow() {
    let cfg = live(11, 4);
    let with = run_with_mode(&cfg, &mut Afap, false);
    let without = run_with_mode(&flat(&cfg), &mut Afap, false);
    assert_eq!(without.activity, None);
    assert_ne!(with.tape.input_hash, without.tape.input_hash);
    assert_ne!(with.noise_sent, without.noise_sent);
    let a = with.activity.expect("counts");
    assert_ne!(a.rate_sum, a.rates * 1_000, "{a:?}");
}
