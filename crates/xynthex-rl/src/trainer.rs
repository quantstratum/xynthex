//! The baseline, the learner and the trainer harness of the training run
//! (X-M5 plan section 6.1; ADR 0016 sections 3, 7 and 8; XM5-16).
//!
//! - **Learner (D5 c).** A softmax policy over a declared set of action
//!   rows (the *macros*), with one logit per macro and no state input:
//!   REINFORCE with a running mean baseline, one update per episode. It
//!   sees only the environment of ADR 0016 (the rows decode through the
//!   profile's `RlSpec`, the reward is the step's `f32` reward). One thread,
//!   no wall clock, IEEE basic operations and `libm::expf`; exploration
//!   from a CORE 6 stream keyed by the training seed ([`EXPLORE`]).
//! - **Baseline.** One declared macro, sent at every decision. Its
//!   parameters hash to the block's `baseline_hash` ([`baseline_hash`]).
//! - **Harness.** [`validate`] checks the training block before any
//!   episode runs: every field of plan section 6.1 and of ADR 0016
//!   section 7, a missing or out of range value refused. [`train`] then
//!   runs the training episodes and the three evaluations on `E` and the
//!   control on `E'`, each a lockstep run written to its own directory;
//!   [`register`] adds them to a registry and writes the trainer's output
//!   that `add-training` reads (DES-REG 4.2).
//!
//! The policies sample in evaluation too: the control samples the uniform
//! initial policy, the trained policy its learned one, each from a stream
//! keyed by the evaluation seed and the role ([`EVAL`]).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use rust_decimal::Decimal;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_registry::training::{
    Direction, Episode as RecordEpisode, MIN_N_EVAL, SCORES, SEED_RULE, TRAINING_INPUT,
    TrainingBlock, TrainingInput, role_tag, score_direction,
};
use xynthex_registry::{Added, Registry, RunningBuild};
use xynthex_scenarios::rm2::Rm2Config;
use xynthex_tape::manifest::{EvalRole, LockstepEnd};
use xynthex_types::AgentId;
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError, from_bytes, to_bytes};

use crate::environment::{Action, Env, EnvConfig, EnvError, episode_seed, policy_hash};
use crate::profile::{Profile, gate_profile};

/// The profile: [`gate_profile`].
pub const PROFILE: &str = "gate";
/// The learner.
pub const TRAINER: &str = "xynthex-rl/softmax-reinforce";
/// The learner's version: this crate's.
pub const TRAINER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The baseline: one declared macro at every decision.
pub const BASELINE: &str = "xynthex-rl/fixed-macro";
/// The training targets a block may declare: the reference targets, as
/// the manifest's `build.target_triple` names them.
pub const TARGETS: [&str; 2] = ["x86_64-linux", "aarch64-macos"];
/// The largest learning rate the harness accepts.
pub const MAX_LEARNING_RATE: f32 = 100.0;
/// The controlled agent.
pub const AGENT: AgentId = AgentId(2);
/// Its account, which the score reads.
pub const ACCOUNT: u32 = 2;
/// Exploration of training episode `k`: stream `(EXPLORE, 0, k)` of the
/// training seed.
pub const EXPLORE: Domain = Domain(0x0101);
/// Sampling in an evaluation episode: stream `(EVAL, role tag, 0)` of the
/// evaluation seed.
pub const EVAL: Domain = Domain(0x0102);
/// The domain of [`baseline_hash`].
pub const BASELINE_DOMAIN: &str = "xynthex-rl/1 baseline";
/// The largest `n_train` the harness accepts.
pub const MAX_N_TRAIN: u64 = 10_000;

/// The learner's declared parameters, `trainer_params` of the block.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainerParams {
    /// `max_steps` of the profile.
    pub max_steps: u64,
    /// The action rows the policy chooses from, each a row of the M4-01
    /// action heads that decodes through the profile.
    pub macros: Vec<Vec<u64>>,
    /// The learning rate, `f32` bits.
    pub learning_rate: u32,
}

impl Encode for TrainerParams {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        self.max_steps.encode(out)?;
        self.macros.encode(out)?;
        self.learning_rate.encode(out)
    }
}

impl Decode for TrainerParams {
    const MIN_SIZE: usize = 16;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        Ok(Self {
            max_steps: u64::decode(d)?,
            macros: Vec::decode(d)?,
            learning_rate: u32::decode(d)?,
        })
    }
}

