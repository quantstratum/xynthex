//! The library scenarios driven by the fundamental (XM5-10,
//! `docs/design/scenarios.md` 7.1 and 7.2): the jump crash and the vol
//! spike as goldens. Each is recorded live, written as a run directory,
//! replayed from it (CORE 9 items 2 to 4) and compared with its stored
//! input and output hashes, checked by both CI jobs; its occurrence
//! condition is then read from the output tape. Runs in `make ci`.

use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::library::{self, JUMP_CRASH_SEED, Occurrence, VOL_SPIKE_SEED};
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_mode, run_with_options};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_FEEDBACK, RFULL_CONFIG_SCHEMA_LIBRARY, RunFileError, fingerprint_input,
    replay_rfull_dir, resim, rfull_config_of, rfull_manifest, write_rfull_run,
};
use xynthex_tape::identity::{SCHEMA_OCCURRENCE, SCHEMA_SCENARIO, scenario_hash};
use xynthex_tape::manifest::Tier;
use xynthex_types::Decimal;

#[path = "support/mod.rs"]
mod support;

fn hex(h: &[u8]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Records, writes, replays and checks one golden; returns the occurrence
/// report.
fn golden(name: &str, cfg: &RFullConfig, input: &str, output: &str) -> library::OccurrenceReport {
    cfg.validate().unwrap();
    let lib = cfg.library.clone().expect("a library scenario");
    assert_eq!(lib.tier, Tier::CrossPlatform);
    // XM6-14 (ADR 0017): the scenario runs on the live process, the
    // internal kernel stepped by the live adapter, in ADR 0006 mode
    // `exogenous`, and the manifest states that mode.
    assert_eq!(cfg.feedback, Feedback::Exogenous, "{name}");
    let live = run_with_mode(cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None, "{name}");
    assert_eq!(live.cycles.zero_sum_broken, None, "{name}");
    assert!(
        live.fundamental_observed > 0,
        "{name}: the adapter saw no trade"
    );
    let dir = support::RunDir::new(name);
    let manifest = write_rfull_run(&dir, cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(manifest.initial_config.version, RFULL_CONFIG_SCHEMA_LIBRARY);
    assert_ne!(manifest.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
    assert_eq!(
        rfull_config_of(&manifest).unwrap().feedback,
        Feedback::Exogenous
    );
    let blocks = manifest.library.as_ref().expect("the library extension");
    assert_eq!(blocks.scenario.schema, SCHEMA_SCENARIO);
    assert_eq!(blocks.occurrence.schema, SCHEMA_OCCURRENCE);
    assert_eq!(&rfull_config_of(&manifest).unwrap(), cfg);
    let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, live.tape.output_hash, "{name}");
    assert_eq!(replayed.config, *cfg);
    let report = library::check(&dir, cfg.start, &lib.occurrence).unwrap();
    println!("{name}: {report:?}");
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (input.to_owned(), output.to_owned()),
        "{name} hashes"
    );
    report
}

#[test]
fn golden_jump_crash_seed_51() {
    let cfg = RFullConfig::jump_crash(JUMP_CRASH_SEED);
    let report = golden("jump-crash", &cfg, JUMP_CRASH.0, JUMP_CRASH.1);
    assert!(report.holds, "{report:?}");
    // exp(-0.25) = 0.7788 plus 1 s of diffusion.
    assert!(report.figure < Decimal::new(79, 2), "{report:?}");
}

#[test]
fn golden_vol_spike_seed_52() {
    let cfg = RFullConfig::vol_spike(VOL_SPIKE_SEED);
    let report = golden("vol-spike", &cfg, VOL_SPIKE.0, VOL_SPIKE.1);
    assert!(report.holds, "{report:?}");
}

/// The occurrence conditions are not vacuous: without its mechanism a
/// scenario's golden seed misses its condition, read from the same tape
/// layout.
#[test]
fn without_the_mechanism_the_conditions_fail() {
    for cfg in [
        RFullConfig::jump_crash(JUMP_CRASH_SEED),
        RFullConfig::vol_spike(VOL_SPIKE_SEED),
    ] {
        let lib = cfg.library.clone().unwrap();
        let plain = RFullConfig {
            library: None,
            ..cfg.clone()
        };
        let live = run_with_mode(&plain, &mut Afap, true);
        let dir = support::RunDir::new(&format!("{}-plain", lib.name));
        write_rfull_run(&dir, &plain, &live, fingerprint_input()).unwrap();
        let report = library::check(&dir, plain.start, &lib.occurrence).unwrap();
        assert!(!report.holds, "{}: {report:?}", lib.name);
    }
}

/// The scenario hash reads the scenario block and not the occurrence
/// block; the two scenarios and plain R-M3 hash apart; a manifest whose
/// library blocks do not match its R-FULL blocks is refused.
#[test]
fn library_manifests_and_their_identity() {
    let input = fingerprint_input();
    let crash = RFullConfig::jump_crash(JUMP_CRASH_SEED);
    let spike = RFullConfig::vol_spike(JUMP_CRASH_SEED);
    let plain = RFullConfig::rm3_days(JUMP_CRASH_SEED, 2);
    let m = |c: &RFullConfig| rfull_manifest(c, input.clone()).unwrap();
    let (mc, ms, mp) = (m(&crash), m(&spike), m(&plain));
    assert!(mp.library.is_none());
    let h = |m: &xynthex_tape::manifest::Manifest| scenario_hash(m).unwrap();
    assert_ne!(h(&mc), h(&ms));
    assert_ne!(h(&ms), h(&mp));
    assert_ne!(mc.run.run_id, ms.run.run_id);
    // A changed threshold changes the occurrence block only.
    let mut lower = spike.clone();
    if let Some(l) = &mut lower.library {
        l.occurrence = Occurrence::VolSpike {
            high: (45, 134),
            base: (2, 44),
            min_ratio: Decimal::new(20, 0),
        };
    }
    let ml = m(&lower);
    assert_ne!(ml.library, ms.library);
    assert_eq!(h(&ml), h(&ms));
    assert_eq!(ml.run.run_id, ms.run.run_id);
    // A changed schedule changes the hash.
    let mut later = spike.clone();
    if let Some(l) = &mut later.library {
        l.regimes.schedule[0].0 = 46;
    }
    assert_ne!(h(&m(&later)), h(&ms));
    // The extension without the version 6 blocks, and version 6 without it,
    // are refused.
    let mut no_ext = ms.clone();
    no_ext.library = None;
    assert!(matches!(
        rfull_config_of(&no_ext),
        Err(RunFileError::InvalidConfig { field: "library" })
    ));
    let mut stray = mp.clone();
    stray.library = ms.library.clone();
    assert!(matches!(
        rfull_config_of(&stray),
        Err(RunFileError::InvalidConfig { field: "library" })
    ));
    // A library block from another build version is refused, typed.
    let mut old = mc.clone();
    if let Some(l) = &mut old.library {
        l.scenario.version = 3;
    }
    assert!(matches!(
        rfull_config_of(&old),
        Err(RunFileError::ConfigSchema {
            block: "scenario",
            ..
        })
    ));
}

const JUMP_CRASH: (&str, &str) = (
    "ffcebc6ab40bd8850ef7cd2bc3849c863b71bcb79640a02694c8692d93fee217",
    "4d862761499fd2f523547cb54f9b9a69651b58e305d51a6923ad7e9d91815f35",
);
const VOL_SPIKE: (&str, &str) = (
    "dc6f2ee93949312fe678c8ca2a67bcdbe3a8b81a12de58fd77196e878b8c34e7",
    "01566aa37a5f8d793b6f19f6194856ba577b29c8a87587b9e7241b408abf1992",
);

/// N4: the `LiquidationDue` leg alone. With the jump on and no leveraged
/// account the index leg holds and the condition misses.
#[test]
fn the_due_leg_is_needed() {
    let cfg = RFullConfig {
        levered: None,
        ..RFullConfig::jump_crash(JUMP_CRASH_SEED)
    };
    cfg.validate().unwrap();
    let lib = cfg.library.clone().unwrap();
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = support::RunDir::new("jump-crash-no-levered");
    write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    let report = library::check(&dir, cfg.start, &lib.occurrence).unwrap();
    assert!(report.figure < Decimal::new(80, 2), "{report:?}");
    assert_eq!(report.due_at, None, "{report:?}");
    assert!(!report.holds);
}

/// R1: occurrence thresholds out of their domain are refused by validation,
/// typed, and never panic the check.
#[test]
fn out_of_domain_occurrences_are_refused() {
    use xynthex_types::SimDuration;
    let s = |n: u64| SimDuration(n * 1_000_000_000);
    let with = |cfg: RFullConfig, o: Occurrence| {
        let mut cfg = cfg;
        cfg.library.as_mut().unwrap().occurrence = o;
        cfg.validate()
    };
    let spike = || RFullConfig::vol_spike(VOL_SPIKE_SEED);
    let crash = || RFullConfig::jump_crash(JUMP_CRASH_SEED);
    let vs = |high, base, min_ratio| Occurrence::VolSpike {
        high,
        base,
        min_ratio,
    };
    for (o, field) in [
        (vs((45, 134), (5, 2), Decimal::from(25)), "occurrence.steps"),
        (
            vs((45, 134), (1, 44), Decimal::from(25)),
            "occurrence.steps",
        ),
        (
            vs((45, 181), (2, 44), Decimal::from(25)),
            "occurrence.steps",
        ),
        (
            vs((45, u64::MAX), (2, 44), Decimal::from(25)),
            "occurrence.steps",
        ),
        (
            vs((45, 134), (2, 44), Decimal::ZERO),
            "occurrence.min_ratio",
        ),
        (vs((45, 134), (2, 44), Decimal::MAX), "occurrence.min_ratio"),
    ] {
        assert_eq!(with(spike(), o), Err(field));
    }
    let jc = |before, after, max_ratio, due_from, due_to| Occurrence::JumpCrash {
        before,
        after,
        max_ratio,
        account: xynthex_scenarios::rfull::LEVERED,
        due_from,
        due_to,
    };
    let r = Decimal::new(80, 2);
    for (o, field) in [
        (
            jc(SimDuration(u64::MAX), s(11), r, s(10), s(12)),
            "occurrence.index_instants",
        ),
        (
            jc(s(11), s(10), r, s(10), s(12)),
            "occurrence.index_instants",
        ),
        (
            jc(s(10), s(19), r, s(10), s(12)),
            "occurrence.index_instants",
        ),
        (jc(s(10), s(11), r, s(12), s(10)), "occurrence.due_window"),
        (
            jc(s(10), s(11), r, s(10), SimDuration(u64::MAX)),
            "occurrence.due_window",
        ),
        (
            jc(s(10), s(11), Decimal::ZERO, s(10), s(12)),
            "occurrence.max_ratio",
        ),
        (
            jc(s(10), s(11), Decimal::MAX, s(10), s(12)),
            "occurrence.max_ratio",
        ),
    ] {
        assert_eq!(with(crash(), o), Err(field));
    }
    // A manifest carrying such a block is refused before any check runs.
    let mut bad = spike();
    bad.library.as_mut().unwrap().occurrence = vs((45, 134), (5, 2), Decimal::from(25));
    let mut m = rfull_manifest(&spike(), fingerprint_input()).unwrap();
    m.library = rfull_manifest_library(&bad);
    assert!(matches!(
        rfull_config_of(&m),
        Err(RunFileError::InvalidConfig {
            field: "occurrence.steps"
        })
    ));
    // The check itself returns an error, not a panic, out of bounds.
    let dir = support::RunDir::new("vol-spike-bounds");
    let cfg = spike();
    let live = run_with_mode(&cfg, &mut Afap, true);
    write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    for o in [
        vs((45, 134), (5, 2), Decimal::from(25)),
        vs((45, 134), (2, 44), Decimal::MAX),
        jc(SimDuration(u64::MAX), s(11), r, s(10), s(12)),
        jc(s(10), s(11), Decimal::MAX, s(10), s(12)),
    ] {
        assert!(
            library::check(&dir, cfg.start, &o).is_err()
                || o == vs((45, 134), (2, 44), Decimal::MAX)
        );
    }
}

/// The library extension a manifest of `cfg` would carry, bypassing
/// validation (the manifest writer does not validate).
fn rfull_manifest_library(cfg: &RFullConfig) -> Option<xynthex_tape::manifest::Library> {
    rfull_manifest(cfg, fingerprint_input()).unwrap().library
}

/// The scenario hash of the jump crash, pinned: the scenario block version
/// 1 bytes (no agent windows) do not move with XM5-11's version 2.
#[test]
fn the_jump_crash_scenario_hash_is_pinned() {
    let m = rfull_manifest(
        &RFullConfig::jump_crash(JUMP_CRASH_SEED),
        fingerprint_input(),
    )
    .unwrap();
    assert_eq!(m.library.as_ref().unwrap().scenario.version, 1);
    assert_eq!(hex(&scenario_hash(&m).unwrap()), JUMP_CRASH_SCENARIO);
}

const JUMP_CRASH_SCENARIO: &str =
    "c5df979492fcb33ffee04abfeff6ed79f186a6321c01c2153f4eadf10412e43f";

/// XM6-12 and XM6-13 (ADR 0017 sections 1 and 2): the jump crash golden
/// in `exogenous` mode, where the live adapter steps the internal kernel
/// with each step's window of committed trades at hand and no feedback
/// term, keeps the stored input and output hashes of the run without the
/// adapter, on both CI targets.
#[test]
fn golden_jump_crash_exogenous_with_the_live_adapter() {
    let cfg = RFullConfig::jump_crash(JUMP_CRASH_SEED);
    assert_eq!(cfg.feedback, Feedback::Exogenous);
    let live = run_with_mode(&cfg, &mut Afap, false);
    assert_eq!(live.cycles.fatal, None);
    assert!(live.fundamental_observed > 0, "the adapter saw no trade");
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (JUMP_CRASH.0.to_owned(), JUMP_CRASH.1.to_owned()),
        "jump crash, exogenous"
    );
}

