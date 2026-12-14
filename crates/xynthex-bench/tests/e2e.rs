//! The benchmark end to end (XM6-17d): the five library rows with real
//! entries. Per row a training record of real R-FULL lockstep episodes
//! (training, control and trained on `E_s`, the noise floor on `E'_s`),
//! the tuning entries of every tuned member and point on `U_s` (stored), the
//! baseline entries of every member at its chosen point on `E_s`; one
//! feedback training record (linear impact, jump crash); then
//! `add-benchmark` and `verify --gate`. The seed sets are the registry's
//! training record minimum (`|E_s| = |E'_s| = 10`; the registry's test
//! bound for a benchmark row lowered to it) and `|U_s| = 1`. It runs for
//! minutes: `make bench-e2e`, its own Linux CI job, not `make gate`.
//!
//! It checks the registry plumbing, not learning: the controllers are
//! scripted. A weak feedback record is refused (gate item 1) and a strong
//! one accepted; the gate report is pinned.

use rust_decimal::Decimal;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use xynthex_agents::options::{gate_config, spec_id_text};
use xynthex_bench::{GATE_ROSTER, SCENARIOS, baseline_config, bindings, group, member, scenario};
use xynthex_core::orders::{OrderKind, Side};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::lockstep::Step;
use xynthex_registry::bench::{BENCHMARK_INPUT, BenchmarkInput, RowInput, Run, Scored, choose};
use xynthex_registry::record::Form;
use xynthex_registry::training::Episode;
use xynthex_registry::training2::{
    Bench, Fundamental, MODE_LINEAR_IMPACT, Member, TRAINING_INPUT_2, TrainingBlock2,
    TrainingInput2, sample_block,
};
use xynthex_registry::{Added, Registry, RunningBuild};
use xynthex_scenarios::baseline_run;
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::{PERP, RFullConfig, RFullControlled, RM3_DAY};
use xynthex_scenarios::run_files::{
    fingerprint_input, lockstep_rfull_scenario_hash, running_build, write_rfull_baseline_run,
    write_rfull_lockstep_run,
};
use xynthex_tape::manifest::{EvalRole, Lockstep, LockstepEnd, Manifest};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{Lots, SimDuration};

const SEC: u64 = 1_000_000_000;
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const MAX_STEPS: u64 = 16;
/// The gate's `max_commands` (9): `xynthex_agents::options::gate_max_commands`
/// of the gate profile.
fn max_commands() -> u64 {
    let mapping = gate_config(MAX_STEPS, PERP, RM3_DAY.0).expect("mapping");
    xynthex_agents::options::gate_max_commands(&mapping.profile)
}
const BEFORE: [u8; 32] = [0xb0; 32];
const AFTER: [u8; 32] = [0xaf; 32];

fn clean() -> RunningBuild {
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    RunningBuild { fingerprint, build }
}

fn slots() -> RFullControlled {
    xynthex_bench::slots("rl-controlled", "xynthex-rl", "0.1.0", SimDuration(0))
}

fn as_clean(run_dir: &Path) {
    let file = run_dir.join(xynthex_tape::run::MANIFEST);
    let (mut m, _) = Manifest::from_file(&std::fs::read(&file).expect("read")).expect("decode");
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    std::fs::write(&file, m.to_file().expect("encode").0).expect("write");
}

fn id_bytes(id: &str) -> [u8; 32] {
    (0..32)
        .map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).expect("hex"))
        .collect::<Vec<u8>>()
        .try_into()
        .expect("32")
}

fn added(a: Added) -> String {
    match a {
        Added::New { entry_id } => entry_id,
        other => panic!("{other:?}"),
    }
}

/// How a lockstep episode's controller acts: never, once, or a round trip
/// on the perpetual every decision (which pays fees).
#[derive(Clone, Copy, Debug)]
enum Act {
    Once,
    RoundTrips,
    /// Sells one perpetual lot (1 base unit) at the first decision and holds.
    Hedge,
    /// A round trip of `n` perpetual lots every decision.
    Big(u64),
    /// Buys one lot of `instrument` at the first decision and holds.
    BuyOnce(xynthex_types::InstrumentId),
}

