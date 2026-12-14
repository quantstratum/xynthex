//! `xynthex bench row` and `xynthex bench submit` (XM6-21a; DES-BENCH 5.2,
//! 9 and 10.1): the baselines of one benchmark row from its training
//! record, and the benchmark record from the rows.
//!
//! - `bench row <scenario> --training <id> --registry <dir> --store <dir>`
//!   (and `--work <dir>`, `--jobs <n>`) reads the row's training record (a
//!   format 2 block with `bench`) and checks, before any run, what
//!   `add-benchmark` checks of the block: the scenario's controlled hash at
//!   this commit, the slots, the score, the options `SpecId`, the decision
//!   step, `max_commands`, `|E_s|`, `m_bench`, no pilot seeds, and that
//!   this build simulates as the training's evaluations did (core
//!   fingerprint and `Cargo.lock`); a dirty build is refused. It then runs
//!   every tuned roster member at each of its points on `U_s` (role
//!   `Tuning`, stored entries), chooses each point with
//!   [`xynthex_registry::bench::choose`], runs every member at its chosen
//!   point on `E_s` (role `Baseline`, repository entries), adds each run as
//!   a tapeless entry and writes the row's `benchmark-input.xm` to
//!   `<work>/rows/<scenario>/`. The runs go to `<work>/runs/`; a run
//!   directory already there, sealed, of the same configuration, group and
//!   build, is not simulated again, and its add finds the entry unchanged.
//! - `bench submit <work> --feedback <training-id> --registry <dir>`
//!   `--store <dir>` gathers the rows under `<work>/rows/`, writes
//!   `<work>/benchmark-input.xm` with the gate item 1 feedback record and
//!   adds it with `add-benchmark` (DES-REG 12.4).

use std::path::{Path, PathBuf};
use xynthex_registry::bench::{
    BENCHMARK_INPUT, BenchmarkInput, MIN_E_S, PointRuns, RowInput, Run, Scored, choose,
};
use xynthex_registry::record::Form;
use xynthex_registry::training_ops2::{endowment_lanes, summary_score};
use xynthex_registry::training2::{Member, TrainingRecord2, is_eval2};
use xynthex_registry::{Added, Registry, RunningBuild};
use xynthex_rl::options::{
    OptionsMappingConfig, gate_max_commands, options_gate_config, spec_id_text,
};
use xynthex_scenarios::rfull::{RFullConfig, RFullControlled};
use xynthex_scenarios::run_files::{fingerprint_input, rfull_config_of, write_rfull_baseline_run};
use xynthex_tape::manifest::{BenchmarkGroup, EvalRole, Manifest};
use xynthex_types::Decimal;

/// The row directories under the work directory.
const ROWS: &str = "rows";

/// A 32 byte id as 64 lowercase hex digits, the form the registry names
/// its directories by.
fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// The two benchmark slots with the controlled agents' descriptor, as
/// `bench baseline` and the registry's scenario bindings take them.
#[must_use]
pub fn slots() -> RFullControlled {
    let d = xynthex_rl::environment::controlled_descriptor();
    xynthex_bench::slots(&d.kind, &d.crate_name, &d.version, d.think)
}

/// What a row's runs share.
struct Ctx<'a> {
    reg: &'a Registry,
    runs: PathBuf,
    scenario: &'a str,
    training_ref: [u8; 32],
    slots: RFullControlled,
    mapping: OptionsMappingConfig,
    max_steps: u64,
    max_commands: u64,
    running: RunningBuild,
    jobs: usize,
    /// The block's score and its accounts (12.1), as `add-benchmark`
    /// scores the entries.
    score: String,
    accounts: Vec<u32>,
}

/// Whether `dir` already holds the sealed run of `cfg` and `group` on
/// `seed`, written by this build.
fn reusable(c: &Ctx<'_>, dir: &Path, cfg: &RFullConfig, group: &BenchmarkGroup, seed: u64) -> bool {
    let Ok(bytes) = std::fs::read(dir.join(xynthex_tape::run::MANIFEST)) else {
        return false;
    };
    let Ok((m, _)) = Manifest::from_file(&bytes) else {
        return false;
    };
    m.results.is_some()
        && m.benchmark.as_ref() == Some(group)
        && m.run.seed == seed
        && m.build == c.running.build
        && rfull_config_of(&m).is_ok_and(|have| &have == cfg)
}

