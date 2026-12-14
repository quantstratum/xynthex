//! The training block format 2 and the training record format 2
//! (`docs/design/registry.md` 12.1; DES-MARL 7.4; ADR 0016 16.3): several
//! slot accounts, the host seed rules, the trainer and its packages, the PPO
//! parameters, the profile, the ADR 0006 mode and, for a benchmark row, the
//! roster and its points (`bench`). A format 1 record (X-M5) keeps its
//! bytes and its id: the two formats are told apart by the record's
//! leading `format` field.

use std::collections::BTreeSet;
use xynthex_tape::frame::put_frame;
use xynthex_tape::manifest::EvalRole;
use xynthex_types::Decimal;
use xynthex_types::xenc::{Decode, Decoder, Encode, XencError, from_bytes, to_bytes};

use crate::record::blake3;
use crate::training::{
    Direction, Episode, KIND_RECORD, MIN_N_EVAL, Scores, TRAINING, TrainingRecord, episode_seed,
    framed, score_direction, training_id, unframe,
};

type XResult<T> = core::result::Result<T, XencError>;

/// The format of a training record whose block is format 2.
pub const TRAINING_FORMAT_2: u16 = 2;

/// The trainer's output for a format 2 block, in the directory
/// `add-training` reads.
pub const TRAINING_INPUT_2: &str = "training-input-2.xm";

/// The training seed rule of ADR 0016 16.3.
pub const SEED_RULE_2: &str = "xynthex-rl/2 host-episode-seed";

/// The evaluation seed rule of ADR 0016 16.3.
pub const EVAL_RULE_2: &str = "xynthex-rl/2 host-direct";

/// The trainer id of DES-MARL 7.1.
pub const TRAINER_2: &str = "sb3-ppo-shared/2";

/// The packages a format 2 block declares, sorted by name.
pub const PACKAGES: [&str; 5] = [
    "gymnasium",
    "pettingzoo",
    "stable-baselines3",
    "torch",
    "xynthex-rl-py",
];

/// The `A` values with a registered id (ADR 0016 16.1).
pub const REGISTERED_A: [u32; 2] = [1, 2];

/// The bound on `max_steps` (DES-MARL 5).
pub const MAX_STEPS: u32 = 16;

/// The roster ids of DES-BENCH 5, in roster order; `none` first.
pub const ROSTER: [&str; 5] = ["none", "mm-grid", "mm-depth", "mm-adaptive", "mm-as"];

/// The ADR 0006 mode of every benchmark run.
pub const MODE_EXOGENOUS: &str = "exogenous";

/// The ADR 0006 mode of the gate item 1 feedback run.
pub const MODE_LINEAR_IMPACT: &str = "linear-impact";

/// The points of a tuned roster member (DES-BENCH 5.1).
pub const POINTS: usize = 8;

const POINT_DOMAIN: &str = "xynthex-registry/1 point";

/// Named exact parameters, sorted by name.
pub type Params = Vec<(String, Decimal)>;

/// The hash of a parameter point: BLAKE3 of the domain as an `xenc` string
/// followed by the `xenc` of the parameters.
///
/// # Errors
///
/// Encoding errors.
pub fn point_hash(params: &Params) -> XResult<[u8; 32]> {
    let mut out = Vec::new();
    POINT_DOMAIN.encode(&mut out)?;
    params.encode(&mut out)?;
    Ok(blake3(&out))
}

macro_rules! xrecord {
    ($t:ident { $($f:ident: $ft:ty),* $(,)? }) => {
        impl Encode for $t {
            fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
                $( self.$f.encode(out)?; )*
                Ok(())
            }
        }
        impl Decode for $t {
            const MIN_SIZE: usize = 0;
            fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
                Ok(Self { $( $f: <$ft>::decode(d)?, )* })
            }
        }
    };
}

