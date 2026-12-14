//! `xynthex bench row` and `xynthex bench submit` (XM6-21a) through the
//! binary. The training records are of real R-FULL lockstep episodes with
//! scripted controllers (the trained policy sells one perpetual lot at the
//! first decision and holds; every other role round trips one lot each
//! decision), `|E_s| = |E'_s| = 20` (the benchmark's least), `|U_s| = 1`
//! and the roster `none`, `mm-grid` (a subset in roster order).
//!
//! - `bench_row_and_submit_refuse_bad_input` (every `make test`): bad usage
//!   and refusals before any run.
//! - `bench_row_runs_the_baselines_of_a_row` (`make bench-e2e`): one row of
//!   jump crash; a training record of another scenario is refused before
//!   any run; the row file checked against the registry and the choice
//!   recomputed from the tuning scores; a rerun simulates nothing and
//!   leaves the registry as it was; one row is refused by `add-benchmark`.
//! - `bench_submit_adds_the_five_rows` (`make bench-e2e`): the five rows,
//!   the feedback record, `bench submit` accepted and `registry verify
//!   --gate` on the gate list.
//!
//! The ignored tests need a clean build (`add` refuses a dirty one): on a
//! dirty checkout they check that `bench row` refuses before any run.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use xynthex_agents::options::spec_id_text;
use xynthex_bench::{SCENARIOS, member, scenario};
use xynthex_core::orders::{OrderKind, Side};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::lockstep::Step;
use xynthex_registry::bench::{BENCHMARK_INPUT, BenchmarkInput, Scored, choose};
use xynthex_registry::record::{EntryRecord, Form};
use xynthex_registry::training::Episode;
use xynthex_registry::training_ops2::{endowment_lanes, summary_score};
use xynthex_registry::training2::{
    Fundamental, MODE_LINEAR_IMPACT, Member, TRAINING_INPUT_2, TrainingBlock2, TrainingInput2,
    sample_block,
};
use xynthex_registry::{Added, Registry, RunningBuild};
use xynthex_rl::options::{gate_max_commands, options_gate_config};
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::{PERP, RFullConfig, RFullControlled};
use xynthex_scenarios::run_files::{
    fingerprint_input, lockstep_rfull_scenario_hash, write_rfull_lockstep_run,
};
use xynthex_tape::manifest::{EvalRole, Lockstep, LockstepEnd, Manifest};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{Decimal, Lots};

const MAX_STEPS: u64 = 16;
const BEFORE: [u8; 32] = [0xb0; 32];
const AFTER: [u8; 32] = [0xaf; 32];
/// The roster of these tests: a subset of the gate roster, in its order.
const ROSTER: [&str; 2] = ["none", "mm-grid"];
/// `|E_s| = |E'_s|` of a row: the benchmark's least (DES-BENCH 7).
const N_ROW: u64 = 20;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .args(args)
        .output()
        .expect("runs")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("bench-row-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("scratch");
    d
}

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn id_bytes(id: &str) -> [u8; 32] {
    (0..32)
        .map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).expect("hex"))
        .collect::<Vec<u8>>()
        .try_into()
        .expect("32")
}

fn utf8(p: &Path) -> &str {
    p.to_str().expect("utf-8")
}

/// The slots `bench row` runs on: the controlled agents' descriptor.
fn slots() -> RFullControlled {
    let d = xynthex_rl::environment::controlled_descriptor();
    xynthex_bench::slots(&d.kind, &d.crate_name, &d.version, d.think)
}

fn max_commands() -> u64 {
    gate_max_commands(&options_gate_config(MAX_STEPS).expect("mapping").profile)
}