impl TrainerParams {
    /// The gate learner: 20 steps; symmetric quotes on the future at each
    /// offset and size of the profile, and one sided quotes at the touch.
    #[must_use]
    pub fn gate() -> Self {
        let mut macros = Vec::new();
        for offset in 0..3 {
            for size in 0..2 {
                macros.push(vec![1, 0, offset, offset, size, size, 0]);
            }
        }
        macros.push(vec![2, 0, 0, 0, 1, 0, 0]);
        macros.push(vec![3, 0, 0, 0, 0, 1, 0]);
        Self {
            max_steps: 20,
            macros,
            learning_rate: 4.0_f32.to_bits(),
        }
    }

    /// The learning rate.
    #[must_use]
    pub fn learning_rate(&self) -> f32 {
        f32::from_bits(self.learning_rate)
    }

    /// The encoding stored in the block.
    ///
    /// # Errors
    ///
    /// An encoding error.
    pub fn to_bytes(&self) -> Result<Vec<u8>, XencError> {
        to_bytes(self)
    }
}

/// The gate baseline's macro: the tightest symmetric quote at the small
/// size.
#[must_use]
pub fn gate_baseline() -> Vec<u64> {
    vec![1, 0, 0, 0, 0, 0, 0]
}

/// The baseline hash of `row`: BLAKE3 of [`BASELINE_DOMAIN`] as an `xenc`
/// string followed by the row's encoding.
///
/// # Errors
///
/// An encoding error.
pub fn baseline_hash(row: &[u64]) -> Result<[u8; 32], XencError> {
    let mut out = Vec::new();
    BASELINE_DOMAIN.encode(&mut out)?;
    row.encode(&mut out)?;
    Ok(*blake3::hash(&out).as_bytes())
}

/// The `SpecId` of a profile as the block records it.
#[must_use]
pub fn spec_id_text(profile: &Profile) -> String {
    xynthex_agents::options::spec_id_string(profile.spec_id())
}

/// The training scenario: R-M2 short (`Rm2Config::short`) with the parity
/// arbitrageur off and the noise trader on; the controlled agent trades on
/// the arbitrageur's account (ADR 0016 section 12, "Scenario"). The block
/// names it by its seed free scenario hash ([`scenario_hash`]).
#[must_use]
pub fn scenario() -> Rm2Config {
    base()
}

/// The seed free scenario hash (CORE 7.1) of the training scenario under
/// `profile`: the hash every episode's manifest gives.
///
/// # Errors
///
/// The environment's refusal.
pub fn scenario_hash(profile: &Profile) -> Result<[u8; 32], HarnessError> {
    let env = Env::new(config(
        profile.clone(),
        None,
        EvalRole::Training,
        None,
        [0; 32],
    ))?;
    Ok(env.scenario_hash()?)
}

/// The target triple of this build, as the manifest records it.
#[must_use]
pub fn running_target() -> String {
    let input = xynthex_scenarios::run_files::fingerprint_input();
    xynthex_scenarios::run_files::running_build(&input).target_triple
}

/// The parameters of the gate's training run.
#[derive(Debug, Clone)]
pub struct GateTraining {
    /// The training seed.
    pub training_seed: u64,
    /// `E`.
    pub eval_seeds: std::ops::RangeInclusive<u64>,
    /// `E'`.
    pub noise_seeds: std::ops::RangeInclusive<u64>,
    /// `n_train`.
    pub n_train: u64,
}

/// The gate's training run (X-M5 plan 6.1; ADR 0016 section 7), recorded
/// by `xynthex record training` and run by the CI training test:
/// `n_eval = |E| = |E'| = 10`, the minimum; `E` and `E'` are disjoint from
/// each other and from the training seeds the seed rule derives.
pub const GATE_TRAINING: GateTraining = GateTraining {
    training_seed: 11,
    eval_seeds: 1_001..=1_010,
    noise_seeds: 2_001..=2_010,
    n_train: 24,
};