/// The PPO parameters of DES-MARL 7.4; `n_envs` is `instances * A`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ppo {
    /// Learning rate.
    pub learning_rate: Decimal,
    /// Steps per environment per update.
    pub n_steps: u32,
    /// Minibatch size.
    pub batch_size: u32,
    /// Epochs per update.
    pub n_epochs: u32,
    /// Discount.
    pub gamma: Decimal,
    /// GAE lambda.
    pub gae_lambda: Decimal,
    /// Clip range.
    pub clip_range: Decimal,
    /// Entropy coefficient; may be 0.
    pub ent_coef: Decimal,
    /// Value function coefficient.
    pub vf_coef: Decimal,
    /// Gradient norm clip.
    pub max_grad_norm: Decimal,
    /// Hidden layer sizes.
    pub net_arch: Vec<u32>,
}
xrecord!(Ppo {
    learning_rate: Decimal,
    n_steps: u32,
    batch_size: u32,
    n_epochs: u32,
    gamma: Decimal,
    gae_lambda: Decimal,
    clip_range: Decimal,
    ent_coef: Decimal,
    vf_coef: Decimal,
    max_grad_norm: Decimal,
    net_arch: Vec<u32>,
});

/// The options profile of DES-MARL 4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// The profile id.
    pub id: String,
    /// Its M4-01 `SpecId`.
    pub spec_id: String,
    /// `E_w`.
    pub e_w: u32,
    /// `K_w`.
    pub k_w: u32,
    /// `sigma_delta`.
    pub sigma_delta: Decimal,
    /// The decision step, nanoseconds.
    pub step_ns: u64,
    /// Decisions per episode.
    pub max_steps: u32,
    /// The reward's rejection penalty (ADR 0016 section 6), which the
    /// options `SpecId` does not fingerprint (XM6-10c).
    pub penalty: Decimal,
    /// The reward's `f32` unit (ADR 0016 section 6), which the options
    /// `SpecId` does not fingerprint (XM6-10c).
    pub f32_unit: Decimal,
}
xrecord!(Profile {
    id: String,
    spec_id: String,
    e_w: u32,
    k_w: u32,
    sigma_delta: Decimal,
    step_ns: u64,
    max_steps: u32,
    penalty: Decimal,
    f32_unit: Decimal,
});

/// The ADR 0006 mode of the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fundamental {
    /// [`MODE_EXOGENOUS`] or [`MODE_LINEAR_IMPACT`].
    pub mode: String,
    /// Whether the feedback term is on.
    pub feedback: bool,
}
xrecord!(Fundamental {
    mode: String,
    feedback: bool,
});

/// One roster member (DES-BENCH 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Its id, one of [`ROSTER`].
    pub id: String,
    /// The market-maker-rs release.
    pub release: String,
    /// The 8 points in DES-BENCH 5.1 order, each with its hash; none for
    /// `none`.
    pub points: Vec<(Params, [u8; 32])>,
    /// The fixed parameters.
    pub fixed: Params,
    /// `n_active`.
    pub n_active: u32,
}
xrecord!(Member {
    id: String,
    release: String,
    points: Vec<(Params, [u8; 32])>,
    fixed: Params,
    n_active: u32,
});

/// The benchmark part of a block (12.1 `bench`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bench {
    /// `m_bench`, at most 2 decimals.
    pub m_bench: Decimal,
    /// `U_s`.
    pub tuning_seeds: Vec<u64>,
    /// `P_s`.
    pub pilot_seeds: Vec<u64>,
    /// The roster, in roster order.
    pub roster: Vec<Member>,
}
xrecord!(Bench {
    m_bench: Decimal,
    tuning_seeds: Vec<u64>,
    pilot_seeds: Vec<u64>,
    roster: Vec<Member>,
});