/// Writes one baseline or tuning run of `member` at `point` on `seed`,
/// unless `dir` already holds it.
fn write_run(
    c: &Ctx<'_>,
    m: &Member,
    role: EvalRole,
    point: u8,
    seed: u64,
    dir: &Path,
) -> Result<(), String> {
    let scenario = xynthex_bench::scenario(c.scenario, seed)
        .ok_or_else(|| format!("unknown library scenario {}", c.scenario))?;
    let cfg = xynthex_bench::baseline_config(
        &scenario,
        c.slots.clone(),
        m,
        point,
        c.max_commands,
        c.max_steps,
        seed,
    )?;
    let group = xynthex_bench::group(
        role,
        c.training_ref,
        m,
        point,
        &c.slots,
        c.max_steps,
        &c.mapping,
    )?;
    if reusable(c, dir, &cfg, &group, seed) {
        return Ok(());
    }
    let run = xynthex_scenarios::baseline_run::run(&cfg)?;
    let _ = std::fs::remove_dir_all(dir);
    write_rfull_baseline_run(dir, &cfg, &run, Some(group), fingerprint_input())
        .map_err(|e| format!("{}: {e:?}", dir.display()))
        .map(|_| ())
}

/// The baseline or tuning entries of `m` at each `(point, seed)` of
/// `jobs`, `c.jobs` runs at a time, added one at a time (stored for
/// `Tuning`), with their scores (the block's score over its accounts), in
/// the order of `jobs`.
fn entries(
    c: &Ctx<'_>,
    m: &Member,
    role: EvalRole,
    jobs: &[(u8, u64)],
) -> Result<Vec<(u8, Scored)>, String> {
    let tag = match role {
        EvalRole::Tuning => "tuning",
        _ => "baseline",
    };
    let dirs: Vec<(u8, u64, PathBuf)> = jobs
        .iter()
        .map(|(p, s)| {
            (
                *p,
                *s,
                c.runs
                    .join(format!("{tag}-{}-{}-{p}-{s}", c.scenario, m.id)),
            )
        })
        .collect();
    for chunk in dirs.chunks(c.jobs.max(1)) {
        std::thread::scope(|sc| {
            let hs: Vec<_> = chunk
                .iter()
                .map(|(p, s, d)| sc.spawn(move || write_run(c, m, role, *p, *s, d)))
                .collect();
            hs.into_iter()
                .map(|h| h.join().map_err(|_| "a run panicked".to_owned())?)
                .collect::<Result<Vec<()>, String>>()
        })?;
    }
    let stored = role == EvalRole::Tuning;
    dirs.iter()
        .map(|(p, s, d)| {
            let id = match c.reg.add_with(d, stored, Form::Tapeless, &c.running) {
                Ok(
                    Added::New { entry_id }
                    | Added::Execution { entry_id }
                    | Added::Unchanged { entry_id },
                ) => entry_id,
                Err(e) => return Err(format!("{}: add refused: {e}", d.display())),
            };
            let at = c
                .reg
                .stored_dir(&id)
                .filter(|d| d.exists())
                .unwrap_or_else(|| c.reg.entry_dir(&id));
            let summary = std::fs::read(at.join(xynthex_registry::SUMMARY))
                .map_err(|e| format!("{id}: summary: {e}"))?;
            let manifest = read_manifest(&at).map_err(|e| format!("{id}: {e}"))?;
            let score = summary_score(
                &summary,
                &c.accounts,
                &c.score,
                None,
                &endowment_lanes(&manifest),
            )
            .map_err(|e| format!("{id}: score: {e}"))?;
            let entry = unhex(&id).ok_or_else(|| format!("entry id {id}"))?;
            Ok((*p, (*s, entry, score)))
        })
        .collect()
}

fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    std::fs::read(dir.join(xynthex_tape::run::MANIFEST))
        .map_err(|e| format!("manifest: {e}"))
        .and_then(|b| {
            Manifest::from_file(&b)
                .map(|(m, _)| m)
                .map_err(|e| format!("manifest: {e}"))
        })
}

