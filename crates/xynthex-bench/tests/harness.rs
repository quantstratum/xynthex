//! The harness (XM6-17c): the roster's points (DES-BENCH 5.1), and a
//! tuning entry of a baseline run with its benchmark group, added to a
//! registry as a tapeless entry and reproduced by re-simulation (DES-REG
//! 12.3, DES-BENCH 10.1).

use rust_decimal::Decimal;
use std::path::{Path, PathBuf};
use xynthex_agents::options::gate_config;
use xynthex_bench::{GATE_ROSTER, baseline_config, baseline_params, group, member};
use xynthex_registry::record::Form;
use xynthex_registry::training2::point_hash;
use xynthex_registry::{Added, Registry, RunningBuild, Selection};
use xynthex_scenarios::baseline_run;
use xynthex_scenarios::rfull::{PERP, RFullConfig, RFullControlled, RM3_DAY};
use xynthex_scenarios::run_files::{rfull_manifest, running_build, write_rfull_baseline_run};
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_types::SimDuration;

const SEC: u64 = 1_000_000_000;
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("bench-harness")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.parent().expect("parent")).expect("parent");
    d
}

fn clean() -> RunningBuild {
    let fingerprint = fp();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    RunningBuild { fingerprint, build }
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

/// The manifest's build as the stubbed clean build (as the registry tests
/// do), so `add` and `reproduce` run at one commit.
fn as_clean(run_dir: &Path) {
    let file = run_dir.join(xynthex_tape::run::MANIFEST);
    let (mut m, _) = Manifest::from_file(&std::fs::read(&file).expect("read")).expect("decode");
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    std::fs::write(&file, m.to_file().expect("encode").0).expect("write");
}

/// Every gate member has its points as DES-BENCH 5.1 orders them, each hash
/// recomputing and none twice; `none` has none.
#[test]
fn the_roster_points_follow_des_bench_5_1() {
    let mapping = gate_config(16, PERP, RM3_DAY.0).expect("mapping");
    let mut hashes = std::collections::BTreeSet::new();
    for id in GATE_ROSTER {
        let m = member(id, &mapping).expect("member");
        assert_eq!(m.n_active, 4, "{id}");
        if id == "none" {
            assert!(m.points.is_empty());
            continue;
        }
        assert_eq!(m.points.len(), 8, "{id}");
        for (p, h) in &m.points {
            assert_eq!(point_hash(p).expect("hash"), *h, "{id}");
            assert!(hashes.insert(*h), "{id}: a point twice");
        }
    }
    // mm-grid: grid_spacing (2, 5 ticks) slowest, base_size (1, 2 lots),
    // max_position (4, 16 lots) fastest.
    let g = member("mm-grid", &mapping).expect("grid");
    let v = |k: usize, n: &str| {
        g.points[k]
            .0
            .iter()
            .find(|(x, _)| x == n)
            .map(|(_, v)| *v)
            .expect("param")
    };
    assert_eq!(
        (
            v(0, "grid_spacing"),
            v(0, "base_size"),
            v(0, "max_position")
        ),
        (Decimal::from(2), Decimal::from(1), Decimal::from(4))
    );
    assert_eq!(v(1, "max_position"), Decimal::from(16));
    assert_eq!(v(2, "base_size"), Decimal::from(2));
    assert_eq!(v(4, "grid_spacing"), Decimal::from(5));
    let params = baseline_params(&g, 7).expect("params");
    let names: Vec<&str> = params.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "base_size",
            "grid_spacing",
            "h_trig",
            "max_position",
            "n_active"
        ]
    );
    assert!(
        member("mm-as", &mapping).is_err(),
        "mm-as is not in the gate"
    );
}

