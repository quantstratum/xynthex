//! The in process baseline run (XM6-17b): the baseline block, written only
//! when present; a baseline run on a library scenario that writes, replays
//! to its output hash and re-simulates to its input and output hashes; its
//! baselines see the books and trades of series listed after `t_0`, as the
//! policy does (feed 0 under `cfg.controlled`, XM6-17b0).

use rust_decimal::Decimal;
use std::path::PathBuf;
use xynthex_scenarios::baseline_run;
use xynthex_scenarios::rfull::{self, RFullBaselines, RFullConfig, RFullControlled};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_BASELINE, RFULL_CONFIG_SCHEMA_LIBRARY, RFULL_CONFIG_SCHEMA_LOCKSTEP,
    fingerprint_input, replay_rfull_dir, resim_into, rfull_config_of, rfull_manifest,
    write_rfull_baseline_run,
};
use xynthex_tape::manifest::{ClockMode, Tier};
use xynthex_types::SimDuration;

const SEC: u64 = 1_000_000_000;

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("baseline-run")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.parent().expect("parent")).expect("parent");
    d
}

fn slots() -> RFullControlled {
    RFullControlled {
        count: 2,
        kind: "baseline".to_owned(),
        crate_name: "xynthex-agents".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(SEC),
        decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
    }
}

fn params(list: &[(&str, i64, u32)]) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = list
        .iter()
        .map(|(n, m, s)| ((*n).to_owned(), Decimal::new(*m, *s)))
        .collect();
    v.sort();
    v
}

fn grid() -> RFullBaselines {
    RFullBaselines {
        roster: "mm-grid".to_owned(),
        params: params(&[
            ("base_size", 1, 0),
            ("grid_spacing", 2, 0),
            ("h_trig", 1, 0),
            ("max_position", 4, 0),
            ("n_active", 4, 0),
        ]),
        max_commands: 9,
        max_steps: 16,
        initial: Vec::new(),
    }
}

fn baseline_cfg(base: RFullConfig, b: RFullBaselines) -> RFullConfig {
    RFullConfig {
        controlled: Some(slots()),
        baselines: Some(b),
        ..base
    }
}