/// The checks of the block against this commit and build, before any run
/// (what `add-benchmark` would refuse after the whole row; XM6-21a
/// review H1 to H3, H9). Returns the options mapping and `max_commands`.
fn check_block(
    reg: &Registry,
    rec: &TrainingRecord2,
    training_id: &str,
    scenario: &str,
    slots: &RFullControlled,
    running: &RunningBuild,
) -> Result<(OptionsMappingConfig, u64), String> {
    let t = format!("training {training_id}");
    let block = &rec.training_block;
    let bench = block
        .bench
        .as_ref()
        .ok_or_else(|| format!("{t} is not a benchmark row (no bench)"))?;
    let declared: Vec<(u32, u32)> = slots.agents().iter().map(|(a, c)| (a.0, c.0)).collect();
    if block.agents != declared {
        return Err(format!(
            "{t}: slots {:?}, not the benchmark slots {declared:?}",
            block.agents
        ));
    }
    let (controlled, _) = xynthex_bench::bindings(slots)?
        .get(scenario)
        .copied()
        .ok_or_else(|| format!("no scenario binding for {scenario}"))?;
    if block.scenario_hash != controlled {
        return Err(format!(
            "{t} is not a row of {scenario}: its block's scenario hash is not the scenario's controlled hash at this commit"
        ));
    }
    if block.score != xynthex_bench::SCORE {
        return Err(format!(
            "{t}: score {}, not the benchmark's {}",
            block.score,
            xynthex_bench::SCORE
        ));
    }
    let max_steps = u64::from(block.profile.max_steps);
    let mapping = options_gate_config(max_steps).map_err(|e| e.to_string())?;
    if block.profile.spec_id != spec_id_text(&mapping.profile)? {
        return Err(format!(
            "{t}: spec_id {}, not the options gate mapping's",
            block.profile.spec_id
        ));
    }
    if block.profile.step_ns != slots.step.0 {
        return Err(format!(
            "{t}: step_ns {}, not the slots' decision step {}",
            block.profile.step_ns, slots.step.0
        ));
    }
    if block.eval_seeds.len() < MIN_E_S {
        return Err(format!(
            "{t}: |E_s| {}, under {MIN_E_S}",
            block.eval_seeds.len()
        ));
    }
    if bench.m_bench != Decimal::from(2) {
        return Err(format!("{t}: m_bench {}, not 2", bench.m_bench));
    }
    if !bench.pilot_seeds.is_empty() {
        return Err(format!(
            "{t}: pilot records are not supported (P_s is not empty)"
        ));
    }
    if running.build.dirty {
        return Err("the running build is dirty: add would refuse every run".to_owned());
    }
    // The evaluations' simulator: the baselines must run on the same one.
    let eval = rec
        .episodes
        .iter()
        .find(|e| is_eval2(e.role))
        .ok_or_else(|| format!("{t}: no evaluation episode"))?;
    let eval_id: String = eval.entry_id.iter().map(|b| format!("{b:02x}")).collect();
    let m = read_manifest(&reg.entry_dir(&eval_id)).map_err(|e| format!("{t}: {eval_id}: {e}"))?;
    let max_commands = gate_max_commands(&mapping.profile);
    let lockstep = m
        .lockstep
        .as_ref()
        .ok_or_else(|| format!("{t}: {eval_id} has no lockstep group"))?;
    if lockstep.max_commands != max_commands {
        return Err(format!(
            "{t}: max_commands {}, not the gate's {max_commands}",
            lockstep.max_commands
        ));
    }
    let core = running
        .fingerprint
        .fingerprint()
        .map_err(|e| e.to_string())?;
    if m.core_fingerprint != core || m.build.cargo_lock != running.build.cargo_lock {
        return Err(format!(
            "{t}: its evaluations were built at {} with another core fingerprint or Cargo.lock than this build at {}: the baselines would run on another simulator",
            m.build.git_commit, running.build.git_commit
        ));
    }
    if m.build.git_commit != running.build.git_commit {
        eprintln!(
            "bench row {scenario}: training episodes at {}, baselines at {}",
            m.build.git_commit, running.build.git_commit
        );
    }
    Ok((mapping, max_commands))
}