/// The declared training block, format 2 (12.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingBlock2 {
    /// The seed free scenario hash of the controlled runs.
    pub scenario_hash: [u8; 32],
    /// [`SEED_RULE_2`].
    pub seed_rule: String,
    /// [`EVAL_RULE_2`].
    pub eval_rule: String,
    /// The pool seed of instance 0.
    pub pool_seed: u64,
    /// The instance count.
    pub instances: u32,
    /// The bound on the episodes of each instance.
    pub episodes_per_instance: u32,
    /// `E`.
    pub eval_seeds: Vec<u64>,
    /// `E'`.
    pub noise_seeds: Vec<u64>,
    /// The score metric id of [`SCORES_2`](crate::training::SCORES_2).
    pub score: String,
    /// Its direction.
    pub direction: Direction,
    /// `A` slots: `(AgentId, account)`, in slot order.
    pub agents: Vec<(u32, u32)>,
    /// `m_learn`.
    pub m_learn: Decimal,
    /// The least accepted orders of each slot account per evaluation.
    pub n_act: u64,
    /// The least fills of each slot account per evaluation.
    pub n_fill: u64,
    /// The least `|E|`.
    pub n_eval: u64,
    /// The least training episodes not ending `Abandoned`.
    pub n_train: u64,
    /// The training target.
    pub target: String,
    /// The profile.
    pub profile: Profile,
    /// [`TRAINER_2`].
    pub trainer: String,
    /// `(name, version, wheel hash)`, sorted by name.
    pub packages: Vec<(String, String, [u8; 32])>,
    /// The PPO parameters.
    pub ppo: Ppo,
    /// The ADR 0006 mode.
    pub fundamental: Fundamental,
    /// The benchmark part, for a benchmark row.
    pub bench: Option<Bench>,
}
xrecord!(TrainingBlock2 {
    scenario_hash: [u8; 32],
    seed_rule: String,
    eval_rule: String,
    pool_seed: u64,
    instances: u32,
    episodes_per_instance: u32,
    eval_seeds: Vec<u64>,
    noise_seeds: Vec<u64>,
    score: String,
    direction: Direction,
    agents: Vec<(u32, u32)>,
    m_learn: Decimal,
    n_act: u64,
    n_fill: u64,
    n_eval: u64,
    n_train: u64,
    target: String,
    profile: Profile,
    trainer: String,
    packages: Vec<(String, String, [u8; 32])>,
    ppo: Ppo,
    fundamental: Fundamental,
    bench: Option<Bench>,
});

/// Whether `v` has at most 2 decimals.
fn two_decimals(v: Decimal) -> bool {
    v.checked_mul(Decimal::from(100))
        .is_some_and(|m| m.fract() == Decimal::ZERO)
}