fn hx(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Without a baseline block nothing is written differently: the scenario
/// hashes and the agents block of a library scenario and of a lockstep
/// configuration are those pinned at main before XM6-17b (d2014254). With
/// the block, version 9, which reads back to the same configuration, and
/// the point enters the scenario hash.
#[test]
fn the_baseline_block_is_written_only_when_present() {
    use xynthex_scenarios::run_files::lockstep_rfull_scenario_hash;
    let input = fingerprint_input();
    let library = RFullConfig::expiry_pinning(54);
    let m6 = rfull_manifest(&library, input.clone()).expect("manifest");
    assert_eq!(m6.initial_config.version, RFULL_CONFIG_SCHEMA_LIBRARY);
    let lockstep = RFullConfig {
        controlled: Some(slots()),
        ..library.clone()
    };
    let m8 = rfull_manifest(&lockstep, input.clone()).expect("manifest");
    assert_eq!(m8.agents.version, RFULL_CONFIG_SCHEMA_LOCKSTEP);
    let h = |m: &xynthex_tape::manifest::Manifest| {
        hx(&xynthex_tape::identity::scenario_hash(m).expect("hash"))
    };
    assert_eq!(
        h(&m6),
        "0e2c2ffbe615fd9cdae354a7961d5a7f20049e7954bf30ddb42551d31125a54a",
        "the library scenario hash of d2014254"
    );
    assert_eq!(
        h(&m8),
        "faf841df536597db9ebcb93aaa924f57292f30d227e520fb560361889fdd651e",
        "the lockstep configuration's scenario hash (version 10, XM6-27)"
    );
    assert_eq!(
        hx(&lockstep_rfull_scenario_hash(&lockstep, input.clone()).expect("hash")),
        "e7ffd83c454069f7262b26e6f0550b40712e325876b50c12136257b24c93d524",
        "the lockstep scenario hash (version 10, XM6-27)"
    );
    assert_eq!(
        hx(blake3::hash(&m8.agents.bytes).as_bytes()),
        "04000405cbbdc2b08c6fdb55144ddc5f61213faa4e68642721963557fa4c01d6",
        "the version 10 agents block (XM6-27)"
    );
    let with = baseline_cfg(library.clone(), grid());
    let m9 = rfull_manifest(&with, input.clone()).expect("manifest");
    assert_eq!(m9.initial_config.version, RFULL_CONFIG_SCHEMA_BASELINE);
    assert_eq!(m9.agents.version, RFULL_CONFIG_SCHEMA_BASELINE);
    assert_eq!(rfull_config_of(&m9).expect("reads"), with);
    assert_eq!(m9.run.tier, Tier::CrossPlatform);
    assert_eq!(m9.run.clock_mode, ClockMode::Afap);
    let mut other = grid();
    other.params = params(&[
        ("base_size", 2, 0),
        ("grid_spacing", 2, 0),
        ("h_trig", 1, 0),
        ("max_position", 4, 0),
        ("n_active", 4, 0),
    ]);
    let m9b = rfull_manifest(&baseline_cfg(library.clone(), other), input.clone()).expect("m");
    assert_ne!(h(&m9), h(&m9b), "the point enters the scenario hash");
    let mut steps = grid();
    steps.max_steps = 8;
    let m9c = rfull_manifest(&baseline_cfg(library, steps), input).expect("m");
    assert_ne!(h(&m9), h(&m9c), "max_steps enters the scenario hash");
}

/// Refused blocks: without controlled slots, an unknown roster id,
/// unsorted or repeated parameters, a missing one, `max_commands` or
/// `max_steps` 0; and a manifest at an unknown version 10.
#[test]
fn bad_baseline_blocks_are_refused() {
    use xynthex_scenarios::run_files::RunFileError;
    let library = RFullConfig::expiry_pinning(54);
    let refused = |b: RFullBaselines| baseline_cfg(library.clone(), b).validate();
    assert_eq!(
        RFullConfig {
            baselines: Some(grid()),
            ..library.clone()
        }
        .validate(),
        Err("baselines without controlled slots")
    );
    let mut b = grid();
    b.roster = "mm-as".to_owned();
    assert_eq!(refused(b), Err("baselines"), "not in the roster");
    let mut b = grid();
    b.params.reverse();
    assert_eq!(refused(b), Err("baselines"), "unsorted");
    let mut b = grid();
    b.params.push(b.params[4].clone());
    assert_eq!(refused(b), Err("baselines"), "repeated");
    let mut b = grid();
    b.params.remove(0);
    assert_eq!(refused(b), Err("baselines"), "missing");
    let mut b = grid();
    b.max_commands = 0;
    assert_eq!(refused(b), Err("baselines"), "max_commands 0");
    let mut b = grid();
    b.max_steps = 0;
    assert_eq!(refused(b), Err("baselines"), "max_steps 0");
    let mut b = grid();
    b.initial = vec![(xynthex_types::InstrumentId(rfull::PERP.0 + 1), true, 1)];
    assert_eq!(
        refused(b),
        Err("baselines"),
        "an initial order on an option"
    );
    let mut b = grid();
    b.initial = vec![(rfull::PERP, true, 0)];
    assert_eq!(refused(b), Err("baselines"), "an initial order of 0 lots");
    // An 18 s scenario, one decision a second: b_17 is its last decision
    // before the stop, so max_steps 17 is refused and 16 accepted.
    let mut b = grid();
    b.max_steps = 17;
    assert_eq!(refused(b), Err("baselines past the scenario stop"));
    let mut b = grid();
    b.max_steps = 16;
    assert_eq!(refused(b), Ok(()));
    // XM8-26: a market profile composes with the baseline base (11).
    let profiled = baseline_cfg(library.clone(), grid())
        .with_market(xynthex_scenarios::rfull::MarketProfile::LIQUID);
    let pm = rfull_manifest(&profiled, fingerprint_input()).expect("profiled");
    assert_eq!(pm.agents.version, 11);
    assert_eq!(pm.fundamental.version, 12);
    assert_eq!(rfull_config_of(&pm).expect("reads"), profiled);
    let mut m = rfull_manifest(&baseline_cfg(library, grid()), fingerprint_input()).expect("m");
    m.initial_config.version = 12;
    m.agents.version = 12;
    m.fundamental.version = 12;
    assert!(
        matches!(rfull_config_of(&m), Err(RunFileError::ConfigSchema { .. })),
        "{:?}",
        rfull_config_of(&m)
    );
}

/// A baseline run of `roster` on expiry pinning: written, replayed to its
/// output hash, re-simulated to its input and output hashes, and its
/// baselines saw the books and trades of series listed after `t_0`.
fn run_writes_and_resimulates(name: &str, b: RFullBaselines) -> (String, u64) {
    let cfg = baseline_cfg(RFullConfig::expiry_pinning(54), b);
    let run = baseline_run::run(&cfg).expect("runs");
    let d = dir(name);
    let m = write_rfull_baseline_run(&d, &cfg, &run, None, fingerprint_input()).expect("written");
    assert_eq!(m.run.tier, Tier::CrossPlatform, "{name}");
    assert!(m.lockstep.is_none(), "{name}: no lockstep group");
    let replayed = replay_rfull_dir(&d, &fingerprint_input()).expect("replays");
    let results = m.results.as_ref().expect("sealed");
    assert_eq!(replayed.output_hash, results.output_hash, "{name}");
    assert_eq!(replayed.config, cfg, "{name}");
    let bytes = std::fs::read(d.join(xynthex_tape::run::MANIFEST)).expect("manifest");
    let scratch = dir(&format!("{name}-resim"));
    let resim = resim_into(&m, &bytes, &fingerprint_input(), &scratch).expect("re-simulates");
    assert_eq!(resim.input_hash, results.input_hash, "{name}");
    assert_eq!(resim.output_hash, results.output_hash, "{name}");
    let initial: std::collections::BTreeSet<_> = rfull::initial_listing(&cfg)
        .into_iter()
        .map(|(s, _)| s.spec().id)
        .collect();
    for (agent, a) in &run.agents {
        let late: Vec<_> = a
            .view()
            .listed()
            .map(|s| s.spec().id)
            .filter(|id| !initial.contains(id))
            .collect();
        assert!(
            !late.is_empty(),
            "{name}: {agent:?} saw a listing after t_0"
        );
    }
    println!(
        "{name}: commands {:?}, output {:02x?}",
        run.commands, results.output_hash
    );
    let hedges: u64 = run.agents.iter().map(|(_, a)| a.hedges()).sum();
    if name == "mm-adaptive" {
        assert!(
            run.agents.iter().all(|(_, a)| a.trades_seen() > 0),
            "mm-adaptive receives the public trades it reads"
        );
    }
    if name != "none" {
        assert!(
            run.commands.iter().all(|(_, n)| *n > 0),
            "{name}: every slot sends commands"
        );
    } else {
        assert!(run.commands.iter().all(|(_, n)| *n == 0), "none holds");
    }
    (hx(&results.output_hash), hedges)
}

/// `make ci`: one baseline (mm-grid) on expiry pinning.
#[test]
fn a_grid_baseline_run_resimulates() {
    let _ = run_writes_and_resimulates("mm-grid", grid());
}

/// The engine a baseline run drives has `cfg.controlled` set, so its
/// feed 0 follows the series listed after `t_0` (XM6-17b0): the replica
/// delivered with a decision shows their books, as for the policy.
#[test]
fn baselines_get_late_books() {
    use xynthex_driver::lockstep::Step;
    use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun, Report};
    let cfg = baseline_cfg(RFullConfig::expiry_pinning(54), grid());
    let ls = LockstepRFull {
        base: cfg.clone(),
        max_commands: std::num::NonZeroU64::new(9).expect("9"),
    };
    let initial: std::collections::BTreeSet<_> = rfull::initial_listing(&cfg)
        .into_iter()
        .map(|(s, _)| s.spec().id)
        .collect();
    let mut late = std::collections::BTreeSet::new();
    let mut late_books = 0_u64;
    let mut run = LockstepRFullRun::start(&ls, cfg.seed).expect("start");
    while let Step::Decision(d) = run.run_until_decision().expect("runs") {
        let mut actions = Vec::new();
        for (agent, deliveries) in &d.agents {
            for delivery in deliveries {
                for r in &delivery.reports {
                    match r {
                        Report::Listed(specs) => late.extend(
                            specs
                                .iter()
                                .map(|s| s.spec().id)
                                .filter(|id| !initial.contains(id)),
                        ),
                        Report::Expired(ids) => {
                            for id in ids {
                                late.remove(id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let last = deliveries.len() - 1;
            let feed = &deliveries[last].feed;
            late_books += late
                .iter()
                .filter(|id| {
                    let top = feed.top(**id);
                    top.bid.is_some() || top.ask.is_some()
                })
                .count() as u64;
            actions.push((*agent, vec![(last, Vec::new())]));
        }
        run.submit(&actions).expect("submit");
    }
    assert!(!late.is_empty() || late_books > 0, "series list after t_0");
    assert!(
        late_books > 0,
        "the replica shows the book of a series listed after t_0"
    );
}

/// Release gate (`make gate`): every exact roster member of DES-BENCH 5 at
/// one point runs, writes and re-simulates.
#[test]
#[ignore = "release gate: make gate"]
fn every_roster_member_resimulates() {
    let roster = [
        RFullBaselines {
            roster: "none".to_owned(),
            params: params(&[("n_active", 4, 0)]),
            max_commands: 9,
            max_steps: 16,
            initial: Vec::new(),
        },
        grid(),
        RFullBaselines {
            roster: "mm-depth".to_owned(),
            params: params(&[
                ("h_trig", 1, 0),
                ("max_exposure", 4, 0),
                ("n_active", 4, 0),
                ("target_depth", 1, 0),
            ]),
            max_commands: 9,
            max_steps: 16,
            initial: Vec::new(),
        },
        RFullBaselines {
            roster: "mm-adaptive".to_owned(),
            params: params(&[
                ("base_spread", 5, 0),
                ("h_trig", 1, 0),
                ("max_adjustment", 10, 0),
                ("n_active", 4, 0),
                ("orderbook_sensitivity", 5, 1),
                ("tradeflow_sensitivity", 5, 1),
            ]),
            max_commands: 9,
            max_steps: 16,
            initial: Vec::new(),
        },
    ];
    let mut got = Vec::new();
    for b in roster {
        let name = b.roster.clone();
        let (hash, hedges) = run_writes_and_resimulates(&name, b);
        println!("PIN {name} {hash} hedges {hedges}");
        got.push((name, hash, hedges));
    }
    // Pinned on x86_64 after the exact tick rounding, the release's depth
    // rule, the cadence of `max_steps` and the 4 value gate grids (XM6-17c), the declined side past the widest
    // offset, mm-depth's own size left out and the cancel of a slot with no
    // side (XM6-17c2), and the decisions a quarter second after the grid
    // (XM6-27); mm-adaptive's point (base spread 5) differs from
    // mm-grid's (spacing 2), so the gate covers the adaptive path; the macOS gate checks aarch64
    // (rev-209 found the earlier hashes equal on both).
    let pinned = [
        (
            "none",
            "083fa4eb46ddc9d9ebcefe75b2f88e38eb0f4038b1e131db37f1e1bcd9e049ac",
        ),
        (
            "mm-grid",
            "d2262ad8e3c74c9190042e25961e79ae87dbc0467a947edb5ec0bb7ae6726adc",
        ),
        (
            "mm-depth",
            "795a28c90b0385b7dd8b34b9f75e84460362423d8039d2d44849bdd36a214b09",
        ),
        (
            "mm-adaptive",
            "00f2cc3c285a97dc42f3082e7dfb945ccc4cd38f5eb378ece9f8a45c3cf8368f",
        ),
    ];
    for ((name, hash, _), (want_name, want)) in got.iter().zip(pinned) {
        assert_eq!(
            (name.as_str(), hash.as_str()),
            (want_name, want),
            "the pinned output hash"
        );
    }
}

/// DES-BENCH 4.2 rule 1 in a library run (XM6-17d): with an initial
/// position (each slot buys 5 perpetual lots at its first decision, through
/// the block's `initial` orders; a near future position fills too thinly on
/// these books to reach one hedge lot), the net delta reaches the hedge cap
/// and the baseline hedges it on the perpetual; the run writes,
/// replays and re-simulates, and its output hash is pinned.
#[test]
fn the_hedge_fires_from_an_initial_position() {
    let mut b = grid();
    b.initial = vec![(rfull::PERP, true, 5)];
    let cfg = baseline_cfg(RFullConfig::expiry_pinning(54), b.clone());
    let run = baseline_run::run(&cfg).expect("runs");
    let hedges: Vec<u64> = run.agents.iter().map(|(_, a)| a.hedges()).collect();
    let lots: Vec<i128> = run
        .agents
        .iter()
        .map(|(_, a)| a.view().lots(rfull::PERP))
        .collect();
    let (hash, _) = run_writes_and_resimulates("hedge", b);
    assert!(
        hedges.iter().all(|h| *h > 0),
        "every slot hedges: {hedges:?}"
    );
    assert_eq!(lots, vec![0, 0], "every slot ends flat on the perpetual");
    assert_eq!(
        hash, "7e8bfb4a69d2a057b69f63cc975b15a8c8ce2bdec796964bee863c446503d578",
        "the pinned output hash"
    );
}

/// XM6-27: the decision offset is in the configuration's identity: offset
/// 0 and the library rows' 0.25 s give different controlled (lockstep) and
/// in process (baseline) scenario hashes.
#[test]
fn the_decision_offset_moves_the_hashes() {
    use xynthex_scenarios::run_files::{baseline_scenario_hash_of, lockstep_rfull_scenario_hash};
    let at = |offset: u64| {
        let mut slots = slots();
        slots.decision_offset = SimDuration(offset);
        let scenario = RFullConfig::expiry_pinning(54);
        let lockstep = RFullConfig {
            controlled: Some(slots.clone()),
            ..scenario.clone()
        };
        (
            lockstep_rfull_scenario_hash(&lockstep, fingerprint_input()).expect("hash"),
            baseline_scenario_hash_of(&scenario, slots).expect("hash"),
        )
    };
    let (zero, quarter) = (at(0), at(250_000_000));
    assert_ne!(zero.0, quarter.0, "the controlled hash");
    assert_ne!(zero.1, quarter.1, "the in process hash");
}