/// The feedback run of the golden below: linear impact on spot and
/// perpetual trades.
fn jump_crash_feedback() -> RFullConfig {
    RFullConfig {
        feedback: Feedback::LinearImpact(LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        }),
        ..RFullConfig::jump_crash(JUMP_CRASH_SEED)
    }
}

/// XM6-13: the in-process feedback golden. Its input and output hashes are
/// pinned on both CI targets; the manifest records the mode and its
/// parameters (fundamental block version 7 over base 6), the scenario hash
/// covers them, the run directory replays to its output hash and `resim`
/// reproduces both hashes.
#[test]
fn golden_jump_crash_with_feedback() {
    let cfg = jump_crash_feedback();
    cfg.validate().unwrap();
    let live = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(live.cycles.fatal, None);
    assert_eq!(
        (hex(&live.tape.input_hash), hex(&live.tape.output_hash)),
        (
            JUMP_CRASH_FEEDBACK.0.to_owned(),
            JUMP_CRASH_FEEDBACK.1.to_owned()
        ),
        "jump crash with feedback"
    );
    assert_ne!(hex(&live.tape.input_hash), JUMP_CRASH.0);
    let dir = support::RunDir::new("jump-crash-feedback");
    let manifest = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(manifest.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
    assert_eq!(manifest.initial_config.version, RFULL_CONFIG_SCHEMA_LIBRARY);
    assert_eq!(manifest.agents.version, RFULL_CONFIG_SCHEMA_LIBRARY);
    assert_eq!(rfull_config_of(&manifest).unwrap(), cfg);
    let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, live.tape.output_hash);
    let resimulated = resim(&manifest, &fingerprint_input()).unwrap();
    assert_eq!(resimulated.input_hash, live.tape.input_hash);
    assert_eq!(resimulated.output_hash, live.tape.output_hash);
}

