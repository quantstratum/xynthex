//! The Python package of the Xynthex RL environment (D2; DES-MARL 2;
//! XM6-09a, and the wrappers' surface of XM6-09b).
//!
//! **D2 applied against tessera-rl 0.3.0.** The engine's make-by-id
//! factory (`register_host_factory!`) accepts a third party crate, but it
//! builds the pool from a `Config` decoded from a config source
//! (`ConfigDecode`), and the configuration of [`LockstepPool`] carries the
//! handle the pool shares with its instances, which cannot be decoded (ADR
//! 0016 16.8). So this package is the plain wrapper of D2: it builds a
//! [`LockstepPool`] or an [`OptionsPool`] (XM6-10c), by [`Config::env`],
//! with its `new`, and holds no logic of its own beyond the wrapper. The refusal resend, the policy board and the
//! refusal of `SameStep` are the pool's, from Python exactly as from Rust
//! (DES-MARL 2.1).
//!
//! The Rust surface here is what the Python binding calls (feature
//! `python`, built by maturin); the workspace builds it without Python.

use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use tessera_rl_engine::{AutoReset, Outputs, PoolOptions, Reseed};
use tessera_rl_num::identity::Seed;
use xynthex_driver::fundamental::{FeedbackKinds, LinearImpactParams};
use xynthex_rl::core_env::Mapping;
use xynthex_rl::execution_env::{ExecutionEnvConfig, ExecutionTask, FEATURES, Side};
use xynthex_rl::host::Scenario;
use xynthex_rl::options_env::OptionsEnvConfig;
use xynthex_rl::tessera::{ExecutionPool, LockstepPool, OptionsPool, PoolError, SeedRule};
use xynthex_rl::{EnvConfig, gate_profile};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rm2::Rm2Config;
pub use xynthex_scenarios::run_files::Feedback;
use xynthex_tape::manifest::Manifest;
use xynthex_tape::run::MANIFEST;
use xynthex_types::AgentId;
use xynthex_types::Decimal;

#[cfg(feature = "python")]
mod python;

pub use market_maker_rs::rl::ACTION_HEAD_COUNT;
pub use xynthex_rl::tessera::{
    EXECUTION1_ID, ExecutionStepInfo, LOCKSTEP1_ID, LOCKSTEP2_ID, OPTIONS1_ID, OPTIONS2_ID,
    OptionsStepInfo, StepInfo,
};
pub use xynthex_tape::manifest::EvalRole;

/// Why a [`Pool`] call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The pool refused the call.
    #[error(transparent)]
    Pool(#[from] PoolError),
    /// The configuration is refused.
    #[error("configuration: {0}")]
    Config(String),
    /// The actions are not one row of heads per instance and agent.
    #[error("actions: {0}")]
    Actions(String),
    /// The pool's outputs are not those of the profile's spaces.
    #[error("outputs: {0}")]
    Outputs(String),
    /// A run directory or its manifest cannot be read.
    #[error("manifest: {0}")]
    Manifest(String),
}

/// A library row of the options environment (DES-SCEN 7), each on the live
/// process of XM6-14 (ADR 0017), the R-FULL host of ADR 0016 section 18.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// DES-SCEN 7.1.
    JumpCrash,
    /// DES-SCEN 7.2.
    VolSpike,
    /// DES-SCEN 7.3.
    FundingSqueeze,
    /// DES-SCEN 7.4.
    ExpiryPinning,
    /// DES-SCEN 7.5.
    LiquidityWithdrawal,
}

impl Row {
    /// Every row, in DES-SCEN order.
    pub const ALL: [Self; 5] = [
        Self::JumpCrash,
        Self::VolSpike,
        Self::FundingSqueeze,
        Self::ExpiryPinning,
        Self::LiquidityWithdrawal,
    ];

