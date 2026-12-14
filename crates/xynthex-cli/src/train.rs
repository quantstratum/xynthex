//! `xynthex train` (XM6-11; DES-MARL 7): the Rust half of the multi agent
//! training run. The trainer is Stable-Baselines3 PPO, run by the Python
//! script `python -m xynthex_rl_py.train` (`External`, evidence by replay
//! only); this module builds and validates its training block before the
//! first episode, and registers its sealed episodes and its record after.
//!
//! - `xynthex train block <spec.json> <out-dir>`: the format 2 block of
//!   DES-MARL 7.4 from the trainer's declared spec, validated (DES-MARL 7.4,
//!   `docs/design/registry.md` 12.1), written to `<out-dir>/block.xm`;
//!   prints `training_ref`.
//! - `xynthex train record <work-dir> [--registry <dir>] [--store <dir>]`:
//!   every sealed run under `<work-dir>/runs` added as an episode entry
//!   (training episodes stored), then `training-input-2.xm` from the block,
//!   `<work-dir>/result.json` and the entries, and `add-training`; prints
//!   the training id.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use xynthex_registry::record::Form;
use xynthex_registry::training::{Direction, Episode};
use xynthex_registry::training2::{
    Bench, EVAL_RULE_2, Fundamental, MODE_EXOGENOUS, MODE_LINEAR_IMPACT, Ppo, Profile, SEED_RULE_2,
    TRAINER_2, TRAINING_INPUT_2, TrainingBlock2, TrainingInput2,
};
use xynthex_registry::{Added, Registry};
use xynthex_scenarios::rfull::{RFullConfig, RFullControlled};
use xynthex_tape::manifest::{EvalRole, Manifest};
use xynthex_types::Decimal;
use xynthex_types::xenc::{from_bytes, to_bytes};

/// The block file `train block` writes and `train record` reads.
pub const BLOCK: &str = "block.xm";

/// The trainer's outputs `train record` reads.
pub const RESULT: &str = "result.json";

/// The profile id of the options environment with two agents (DES-MARL 2.1).
pub const PROFILE_ID: &str = "xynthex/Options2-v1";

/// The controlled agents of every XM6-11 run: `A = 2`, the slots of the
/// benchmark (DES-BENCH 3), the descriptor of the options environment.
fn slots() -> RFullControlled {
    let d = xynthex_rl::environment::controlled_descriptor();
    xynthex_bench::slots(&d.kind, &d.crate_name, &d.version, d.think)
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a Value, String> {
    v.get(name).ok_or_else(|| format!("spec: no field {name}"))
}

fn uint(v: &Value, name: &str) -> Result<u64, String> {
    field(v, name)?
        .as_u64()
        .ok_or_else(|| format!("spec: {name} is not an unsigned integer"))
}

fn uint32(v: &Value, name: &str) -> Result<u32, String> {
    u32::try_from(uint(v, name)?).map_err(|_| format!("spec: {name} above u32"))
}

/// A decimal given as a JSON string (exact; a JSON number is refused, as
/// it may be a binary float).
fn dec(v: &Value, name: &str) -> Result<Decimal, String> {
    let s = field(v, name)?
        .as_str()
        .ok_or_else(|| format!("spec: {name} is a decimal string"))?;
    Decimal::from_str(s).map_err(|e| format!("spec: {name} {s:?}: {e}"))
}

fn text(v: &Value, name: &str) -> Result<String, String> {
    field(v, name)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("spec: {name} is not a string"))
}

fn seeds(v: &Value, name: &str) -> Result<Vec<u64>, String> {
    field(v, name)?
        .as_array()
        .ok_or_else(|| format!("spec: {name} is not a list"))?
        .iter()
        .map(|s| {
            s.as_u64()
                .ok_or_else(|| format!("spec: {name}: a seed is not an unsigned integer"))
        })
        .collect()
}

fn hash32(s: &str, what: &str) -> Result<[u8; 32], String> {
    if s.len() != 64 || !s.is_ascii() {
        return Err(format!("{what}: 64 hex digits, got {}", s.len()));
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|e| format!("{what}: {e}"))?;
    }
    Ok(out)
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The scenario of a spec: the library row with the feedback term it
/// declares (`null` for exogenous; `{"lambda", "cap"}` for linear impact).
fn scenario_of(spec: &Value) -> Result<(String, RFullConfig, bool), String> {
    let name = text(spec, "scenario")?;
    let mut cfg = xynthex_bench::scenario(&name, 0)
        .ok_or_else(|| format!("spec: scenario {name:?} is not a library row"))?;
    let feedback = match field(spec, "feedback")? {
        Value::Null => false,
        f => {
            cfg.feedback = xynthex_rl_py_feedback(&text(f, "lambda")?, &text(f, "cap")?)?;
            true
        }
    };
    Ok((name, cfg, feedback))
}