/// One lockstep episode (see the module), written with its lockstep group.
fn episode(dir: &Path, base: &RFullConfig, role: EvalRole, seed: u64, tref: [u8; 32]) {
    let ls = LockstepRFull {
        base: RFullConfig {
            controlled: Some(slots()),
            ..base.clone()
        },
        max_commands: NonZeroU64::new(max_commands()).expect("nonzero"),
    };
    let cfg = ls.config(seed);
    let mut run = LockstepRFullRun::start(&ls, seed).expect("start");
    let mut decisions = 0;
    let results = loop {
        match run.run_until_decision().expect("runs") {
            Step::Decision(_) if decisions == MAX_STEPS => {
                break run.end(LockstepEnd::Truncated).expect("end");
            }
            Step::Decision(d) => {
                let first = decisions == 0;
                decisions += 1;
                let new = |side| AgentCommand::New {
                    instrument: PERP,
                    side,
                    qty: Lots(1),
                    kind: OrderKind::Market,
                    cl_ord_id: None,
                };
                let commands = match role {
                    EvalRole::Trained if first => vec![new(Side::Sell)],
                    EvalRole::Trained => Vec::new(),
                    _ => vec![new(Side::Buy), new(Side::Sell)],
                };
                let actions = d
                    .agents
                    .iter()
                    .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, commands.clone())]))
                    .collect();
                run.submit(&actions).expect("submit");
            }
            Step::Ended(r) => break r,
        }
    };
    let policy = if role == EvalRole::Trained {
        AFTER
    } else {
        BEFORE
    };
    let group = Lockstep {
        max_commands: max_commands(),
        role,
        training_ref: Some(tref),
        agents: SortedVec::new(
            slots()
                .agents()
                .iter()
                .map(|(a, _)| (a.0, policy))
                .collect(),
        )
        .expect("sorted"),
    };
    write_rfull_lockstep_run(
        dir,
        &cfg,
        run.tape(),
        group,
        results.lockstep.clone(),
        &[],
        results.run.end,
        fingerprint_input(),
    )
    .expect("written");
}

/// A block on the benchmark slots and profile, the controlled hash of
/// `base`, seed sets offset by `k`: a benchmark row (`|E_s| = |E'_s| = 20`,
/// `|U_s| = 1`, [`ROSTER`]) or, with `feedback`, the gate item 1 feedback
/// record (linear impact, `n_eval` 10, no `bench`).
fn block(base: &RFullConfig, k: u64, feedback: bool) -> TrainingBlock2 {
    let mapping = options_gate_config(MAX_STEPS).expect("mapping");
    let mut b = sample_block();
    b.scenario_hash = lockstep_rfull_scenario_hash(
        &RFullConfig {
            controlled: Some(slots()),
            ..base.clone()
        },
        fingerprint_input(),
    )
    .expect("hash");
    b.agents = slots().agents().iter().map(|(a, c)| (a.0, c.0)).collect();
    b.profile.spec_id = spec_id_text(&mapping.profile).expect("spec");
    b.profile.step_ns = slots().step.0;
    b.profile.max_steps = 16;
    b.score = xynthex_bench::SCORE.to_owned();
    b.pool_seed = 10_000 + k * 1_000;
    b.instances = 1;
    b.episodes_per_instance = 1;
    let n = if feedback { 10 } else { N_ROW };
    b.eval_seeds = (0..n).map(|s| k * 100 + s).collect();
    b.noise_seeds = (0..n).map(|s| k * 100 + 50 + s).collect();
    b.n_eval = n;
    if feedback {
        b.bench = None;
        b.fundamental = Fundamental {
            mode: MODE_LINEAR_IMPACT.to_owned(),
            feedback: true,
        };
    } else {
        let roster: Vec<Member> = ROSTER
            .iter()
            .map(|id| member(id, &mapping).expect("member"))
            .collect();
        let bench = b.bench.as_mut().expect("bench");
        bench.tuning_seeds = vec![k * 100 + 90];
        bench.pilot_seeds = Vec::new();
        bench.roster = roster;
    }
    b
}

/// The training record of `b` from real lockstep episodes of `base`, added
/// with this build.
fn training(reg: &Registry, root: &Path, base: &RFullConfig, b: &TrainingBlock2) -> String {
    let running = RunningBuild::current();
    let tref = b.training_ref().expect("training_ref");
    let tag = hex(&tref)[..8].to_owned();
    let mut plans: Vec<(EvalRole, u64)> = b
        .training_seeds()
        .into_iter()
        .map(|(s, _, _)| (EvalRole::Training, s))
        .collect();
    for s in &b.eval_seeds {
        plans.push((EvalRole::Control, *s));
        plans.push((EvalRole::Trained, *s));
    }
    for s in &b.noise_seeds {
        plans.push((EvalRole::NoiseFloor, *s));
    }
    let dirs: Vec<PathBuf> = plans
        .iter()
        .map(|(r, s)| root.join(format!("episodes/{tag}-{r:?}-{s}")))
        .collect();
    std::fs::create_dir_all(root.join("episodes")).expect("episodes");
    let jobs: Vec<_> = plans.iter().zip(&dirs).collect();
    std::thread::scope(|sc| {
        for chunk in jobs.chunks(8) {
            let hs: Vec<_> = chunk
                .iter()
                .map(|((r, s), d)| sc.spawn(move || episode(d, base, *r, *s, tref)))
                .collect();
            for h in hs {
                h.join().expect("episode");
            }
        }
    });
    let episodes = plans
        .iter()
        .zip(&dirs)
        .map(|((r, s), d)| {
            let id = match reg
                .add_with(d, *r == EvalRole::Training, Form::Episode, &running)
                .expect("adds")
            {
                Added::New { entry_id } => entry_id,
                other => panic!("{other:?}"),
            };
            Episode {
                role: *r,
                seed: *s,
                entry_id: id_bytes(&id),
            }
        })
        .collect();
    let input = TrainingInput2 {
        block: b.clone(),
        policy_before: BEFORE,
        policy_after: AFTER,
        episodes,
        aborted_unsealed: 0,
    };
    let dir = root.join(format!("training-input-{tag}"));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join(TRAINING_INPUT_2), input.to_file().expect("encode")).expect("write");
    reg.add_training(&dir).expect("adds the training record")
}