    /// Its name, as the registry spells it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::JumpCrash => "jump-crash",
            Self::VolSpike => "vol-spike",
            Self::FundingSqueeze => "funding-squeeze",
            Self::ExpiryPinning => "expiry-pinning",
            Self::LiquidityWithdrawal => "liquidity-withdrawal",
        }
    }

    /// The row named `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name() == name)
    }

    /// Its configuration; the seed is each episode's.
    #[must_use]
    pub fn config(self) -> RFullConfig {
        match self {
            Self::JumpCrash => RFullConfig::jump_crash(0),
            Self::VolSpike => RFullConfig::vol_spike(0),
            Self::FundingSqueeze => RFullConfig::funding_squeeze(0),
            Self::ExpiryPinning => RFullConfig::expiry_pinning(0),
            Self::LiquidityWithdrawal => RFullConfig::liquidity_withdrawal(0),
        }
    }
}

/// The feedback term of the fundamental (ADR 0017; XM6-13), a declared run
/// parameter recorded in each manifest and in the scenario hash.
///
/// # Errors
///
/// [`Error::Config`] for a `lambda` or `cap` that is not a decimal, or a
/// term the driver refuses.
pub fn linear_impact(lambda: &str, cap: &str) -> Result<Feedback, Error> {
    let d = |v: &str| {
        v.parse::<Decimal>()
            .map_err(|e| Error::Config(format!("feedback {v:?}: {e}")))
    };
    let f = Feedback::LinearImpact(LinearImpactParams {
        lambda: d(lambda)?,
        instruments: FeedbackKinds::DEFAULT,
        cap: d(cap)?,
    });
    f.validate()
        .map_err(|e| Error::Config(format!("feedback: {e:?}")))?;
    Ok(f)
}

/// The environment of a [`Pool`] (DES-MARL 2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Environment {
    /// `xynthex/Lockstep1-v1` and `xynthex/Lockstep2-v1`: the R-M2
    /// lockstep variant, short, with its arbitrageur off (ADR 0016 section
    /// 9), and the M4-01 gate profile.
    Lockstep,
    /// `xynthex/Options1-v1` and `xynthex/Options2-v1` (XM6-10c): the
    /// options quoting agent over a library row on the live process, with
    /// the options gate profile.
    Options {
        /// The library row.
        row: Row,
        /// The fundamental's feedback (`Exogenous`, or `LinearImpact` for
        /// the feedback run).
        feedback: Feedback,
    },
    /// `xynthex/Execution1-v1` (ADR 0030): a parent order of the perpetual
    /// worked inside a window of `max_steps` seconds.
    Execution {
        /// True to buy, false to sell.
        buy: bool,
        /// The parent order's lots.
        lots: u64,
    },
}

/// The configuration of a [`Pool`]: the environment and its scenario, and
/// the pool's own parameters.
#[derive(Debug, Clone)]
pub struct Config {
    /// The environment and scenario.
    pub env: Environment,
    /// Controlled agents: 1 (`xynthex/Lockstep1-v1`, `xynthex/Options1-v1`)
    /// or 2 (`xynthex/Lockstep2-v1`, `xynthex/Options2-v1`).
    pub agents: usize,
    /// The profile's `max_steps`.
    pub max_steps: u64,
    /// Instances of the pool.
    pub num_envs: u32,
    /// The pool seed; instance `i` has seed `seed + i`, and each episode
    /// its run seed by the role's rule (ADR 0016 16.3).
    pub seed: u64,
    /// The run root; `None` keeps the episodes in memory.
    pub run_dir: Option<PathBuf>,
    /// The evaluation role (ADR 0016 16.5): `None` (the default of the
    /// Python constructors, DES-MARL 2.4) and `Training` take the rule
    /// `host-episode-seed`, the evaluation roles `host-direct`.
    pub role: EvalRole,
    /// The training block hash a role other than `None` records; every
    /// such role needs it (DES-REG: a baseline run records it too), so
    /// [`Pool::new`] refuses a role other than `None` without it.
    pub training_ref: Option<[u8; 32]>,
    /// `NextStep` auto reset (training, DES-MARL 7.2), else `Disabled`
    /// (evaluation, DES-MARL 7.3, and the parallel view).
    pub next_step: bool,
}