/// The linear impact term of XM6-13, as the Python package declares it
/// (`xynthex_rl_py::linear_impact`, the default instrument kinds).
fn xynthex_rl_py_feedback(
    lambda: &str,
    cap: &str,
) -> Result<xynthex_driver::fundamental::Feedback, String> {
    use xynthex_driver::fundamental::{Feedback, FeedbackKinds, LinearImpactParams};
    let d = |v: &str| Decimal::from_str(v).map_err(|e| format!("spec: feedback {v:?}: {e}"));
    let f = Feedback::LinearImpact(LinearImpactParams {
        lambda: d(lambda)?,
        instruments: FeedbackKinds::DEFAULT,
        cap: d(cap)?,
    });
    f.validate().map_err(|e| format!("spec: feedback: {e:?}"))?;
    Ok(f)
}

/// The format 2 block of a trainer spec (DES-MARL 7.4).
///
/// # Errors
///
/// A missing or malformed field, or a block the registry's validation
/// refuses, naming the field.
pub fn block_of(spec: &Value) -> Result<TrainingBlock2, String> {
    let (_, cfg, feedback) = scenario_of(spec)?;
    let max_steps = uint(spec, "max_steps")?;
    let env = xynthex_rl::options_env::OptionsEnvConfig::gate(cfg.clone(), max_steps, 2)
        .map_err(|e| format!("spec: the options environment: {e}"))?;
    let p = &env.mapping.profile;
    let s = slots();
    let scenario_hash = xynthex_scenarios::run_files::lockstep_rfull_scenario_hash(
        &RFullConfig {
            controlled: Some(s.clone()),
            ..cfg
        },
        xynthex_scenarios::run_files::fingerprint_input(),
    )
    .map_err(|e| format!("the scenario hash: {e:?}"))?;
    let ppo_v = field(spec, "ppo")?;
    let ppo = Ppo {
        learning_rate: dec(ppo_v, "learning_rate")?,
        n_steps: uint32(ppo_v, "n_steps")?,
        batch_size: uint32(ppo_v, "batch_size")?,
        n_epochs: uint32(ppo_v, "n_epochs")?,
        gamma: dec(ppo_v, "gamma")?,
        gae_lambda: dec(ppo_v, "gae_lambda")?,
        clip_range: dec(ppo_v, "clip_range")?,
        ent_coef: dec(ppo_v, "ent_coef")?,
        vf_coef: dec(ppo_v, "vf_coef")?,
        max_grad_norm: dec(ppo_v, "max_grad_norm")?,
        net_arch: field(ppo_v, "net_arch")?
            .as_array()
            .ok_or("spec: ppo.net_arch is not a list")?
            .iter()
            .map(|n| {
                n.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| "spec: ppo.net_arch: a size is not a u32".to_owned())
            })
            .collect::<Result<_, _>>()?,
    };
    let mut packages: Vec<(String, String, [u8; 32])> = field(spec, "packages")?
        .as_array()
        .ok_or("spec: packages is not a list")?
        .iter()
        .map(|p| {
            let name = text(p, "name")?;
            let sum = hash32(&text(p, "sha256")?, &format!("spec: package {name}"))?;
            Ok((name, text(p, "version")?, sum))
        })
        .collect::<Result<_, String>>()?;
    packages.sort();
    let bench = if feedback {
        None
    } else {
        Some(Bench {
            m_bench: dec(spec, "m_bench")?,
            tuning_seeds: seeds(spec, "tuning_seeds")?,
            pilot_seeds: seeds(spec, "pilot_seeds")?,
            roster: xynthex_bench::GATE_ROSTER
                .iter()
                .map(|id| xynthex_bench::member(id, &env.mapping))
                .collect::<Result<_, _>>()?,
        })
    };
    let b = TrainingBlock2 {
        scenario_hash,
        seed_rule: SEED_RULE_2.to_owned(),
        eval_rule: EVAL_RULE_2.to_owned(),
        pool_seed: uint(spec, "pool_seed")?,
        instances: uint32(spec, "instances")?,
        episodes_per_instance: uint32(spec, "episodes_per_instance")?,
        eval_seeds: seeds(spec, "eval_seeds")?,
        noise_seeds: seeds(spec, "noise_seeds")?,
        score: xynthex_bench::SCORE.to_owned(),
        direction: Direction::Higher,
        agents: s.agents().iter().map(|(a, c)| (a.0, c.0)).collect(),
        m_learn: dec(spec, "m_learn")?,
        n_act: uint(spec, "n_act")?,
        n_fill: uint(spec, "n_fill")?,
        n_eval: uint(spec, "n_eval")?,
        n_train: uint(spec, "n_train")?,
        target: xynthex_rl::trainer::running_target(),
        profile: Profile {
            id: PROFILE_ID.to_owned(),
            spec_id: xynthex_agents::options::spec_id_text(p)?,
            e_w: u32::from(p.expiry_ranks),
            k_w: u32::from(p.strike_ranks),
            sigma_delta: p.sigma_delta,
            step_ns: p.step_ns,
            max_steps: u32::try_from(max_steps).map_err(|_| "spec: max_steps above u32")?,
            penalty: env.hedge.penalty(),
            // The options reward's unit (XM6-10d), not the hedge profile's.
            f32_unit: xynthex_rl::options_env::OPTIONS_F32_UNIT,
        },
        trainer: TRAINER_2.to_owned(),
        packages,
        ppo,
        fundamental: if feedback {
            Fundamental {
                mode: MODE_LINEAR_IMPACT.to_owned(),
                feedback: true,
            }
        } else {
            Fundamental {
                mode: MODE_EXOGENOUS.to_owned(),
                feedback: false,
            }
        },
        bench,
    };
    b.validate()?;
    Ok(b)
}