const JUMP_CRASH_FEEDBACK: (&str, &str) = (
    "24d4ce618cc43092482c2a03692eea67c0107db10cfcaf70539b21f11b9d5a11",
    "83f8c07765cca7b501e079a19b0b2327460df036c390dec786290128a1125e50",
);

/// The scenario hash covers the mode and each feedback parameter; the
/// exogenous manifest is unchanged by the feedback field.
#[test]
fn the_scenario_hash_covers_the_feedback() {
    let hash = |cfg: &RFullConfig| {
        hex(&scenario_hash(&rfull_manifest(cfg, fingerprint_input()).unwrap()).unwrap())
    };
    let off = RFullConfig::jump_crash(JUMP_CRASH_SEED);
    assert_eq!(hash(&off), JUMP_CRASH_SCENARIO);
    let on = jump_crash_feedback();
    let Feedback::LinearImpact(p) = on.feedback else {
        unreachable!()
    };
    let with = |p: LinearImpactParams| RFullConfig {
        feedback: Feedback::LinearImpact(p),
        ..off.clone()
    };
    let hashes = [
        hash(&off),
        hash(&on),
        hash(&with(LinearImpactParams {
            lambda: Decimal::new(2, 5),
            ..p
        })),
        hash(&with(LinearImpactParams {
            instruments: FeedbackKinds::DEFAULT.with(FeedbackKinds::FUTURE),
            ..p
        })),
        hash(&with(LinearImpactParams {
            cap: Decimal::new(2, 2),
            ..p
        })),
    ];
    for (i, a) in hashes.iter().enumerate() {
        for b in &hashes[i + 1..] {
            assert_ne!(a, b);
        }
    }
    // Equal values at different scales record the same hash (normalised).
    assert_eq!(
        hash(&with(LinearImpactParams {
            lambda: Decimal::new(1_000, 8),
            cap: Decimal::new(1_000, 5),
            ..p
        })),
        hash(&on)
    );
}