/// One R-FULL lockstep episode of `base` on the two slots, written with its
/// lockstep group (`role`, `training_ref`, `policy` for both slots).
#[allow(clippy::too_many_arguments)]
fn episode(
    dir: &Path,
    base: &RFullConfig,
    role: EvalRole,
    policy: [u8; 32],
    seed: u64,
    tref: [u8; 32],
    act: Act,
) {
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
                let new = |instrument, side, lots| AgentCommand::New {
                    instrument,
                    side,
                    qty: Lots(lots),
                    kind: OrderKind::Market,
                    cl_ord_id: None,
                };
                let commands: Vec<AgentCommand> = match act {
                    Act::Hedge if first => vec![new(PERP, Side::Sell, 1)],
                    Act::BuyOnce(i) if first => vec![new(i, Side::Buy, 1)],
                    Act::Once if first => vec![new(PERP, Side::Buy, 1), new(PERP, Side::Sell, 1)],
                    Act::RoundTrips => vec![new(PERP, Side::Buy, 1), new(PERP, Side::Sell, 1)],
                    Act::Big(n) => vec![new(PERP, Side::Buy, n), new(PERP, Side::Sell, n)],
                    _ => Vec::new(),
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
    let _ = std::fs::remove_dir_all(dir);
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
    as_clean(dir);
}

/// The block of a row: the sample block with the benchmark slots, the
/// options profile, the scenario's controlled hash, the seed sets and, for
/// a benchmark row, the gate roster.
fn block(scenario_hash: [u8; 32], seeds: u64, roster: Option<Vec<Member>>) -> TrainingBlock2 {
    let mapping = gate_config(MAX_STEPS, PERP, RM3_DAY.0).expect("mapping");
    let mut b = sample_block();
    b.scenario_hash = scenario_hash;
    b.agents = slots().agents().iter().map(|(a, c)| (a.0, c.0)).collect();
    b.profile.spec_id = spec_id_text(&mapping.profile).expect("spec");
    b.profile.step_ns = SEC;
    b.profile.max_steps = 16;
    b.score = xynthex_bench::SCORE.to_owned();
    b.pool_seed = 10_000 + seeds * 1_000;
    b.instances = 1;
    b.episodes_per_instance = 1;
    // A training record needs n_eval of at least 10.
    let n = 10;
    b.eval_seeds = (0..n).map(|k| seeds * 100 + k).collect();
    b.noise_seeds = (0..n).map(|k| seeds * 100 + 50 + k).collect();
    b.n_eval = n;
    match roster {
        Some(roster) => {
            if let Some(bench) = b.bench.as_mut() {
                bench.tuning_seeds = vec![seeds * 100 + 90];
                bench.pilot_seeds = Vec::new();
                bench.roster = roster;
            }
        }
        None => {
            b.bench = None;
            b.fundamental = Fundamental {
                mode: MODE_LINEAR_IMPACT.to_owned(),
                feedback: true,
            };
        }
    }
    b
}

/// The training record of a block, from real lockstep episodes of `base`.
fn training(
    reg: &Registry,
    root: &Path,
    base: &RFullConfig,
    b: &TrainingBlock2,
    trained: Act,
) -> String {
    let tref = b.training_ref().expect("training_ref");
    let mut plans: Vec<(EvalRole, u64, [u8; 32], Act)> = b
        .training_seeds()
        .into_iter()
        .map(|(s, _, _)| (EvalRole::Training, s, BEFORE, Act::Once))
        .collect();
    for s in &b.eval_seeds {
        plans.push((EvalRole::Control, *s, BEFORE, Act::RoundTrips));
        plans.push((EvalRole::Trained, *s, AFTER, trained));
    }
    for s in &b.noise_seeds {
        plans.push((EvalRole::NoiseFloor, *s, BEFORE, Act::RoundTrips));
    }
    let tag: String = tref.iter().take(4).map(|x| format!("{x:02x}")).collect();
    let dirs: Vec<PathBuf> = plans
        .iter()
        .map(|(r, s, _, _)| root.join(format!("runs/episode-{tag}-{r:?}-{s}")))
        .collect();
    let jobs: Vec<_> = plans.iter().zip(&dirs).collect();
    std::thread::scope(|sc| {
        for chunk in jobs.chunks(8) {
            let hs: Vec<_> = chunk
                .iter()
                .map(|((r, s, p, a), d)| sc.spawn(move || episode(d, base, *r, *p, *s, tref, *a)))
                .collect();
            for h in hs {
                h.join().expect("episode");
            }
        }
    });
    let episodes = plans
        .iter()
        .zip(&dirs)
        .map(|((r, s, _, _), d)| {
            let stored = *r == EvalRole::Training;
            Episode {
                role: *r,
                seed: *s,
                entry_id: id_bytes(&added(
                    reg.add_with(d, stored, Form::Episode, &clean())
                        .expect("adds"),
                )),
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
    let dir = root.join(format!("input-{tag}"));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join(TRAINING_INPUT_2), input.to_file().expect("encode")).expect("write");
    reg.add_training(&dir).expect("adds the training record")
}

/// The baseline or tuning entries of `member` at each `(point, seed)` of
/// `jobs`, run 8 at a time, with their scores (the sum of `account.net` over
/// the slot accounts), in the order of `jobs`.
#[allow(clippy::too_many_arguments)]
fn baselines(
    reg: &Registry,
    root: &Path,
    name: &str,
    m: &Member,
    role: EvalRole,
    tref: [u8; 32],
    jobs: &[(u8, u64)],
) -> Vec<(u8, Scored)> {
    let mapping = gate_config(MAX_STEPS, PERP, RM3_DAY.0).expect("mapping");
    let dirs: Vec<(u8, u64, PathBuf)> = jobs
        .iter()
        .map(|(p, s)| {
            (
                *p,
                *s,
                root.join(format!("runs/{role:?}-{name}-{}-{p}-{s}", m.id)),
            )
        })
        .collect();
    std::thread::scope(|sc| {
        for chunk in dirs.chunks(8) {
            let hs: Vec<_> = chunk
                .iter()
                .map(|(point, s, d)| {
                    let mapping = mapping.clone();
                    sc.spawn(move || {
                        let sc = scenario(name, *s).expect("scenario");
                        let cfg =
                            baseline_config(&sc, slots(), m, *point, max_commands(), MAX_STEPS, *s)
                                .expect("config");
                        let g = group(role, tref, m, *point, &slots(), MAX_STEPS, &mapping)
                            .expect("group");
                        let run = baseline_run::run(&cfg).expect("runs");
                        let _ = std::fs::remove_dir_all(d);
                        write_rfull_baseline_run(d, &cfg, &run, Some(g), fingerprint_input())
                            .expect("written");
                        as_clean(d);
                    })
                })
                .collect();
            for h in hs {
                h.join().expect("baseline");
            }
        }
    });
    dirs.iter()
        .map(|(p, s, d)| {
            let stored = role == EvalRole::Tuning;
            let id = added(
                reg.add_with(d, stored, Form::Tapeless, &clean())
                    .expect("adds"),
            );
            let at = reg
                .stored_dir(&id)
                .filter(|d| d.exists())
                .unwrap_or_else(|| reg.entry_dir(&id));
            let summary = std::fs::read(at.join(xynthex_registry::SUMMARY)).expect("summary");
            let accounts: Vec<u32> = slots().agents().iter().map(|(_, c)| c.0).collect();
            let (m, _) = Manifest::from_file(
                &std::fs::read(at.join(xynthex_tape::run::MANIFEST)).expect("m"),
            )
            .expect("decode");
            let score = xynthex_registry::training_ops2::summary_score(
                &summary,
                &accounts,
                xynthex_bench::SCORE,
                None,
                &xynthex_registry::training_ops2::endowment_lanes(&m),
            )
            .expect("score");
            (*p, (*s, id_bytes(&id), score))
        })
        .collect()
}

/// The five rows, the feedback records, `add-benchmark` and `verify
/// --gate`: the registry plumbing, not learning (see the module).
#[test]
#[ignore = "the benchmark end to end: make bench-e2e"]
fn the_benchmark_end_to_end() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-e2e");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("runs")).expect("runs");
    std::fs::create_dir_all(root.join("store")).expect("store");
    let binding = bindings(&slots()).expect("bindings");
    let reg = Registry::new(root.join("registry"))
        .with_store(root.join("store"))
        .with_scenario_bindings(binding.clone())
        .with_min_e_s(10);
    reg.init().expect("init");
    let mapping = gate_config(MAX_STEPS, PERP, RM3_DAY.0).expect("mapping");
    let roster: Vec<Member> = GATE_ROSTER
        .iter()
        .map(|id| member(id, &mapping).expect("member"))
        .collect();
    // Each scenario line names an entry of the library scenario itself.
    let library: Vec<(String, String)> = std::thread::scope(|sc| {
        let hs: Vec<_> = SCENARIOS
            .iter()
            .map(|n| {
                let (root, name) = (&root, (*n).to_owned());
                sc.spawn(move || {
                    use xynthex_scenarios::library as lib;
                    let seed = match name.as_str() {
                        "jump-crash" => lib::JUMP_CRASH_SEED,
                        "vol-spike" => lib::VOL_SPIKE_SEED,
                        "funding-squeeze" => lib::FUNDING_SQUEEZE_SEED,
                        "expiry-pinning" => lib::EXPIRY_PINNING_SEED,
                        _ => lib::LIQUIDITY_WITHDRAWAL_SEED,
                    };
                    let cfg = scenario(&name, seed).expect("scenario");
                    let d = root.join(format!("runs/library-{name}"));
                    let live = xynthex_scenarios::rfull::run_with_mode(
                        &cfg,
                        &mut xynthex_driver::scheduler::Afap,
                        true,
                    );
                    xynthex_scenarios::run_files::write_rfull_run(
                        &d,
                        &cfg,
                        &live,
                        fingerprint_input(),
                    )
                    .expect("write");
                    as_clean(&d);
                    (name, d)
                })
            })
            .collect();
        // Simulated in parallel, added one at a time (the full entries
        // share the registry's staging).
        hs.into_iter()
            .map(|h| {
                let (name, d) = h.join().expect("join");
                let id = added(reg.add_with(&d, false, Form::Full, &clean()).expect("adds"));
                (name, id)
            })
            .collect()
    });
    let mut rows = Vec::new();
    for (k, name) in SCENARIOS.iter().enumerate() {
        let k = u64::try_from(k).expect("u64") + 1;
        let base = scenario(name, 0).expect("scenario");
        let (controlled, _) = binding[*name];
        let b = block(controlled, k, Some(roster.clone()));
        let training_id = training(&reg, &root, &base, &b, Act::Hedge);
        let tref = b.training_ref().expect("training_ref");
        let bench: &Bench = b.bench.as_ref().expect("bench");
        let mut tuning = Vec::new();
        let mut chosen = Vec::new();
        for m in &roster {
            if m.id == "none" {
                chosen.push((m.id.clone(), 0_u8));
                continue;
            }
            let jobs: Vec<(u8, u64)> = (0..8u8)
                .flat_map(|p| bench.tuning_seeds.iter().map(move |s| (p, *s)))
                .collect();
            let runs = baselines(&reg, &root, name, m, EvalRole::Tuning, tref, &jobs);
            let points: Vec<Vec<Scored>> = (0..8u8)
                .map(|p| {
                    runs.iter()
                        .filter(|(q, _)| *q == p)
                        .map(|(_, r)| *r)
                        .collect()
                })
                .collect();
            let point = choose(&points).expect("choice");
            tuning.push((
                m.id.clone(),
                points
                    .iter()
                    .map(|v| v.iter().map(|(s, id, _)| (*s, *id)).collect::<Vec<Run>>())
                    .collect(),
            ));
            chosen.push((m.id.clone(), point));
        }
        let mut members = Vec::new();
        for (m, (_, point)) in roster.iter().zip(&chosen) {
            let jobs: Vec<(u8, u64)> = b.eval_seeds.iter().map(|s| (*point, *s)).collect();
            let runs: Vec<Run> = baselines(&reg, &root, name, m, EvalRole::Baseline, tref, &jobs)
                .into_iter()
                .map(|(_, (s, id, _))| (s, id))
                .collect();
            members.push((m.id.clone(), runs));
        }
        rows.push(RowInput {
            scenario: (*name).to_owned(),
            training_id: id_bytes(&training_id),
            tuning,
            baselines: members,
            pilots: Vec::new(),
        });
    }
    // The feedback run (gate item 1): jump crash, linear impact.
    let mut feedback_base = scenario("jump-crash", 0).expect("scenario");
    feedback_base.feedback = xynthex_driver::fundamental::Feedback::LinearImpact(
        xynthex_driver::fundamental::LinearImpactParams {
            lambda: Decimal::new(1, 5),
            instruments: xynthex_driver::fundamental::FeedbackKinds::DEFAULT,
            cap: Decimal::new(1, 2),
        },
    );
    let fb_hash = lockstep_rfull_scenario_hash(
        &RFullConfig {
            controlled: Some(slots()),
            ..feedback_base.clone()
        },
        fingerprint_input(),
    )
    .expect("hash");
    let submit = |feedback: &str, tag: &str| {
        let input = BenchmarkInput {
            rows: rows.clone(),
            feedback: id_bytes(feedback),
        };
        let dir = root.join(format!("benchmark-input-{tag}"));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(BENCHMARK_INPUT), input.to_file().expect("encode")).expect("write");
        reg.add_benchmark(&dir)
    };
    // Negative: a feedback record whose trained script (5 lot round trips
    // each decision, paying the spread five times over) does not beat the
    // 1 lot control is refused.
    let weak = training(
        &reg,
        &root,
        &feedback_base,
        &block(fb_hash, 9, None),
        Act::Big(5),
    );
    let refused = submit(&weak, "weak").expect_err("refused");
    assert!(
        refused.to_string().contains("gate item 1"),
        "refused for gate item 1: {refused}"
    );
    // Positive: the trained script sells one perpetual lot at the first
    // decision and holds through the crash; it beats the round tripping
    // control by far more than delta_learn.
    let strong = training(
        &reg,
        &root,
        &feedback_base,
        &block(fb_hash, 8, None),
        Act::Hedge,
    );
    let record = submit(&strong, "strong").expect("add-benchmark");
    println!("benchmark record {record}");
    // The gate list: the benchmark, each row's scenario and training line,
    // and the feedback record.
    let mut gate = vec![format!("benchmark {record}"), format!("training {strong}")];
    for (r, (name, entry)) in rows.iter().zip(&library) {
        assert_eq!(&r.scenario, name);
        let row: String = r.training_id.iter().map(|x| format!("{x:02x}")).collect();
        gate.push(format!("scenario {} {entry}", r.scenario));
        gate.push(format!("training {row}"));
    }
    gate.sort();
    std::fs::write(
        reg.root().join("gate.txt"),
        format!("{}\n", gate.join("\n")),
    )
    .expect("gate");
    let (_, report) = reg.verify_gate_verdicts(&[], false).expect("verify --gate");
    // The verdicts of the scripted controllers, pinned: this end to end
    // checks the registry plumbing, not learning.
    let verdicts: Vec<(String, bool)> = report.rows.clone();
    assert_eq!(
        verdicts,
        vec![
            ("expiry-pinning".to_owned(), false),
            ("funding-squeeze".to_owned(), false),
            ("jump-crash".to_owned(), true),
            ("liquidity-withdrawal".to_owned(), false),
            ("vol-spike".to_owned(), false),
        ],
        "the gate report"
    );
    // The entry sizes (DES-BENCH 10.2; XM6-17d2): `make bench-sizes`
    // reads this report. The registry stays under the target directory for
    // the timing of `make bench-times` (xynthex-cli's `bench_times`).
    let mut text = sizes(&root.join("registry"), "registry");
    text.push_str(&sizes(&root.join("store"), "store"));
    std::fs::write(
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-sizes.txt"),
        text,
    )
    .expect("sizes");
}

/// The bytes of the entries under `base/entries`, by entry form and file:
/// per form the entry count and, per file name, the count, total, smallest
/// and largest; then the totals. Sorted, so two runs give the same text.
fn sizes(base: &Path, place: &str) -> String {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    // Per form: the entry count and, per file, (count, total, min, max).
    type Files = BTreeMap<String, (u64, u64, u64, u64)>;
    let mut forms: BTreeMap<String, (u64, Files)> = BTreeMap::new();
    let Ok(dirs) = std::fs::read_dir(base.join("entries")) else {
        return format!("{place}: no entries\n");
    };
    let mut dirs: Vec<PathBuf> = dirs.map(|e| e.expect("entry").path()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(bytes) = std::fs::read(dir.join("entry.xm")) else {
            continue;
        };
        let rec = xynthex_registry::record::EntryRecord::from_file(&bytes).expect("entry.xm");
        let form = forms.entry(format!("{:?}", rec.form)).or_default();
        form.0 += 1;
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("files")
            .map(|e| e.expect("file").path())
            .collect();
        files.sort();
        for f in files {
            let n = std::fs::metadata(&f).expect("size").len();
            let name = f.file_name().expect("name").to_string_lossy().into_owned();
            let e = form.1.entry(name).or_insert((0, 0, u64::MAX, 0));
            e.0 += 1;
            e.1 += n;
            e.2 = e.2.min(n);
            e.3 = e.3.max(n);
        }
    }
    let mut text = String::new();
    let mut all = 0_u64;
    for (form, (count, files)) in &forms {
        let total: u64 = files.values().map(|f| f.1).sum();
        all += total;
        let mean = total / count.max(&1);
        let _ = writeln!(
            text,
            "{place} {form}: {count} entries, {total} bytes, {mean} bytes each"
        );
        // The 10.2 bounds the table leans on.
        match form.as_str() {
            "Episode" => assert!(
                mean <= 1 << 20,
                "{place}: an episode entry averages {mean} bytes, over 1 MiB"
            ),
            "Tapeless" => assert!(
                mean <= (1 << 20) / 5,
                "{place}: a tapeless entry averages {mean} bytes, over 0.2 MiB"
            ),
            _ => {}
        }
        for (name, (n, sum, min, max)) in files {
            let _ = writeln!(text, "  {name}: {n} files, {sum} bytes, {min} to {max}");
        }
    }
    // The content store's blobs (DES-REG 5): a stored entry's files live
    // there by their BLAKE3.
    let mut blobs = (0_u64, 0_u64);
    let mut stack = vec![base.join("blake3")];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd {
            let e = e.expect("blob");
            let meta = e.metadata().expect("meta");
            if meta.is_dir() {
                stack.push(e.path());
            } else {
                blobs.0 += 1;
                blobs.1 += meta.len();
            }
        }
    }
    if blobs.0 > 0 {
        all += blobs.1;
        let _ = writeln!(text, "{place} blobs: {} files, {} bytes", blobs.0, blobs.1);
    }
    let _ = writeln!(text, "{place} total: {all} bytes");
    text
}