/// A tuning run of mm-grid at point 5, written with its benchmark group,
/// adds to a registry as a tapeless entry, verifies, and reproduces: the
/// registry re-simulates it from its manifest to its hashes and rederives
/// its summary.
#[test]
fn a_tapeless_baseline_entry_adds_and_reproduces() {
    let mapping = gate_config(16, PERP, RM3_DAY.0).expect("mapping");
    let g = member("mm-grid", &mapping).expect("member");
    let cfg = baseline_config(&RFullConfig::expiry_pinning(54), slots(), &g, 5, 9, 16, 300)
        .expect("config");
    // The row's training block (a minimal injected one): the benchmark
    // slots, the options mapping's step, steps and SpecId.
    let mut block = xynthex_registry::training2::sample_block();
    block.agents = slots().agents().iter().map(|(a, c)| (a.0, c.0)).collect();
    block.profile.spec_id = xynthex_agents::options::spec_id_text(&mapping.profile).expect("spec");
    block.profile.step_ns = SEC;
    block.profile.max_steps = 16;
    let tref = block.training_ref().expect("training_ref");
    let group = group(EvalRole::Tuning, tref, &g, 5, &slots(), 16, &mapping).expect("group");
    let run = baseline_run::run(&cfg).expect("runs");
    let d = dir("tuning-grid-5");
    let m = write_rfull_baseline_run(&d, &cfg, &run, Some(group.clone()), fp()).expect("written");
    assert_eq!(m.benchmark.as_ref(), Some(&group));
    as_clean(&d);
    let reg = Registry::new(dir("registry").join("reg"));
    reg.init().expect("init");
    let id = match reg
        .add_with(&d, false, Form::Tapeless, &clean())
        .expect("adds")
    {
        Added::New { entry_id } => entry_id,
        other => panic!("{other:?}"),
    };
    reg.verify(std::slice::from_ref(&id), false)
        .expect("verifies");
    let report = reg
        .reproduce_as(
            &Selection {
                ids: vec![id.clone()],
                ..Selection::default()
            },
            &clean(),
        )
        .expect("reproduces");
    println!("{report:?}");
    assert_eq!(report.reproduced.len(), 1, "{report:?}");
    assert_eq!(
        report.reproduced[0].resim,
        xynthex_registry::Resim::Reproduced
    );
    // The entry passes the shared items check of `add-benchmark` (12.5
    // item 4) against a training block profile of the same step, steps and
    // SpecId and the same slots, and fails it on any of them.
    let profile = xynthex_registry::training2::Profile {
        id: "options-gate".to_owned(),
        spec_id: xynthex_agents::options::spec_id_text(&mapping.profile).expect("spec"),
        e_w: 2,
        k_w: 5,
        sigma_delta: Decimal::new(5, 1),
        step_ns: SEC,
        max_steps: 16,
        penalty: Decimal::new(1, 2),
        f32_unit: Decimal::TEN,
    };
    let agents = group.agents.clone();
    let check = |p: &xynthex_registry::training2::Profile, a: &[(u32, u32)]| {
        xynthex_registry::bench::check_shared(&group, p, a)
    };
    assert_eq!(check(&profile, &agents), Ok(()));
    let mut other = profile.clone();
    other.max_steps = 8;
    assert!(check(&other, &agents).is_err(), "max_steps");
    let mut other = profile.clone();
    other.step_ns = 2 * SEC;
    assert!(check(&other, &agents).is_err(), "step_ns");
    let mut other = profile.clone();
    other.spec_id = "o1-a1-r0-e1-0".to_owned();
    assert!(check(&other, &agents).is_err(), "spec_id");
    assert!(check(&profile, &agents[..1]).is_err(), "slots");
    // The entry through add-benchmark's checks (12.5 items 3 and 4) for a
    // row of expiry pinning: its group is the row's, its in process hash
    // the binding's, its shared items the block's; it gives its score. A
    // wrong binding or seed fails.
    let record = xynthex_registry::training2::TrainingRecord2 {
        format: xynthex_registry::training2::TRAINING_FORMAT_2,
        training_block: block,
        training_ref: tref,
        policy_before: [0; 32],
        policy_after: [0; 32],
        episodes: Vec::new(),
        scores: xynthex_registry::training::Scores {
            episodes: Vec::new(),
            means: [Decimal::ZERO; 4],
            nu: Decimal::ZERO,
            delta_learn: Decimal::ZERO,
            passed: false,
        },
        aborted_unsealed: 0,
    };
    let (_, in_process) = xynthex_bench::bindings(&slots()).expect("bindings")["expiry-pinning"];
    let entry: [u8; 32] = (0..32)
        .map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).expect("hex"))
        .collect::<Vec<u8>>()
        .try_into()
        .expect("32");
    let mut lockstep = rfull_manifest(
        &RFullConfig {
            controlled: Some(slots()),
            ..RFullConfig::expiry_pinning(54)
        },
        fp(),
    )
    .expect("controlled manifest");
    lockstep.lockstep = Some(lockstep_group(9));
    let check = |hash: [u8; 32], seed: u64| {
        reg.check_baseline_entry(
            "expiry-pinning",
            &record,
            hash,
            &lockstep,
            &g,
            5,
            EvalRole::Tuning,
            seed,
            &entry,
        )
    };
    let score = check(in_process, 300).expect("passes the checks");
    // The baseline block itself (XM6-17c2): the entry's block is point 5's
    // with max_steps 16 and max_commands 9.
    let profile = &record.training_block.profile;
    let block = |m: &Manifest, member: &xynthex_registry::training2::Member, point: u8, mc: u64| {
        xynthex_registry::bench::check_block(m, member, point, profile, Some(mc))
    };
    let written =
        Manifest::from_file(&std::fs::read(d.join(xynthex_tape::run::MANIFEST)).expect("m"))
            .expect("decode")
            .0;
    assert_eq!(block(&written, &g, 5, 9), Ok(()));
    let manifest_of = |cfg: &RFullConfig| rfull_manifest(cfg, fp()).expect("manifest");
    let scenario = RFullConfig::expiry_pinning(54);
    let point4 = baseline_config(&scenario, slots(), &g, 4, 9, 16, 300).expect("config");
    assert!(
        block(&manifest_of(&point4), &g, 5, 9).is_err(),
        "point 4's block, point 5's group"
    );
    let steps8 = baseline_config(&scenario, slots(), &g, 5, 9, 8, 300).expect("config");
    assert!(
        block(&manifest_of(&steps8), &g, 5, 9).is_err(),
        "max_steps 8, the profile's 16"
    );
    let mut initial = baseline_config(&scenario, slots(), &g, 5, 9, 16, 300).expect("config");
    if let Some(b) = initial.baselines.as_mut() {
        b.initial = vec![(xynthex_scenarios::rfull::PERP, true, 5)];
    }
    assert_eq!(
        block(&manifest_of(&initial), &g, 5, 9),
        Err("the baseline block's initial orders".to_owned()),
        "a gate baseline has no initial orders"
    );
    let no_block = RFullConfig {
        controlled: Some(slots()),
        ..scenario.clone()
    };
    assert!(
        block(&manifest_of(&no_block), &g, 5, 9).is_err(),
        "controlled slots, no block"
    );
    let depth = member("mm-depth", &mapping).expect("depth");
    assert!(
        block(&written, &depth, 5, 9).is_err(),
        "another roster member"
    );
    assert!(block(&written, &g, 5, 7).is_err(), "another max_commands");
    println!("score {score:?}");
    assert!(score.is_some(), "a scored entry");
    assert!(check([0; 32], 300).is_err(), "another binding");
    assert!(check(in_process, 301).is_err(), "another seed");
    // Its summary's DES-METRICS figures, per slot account.
    let summary =
        std::fs::read(reg.entry_dir(&id).join(xynthex_registry::SUMMARY)).expect("summary");
    let figures = xynthex_bench::entry_figures(&summary).expect("figures");
    assert_eq!(
        figures.iter().map(|f| f.account).collect::<Vec<_>>(),
        vec![41, 42]
    );
    println!("{}", figures[0]);
    // A group that names another baseline is refused by the writer.
    let mut wrong = group;
    wrong.baseline = "mm-depth".to_owned();
    assert!(write_rfull_baseline_run(&dir("wrong"), &cfg, &run, Some(wrong), fp()).is_err());
}