/// Version 7 composes with every R-FULL base: 4 (plain), 5 (external
/// feeds) and 6 (library); the other blocks carry the base and the
/// manifest reads back.
#[test]
fn the_feedback_record_composes_with_every_base() {
    use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
    use xynthex_driver::feed::{Conflation, LatencyModel};
    let Feedback::LinearImpact(p) = jump_crash_feedback().feedback else {
        unreachable!()
    };
    let plain = RFullConfig::rm3_days(7, 1);
    let mut feeds = plain.clone();
    feeds.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(xynthex_types::SimDuration(0)),
        conflation: Conflation::EveryDelta,
    }];
    for (base, cfg) in [
        (4, plain),
        (5, feeds),
        (6, RFullConfig::jump_crash(JUMP_CRASH_SEED)),
    ] {
        let cfg = RFullConfig {
            feedback: Feedback::LinearImpact(p),
            ..cfg
        };
        let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_FEEDBACK);
        assert_eq!(m.initial_config.version, base);
        assert_eq!(m.agents.version, base);
        assert_eq!(rfull_config_of(&m).unwrap(), cfg, "base {base}");
    }
}

/// A counted kind whose `lot * contract_size` in the run's listing would
/// have more than 9 decimals is refused at validation; R-FULL's templates
/// pass for every kind.
#[test]
fn every_rfull_kind_can_be_counted() {
    let Feedback::LinearImpact(p) = jump_crash_feedback().feedback else {
        unreachable!()
    };
    let all = RFullConfig {
        feedback: Feedback::LinearImpact(LinearImpactParams {
            instruments: FeedbackKinds::DEFAULT.with(FeedbackKinds::FUTURE),
            ..p
        }),
        ..RFullConfig::jump_crash(JUMP_CRASH_SEED)
    };
    assert_eq!(all.validate(), Ok(()));
}