/// The gate's training block for `training_seed`, `E`, `E'` and `n_train`,
/// on `target`.
///
/// # Errors
///
/// An encoding error, as text.
pub fn gate_block(
    training_seed: u64,
    eval_seeds: Vec<u64>,
    noise_seeds: Vec<u64>,
    n_train: u64,
    target: &str,
) -> Result<TrainingBlock, String> {
    let params = TrainerParams::gate();
    let profile = gate_profile(params.max_steps).map_err(|e| e.to_string())?;
    Ok(TrainingBlock {
        scenario_hash: scenario_hash(&profile).map_err(|e| e.to_string())?,
        training_seed,
        seed_rule: SEED_RULE.to_owned(),
        n_eval: u64::try_from(eval_seeds.len()).map_err(|e| e.to_string())?,
        eval_seeds,
        noise_seeds,
        baseline: BASELINE.to_owned(),
        baseline_hash: baseline_hash(&gate_baseline()).map_err(|e| e.to_string())?,
        score: "account.net".to_owned(),
        account: ACCOUNT,
        direction: Direction::Higher,
        m_learn: Decimal::from(2),
        n_train,
        n_act: 1,
        n_fill: 1,
        target: target.to_owned(),
        profile: PROFILE.to_owned(),
        spec_id: spec_id_text(&profile),
        trainer: TRAINER.to_owned(),
        trainer_version: TRAINER_VERSION.to_owned(),
        trainer_params: params.to_bytes().map_err(|e| e.to_string())?,
    })
}

/// Why the harness refused a block or a run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HarnessError {
    /// A field of the block is missing or out of range; nothing ran.
    #[error("training block: {field}: {reason}")]
    Block {
        /// The field.
        field: &'static str,
        /// Why.
        reason: String,
    },
    /// The environment refused.
    #[error("environment: {0}")]
    Env(String),
    /// An episode did not end `Truncated` or `Terminated`.
    #[error("episode {0} did not end")]
    Unended(String),
    /// A registry refusal.
    #[error("registry: {0}")]
    Registry(String),
    /// A file system error.
    #[error("io: {0}")]
    Io(String),
    /// A policy value that is not finite.
    #[error("not finite: {0}")]
    NonFinite(String),
    /// A run or an episode on another target than the block's.
    #[error("target: the block declares {block}, the run is on {run}")]
    Target {
        /// The block's.
        block: String,
        /// The run's.
        run: String,
    },
}

impl From<EnvError> for HarnessError {
    fn from(e: EnvError) -> Self {
        Self::Env(e.to_string())
    }
}

fn bad(field: &'static str, reason: impl Into<String>) -> HarnessError {
    HarnessError::Block {
        field,
        reason: reason.into(),
    }
}

/// A block the harness accepted.
#[derive(Debug, Clone)]
pub struct Validated {
    /// The block.
    pub block: TrainingBlock,
    /// Its learner parameters.
    pub params: TrainerParams,
    /// The baseline's macro.
    pub baseline: Vec<u64>,
    /// The profile.
    pub profile: Profile,
    /// `training_ref`.
    pub training_ref: [u8; 32],
}