impl Config {
    /// A configuration of role `None`, `NextStep`.
    #[must_use]
    pub const fn new(
        agents: usize,
        max_steps: u64,
        num_envs: u32,
        seed: u64,
        run_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            env: Environment::Lockstep,
            agents,
            max_steps,
            num_envs,
            seed,
            run_dir,
            role: EvalRole::None,
            training_ref: None,
            next_step: true,
        }
    }

    /// The seed rule of the role (ADR 0016 16.3).
    #[must_use]
    pub const fn seed_rule(&self) -> SeedRule {
        match self.role {
            EvalRole::None | EvalRole::Training => SeedRule::HostEpisodeSeed,
            // Tuning is a baseline run on the declared seeds of U_s (DES-REG
            // 12.2): an evaluation rule, like Baseline.
            EvalRole::Baseline
            | EvalRole::Control
            | EvalRole::Trained
            | EvalRole::NoiseFloor
            | EvalRole::Tuning => SeedRule::HostDirect,
        }
    }
}

/// Each instance's outputs of the last call, row-major `[N, A, ..]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Observations, `[N, A, observation length]`.
    pub observations: Vec<f32>,
    /// Rewards, `[N, A]`.
    pub rewards: Vec<f32>,
    /// Per agent terminated flags, `[N, A]`.
    pub terminated: Vec<bool>,
    /// Per agent truncated flags, `[N, A]`.
    pub truncated: Vec<bool>,
    /// Acting flags, `[N, A]`.
    pub acting: Vec<bool>,
    /// Aborted instances, `[N]`.
    pub aborted: Vec<bool>,
    /// Abort codes, `[N]` (ADR 0016 16.2); 0 when not aborted.
    pub abort_code: Vec<u32>,
    /// Each agent's step info, `[N, A]`; `None` for an agent that did not
    /// act (a reset, an auto-reset step).
    pub info: Vec<Option<StepInfo>>,
}

/// The options environment configuration of `cfg`, the one each instance
/// of a [`Pool`] of `cfg` runs.
///
/// # Errors
///
/// [`Error::Config`] for the lockstep environment, an agent count other
/// than 1 or 2, or a profile the gate refuses.
pub fn options_config(cfg: &Config) -> Result<OptionsEnvConfig, Error> {
    let Environment::Options { row, feedback } = &cfg.env else {
        return Err(Error::Config("not the options environment".to_owned()));
    };
    let agents = match cfg.agents {
        1 => 1,
        2 => 2,
        n => return Err(Error::Config(format!("{n} controlled agents: 1 or 2"))),
    };
    let mut scenario = row.config();
    scenario.feedback = *feedback;
    let mut env = OptionsEnvConfig::gate(scenario, cfg.max_steps, agents)
        .map_err(|e| Error::Config(e.to_string()))?;
    env.run_dir.clone_from(&cfg.run_dir);
    env.role = cfg.role;
    env.training_ref = cfg.training_ref;
    Ok(env)
}

/// The execution environment configuration of `cfg`, the one each instance
/// of a [`Pool`] of `cfg` runs.
///
/// # Errors
///
/// [`Error::Config`] for another environment or an agent count other than 1.
pub fn execution_config(cfg: &Config) -> Result<ExecutionEnvConfig, Error> {
    let Environment::Execution { buy, lots } = cfg.env else {
        return Err(Error::Config("not the execution environment".to_owned()));
    };
    if cfg.agents != 1 {
        return Err(Error::Config(format!(
            "{} controlled agents: the execution environment has 1",
            cfg.agents
        )));
    }
    let side = if buy { Side::Buy } else { Side::Sell };
    let mut env = ExecutionEnvConfig::new(ExecutionTask::perpetual(side, lots, cfg.max_steps));
    env.run_dir.clone_from(&cfg.run_dir);
    env.role = cfg.role;
    env.training_ref = cfg.training_ref;
    Ok(env)
}