/// A slot that never trades scores exactly 0 under `account.trading_net`
/// on every seed (the `none` baseline on jump crash, where `account.net` is
/// the revaluation of its endowment, millions), while `account.net` is not 0.
#[test]
#[ignore = "release gate: make gate"]
fn a_slot_that_never_trades_scores_zero() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-never-trades");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("runs")).expect("runs");
    let reg = Registry::new(root.join("registry"));
    reg.init().expect("init");
    let mapping = gate_config(MAX_STEPS, PERP, RM3_DAY.0).expect("mapping");
    let none = member("none", &mapping).expect("none");
    let jobs: Vec<(u8, u64)> = (1..=4).map(|s| (0, s)).collect();
    let accounts: Vec<u32> = slots().agents().iter().map(|(_, c)| c.0).collect();
    for (_, (seed, id, score)) in baselines(
        &reg,
        &root,
        "jump-crash",
        &none,
        EvalRole::Baseline,
        [1; 32],
        &jobs,
    ) {
        assert_eq!(score, Decimal::ZERO, "seed {seed}: trading_net");
        let hex: String = id.iter().map(|x| format!("{x:02x}")).collect();
        let summary =
            std::fs::read(reg.entry_dir(&hex).join(xynthex_registry::SUMMARY)).expect("summary");
        let net = xynthex_registry::training_ops2::summary_score(
            &summary,
            &accounts,
            "account.net",
            None,
            &[],
        )
        .expect("net");
        assert_ne!(
            net,
            Decimal::ZERO,
            "seed {seed}: account.net is the endowment's revaluation"
        );
    }
}