/// Checks `block` before any episode runs (plan 6.1; ADR 0016 sections 3
/// and 7): the scenario, the seed rule and the disjoint seed sets, the
/// baseline and its hash, the score, its account and direction, `m_learn`,
/// `n_train`, `n_act`, `n_fill`, `n_eval`, the target, the profile and its
/// `SpecId`, and the trainer with its version and parameters.
///
/// # Errors
///
/// [`HarnessError::Block`] naming the first field refused.
pub fn validate(block: &TrainingBlock) -> Result<Validated, HarnessError> {
    if block.seed_rule != SEED_RULE {
        return Err(bad("seed_rule", format!("`{}`", block.seed_rule)));
    }
    if block.n_eval < MIN_N_EVAL {
        return Err(bad(
            "n_eval",
            format!("{} under {MIN_N_EVAL}", block.n_eval),
        ));
    }
    if block.n_train == 0 || block.n_train > MAX_N_TRAIN {
        return Err(bad(
            "n_train",
            format!("{} not in 1..={MAX_N_TRAIN}", block.n_train),
        ));
    }
    if block.n_act == 0 {
        return Err(bad("n_act", "0"));
    }
    if block.n_fill == 0 {
        return Err(bad("n_fill", "0"));
    }
    let e: BTreeSet<u64> = block.eval_seeds.iter().copied().collect();
    let e2: BTreeSet<u64> = block.noise_seeds.iter().copied().collect();
    if e.len() != block.eval_seeds.len() {
        return Err(bad("eval_seeds", "a repeated seed"));
    }
    if e2.len() != block.noise_seeds.len() {
        return Err(bad("noise_seeds", "a repeated seed"));
    }
    if (e.len() as u64) < block.n_eval {
        return Err(bad("eval_seeds", format!("|E| = {} under n_eval", e.len())));
    }
    if e2.len() != e.len() {
        return Err(bad("noise_seeds", "|E'| != |E|"));
    }
    if !e.is_disjoint(&e2) {
        return Err(bad("noise_seeds", "E' meets E"));
    }
    for k in 0..block.n_train {
        let k = u32::try_from(k).map_err(|_| bad("n_train", "too large"))?;
        let s = episode_seed(block.training_seed, k);
        if e.contains(&s) || e2.contains(&s) {
            return Err(bad(
                "training_seed",
                format!("training episode {k} has seed {s}, in E or E'"),
            ));
        }
    }
    if block.baseline != BASELINE {
        return Err(bad("baseline", format!("`{}`", block.baseline)));
    }
    if !SCORES.contains(&block.score.as_str()) {
        return Err(bad("score", format!("`{}`", block.score)));
    }
    if score_direction(&block.score) != Some(block.direction) {
        return Err(bad(
            "direction",
            format!("{:?} for `{}`", block.direction, block.score),
        ));
    }
    if block.account != ACCOUNT {
        return Err(bad(
            "account",
            format!("{} is not the controlled agent's", block.account),
        ));
    }
    let m100 = block.m_learn.checked_mul(Decimal::from(100));
    if block.m_learn < Decimal::from(2) || m100.is_none_or(|m| m.fract() != Decimal::ZERO) {
        return Err(bad("m_learn", "under 2 or with more than 2 decimals"));
    }
    if !TARGETS.contains(&block.target.as_str()) {
        return Err(bad("target", format!("`{}`", block.target)));
    }
    if block.profile != PROFILE {
        return Err(bad("profile", format!("`{}`", block.profile)));
    }
    if block.trainer != TRAINER {
        return Err(bad("trainer", format!("`{}`", block.trainer)));
    }
    if block.trainer_version != TRAINER_VERSION {
        return Err(bad(
            "trainer_version",
            format!("`{}`", block.trainer_version),
        ));
    }
    let params: TrainerParams =
        from_bytes(&block.trainer_params).map_err(|e| bad("trainer_params", e.to_string()))?;
    let lr = params.learning_rate();
    if !lr.is_finite() || lr <= 0.0 || lr > MAX_LEARNING_RATE {
        return Err(bad(
            "trainer_params",
            format!("the learning rate is not in (0, {MAX_LEARNING_RATE}]"),
        ));
    }
    if params.max_steps == 0 {
        return Err(bad("trainer_params", "max_steps 0"));
    }
    if params.macros.len() < 2 {
        return Err(bad("trainer_params", "fewer than two macros"));
    }
    let profile = gate_profile(params.max_steps).map_err(|e| bad("profile", e.to_string()))?;
    if block.spec_id != spec_id_text(&profile) {
        return Err(bad("spec_id", format!("`{}`", block.spec_id)));
    }
    let row =
        |r: &[u64]| -> Option<Vec<usize>> { r.iter().map(|v| usize::try_from(*v).ok()).collect() };
    for m in &params.macros {
        let heads = row(m).ok_or_else(|| bad("trainer_params", "a macro head"))?;
        let decoded = profile
            .spec()
            .decode_action(&heads)
            .map_err(|e| bad("trainer_params", format!("macro {m:?}: {e}")))?;
        if !crate::account::mapped(&decoded.action) {
            return Err(bad("trainer_params", format!("macro {m:?} is not mapped")));
        }
    }
    if scenario_hash(&profile)? != block.scenario_hash {
        return Err(bad("scenario_hash", "not the training scenario's"));
    }
    let baseline = gate_baseline();
    let hash = baseline_hash(&baseline).map_err(|e| bad("baseline_hash", e.to_string()))?;
    if hash != block.baseline_hash {
        return Err(bad("baseline_hash", "not the baseline's parameters"));
    }
    let training_ref = block.training_ref().map_err(|e| bad("training_ref", e))?;
    Ok(Validated {
        block: block.clone(),
        params,
        baseline,
        profile,
        training_ref,
    })
}