impl TrainingBlock2 {
    /// `training_ref`: as format 1 (section 7), over this block's frame.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn training_ref(&self) -> Result<[u8; 32], String> {
        let mut out = Vec::new();
        "xynthex-registry/1 training-block"
            .encode(&mut out)
            .map_err(|e| e.to_string())?;
        let body = to_bytes(self).map_err(|e| e.to_string())?;
        put_frame(&mut out, KIND_RECORD, &body).map_err(|e| e.to_string())?;
        Ok(blake3(&out))
    }

    /// The slot accounts, ascending.
    #[must_use]
    pub fn accounts(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.agents.iter().map(|(_, a)| *a).collect();
        v.sort_unstable();
        v
    }

    /// The training seeds of rule 2, computed in advance: for each instance
    /// `i < instances` and `k < episodes_per_instance`, the seed of
    /// `(pool_seed + i, k)`, with its `(i, k)`.
    #[must_use]
    pub fn training_seeds(&self) -> Vec<(u64, u32, u32)> {
        let mut out = Vec::new();
        for i in 0..self.instances {
            let pool = self.pool_seed.wrapping_add(u64::from(i));
            for k in 0..self.episodes_per_instance {
                out.push((episode_seed(pool, k), i, k));
            }
        }
        out
    }

    /// The validation of 12.1, naming the field; then the seed sets: `E`,
    /// `E'`, `U_s` and `P_s` pairwise disjoint and disjoint from the rule 2
    /// training seeds.
    ///
    /// # Errors
    ///
    /// The field that fails, and why.
    pub fn validate(&self) -> Result<(), String> {
        if self.seed_rule != SEED_RULE_2 {
            return Err(format!(
                "seed_rule `{}`: format 2 needs rule 2",
                self.seed_rule
            ));
        }
        if self.eval_rule != EVAL_RULE_2 {
            return Err(format!("eval_rule `{}`", self.eval_rule));
        }
        if self.instances == 0 || self.episodes_per_instance == 0 {
            return Err("instances or episodes_per_instance zero".to_owned());
        }
        if self.trainer != TRAINER_2 {
            return Err(format!("trainer `{}`", self.trainer));
        }
        let names: Vec<&str> = self.packages.iter().map(|p| p.0.as_str()).collect();
        if names != PACKAGES {
            return Err(format!("packages {names:?}, not {PACKAGES:?}"));
        }
        let a = u32::try_from(self.agents.len()).map_err(|_| "agents".to_owned())?;
        if !REGISTERED_A.contains(&a) {
            return Err(format!("agents: A = {a} has no registered id"));
        }
        let accounts: BTreeSet<u32> = self.agents.iter().map(|(_, acc)| *acc).collect();
        let ids: BTreeSet<u32> = self.agents.iter().map(|(id, _)| *id).collect();
        if accounts.len() != self.agents.len() || ids.len() != self.agents.len() {
            return Err("agents: a repeated account or agent".to_owned());
        }
        let p = &self.ppo;
        let one = Decimal::ONE;
        let positive = [
            ("learning_rate", p.learning_rate),
            ("gamma", p.gamma),
            ("gae_lambda", p.gae_lambda),
            ("clip_range", p.clip_range),
            ("vf_coef", p.vf_coef),
            ("max_grad_norm", p.max_grad_norm),
        ];
        if let Some((n, _)) = positive.iter().find(|(_, v)| *v <= Decimal::ZERO) {
            return Err(format!("ppo.{n} not positive"));
        }
        if p.ent_coef < Decimal::ZERO {
            return Err("ppo.ent_coef negative".to_owned());
        }
        if p.gamma > one || p.gae_lambda > one || p.clip_range > one {
            return Err("ppo: gamma, gae_lambda or clip_range above 1".to_owned());
        }
        if p.n_steps == 0 || p.batch_size == 0 || p.n_epochs == 0 || p.net_arch.contains(&0) {
            return Err("ppo: a count not positive".to_owned());
        }
        let rollout = u64::from(p.n_steps) * u64::from(self.instances) * u64::from(a);
        if rollout % u64::from(p.batch_size) != 0 {
            return Err("ppo.batch_size does not divide n_steps * instances * A".to_owned());
        }
        if self.profile.max_steps == 0 || self.profile.max_steps > MAX_STEPS {
            return Err(format!("profile.max_steps {}", self.profile.max_steps));
        }
        if self.profile.step_ns == 0 {
            return Err("profile.step_ns 0".to_owned());
        }
        if self.profile.penalty < Decimal::ZERO {
            return Err(format!("profile.penalty {}", self.profile.penalty));
        }
        if self.profile.f32_unit <= Decimal::ZERO {
            return Err(format!("profile.f32_unit {}", self.profile.f32_unit));
        }
        if !crate::training::SCORES_2.contains(&self.score.as_str())
            || score_direction(&self.score) != Some(self.direction)
        {
            return Err(format!("score `{}` or its direction", self.score));
        }
        if self.n_eval < MIN_N_EVAL {
            return Err(format!("n_eval {} under {MIN_N_EVAL}", self.n_eval));
        }
        if self.m_learn < Decimal::from(2) || !two_decimals(self.m_learn) {
            return Err("m_learn under 2 or with more than 2 decimals".to_owned());
        }
        let budget = u64::from(self.instances) * u64::from(self.episodes_per_instance);
        if self.n_train > budget {
            return Err("n_train above instances * episodes_per_instance".to_owned());
        }
        match (self.fundamental.mode.as_str(), self.fundamental.feedback) {
            (MODE_EXOGENOUS, false) | (MODE_LINEAR_IMPACT, true) => {}
            (MODE_EXOGENOUS | MODE_LINEAR_IMPACT, f) => {
                return Err(format!(
                    "fundamental: mode `{}` with feedback {f}",
                    self.fundamental.mode
                ));
            }
            (m, _) => return Err(format!("fundamental.mode `{m}`")),
        }
        if let Some(b) = &self.bench {
            if self.fundamental.feedback {
                return Err("bench with feedback on".to_owned());
            }
            validate_bench(b)?;
        }
        self.check_seed_sets()
    }

    fn check_seed_sets(&self) -> Result<(), String> {
        let mut sets: Vec<(&str, &[u64])> =
            vec![("E", &self.eval_seeds), ("E'", &self.noise_seeds)];
        if let Some(b) = &self.bench {
            sets.push(("U_s", &b.tuning_seeds));
            sets.push(("P_s", &b.pilot_seeds));
        }
        let training: BTreeSet<u64> = self.training_seeds().iter().map(|s| s.0).collect();
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        for (name, set) in sets {
            let s: BTreeSet<u64> = set.iter().copied().collect();
            if s.len() != set.len() {
                return Err(format!("seeds: a repeated seed in {name}"));
            }
            if !s.is_disjoint(&seen) {
                return Err(format!("seeds: {name} overlaps another set"));
            }
            if !s.is_disjoint(&training) {
                return Err(format!("seeds: {name} overlaps the rule 2 training seeds"));
            }
            seen.extend(s);
        }
        Ok(())
    }
}