fn read_json(path: &Path) -> Result<Value, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn block(spec: &Path, out: &Path) -> Result<String, String> {
    let b = block_of(&read_json(spec)?)?;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let bytes = to_bytes(&b).map_err(|e| e.to_string())?;
    std::fs::write(out.join(BLOCK), bytes).map_err(|e| format!("{BLOCK}: {e}"))?;
    Ok(hex(&b.training_ref()?))
}

/// Every directory under `root` that holds a sealed run's manifest,
/// sorted.
fn run_dirs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if d.join(xynthex_tape::run::MANIFEST).is_file() {
            out.push(d);
            continue;
        }
        let rd = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        for e in rd {
            let p = e.map_err(|e| e.to_string())?.path();
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn record(work: &Path, reg: &Registry) -> Result<String, String> {
    let bytes = std::fs::read(work.join(BLOCK)).map_err(|e| format!("{BLOCK}: {e}"))?;
    let b: TrainingBlock2 = from_bytes(&bytes).map_err(|e| format!("{BLOCK}: {e}"))?;
    let tref = b.training_ref()?;
    let result = read_json(&work.join(RESULT))?;
    let mut episodes = Vec::new();
    for dir in run_dirs(&work.join("runs"))? {
        let raw = std::fs::read(dir.join(xynthex_tape::run::MANIFEST))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let (m, _) = Manifest::from_file(&raw).map_err(|e| format!("{}: {e:?}", dir.display()))?;
        let ls = m
            .lockstep
            .as_ref()
            .ok_or_else(|| format!("{}: no lockstep group", dir.display()))?;
        if ls.training_ref != Some(tref) {
            return Err(format!("{}: another training_ref", dir.display()));
        }
        let stored = ls.role == EvalRole::Training;
        let entry_id = match reg
            .add_form(&dir, stored, Form::Episode)
            .map_err(|e| format!("{}: {e}", dir.display()))?
        {
            // `Unchanged`: an entry of an earlier attempt, so a repeated
            // `train record` is idempotent.
            Added::New { entry_id }
            | Added::Execution { entry_id }
            | Added::Unchanged { entry_id } => entry_id,
        };
        episodes.push(Episode {
            role: ls.role,
            seed: m.run.seed,
            entry_id: hash32(&entry_id, "entry id")?,
        });
    }
    let input = TrainingInput2 {
        block: b,
        policy_before: hash32(&text(&result, "policy_before")?, "policy_before")?,
        policy_after: hash32(&text(&result, "policy_after")?, "policy_after")?,
        episodes,
        aborted_unsealed: uint(&result, "aborted_unsealed")?,
    };
    let out = work.join("trainer");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    std::fs::write(out.join(TRAINING_INPUT_2), input.to_file()?)
        .map_err(|e| format!("{TRAINING_INPUT_2}: {e}"))?;
    reg.add_training(&out)
        .map_err(|e| format!("add-training refused: {e}"))
}

/// `xynthex train <command>`.
pub fn main(args: &[&str], usage: fn() -> ExitCode) -> ExitCode {
    match args {
        ["block", spec, out] => match block(Path::new(spec), Path::new(out)) {
            Ok(tref) => {
                println!("training_ref {tref}");
                // The running build, which `add` checks against each
                // manifest's: the trainer refuses a mismatch before training.
                let b = xynthex_registry::RunningBuild::current().build;
                let state = if b.dirty { "dirty" } else { "clean" };
                println!("build {} {state}", b.git_commit);
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("train block: {e}");
                ExitCode::FAILURE
            }
        },
        ["record", rest @ ..] => {
            let mut root = PathBuf::from("registry");
            let mut store: Option<PathBuf> = None;
            let mut work: Option<PathBuf> = None;
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match (*a, it.clone().next()) {
                    ("--registry", Some(p)) => {
                        root = PathBuf::from(p);
                        it.next();
                    }
                    ("--store", Some(p)) => {
                        store = Some(PathBuf::from(p));
                        it.next();
                    }
                    (w, _) if !w.starts_with('-') && work.is_none() => {
                        work = Some(PathBuf::from(w));
                    }
                    _ => return usage(),
                }
            }
            let Some(work) = work else { return usage() };
            let mut reg = Registry::new(root);
            if let Some(s) = store {
                reg = reg.with_store(s);
            }
            match record(&work, &reg) {
                Ok(id) => {
                    println!("training record {id}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("train record: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => usage(),
    }
}