/// The environment configuration of `cfg`, the one each instance of a
/// [`Pool`] of `cfg` runs.
///
/// # Errors
///
/// [`Error::Config`] for the options environment, an agent count other
/// than 1 or 2, or a profile the gate profile refuses.
pub fn env_config(cfg: &Config) -> Result<EnvConfig, Error> {
    if cfg.env != Environment::Lockstep {
        return Err(Error::Config("not the lockstep environment".to_owned()));
    }
    let second = match cfg.agents {
        1 => false,
        2 => true,
        n => return Err(Error::Config(format!("{n} controlled agents: 1 or 2"))),
    };
    let profile = gate_profile(cfg.max_steps).map_err(|e| Error::Config(e.to_string()))?;
    let mut base = Rm2Config::short(0);
    base.arbitrageur = false;
    if second {
        base.noise_every = 0;
    }
    Ok(EnvConfig {
        scenario: Scenario::Rm2(base),
        profile,
        run_dir: cfg.run_dir.clone(),
        role: cfg.role,
        training_ref: cfg.training_ref,
        policy_hash: [0; 32],
        second_agent: second,
        rate_limit: None,
        direct_view: false,
    })
}

enum Inner {
    One(LockstepPool<1>),
    Two(LockstepPool<2>),
    Options1(OptionsPool<1>),
    Options2(OptionsPool<2>),
    Execution(ExecutionPool),
}

/// Calls `$f` on the pool inside `$inner`, whatever its environment.
macro_rules! each {
    ($inner:expr, $p:ident => $f:expr) => {
        match $inner {
            Inner::One($p) => $f,
            Inner::Two($p) => $f,
            Inner::Options1($p) => $f,
            Inner::Options2($p) => $f,
            Inner::Execution($p) => $f,
        }
    };
}

/// A pool of one or two controlled agents of either environment
/// (DES-MARL 2.1).
pub struct Pool {
    inner: Inner,
    env_id: &'static str,
    agents: usize,
    num_envs: usize,
    observation_len: usize,
    action_nvec: Vec<usize>,
    rule: SeedRule,
}

impl Pool {
    /// A pool of `cfg`.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] or the pool's error.
    pub fn new(cfg: &Config) -> Result<Self, Error> {
        if cfg.role != EvalRole::None && cfg.training_ref.is_none() {
            return Err(Error::Config(
                "role other than none needs training_ref".to_owned(),
            ));
        }
        let n = NonZeroU32::new(cfg.num_envs)
            .ok_or_else(|| Error::Config("num_envs must be at least 1".to_owned()))?;
        let mut options = PoolOptions::new(n, Seed::new(cfg.seed));
        options.auto_reset = if cfg.next_step {
            AutoReset::NextStep
        } else {
            AutoReset::Disabled
        };
        let rule = cfg.seed_rule();
        let (inner, env_id, observation_len, action_nvec) =
            if matches!(cfg.env, Environment::Execution { .. }) {
                let p = ExecutionPool::new(execution_config(cfg)?, rule, options)?;
                let action_nvec = p.mapping().head_sizes();
                (Inner::Execution(p), EXECUTION1_ID, FEATURES, action_nvec)
            } else if cfg.env == Environment::Lockstep {
                let env = env_config(cfg)?;
                let observation_len = env.profile.spec().shape().features;
                let action_nvec = env.profile.spec().action_head_sizes().to_vec();
                if env.second_agent {
                    let p = Inner::Two(LockstepPool::new(env, rule, options)?);
                    (p, LOCKSTEP2_ID, observation_len, action_nvec)
                } else {
                    let p = Inner::One(LockstepPool::new(env, rule, options)?);
                    (p, LOCKSTEP1_ID, observation_len, action_nvec)
                }
            } else {
                let env = options_config(cfg)?;
                let observation_len = env.mapping.profile.observation_len();
                let action_nvec = env.mapping.profile.action_head_sizes().to_vec();
                if env.agents == 2 {
                    let p = Inner::Options2(OptionsPool::new(env, rule, options)?);
                    (p, OPTIONS2_ID, observation_len, action_nvec)
                } else {
                    let p = Inner::Options1(OptionsPool::new(env, rule, options)?);
                    (p, OPTIONS1_ID, observation_len, action_nvec)
                }
            };
        Ok(Self {
            inner,
            env_id,
            agents: cfg.agents,
            num_envs: usize::try_from(n.get()).map_err(|e| Error::Config(e.to_string()))?,
            observation_len,
            action_nvec,
            rule,
        })
    }