/// The learner's policy: one logit per macro.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    /// The logits, in macro order.
    pub logits: Vec<f32>,
}

impl Policy {
    /// The uniform policy over `n` macros.
    #[must_use]
    pub fn uniform(n: usize) -> Self {
        Self {
            logits: vec![0.0; n],
        }
    }

    /// The policy hash (ADR 0016 section 7).
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        policy_hash(&self.logits)
    }

    /// The softmax of the logits.
    #[must_use]
    pub fn probabilities(&self) -> Vec<f32> {
        let max = self
            .logits
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let e: Vec<f32> = self.logits.iter().map(|l| libm::expf(l - max)).collect();
        let total: f32 = e.iter().sum();
        e.iter().map(|v| v / total).collect()
    }

    /// A macro drawn from `rng`.
    ///
    /// # Errors
    ///
    /// [`HarnessError::NonFinite`] for a logit or a probability that is
    /// not finite.
    pub fn sample(&self, rng: &mut Stream) -> Result<usize, HarnessError> {
        let u = u32::try_from(rng.next_u64() >> 40).unwrap_or(0) as f32 / 16_777_216.0;
        if self.logits.iter().any(|l| !l.is_finite()) {
            return Err(HarnessError::NonFinite("a logit".to_owned()));
        }
        let p = self.probabilities();
        if p.iter().any(|v| !v.is_finite()) {
            return Err(HarnessError::NonFinite("a probability".to_owned()));
        }
        let mut acc = 0.0;
        for (i, v) in p.iter().enumerate() {
            acc += v;
            if u < acc {
                return Ok(i);
            }
        }
        Ok(p.len().saturating_sub(1))
    }

    /// One REINFORCE step over an episode's `(macro, reward)` pairs against
    /// the baseline `mean`. The logits are left unchanged if any would not
    /// be finite.
    ///
    /// # Errors
    ///
    /// [`HarnessError::NonFinite`] for a logit that would not be finite.
    pub fn update(
        &mut self,
        steps: &[(usize, f32)],
        mean: f32,
        lr: f32,
    ) -> Result<(), HarnessError> {
        let p = self.probabilities();
        let mut grad = vec![0.0_f32; self.logits.len()];
        for (a, r) in steps {
            let adv = r - mean;
            for (i, g) in grad.iter_mut().enumerate() {
                let indicator = if i == *a { 1.0 } else { 0.0 };
                *g += adv * (indicator - p[i]);
            }
        }
        let next: Vec<f32> = self
            .logits
            .iter()
            .zip(grad)
            .map(|(l, g)| l + lr * g)
            .collect();
        if next.iter().any(|l| !l.is_finite()) {
            return Err(HarnessError::NonFinite("an updated logit".to_owned()));
        }
        self.logits = next;
        Ok(())
    }
}

/// One episode of the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEpisode {
    /// Its role.
    pub role: EvalRole,
    /// Its run seed.
    pub seed: u64,
    /// Its run directory.
    pub dir: PathBuf,
}

/// The output of [`train`].
#[derive(Debug, Clone)]
pub struct TrainingRun {
    /// The block.
    pub block: TrainingBlock,
    /// The policy before training.
    pub before: Policy,
    /// The policy after training.
    pub after: Policy,
    /// Every episode, training first, then the evaluations.
    pub episodes: Vec<RunEpisode>,
}

fn base() -> Rm2Config {
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    base
}

fn config(
    profile: Profile,
    run_dir: Option<PathBuf>,
    role: EvalRole,
    training_ref: Option<[u8; 32]>,
    policy: [u8; 32],
) -> EnvConfig {
    EnvConfig {
        scenario: crate::host::Scenario::Rm2(base()),
        profile,
        run_dir,
        role,
        training_ref,
        policy_hash: policy,
        second_agent: false,
        // A venue wide rate limit is a test device (ADR 0016 section 13):
        // never in a training profile.
        rate_limit: None,
        direct_view: false,
    }
}

fn env(v: &Validated, root: &Path, role: EvalRole, policy: [u8; 32]) -> Result<Env, HarnessError> {
    let dir = root.join(format!("{role:?}").to_lowercase());
    fs::create_dir_all(&dir).map_err(|e| HarnessError::Io(e.to_string()))?;
    Ok(Env::new(config(
        v.profile.clone(),
        Some(dir),
        role,
        Some(v.training_ref),
        policy,
    ))?)
}