fn validate_bench(b: &Bench) -> Result<(), String> {
    if !two_decimals(b.m_bench) || b.m_bench <= Decimal::ZERO {
        return Err("bench.m_bench".to_owned());
    }
    if b.tuning_seeds.is_empty() {
        return Err("bench: an empty U_s".to_owned());
    }
    let ids: Vec<&str> = b.roster.iter().map(|m| m.id.as_str()).collect();
    if ids.first() != Some(&"none") {
        return Err("bench: a roster without none first".to_owned());
    }
    let mut last = None;
    let mut hashes = BTreeSet::new();
    for m in &b.roster {
        let Some(pos) = ROSTER.iter().position(|r| *r == m.id) else {
            return Err(format!("bench: member `{}` outside DES-BENCH 5", m.id));
        };
        if last.is_some_and(|l| l >= pos) {
            return Err("bench: the roster is not in roster order".to_owned());
        }
        last = Some(pos);
        let want = if m.id == "none" { 0 } else { POINTS };
        if m.points.len() != want {
            return Err(format!(
                "bench: member `{}` has {} points, not {want}",
                m.id,
                m.points.len()
            ));
        }
        for (params, h) in &m.points {
            if point_hash(params).map_err(|e| e.to_string())? != *h {
                return Err(format!(
                    "bench: a point hash of `{}` does not recompute",
                    m.id
                ));
            }
            if !hashes.insert(*h) {
                return Err(format!("bench: a duplicate point hash in `{}`", m.id));
            }
        }
    }
    Ok(())
}

/// The trainer's output for a format 2 block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingInput2 {
    /// The declared block.
    pub block: TrainingBlock2,
    /// The policy hash before training.
    pub policy_before: [u8; 32],
    /// The policy hash after training.
    pub policy_after: [u8; 32],
    /// The episodes, in any order.
    pub episodes: Vec<Episode>,
    /// The episodes aborted with no sealed run (ADR 0016 16.2).
    pub aborted_unsealed: u64,
}
xrecord!(TrainingInput2 {
    block: TrainingBlock2,
    policy_before: [u8; 32],
    policy_after: [u8; 32],
    episodes: Vec<Episode>,
    aborted_unsealed: u64,
});