    /// The reward's rejection penalty (ADR 0016 section 6), which a
    /// training block records (DES-REG 12.1).
    #[must_use]
    pub fn penalty(&self) -> Decimal {
        each!(&self.inner, p => p.mapping().penalty())
    }

    /// The reward's `f32` unit (ADR 0016 section 6), which a training block
    /// records (DES-REG 12.1).
    #[must_use]
    pub fn f32_unit(&self) -> Decimal {
        each!(&self.inner, p => p.mapping().f32_unit())
    }

    /// The id of the environment (ADR 0016 16.1).
    #[must_use]
    pub const fn env_id(&self) -> &'static str {
        self.env_id
    }

    /// The length of one agent's observation (`Box` of `f32` in `[-1, 1]`,
    /// ADR 0016 section 4; DES-MARL 4.2).
    #[must_use]
    pub const fn observation_len(&self) -> usize {
        self.observation_len
    }

    /// The sizes of one agent's action heads (`MultiDiscrete`, ADR 0016
    /// section 5).
    #[must_use]
    pub fn action_nvec(&self) -> &[usize] {
        &self.action_nvec
    }

    /// Controlled agents per instance.
    #[must_use]
    pub const fn agents(&self) -> usize {
        self.agents
    }

    /// Instances.
    #[must_use]
    pub const fn num_envs(&self) -> usize {
        self.num_envs
    }

    /// Sets each controlled agent's policy hash, in slot order, for the
    /// episodes the next calls start (ADR 0016 16.5).
    ///
    /// # Errors
    ///
    /// The pool's error.
    pub fn set_policy(&mut self, hashes: &[[u8; 32]]) -> Result<(), Error> {
        let agents = self.controlled();
        if hashes.len() != agents.len() {
            return Err(Error::Config(format!(
                "{} policy hashes for {} agents",
                hashes.len(),
                agents.len()
            )));
        }
        let policy: Vec<(AgentId, [u8; 32])> =
            agents.iter().copied().zip(hashes.iter().copied()).collect();
        each!(&mut self.inner, p => p.set_policy(&policy)?);
        Ok(())
    }

    /// The controlled agents in slot order.
    #[must_use]
    pub fn controlled(&self) -> &[AgentId] {
        each!(&self.inner, p => p.controlled())
    }

    /// Resets every instance, keeping the seeds (the episode index
    /// advances).
    ///
    /// # Errors
    ///
    /// The pool's error.
    pub fn reset_all(&mut self) -> Result<Step, Error> {
        self.reset_seeded(None)
    }

    /// Resets every instance: with `seeds`, instance `i` gets `seeds[i]`
    /// (its episode index restarts); without, the seeds are kept.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] for a seed count other than the instances, or for
    /// a reset without seeds under the rule `host-direct` (an evaluation
    /// role, ADR 0016 16.3), or the pool's error.
    pub fn reset_seeded(&mut self, seeds: Option<&[u64]>) -> Result<Step, Error> {
        if seeds.is_none() && self.rule == SeedRule::HostDirect {
            return Err(Error::Config(
                "an evaluation reset needs one seed per instance (ADR 0016 16.3)".to_owned(),
            ));
        }
        let list: Vec<Seed> = seeds
            .unwrap_or_default()
            .iter()
            .map(|s| Seed::new(*s))
            .collect();
        if seeds.is_some() && list.len() != self.num_envs {
            return Err(Error::Config(format!(
                "{} seeds for {} instances",
                list.len(),
                self.num_envs
            )));
        }
        let reseed = if seeds.is_some() {
            Reseed::List(&list)
        } else {
            Reseed::Keep
        };
        let out = each!(&mut self.inner, p => p.reset_all(reseed)?);
        let mut s = step_of(out)?;
        s.info = self.info();
        Ok(s)
    }

    fn info(&self) -> Vec<Option<StepInfo>> {
        (0..self.num_envs)
            .flat_map(|i| each!(&self.inner, p => p.step_info(i)))
            .collect()
    }

    /// Steps every instance with `actions`, row-major `[N, A, heads]`.
    ///
    /// # Errors
    ///
    /// [`Error::Actions`] for a wrong length, or the pool's error.
    pub fn step(&mut self, actions: &[i32]) -> Result<Step, Error> {
        let heads = self.action_nvec.len();
        let want = self.num_envs * self.agents * heads;
        if actions.len() != want {
            return Err(Error::Actions(format!(
                "{} values, want {want} ([N, A, {heads}])",
                actions.len()
            )));
        }
        let out = each!(&mut self.inner, p => p.step(actions)?);
        let mut s = step_of(out)?;
        s.info = self.info();
        Ok(s)
    }
}