fn heads(row: &[u64]) -> Vec<usize> {
    row.iter()
        .map(|v| usize::try_from(*v).unwrap_or(usize::MAX))
        .collect()
}

/// Runs one episode on `env` from `seed`, choosing each decision's macro
/// with `choose`; returns `(macro, reward)` per step and the run directory.
fn episode(
    env: &mut Env,
    seed: u64,
    policy: [u8; 32],
    mut choose: impl FnMut() -> Result<usize, HarnessError>,
    macros: &[Vec<u64>],
) -> Result<(Vec<(usize, f32)>, PathBuf), HarnessError> {
    let mut steps = Vec::new();
    let reset = env.reset_with_policy(seed, &[(AGENT, policy)])?;
    if reset.end.is_none() {
        loop {
            let m = choose()?;
            let out = env.step(&[Action {
                agent: AGENT,
                heads: heads(&macros[m]),
            }])?;
            let r = out.agents.first().map_or(0.0, |a| a.reward_f32);
            steps.push((m, r));
            if out.end.is_some() {
                break;
            }
        }
    }
    let ep = env
        .last_episode()
        .ok_or_else(|| HarnessError::Unended(format!("seed {seed}")))?;
    let (dir, manifest) = ep
        .written
        .clone()
        .ok_or_else(|| HarnessError::Unended(format!("seed {seed}: not written")))?;
    let end = manifest
        .results
        .as_ref()
        .and_then(|r| r.lockstep.as_ref())
        .and_then(|l| l.end);
    if !matches!(end, Some(LockstepEnd::Truncated | LockstepEnd::Terminated)) {
        return Err(HarnessError::Unended(format!("seed {seed}: {end:?}")));
    }
    Ok((steps, dir))
}

/// One evaluation: its role, its seeds, the policy (none for the
/// baseline) and the policy hash its episodes carry.
type Evaluation<'a> = (EvalRole, &'a [u64], Option<&'a Policy>, [u8; 32]);

/// Validates `block`, then runs the training episodes and the evaluations,
/// each written under `root/<role>/`.
///
/// # Errors
///
/// A [`HarnessError`]; a refused block runs nothing and writes nothing.
pub fn train(block: &TrainingBlock, root: &Path) -> Result<TrainingRun, HarnessError> {
    let v = validate(block)?;
    let run = running_target();
    if v.block.target != run {
        return Err(HarnessError::Target {
            block: v.block.target.clone(),
            run,
        });
    }
    let macros = &v.params.macros;
    let lr = v.params.learning_rate();
    let before = Policy::uniform(macros.len());
    let mut policy = before.clone();
    let mut episodes = Vec::new();
    // Training.
    let mut env_t = env(&v, root, EvalRole::Training, before.hash())?;
    let mut mean = 0.0_f32;
    let mut seen = 0.0_f32;
    for k in 0..v.block.n_train {
        let k = u32::try_from(k).map_err(|_| bad("n_train", "too large"))?;
        let seed = episode_seed(v.block.training_seed, k);
        let mut rng = Stream::new(v.block.training_seed, StreamKey::new(EXPLORE, 0, k));
        let current = policy.clone();
        let (steps, dir) = episode(
            &mut env_t,
            seed,
            current.hash(),
            || current.sample(&mut rng),
            macros,
        )?;
        policy.update(&steps, mean, lr)?;
        for (_, r) in &steps {
            seen += 1.0;
            mean += (r - mean) / seen;
        }
        episodes.push(RunEpisode {
            role: EvalRole::Training,
            seed,
            dir,
        });
    }
    let after = policy;
    // Evaluations.
    let baseline = macros
        .iter()
        .position(|m| *m == v.baseline)
        .unwrap_or(macros.len());
    let mut all = macros.clone();
    if baseline == macros.len() {
        all.push(v.baseline.clone());
    }
    let plan: [Evaluation<'_>; 4] = [
        (
            EvalRole::Baseline,
            &v.block.eval_seeds,
            None,
            v.block.baseline_hash,
        ),
        (
            EvalRole::Control,
            &v.block.eval_seeds,
            Some(&before),
            before.hash(),
        ),
        (
            EvalRole::Trained,
            &v.block.eval_seeds,
            Some(&after),
            after.hash(),
        ),
        (
            EvalRole::NoiseFloor,
            &v.block.noise_seeds,
            Some(&before),
            before.hash(),
        ),
    ];
    for (role, seeds, pol, hash) in plan {
        let mut e = env(&v, root, role, hash)?;
        for seed in seeds {
            let mut rng = Stream::new(*seed, StreamKey::new(EVAL, u32::from(role_tag(role)), 0));
            let (_, dir) = match pol {
                Some(p) => episode(&mut e, *seed, hash, || p.sample(&mut rng), &all)?,
                None => episode(&mut e, *seed, hash, || Ok(baseline), &all)?,
            };
            episodes.push(RunEpisode {
                role,
                seed: *seed,
                dir,
            });
        }
    }
    Ok(TrainingRun {
        block: v.block,
        before,
        after,
        episodes,
    })
}