/// The text table names the record, each row's hashes, each baseline's
/// chosen point, sum, mean and entries, and the verdict.
#[test]
fn the_table_renders_from_the_record() {
    use xynthex_registry::bench::{BenchmarkRecord, Figures, Row};
    let figures = Figures {
        s: 1_000_000,
        s2: 2_000_000,
        q: 0,
        t: 5_500_000,
        v: 0,
        b: vec![("none".to_owned(), 0), ("mm-grid".to_owned(), 3_000_000)],
        best: "mm-grid".to_owned(),
        d: 2_500_000,
        sd: 2_500_000,
        qd: 0,
        noise_floor: true,
        paired: true,
        positive: true,
        learned: true,
        passed: true,
    };
    let record = BenchmarkRecord {
        format: 1,
        rows: vec![Row {
            scenario: "expiry-pinning".to_owned(),
            controlled_hash: [1; 32],
            in_process_hash: [2; 32],
            training_id: [3; 32],
            tuning: vec![("mm-grid".to_owned(), Vec::new(), 5)],
            baselines: vec![(
                "mm-grid".to_owned(),
                vec![
                    (11, [4; 32], Decimal::new(15, 1)),
                    (12, [5; 32], Decimal::new(15, 1)),
                ],
            )],
            figures,
        }],
        feedback: [6; 32],
        pilots: vec![Vec::new()],
        store: Vec::new(),
        store_root: [0; 32],
        table_hash: [7; 32],
    };
    let fig = xynthex_bench::AccountFigures {
        account: 41,
        net: Decimal::new(15, 1),
        spread_capture: Decimal::ONE,
        inventory: Decimal::new(5, 1),
        fees: Decimal::ZERO,
        funding: Decimal::ZERO,
        markout: None,
        fill_ratio: Some(Decimal::new(25, 2)),
        parity: None,
    };
    let text = xynthex_bench::render(&record, "abc", &|id: &[u8; 32]| {
        (*id == [4; 32]).then(|| vec![fig.clone()])
    });
    println!("{text}");
    assert!(text.contains("benchmark record abc"));
    assert!(text.contains("baseline mm-grid  point 5  sum 3.0  mean 1.5"));
    assert!(text.contains(&format!("11:{}", "04".repeat(32))));
    assert!(text.contains("trained  E_s 5.500000"));
    assert!(text.contains("verdict pass"));
    assert!(text.contains("account 41: net 1.5 spread 1 inventory 0.5"));
    assert!(text.contains("fill ratio 0.25"));
}