/// The score of an entry as `add-benchmark` reads it.
fn score(reg: &Registry, id: &[u8; 32]) -> Decimal {
    let id = hex(id);
    let at = reg
        .stored_dir(&id)
        .filter(|d| d.exists())
        .unwrap_or_else(|| reg.entry_dir(&id));
    let summary = std::fs::read(at.join(xynthex_registry::SUMMARY)).expect("summary");
    let (m, _) =
        Manifest::from_file(&std::fs::read(at.join(xynthex_tape::run::MANIFEST)).expect("m"))
            .expect("decode");
    let accounts: Vec<u32> = slots().agents().iter().map(|(_, c)| c.0).collect();
    summary_score(
        &summary,
        &accounts,
        xynthex_bench::SCORE,
        None,
        &endowment_lanes(&m),
    )
    .expect("score")
}

/// A fresh registry with its store under `root`.
fn registry(root: &Path) -> (Registry, PathBuf, PathBuf) {
    let reg_dir = root.join("registry");
    let store = root.join("store");
    let reg = Registry::new(&reg_dir).with_store(&store);
    reg.init().expect("init");
    (reg, reg_dir, store)
}

/// `bench row` of `scenario` with `training` into `work`.
fn bench_row(scenario: &str, training: &str, reg: &Path, store: &Path, work: &Path) -> Output {
    run(&[
        "bench",
        "row",
        scenario,
        "--training",
        training,
        "--registry",
        utf8(reg),
        "--store",
        utf8(store),
        "--work",
        utf8(work),
        "--jobs",
        "8",
    ])
}

/// Whether this build is dirty; if so, checks that `bench row` refuses
/// `training` before any run.
fn refused_dirty(training: &str, reg: &Path, store: &Path, work: &Path) -> bool {
    if !RunningBuild::current().build.dirty {
        return false;
    }
    let o = bench_row("jump-crash", training, reg, store, work);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("dirty"), "{}", text(&o));
    assert!(!work.join("runs").exists(), "no run before the refusal");
    true
}