fn id_bytes(id: &str) -> Result<[u8; 32], HarnessError> {
    let mut out = [0u8; 32];
    if id.len() != 64 {
        return Err(HarnessError::Registry(format!("entry id `{id}`")));
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&id[2 * i..2 * i + 2], 16)
            .map_err(|_| HarnessError::Registry(format!("entry id `{id}`")))?;
    }
    Ok(out)
}

/// Adds every episode of `run` to `reg` as `running`, then writes the
/// trainer's output `training-input.xm` into `out` for `add-training`.
/// Every episode is a repository entry (`docs/design/registry.md` 5 and 8,
/// as amended by XM5-18).
///
/// # Errors
///
/// A refusal of `add`, or a write error.
pub fn register(
    reg: &Registry,
    run: &TrainingRun,
    running: &RunningBuild,
    out: &Path,
) -> Result<TrainingInput, HarnessError> {
    let mut episodes = Vec::with_capacity(run.episodes.len());
    for ep in &run.episodes {
        let bytes = fs::read(ep.dir.join(xynthex_tape::run::MANIFEST))
            .map_err(|e| HarnessError::Io(format!("{}: {e}", ep.dir.display())))?;
        let (m, _) = xynthex_tape::manifest::Manifest::from_file(&bytes)
            .map_err(|e| HarnessError::Registry(format!("{}: {e}", ep.dir.display())))?;
        if m.build.target_triple != run.block.target {
            return Err(HarnessError::Target {
                block: run.block.target.clone(),
                run: m.build.target_triple,
            });
        }
        let added = reg
            .add_as(&ep.dir, false, running)
            .map_err(|e| HarnessError::Registry(format!("{}: {e}", ep.dir.display())))?;
        let id = match added {
            Added::New { entry_id }
            | Added::Execution { entry_id }
            | Added::Unchanged { entry_id } => entry_id,
        };
        episodes.push(RecordEpisode {
            role: ep.role,
            seed: ep.seed,
            entry_id: id_bytes(&id)?,
        });
    }
    let input = TrainingInput {
        block: run.block.clone(),
        policy_before: run.before.hash(),
        policy_after: run.after.hash(),
        episodes,
    };
    let bytes = input.to_file().map_err(HarnessError::Registry)?;
    fs::create_dir_all(out).map_err(|e| HarnessError::Io(e.to_string()))?;
    fs::write(out.join(TRAINING_INPUT), bytes).map_err(|e| HarnessError::Io(e.to_string()))?;
    Ok(input)
}

/// The scored account's figures of an episode in `reg`, read from its
/// `results.xr` with the whole file reader (DES-METRICS 10).
///
/// # Errors
///
/// A missing entry or file, or a file that does not read.
pub fn episode_figures(
    reg: &Registry,
    entry_id: &[u8; 32],
) -> Result<xynthex_metrics::results::Account, HarnessError> {
    let id: String = entry_id.iter().map(|b| format!("{b:02x}")).collect();
    let bytes = fs::read(reg.entry_dir(&id).join(xynthex_registry::RESULTS))
        .map_err(|e| HarnessError::Io(format!("{id}: {e}")))?;
    let results = xynthex_metrics::results::read(&bytes)
        .map_err(|e| HarnessError::Registry(format!("{id}: {e}")))?;
    results
        .accounts
        .into_iter()
        .find(|a| a.account.0 == ACCOUNT)
        .ok_or_else(|| HarnessError::Registry(format!("{id}: no account {ACCOUNT}")))
}