fn flags(v: &[tessera_rl_core::Bool8]) -> Vec<bool> {
    v.iter().map(|b| b.get()).collect()
}

fn step_of(out: &Outputs) -> Result<Step, Error> {
    let leaf = out
        .observation(0)
        .ok_or_else(|| Error::Outputs("no observation leaf 0".to_owned()))?;
    let (chunks, rest) = leaf.as_chunks::<4>();
    if !rest.is_empty() {
        return Err(Error::Outputs(format!(
            "{} observation bytes, not whole f32 values",
            leaf.len()
        )));
    }
    // The host writes native endian values (`xynthex_rl::tessera`).
    let observations = chunks.iter().map(|c| f32::from_ne_bytes(*c)).collect();
    Ok(Step {
        observations,
        rewards: out.rewards().to_vec(),
        terminated: flags(out.agent_terminated()),
        truncated: flags(out.agent_truncated()),
        acting: flags(out.acting()),
        aborted: flags(out.aborted()),
        abort_code: out.abort_code().to_vec(),
        info: Vec::new(),
    })
}

/// A sealed episode's record, as the parity tests compare it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The tape's input hash, hex.
    pub input_hash: String,
    /// The tape's output hash, hex.
    pub output_hash: String,
    /// The refusals block: `(agent, instant in ns)` pairs.
    pub refusals: Vec<(u32, u64)>,
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// The sealed record of the run directory `dir`.
///
/// # Errors
///
/// [`Error::Manifest`] if the manifest is missing, corrupt or not sealed.
pub fn sealed(dir: &Path) -> Result<Sealed, Error> {
    let bytes = fs::read(dir.join(MANIFEST)).map_err(|e| Error::Manifest(e.to_string()))?;
    let (m, _) = Manifest::from_file(&bytes).map_err(|e| Error::Manifest(e.to_string()))?;
    let r = m
        .results
        .as_ref()
        .ok_or_else(|| Error::Manifest("not sealed".to_owned()))?;
    let refusals = m
        .refusals
        .as_ref()
        .map(|r| r.as_slice().iter().map(|(a, t)| (*a, t.0)).collect())
        .unwrap_or_default();
    Ok(Sealed {
        input_hash: hex(&r.input_hash),
        output_hash: hex(&r.output_hash),
        refusals,
    })
}