impl TrainingInput2 {
    /// The trainer's file: the input frame, then its BLAKE3.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<Vec<u8>, String> {
        framed(
            &to_bytes(self).map_err(|e| e.to_string())?,
            TRAINING_INPUT_2,
        )
    }

    /// Reads the trainer's file.
    ///
    /// # Errors
    ///
    /// Why it is not a valid trainer output.
    pub fn from_file(bytes: &[u8]) -> Result<Self, String> {
        let (body, _) = unframe(bytes, TRAINING_INPUT_2)?;
        from_bytes(&body).map_err(|e| format!("{TRAINING_INPUT_2}: {e}"))
    }
}

/// The training record with a format 2 block (12.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingRecord2 {
    /// [`TRAINING_FORMAT_2`].
    pub format: u16,
    /// The declared block.
    pub training_block: TrainingBlock2,
    /// Its hash.
    pub training_ref: [u8; 32],
    /// The policy hash before training.
    pub policy_before: [u8; 32],
    /// The policy hash after training.
    pub policy_after: [u8; 32],
    /// The episodes, sorted by role, seed and id.
    pub episodes: Vec<Episode>,
    /// The scores.
    pub scores: Scores,
    /// The episodes aborted with no sealed run: an output, never in the
    /// block.
    pub aborted_unsealed: u64,
}
xrecord!(TrainingRecord2 {
    format: u16,
    training_block: TrainingBlock2,
    training_ref: [u8; 32],
    policy_before: [u8; 32],
    policy_after: [u8; 32],
    episodes: Vec<Episode>,
    scores: Scores,
    aborted_unsealed: u64,
});

impl TrainingRecord2 {
    /// `training.xm` and the `training_id`, as format 1.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<(Vec<u8>, [u8; 32]), String> {
        let body = to_bytes(self).map_err(|e| e.to_string())?;
        let file = framed(&body, TRAINING)?;
        Ok((file, training_id(&body)?))
    }
}

/// A training record of either format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnyTraining {
    /// A format 1 block (X-M5).
    V1(Box<TrainingRecord>),
    /// A format 2 block.
    V2(Box<TrainingRecord2>),
}

impl AnyTraining {
    /// Reads `training.xm` of either format and returns the record and its
    /// `training_id`.
    ///
    /// # Errors
    ///
    /// Why the file is not a valid training record.
    pub fn from_file(bytes: &[u8]) -> Result<(Self, [u8; 32]), String> {
        let (body, _) = unframe(bytes, TRAINING)?;
        let format: u16 = from_bytes(body.get(..2).unwrap_or_default())
            .map_err(|e| format!("{TRAINING}: {e}"))?;
        match format {
            TRAINING_FORMAT_2 => {
                let r: TrainingRecord2 =
                    from_bytes(&body).map_err(|e| format!("{TRAINING}: {e}"))?;
                Ok((Self::V2(Box::new(r)), training_id(&body)?))
            }
            _ => TrainingRecord::from_file(bytes).map(|(r, id)| (Self::V1(Box::new(r)), id)),
        }
    }

    /// The episodes.
    #[must_use]
    pub fn episodes(&self) -> &[Episode] {
        match self {
            Self::V1(r) => &r.episodes,
            Self::V2(r) => &r.episodes,
        }
    }

    /// The scores.
    #[must_use]
    pub fn scores(&self) -> &Scores {
        match self {
            Self::V1(r) => &r.scores,
            Self::V2(r) => &r.scores,
        }
    }

    /// The block's `bench`, for a format 2 benchmark row.
    #[must_use]
    pub fn bench(&self) -> Option<&Bench> {
        match self {
            Self::V1(_) => None,
            Self::V2(r) => r.training_block.bench.as_ref(),
        }
    }