/// Bad usage exits 2 and a refusal before any run exits 1.
#[test]
fn bench_row_and_submit_refuse_bad_input() {
    let root = scratch("refusals");
    let (_, reg, store) = registry(&root);
    let (r, s) = (utf8(&reg), utf8(&store));
    let zeros = "0".repeat(64);
    let work = root.join("work");
    let w = utf8(&work);
    for args in [
        vec!["bench", "row", "jump-crash", "--registry", r, "--store", s],
        vec![
            "bench",
            "row",
            "jump-crash",
            "--training",
            &zeros,
            "--registry",
            r,
        ],
        vec![
            "bench",
            "row",
            "--training",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
        ],
        vec![
            "bench",
            "row",
            "jump-crash",
            "--training",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
            "--jobs",
            "0",
        ],
        vec![
            "bench",
            "row",
            "jump-crash",
            "--training",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
            "--bogus",
            "1",
        ],
        vec![
            "bench",
            "row",
            "jump-crash",
            "--training",
            &zeros,
            "--training",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
        ],
        vec![
            "bench",
            "submit",
            "--feedback",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
        ],
        vec!["bench", "submit", w, "--registry", r, "--store", s],
        vec!["bench", "submit", w, "--feedback", &zeros, "--registry", r],
    ] {
        let o = run(&args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", text(&o));
    }
    let refused = |args: &[&str], why: &str| {
        let o = run(args);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {}", text(&o));
        assert!(text(&o).contains(why), "{args:?}: {}", text(&o));
    };
    let upper = "A".repeat(64);
    let signed = format!("+f{}", "0".repeat(62));
    let row = |scenario: &'static str, id: &str| {
        vec![
            "bench".to_owned(),
            "row".to_owned(),
            scenario.to_owned(),
            "--training".to_owned(),
            id.to_owned(),
            "--registry".to_owned(),
            r.to_owned(),
            "--store".to_owned(),
            s.to_owned(),
            "--work".to_owned(),
            w.to_owned(),
        ]
    };
    for (args, why) in [
        (row("no-such-scenario", &zeros), "not a benchmark scenario"),
        (row("jump-crash", &upper), "64 lowercase hex digits"),
        (row("jump-crash", &signed), "64 lowercase hex digits"),
        (row("jump-crash", &zeros), "bench row refused: training"),
    ] {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        refused(&args, why);
    }
    assert!(!work.join("runs").exists(), "no run before a refusal");
    refused(
        &[
            "bench",
            "submit",
            w,
            "--feedback",
            &zeros,
            "--registry",
            r,
            "--store",
            s,
        ],
        "bench submit refused",
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// One row of jump crash through the binary (see the module).
#[test]
#[ignore = "minutes: make bench-e2e"]
fn bench_row_runs_the_baselines_of_a_row() {
    let root = scratch("flow");
    let (reg, reg_dir, store) = registry(&root);
    let base = scenario("jump-crash", 0).expect("scenario");
    let b = block(&base, 1, false);
    let training_id = training(&reg, &root, &base, &b);
    let work = root.join("work");
    if refused_dirty(&training_id, &reg_dir, &store, &work) {
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    // A training record of another scenario is refused before any run.
    let o = bench_row("vol-spike", &training_id, &reg_dir, &store, &work);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(
        text(&o).contains("is not a row of vol-spike"),
        "{}",
        text(&o)
    );
    assert!(!work.join("runs").exists(), "no run before the refusal");
    let o = bench_row("jump-crash", &training_id, &reg_dir, &store, &work);
    assert!(o.status.success(), "{}", text(&o));
    let file = work.join("rows/jump-crash").join(BENCHMARK_INPUT);
    let input =
        BenchmarkInput::from_file(&std::fs::read(&file).expect("row file")).expect("decodes");
    let [row] = input.rows.as_slice() else {
        panic!("one row: {input:?}")
    };
    assert_eq!(row.scenario, "jump-crash");
    assert_eq!(hex(&row.training_id), training_id);
    assert!(row.pilots.is_empty());
    let bench = b.bench.as_ref().expect("bench");
    let tref = b.training_ref().expect("tref");
    // `mm-grid` at its 8 points on `U_s`, stored; `none` is not tuned.
    let tuned: Vec<&str> = row.tuning.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(tuned, ["mm-grid"]);
    let mut chosen = vec![("none".to_owned(), 0_u8)];
    for (m, points) in &row.tuning {
        assert_eq!(points.len(), 8, "{m}");
        let scored: Vec<Vec<Scored>> = points
            .iter()
            .map(|runs| {
                assert_eq!(
                    runs.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
                    bench.tuning_seeds
                );
                runs.iter()
                    .map(|(s, id)| (*s, *id, score(&reg, id)))
                    .collect()
            })
            .collect();
        for (k, runs) in points.iter().enumerate() {
            for (_, id) in runs {
                let id = hex(id);
                let rec = EntryRecord::from_file(
                    &std::fs::read(reg.stored_dir(&id).expect("stored").join("entry.xm"))
                        .expect("entry"),
                )
                .expect("entry.xm");
                assert_eq!(rec.form, Form::Tapeless, "{m} point {k}");
                assert_eq!(rec.role, EvalRole::Tuning, "{m} point {k}");
                assert_eq!(rec.training_ref, Some(tref), "{m} point {k}");
            }
        }
        chosen.push((m.clone(), choose(&scored).expect("choice")));
    }
    // Every member on `E_s`, at the point the tuning scores choose.
    let members: Vec<&str> = row.baselines.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(members, ROSTER);
    for ((m, runs), (cm, point)) in row.baselines.iter().zip(&chosen) {
        assert_eq!(m, cm);
        assert_eq!(
            runs.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
            b.eval_seeds,
            "{m}"
        );
        for (_, id) in runs {
            let id = hex(id);
            let (manifest, _) = Manifest::from_file(
                &std::fs::read(reg.entry_dir(&id).join(xynthex_tape::run::MANIFEST)).expect("m"),
            )
            .expect("decode");
            let group = manifest.benchmark.expect("benchmark group");
            assert_eq!(group.role, EvalRole::Baseline, "{m}");
            assert_eq!(group.point, *point, "{m}: the chosen point");
            assert_eq!(&group.baseline, m);
        }
    }
    // A rerun simulates nothing, adds nothing and writes the same row.
    let index = |p: &Path| std::fs::read(p.join("index.txt")).expect("index");
    let before = (index(&reg_dir), index(&store));
    let o = bench_row("jump-crash", &training_id, &reg_dir, &store, &work);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        BenchmarkInput::from_file(&std::fs::read(&file).expect("row file")).expect("decodes"),
        input
    );
    assert!(
        (index(&reg_dir), index(&store)) == before,
        "the rerun left the registry and the store as they were"
    );
    // One row is not a benchmark: `add-benchmark` refuses it.
    let o = run(&[
        "bench",
        "submit",
        utf8(&work),
        "--feedback",
        &training_id,
        "--registry",
        utf8(&reg_dir),
        "--store",
        utf8(&store),
    ]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(
        text(&o).contains("not one per library scenario"),
        "{}",
        text(&o)
    );
    let submitted =
        BenchmarkInput::from_file(&std::fs::read(work.join(BENCHMARK_INPUT)).expect("input"))
            .expect("decodes");
    assert_eq!(submitted.rows, input.rows);
    assert_eq!(hex(&submitted.feedback), training_id);
    let _ = std::fs::remove_dir_all(&root);
}

/// The five rows, the feedback record, `bench submit` and `registry verify
/// --gate` through the binary (see the module).
#[test]
#[ignore = "minutes: make bench-e2e"]
fn bench_submit_adds_the_five_rows() {
    let root = scratch("five");
    let (reg, reg_dir, store) = registry(&root);
    let (r, s) = (utf8(&reg_dir).to_owned(), utf8(&store).to_owned());
    let work = root.join("work");
    let mut gate = Vec::new();
    let mut rows = Vec::new();
    for (k, name) in (1_u64..).zip(SCENARIOS) {
        let base = scenario(name, 0).expect("scenario");
        let id = training(&reg, &root, &base, &block(&base, k, false));
        if k == 1 && refused_dirty(&id, &reg_dir, &store, &work) {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        // The library scenario's own entry for the gate list.
        let dir = root.join(format!("library-{name}"));
        let o = run(&["record", "scenario", name, utf8(&dir)]);
        assert!(o.status.success(), "{}", text(&o));
        let o = run(&["registry", "add", utf8(&dir), "--registry", &r]);
        assert!(o.status.success(), "{}", text(&o));
        let entry = String::from_utf8_lossy(&o.stdout)
            .trim()
            .strip_prefix("added ")
            .expect("added")
            .to_owned();
        gate.push(format!("scenario {name} {entry}"));
        gate.push(format!("training {id}"));
        rows.push((name, id));
    }
    for (name, id) in &rows {
        let o = bench_row(name, id, &reg_dir, &store, &work);
        assert!(o.status.success(), "{name}: {}", text(&o));
    }
    // The feedback record of gate item 1: jump crash, linear impact.
    let mut fb = scenario("jump-crash", 0).expect("scenario");
    fb.feedback = xynthex_driver::fundamental::Feedback::LinearImpact(
        xynthex_driver::fundamental::LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: xynthex_driver::fundamental::FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        },
    );
    let feedback = training(&reg, &root, &fb, &block(&fb, 8, true));
    gate.push(format!("training {feedback}"));
    let o = run(&[
        "bench",
        "submit",
        utf8(&work),
        "--feedback",
        &feedback,
        "--registry",
        &r,
        "--store",
        &s,
    ]);
    assert!(o.status.success(), "{}", text(&o));
    let record = String::from_utf8_lossy(&o.stdout)
        .trim()
        .strip_prefix("benchmark record ")
        .expect("the benchmark record id")
        .to_owned();
    gate.push(format!("benchmark {record}"));
    gate.sort();
    std::fs::write(reg_dir.join("gate.txt"), format!("{}\n", gate.join("\n"))).expect("gate");
    let o = run(&[
        "registry",
        "verify",
        "--gate",
        "--registry",
        &r,
        "--store",
        &s,
    ]);
    assert!(o.status.success(), "{}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    for name in SCENARIOS {
        assert!(out.contains(&format!("row {name}: ")), "{name}: {out}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