/// account.trading_net on the endowment's lane (XM6-17d): a slot that fills
/// on the lane holding its endowment (spot) is refused, the score being
/// undefined there; a slot that trades only the perpetual scores exactly
/// its trading PnL, the perpetual lane's net, which is `account.net` less
/// the spot lane's revaluation.
#[test]
#[ignore = "release gate: make gate"]
fn trading_net_on_the_endowment_lane() {
    use xynthex_registry::training_ops2::{endowment_lanes, summary_score};
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bench-endowment-lane");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("runs")).expect("runs");
    let reg = Registry::new(root.join("registry"));
    reg.init().expect("init");
    let base = scenario("jump-crash", 0).expect("scenario");
    let accounts: Vec<u32> = slots().agents().iter().map(|(_, c)| c.0).collect();
    let score_of = |name: &str, act: Act| {
        let d = root.join(format!("runs/{name}"));
        episode(&d, &base, EvalRole::Training, BEFORE, 5, [3; 32], act);
        let id = added(
            reg.add_with(&d, false, Form::Episode, &clean())
                .expect("adds"),
        );
        let summary =
            std::fs::read(reg.entry_dir(&id).join(xynthex_registry::SUMMARY)).expect("summary");
        let (m, _) = Manifest::from_file(
            &std::fs::read(reg.entry_dir(&id).join(xynthex_tape::run::MANIFEST)).expect("m"),
        )
        .expect("decode");
        let lanes = endowment_lanes(&m);
        assert_eq!(lanes, vec![0], "the spot lane holds the endowment");
        (summary, lanes)
    };
    let (spot, lanes) = score_of("spot", Act::BuyOnce(xynthex_types::InstrumentId(0)));
    let refused = summary_score(&spot, &accounts, xynthex_bench::SCORE, None, &lanes);
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("endowment lane")),
        "{refused:?}"
    );
    let (perp, lanes) = score_of("perp", Act::Big(1));
    let trading =
        summary_score(&perp, &accounts, xynthex_bench::SCORE, None, &lanes).expect("score");
    let (frames, _) = xynthex_metrics::results::read_summary_frames(&perp).expect("frames");
    let perp_net: Decimal = frames
        .iter()
        .flat_map(|a| a.lanes.iter().filter(|l| l.instrument == PERP))
        .map(|l| l.attribution.net)
        .sum();
    let net = summary_score(&perp, &accounts, "account.net", None, &[]).expect("net");
    let spot_net: Decimal = frames
        .iter()
        .flat_map(|a| a.lanes.iter().filter(|l| l.instrument.0 == 0))
        .map(|l| l.attribution.net)
        .sum();
    assert_eq!(trading, perp_net.round_dp(6), "the trading PnL");
    assert_eq!(
        trading,
        (net - spot_net).round_dp(6),
        "net less the endowment's revaluation"
    );
    assert_ne!(net, trading, "the endowment moved");
}