    /// The format 2 record, if it is one.
    #[must_use]
    pub fn v2(&self) -> Option<&TrainingRecord2> {
        match self {
            Self::V1(_) => None,
            Self::V2(r) => Some(r),
        }
    }
}

/// Whether `r` is an evaluation role of a format 2 record.
#[must_use]
pub fn is_eval2(r: EvalRole) -> bool {
    matches!(
        r,
        EvalRole::Control | EvalRole::Trained | EvalRole::NoiseFloor
    )
}

/// A valid format 2 block, for tests here and in `tests/`: two slots, one
/// instance of 4 episodes, `E` and `E'` of 10, a roster of `none` and
/// `mm-grid`.
#[doc(hidden)]
#[must_use]
pub fn sample_block() -> TrainingBlock2 {
    let grid_points: Vec<(Params, [u8; 32])> = (0..POINTS)
        .map(|i| {
            let params = vec![
                ("base_size".to_owned(), Decimal::from(1 + (i / 2) % 2)),
                ("grid_spacing".to_owned(), Decimal::from(2 + i / 4)),
                ("max_position".to_owned(), Decimal::from(4 + 12 * (i % 2))),
            ];
            let h = point_hash(&params).unwrap_or_default();
            (params, h)
        })
        .collect();
    TrainingBlock2 {
        scenario_hash: [7; 32],
        seed_rule: SEED_RULE_2.to_owned(),
        eval_rule: EVAL_RULE_2.to_owned(),
        pool_seed: 1_000,
        instances: 1,
        episodes_per_instance: 4,
        eval_seeds: (100..110).collect(),
        noise_seeds: (200..210).collect(),
        score: "account.net".to_owned(),
        direction: Direction::Higher,
        agents: vec![(2, 1), (3, 2)],
        m_learn: Decimal::from(2),
        n_act: 0,
        n_fill: 0,
        n_eval: 10,
        n_train: 1,
        target: "options".to_owned(),
        profile: Profile {
            id: "options/1".to_owned(),
            spec_id: "spec".to_owned(),
            e_w: 2,
            k_w: 3,
            sigma_delta: Decimal::new(5, 1),
            step_ns: 1_000_000_000,
            max_steps: 16,
            penalty: Decimal::new(1, 2),
            f32_unit: Decimal::TEN,
        },
        trainer: TRAINER_2.to_owned(),
        packages: PACKAGES
            .iter()
            .map(|p| ((*p).to_owned(), "1.0".to_owned(), [9; 32]))
            .collect(),
        ppo: Ppo {
            learning_rate: Decimal::new(3, 4),
            n_steps: 64,
            batch_size: 64,
            n_epochs: 4,
            gamma: Decimal::new(99, 2),
            gae_lambda: Decimal::new(95, 2),
            clip_range: Decimal::new(2, 1),
            ent_coef: Decimal::ZERO,
            vf_coef: Decimal::new(5, 1),
            max_grad_norm: Decimal::new(5, 1),
            net_arch: vec![64, 64],
        },
        fundamental: Fundamental {
            mode: MODE_EXOGENOUS.to_owned(),
            feedback: false,
        },
        bench: Some(Bench {
            m_bench: Decimal::from(2),
            tuning_seeds: (300..310).collect(),
            pilot_seeds: vec![400],
            roster: vec![
                Member {
                    id: "none".to_owned(),
                    release: "0.9.0".to_owned(),
                    points: vec![],
                    fixed: vec![],
                    n_active: 4,
                },
                Member {
                    id: "mm-grid".to_owned(),
                    release: "0.9.0".to_owned(),
                    points: grid_points,
                    fixed: vec![("levels_per_side".to_owned(), Decimal::ONE)],
                    n_active: 4,
                },
            ],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> TrainingBlock2 {
        sample_block()
    }

    #[test]
    fn a_valid_block_validates_and_each_field_fails() {
        block().validate().unwrap();
        let fails = |f: &dyn Fn(&mut TrainingBlock2)| {
            let mut b = block();
            f(&mut b);
            b.validate().unwrap_err()
        };
        assert!(
            fails(&|b| b.seed_rule = "xynthex-rl/1 episode-seed".to_owned()).contains("seed_rule")
        );
        assert!(fails(&|b| b.eval_rule = "x".to_owned()).contains("eval_rule"));
        assert!(fails(&|b| b.instances = 0).contains("instances"));
        assert!(fails(&|b| b.episodes_per_instance = 0).contains("instances"));
        assert!(fails(&|b| b.trainer = "x".to_owned()).contains("trainer"));
        assert!(
            fails(&|b| {
                b.packages.pop();
            })
            .contains("packages")
        );
        assert!(fails(&|b| b.ppo.learning_rate = Decimal::ZERO).contains("learning_rate"));
        assert!(fails(&|b| b.ppo.gamma = Decimal::from(2)).contains("gamma"));
        assert!(fails(&|b| b.ppo.batch_size = 7).contains("batch_size"));
        assert!(fails(&|b| b.agents.clear()).contains("agents"));
        assert!(fails(&|b| b.agents[1].1 = b.agents[0].1).contains("agents"));
        assert!(fails(&|b| b.profile.max_steps = 17).contains("max_steps"));
        assert!(fails(&|b| b.profile.penalty = Decimal::from(-1)).contains("penalty"));
        assert!(fails(&|b| b.profile.f32_unit = Decimal::ZERO).contains("f32_unit"));
        assert!(fails(&|b| b.score = "x".to_owned()).contains("score"));
        assert!(fails(&|b| b.fundamental.feedback = true).contains("feedback"));
        assert!(
            fails(&|b| {
                b.bench = None;
                b.fundamental.feedback = true;
            })
            .contains("mode `exogenous` with feedback true")
        );
        assert!(
            fails(&|b| b.fundamental.mode = MODE_LINEAR_IMPACT.to_owned())
                .contains("with feedback false")
        );
        assert!(
            fails(&|b| {
                b.bench.as_mut().unwrap().roster.remove(0);
            })
            .contains("none")
        );
        assert!(
            fails(&|b| {
                b.bench.as_mut().unwrap().roster[1].points.pop();
            })
            .contains("points")
        );
        assert!(
            fails(&|b| b.bench.as_mut().unwrap().roster[1].id = "mm-glft".to_owned())
                .contains("outside")
        );
        assert!(
            fails(&|b| {
                let m = &mut b.bench.as_mut().unwrap().roster[1];
                m.points[1] = m.points[0].clone();
            })
            .contains("duplicate")
        );
        // A U_s seed that is a rule 2 training seed.
        assert!(
            fails(&|b| {
                let s = b.training_seeds()[0].0;
                b.bench.as_mut().unwrap().tuning_seeds[0] = s;
            })
            .contains("training seeds")
        );
        assert!(fails(&|b| b.noise_seeds[0] = b.eval_seeds[0]).contains("overlaps"));
    }

    #[test]
    fn records_of_both_formats_read_back() {
        let r = TrainingRecord2 {
            format: TRAINING_FORMAT_2,
            training_block: block(),
            training_ref: block().training_ref().unwrap(),
            policy_before: [1; 32],
            policy_after: [2; 32],
            episodes: vec![],
            scores: Scores {
                episodes: vec![],
                means: [Decimal::ZERO; 4],
                nu: Decimal::ZERO,
                delta_learn: Decimal::ZERO,
                passed: false,
            },
            aborted_unsealed: 3,
        };
        let (file, id) = r.to_file().unwrap();
        let (back, id2) = AnyTraining::from_file(&file).unwrap();
        assert_eq!((back, id2), (AnyTraining::V2(Box::new(r)), id));
    }
}