/// The row of `scenario` from the training record `training_id`: the
/// tuning runs on `U_s` with each member's chosen point, then the baseline
/// runs on `E_s`.
///
/// # Errors
///
/// The training record is missing, invalid or fails a check of
/// `check_block`; a run or an add fails.
pub fn row(
    reg: &Registry,
    work: &Path,
    scenario: &str,
    training_id: &str,
    jobs: usize,
) -> Result<RowInput, String> {
    let tid = unhex(training_id).ok_or("--training is 64 lowercase hex digits")?;
    if !xynthex_bench::SCENARIOS.contains(&scenario) {
        return Err(format!(
            "{scenario} is not a benchmark scenario ({})",
            xynthex_bench::SCENARIOS.join(", ")
        ));
    }
    let any = reg
        .training_record(training_id)
        .map_err(|e| format!("training {training_id}: {e}"))?;
    let rec = any
        .v2()
        .ok_or_else(|| format!("training {training_id} has a format 1 block"))?;
    let slots = slots();
    let running = RunningBuild::current();
    let (mapping, max_commands) = check_block(reg, rec, training_id, scenario, &slots, &running)?;
    let block = &rec.training_block;
    let bench = block.bench.as_ref().ok_or("no bench")?;
    let c = Ctx {
        reg,
        runs: work.join("runs"),
        scenario,
        training_ref: rec.training_ref,
        max_commands,
        slots,
        mapping,
        max_steps: u64::from(block.profile.max_steps),
        running,
        jobs,
        score: block.score.clone(),
        accounts: block.accounts(),
    };
    std::fs::create_dir_all(&c.runs).map_err(|e| format!("{}: {e}", c.runs.display()))?;
    let mut tuning: Vec<(String, PointRuns)> = Vec::new();
    let mut baselines: Vec<(String, Vec<Run>)> = Vec::new();
    for m in &bench.roster {
        // `none` has no points and is not tuned (DES-BENCH 5.2).
        let point = if m.points.is_empty() {
            0
        } else {
            let n =
                u8::try_from(m.points.len()).map_err(|_| format!("{}: too many points", m.id))?;
            let jobs: Vec<(u8, u64)> = (0..n)
                .flat_map(|p| bench.tuning_seeds.iter().map(move |s| (p, *s)))
                .collect();
            let runs = entries(&c, m, EvalRole::Tuning, &jobs)?;
            let points: Vec<Vec<Scored>> = (0..n)
                .map(|p| {
                    runs.iter()
                        .filter(|(q, _)| *q == p)
                        .map(|(_, r)| *r)
                        .collect()
                })
                .collect();
            let point = choose(&points).map_err(|e| format!("{}: choice: {e}", m.id))?;
            tuning.push((
                m.id.clone(),
                points
                    .iter()
                    .map(|v| v.iter().map(|(s, id, _)| (*s, *id)).collect())
                    .collect(),
            ));
            point
        };
        eprintln!("bench row {scenario}: {} at point {point}", m.id);
        let jobs: Vec<(u8, u64)> = block.eval_seeds.iter().map(|s| (point, *s)).collect();
        let runs = entries(&c, m, EvalRole::Baseline, &jobs)?;
        baselines.push((
            m.id.clone(),
            runs.into_iter().map(|(_, (s, id, _))| (s, id)).collect(),
        ));
    }
    Ok(RowInput {
        scenario: scenario.to_owned(),
        training_id: tid,
        tuning,
        baselines,
        // `check_block` refuses a block with pilot seeds.
        pilots: Vec::new(),
    })
}

/// The directory of a row's input under `work`.
#[must_use]
pub fn row_dir(work: &Path, scenario: &str) -> PathBuf {
    work.join(ROWS).join(scenario)
}

/// Writes the row's `benchmark-input.xm` (its one row; the feedback record
/// is set by `submit`) and returns its path.
///
/// # Errors
///
/// Encoding or writing.
pub fn write_row(work: &Path, row: RowInput) -> Result<PathBuf, String> {
    let dir = row_dir(work, &row.scenario);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let input = BenchmarkInput {
        rows: vec![row],
        feedback: [0; 32],
    };
    let file = dir.join(BENCHMARK_INPUT);
    std::fs::write(&file, input.to_file()?).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// Gathers the rows under `<work>/rows/`, writes `<work>/benchmark-input.xm`
/// with `feedback` and adds it (`add-benchmark`); returns the benchmark
/// record id.
///
/// # Errors
///
/// No rows, a row file that does not decode or names another scenario than
/// its directory, or the refusal of `add-benchmark`.
pub fn submit(reg: &Registry, work: &Path, feedback: &str) -> Result<String, String> {
    let feedback = unhex(feedback).ok_or("--feedback is 64 lowercase hex digits")?;
    let base = work.join(ROWS);
    let mut names: Vec<String> = std::fs::read_dir(&base)
        .map_err(|e| format!("{}: {e}", base.display()))?
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(format!("no rows under {}", base.display()));
    }
    let mut rows = Vec::with_capacity(names.len());
    for name in &names {
        let file = base.join(name).join(BENCHMARK_INPUT);
        let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let input =
            BenchmarkInput::from_file(&bytes).map_err(|e| format!("{}: {e}", file.display()))?;
        match input.rows.as_slice() {
            [r] if &r.scenario == name => rows.push(r.clone()),
            _ => return Err(format!("{}: not the one row of {name}", file.display())),
        }
    }
    let input = BenchmarkInput { rows, feedback };
    std::fs::write(work.join(BENCHMARK_INPUT), input.to_file()?)
        .map_err(|e| format!("{}: {e}", work.display()))?;
    reg.add_benchmark(work).map_err(|e| e.to_string())
}