/// Manifests that break the feedback record are refused.
#[test]
fn a_broken_feedback_record_is_refused() {
    let cfg = jump_crash_feedback();
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    // The other blocks must carry the record's base.
    let mut wrong_base = m.clone();
    wrong_base.initial_config.version = 4;
    wrong_base.agents.version = 4;
    assert!(rfull_config_of(&wrong_base).is_err());
    // The fundamental block of an exogenous run cannot be version 7.
    let mut exo = rfull_manifest(
        &RFullConfig::jump_crash(JUMP_CRASH_SEED),
        fingerprint_input(),
    )
    .unwrap();
    exo.fundamental.version = RFULL_CONFIG_SCHEMA_FEEDBACK;
    assert!(rfull_config_of(&exo).is_err());
    // Invalid parameters fail validation.
    for p in [
        LinearImpactParams {
            lambda: Decimal::ZERO,
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::ONE,
        },
        LinearImpactParams {
            lambda: Decimal::ONE,
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::new(201, 2),
        },
        LinearImpactParams {
            lambda: Decimal::new(1, 10),
            instruments: FeedbackKinds::DEFAULT,
            cap: Decimal::ONE,
        },
    ] {
        let bad = RFullConfig {
            feedback: Feedback::LinearImpact(p),
            ..cfg.clone()
        };
        assert_eq!(bad.validate(), Err("feedback"));
    }
    assert!(FeedbackKinds::from_bits(0).is_err());
    assert!(FeedbackKinds::from_bits(8).is_err());
    assert!(FeedbackKinds::from_bits(15).is_ok());
    // By the delta is only beside by the makers.
    assert!(FeedbackKinds::from_bits(31).is_ok());
    assert!(FeedbackKinds::from_bits(23).is_err());
    assert!(FeedbackKinds::from_bits(24).is_err());
    assert!(FeedbackKinds::from_bits(63).is_err());
}