/// The scenario binding (12.5 item 4, XM6-17c2): every member and point of
/// a row's scenario has the one in process hash of its name, computed
/// without the baseline record, and it is the binding `xynthex-cli` passes
/// to the registry; the controlled hash differs from it.
#[test]
fn one_in_process_hash_binds_every_member_and_point() {
    use xynthex_scenarios::run_files::{baseline_scenario_hash, rfull_manifest};
    let mapping = gate_config(16, PERP, RM3_DAY.0).expect("mapping");
    let bindings = xynthex_bench::bindings(&slots()).expect("bindings");
    assert_eq!(bindings.len(), 5);
    let (controlled, in_process) = bindings["expiry-pinning"];
    assert_ne!(controlled, in_process);
    let scenario = RFullConfig::expiry_pinning(7);
    for id in GATE_ROSTER {
        let m = member(id, &mapping).expect("member");
        let points = if id == "none" { 1 } else { 8 };
        for p in 0..points {
            let cfg = baseline_config(&scenario, slots(), &m, p, 9, 16, 7).expect("config");
            let manifest = rfull_manifest(&cfg, fp()).expect("manifest");
            assert_eq!(
                baseline_scenario_hash(&manifest).expect("hash"),
                in_process,
                "{id} point {p}"
            );
        }
    }
}

/// The lockstep group of the controlled runs, `max_commands` per decision.
fn lockstep_group(max_commands: u64) -> xynthex_tape::manifest::Lockstep {
    xynthex_tape::manifest::Lockstep {
        max_commands,
        role: EvalRole::Trained,
        training_ref: None,
        agents: xynthex_types::xenc::SortedVec::new(vec![(41, [0; 32]), (42, [0; 32])])
            .expect("sorted"),
    }
}

/// XM7-05: this build's fingerprint with the declared tree markers of a
/// build from an unpacked `.crate` (`crate-<version>`) replaced by a stub
/// tree, so the registry `add` of these tests, which refuses a packaged
/// build by design (`PackagedRunningBuild`, checked with the real values
/// by `xynthex-registry/tests/packaged_build.rs`), runs from the `.crate`
/// too. In the git workspace no tree is a marker and nothing changes.
fn fp() -> xynthex_tape::manifest::FingerprintInput {
    let mut f = xynthex_scenarios::run_files::fingerprint_input();
    let trees: Vec<(String, String)> = f
        .source_trees
        .as_slice()
        .iter()
        .map(|(name, tree)| {
            let tree = if tree.starts_with("crate-") {
                "0".repeat(40)
            } else {
                tree.clone()
            };
            (name.clone(), tree)
        })
        .collect();
    f.source_trees = xynthex_types::xenc::SortedVec::new(trees).expect("sorted");
    f
}