/// Carry over m2 of the XM6-12 review: in a real R-FULL run each
/// fundamental step reads exactly the trades committed in `[t_(n-1),
/// t_n)`. Every trade the adapter saw is in one window, in commit order,
/// and its input's instant is in that window's span. No control input
/// trades in R-FULL, so no trade at `t_n` lands in window `n` (ADR 0017
/// section 2: a class 0 input at `t_n` dispatches before class 1).
#[test]
fn each_fundamental_step_reads_the_trades_of_its_window() {
    let cfg = jump_crash_feedback();
    let options = HostOptions {
        trace_fundamental: true,
        ..HostOptions::CHECKED
    };
    let live = run_with_options(&cfg, &mut Afap, false, options);
    let windows = live.fundamental_windows.unwrap();
    assert!(!windows.is_empty());
    let mut previous = cfg.start;
    let mut seen = 0_u64;
    let mut last = None;
    for (t, window) in &windows {
        assert_eq!(
            *t,
            previous.checked_add(cfg.step).unwrap(),
            "steps on the clock"
        );
        for (at, trade) in window {
            assert!(
                previous <= *at && *at < *t,
                "trade {:?} at {at:?} read by the step at {t:?}",
                trade.id
            );
            assert!(last < Some(trade.id), "commit order");
            last = Some(trade.id);
        }
        seen += window.len() as u64;
        previous = *t;
    }
    // The trades after the last step wait for a step the run never takes.
    assert!(seen > 0);
    assert!(seen <= live.fundamental_observed);
}
