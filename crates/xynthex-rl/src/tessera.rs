//! The environments as tessera-rl 0.3 host environments (ADR 0016 section
//! 16; X-M6 slices XM6-07, carrying XM5-15, and XM6-10c).
//!
//! [`Host`] wraps one environment of the common core
//! ([`crate::core_env::Core`]) behind tessera-rl's [`HostEnvironment`],
//! generic over its mapping ([`HostMapping`]): the venue state stays on
//! the heap inside the lockstep run. [`Pool`] is the only way
//! `xynthex-rl` hands a host to a trainer (section 16.2): it owns a
//! tessera-rl [`HostPool`], resends a joint action the validation hook
//! rejected, and carries the policy hashes to each reset (section 16.5).
//!
//! - **Ids.** [`LOCKSTEP1_ID`] and [`LOCKSTEP2_ID`] for the M4-01 profile
//!   ([`LockstepHost`]), [`OPTIONS1_ID`] and [`OPTIONS2_ID`] for the
//!   options profile ([`OptionsHost`]), [`EXECUTION1_ID`] for an execution
//!   task ([`ExecutionHost`], ADR 0030, one agent), for one and two controlled agents
//!   (section 16.1 as amended by XM6-10c), each registered with
//!   `register_host!`.
//! - **Refusals (D1).** `VALIDATES` is on: [`HostEnvironment::validate`]
//!   refuses a joint action holding a refused action of section 15 with
//!   [`REFUSED`]. The pool names every refused agent of every instance,
//!   queues it in that instance's inbox, and resends the call with the
//!   placeholder `Hold` row; the instance then steps the agent as a
//!   refused action ([`crate::core_env::Core::step_refusing`]), so the
//!   refusal is taped in the refusals block and charged as from Rust.
//! - **Abort.** Only for a run fault ([`abort_code`]); a refusal, a
//!   termination or a truncation never aborts.
//! - **Runs.** Instance `i` writes its runs to `<run root>/<i>/<run
//!   counter>/` (section 16.5); its run seed follows [`SeedRule`] (section
//!   16.3).

use crate::core_env::{Core, Mapping};
use crate::environment::{EnvConfig, EnvError, ProfileMapping, decide_action, episode_seed};
use crate::execution_env::{ExecutionEnvConfig, ExecutionKind, ExecutionMapping, FEATURES};
use crate::options_env::{OptionsEnvConfig, OptionsMapping, options_hold_heads};
use crate::profile::{Profile, ProfileError};
use market_maker_rs::rl::{ACTION_HEAD_COUNT, InstrumentAction, RlAction};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tessera_rl_core::io::{Actions, ObsWriter};
use tessera_rl_core::space::{BoxBounds, DType, Space};
use tessera_rl_core::{
    AbortCode, ActionReject, AgentSlot, EnvConfig as TesseraConfig, EpisodeEnd, HostEnvironment,
    HostError, HostOut, HostSeed, SpaceError, TurnStructure,
};
use tessera_rl_engine::{
    ActionInput, AutoReset, EngineError, HostPool, Outputs, PoolOptions, Reseed,
};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::{AgentId, SimTime};

/// The id of the one-agent environment of the M4-01 profile (section 16.1).
pub const LOCKSTEP1_ID: &str = "xynthex/Lockstep1-v1";
/// The id of the two-agent environment of the M4-01 profile (section 16.1).
pub const LOCKSTEP2_ID: &str = "xynthex/Lockstep2-v1";
/// The id of the one-agent options environment (section 16.1 as amended
/// by XM6-10c; DES-MARL 2.1).
pub const OPTIONS1_ID: &str = "xynthex/Options1-v1";
/// The id of the two-agent options environment (section 16.1 as amended
/// by XM6-10c; DES-MARL 2.1).
pub const OPTIONS2_ID: &str = "xynthex/Options2-v1";
/// The id of the execution environment (ADR 0030): one controlled agent.
pub const EXECUTION1_ID: &str = "xynthex/Execution1-v1";
/// The outputs version of every id.
pub const HOST_VERSION: u32 = 1;

/// The validation hook's rejection of a refused action (section 16.2).
pub const REFUSED: ActionReject = ActionReject {
    code: 1,
    reason: "refused action",
};

/// Abort code: a failure of the run (`EnvError::Lockstep`), or of the
/// mapping or the observation before or after the submit; the run is
/// sealed `Abandoned`.
pub const ABORT_LOCKSTEP: u32 = 1;
/// Abort code: a fatal venue output ended the run inside the driver
/// (`EnvError::RunEnded`); the run is sealed with its end.
pub const ABORT_FATAL_OUTPUT: u32 = 2;
/// Abort code: the run files could not be written or sealed
/// (`EnvError::Write`); no sealed run.
pub const ABORT_WRITE: u32 = 3;
/// Abort code: the scenario could not be built at `reset`
/// (`EnvError::Scenario`); no sealed run.
pub const ABORT_SCENARIO: u32 = 4;

/// The abort code of a run fault (section 16.2).
#[must_use]
pub const fn abort_code(e: &EnvError) -> u32 {
    match e {
        EnvError::RunEnded => ABORT_FATAL_OUTPUT,
        EnvError::Write(_) => ABORT_WRITE,
        EnvError::Scenario(_) => ABORT_SCENARIO,
        _ => ABORT_LOCKSTEP,
    }
}

/// How an instance's [`HostSeed`] becomes its run seed (section 16.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedRule {
    /// Training, rule `xynthex-rl/2 host-episode-seed`:
    /// `keyed(seed, (EPISODE, 0, episode_index))`.
    HostEpisodeSeed,
    /// Evaluation, rule `xynthex-rl/2 host-direct`: the seed itself.
    HostDirect,
}

impl SeedRule {
    /// The rule id a training block declares (DES-REG 4.2).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::HostEpisodeSeed => "xynthex-rl/2 host-episode-seed",
            Self::HostDirect => "xynthex-rl/2 host-direct",
        }
    }

    /// The run seed of `seed`.
    #[must_use]
    pub fn run_seed(self, seed: HostSeed) -> u64 {
        match self {
            Self::HostEpisodeSeed => episode_seed(seed.seed(), seed.episode_index()),
            Self::HostDirect => seed.seed(),
        }
    }
}

/// What one instance shares with the pool (section 16.5).
#[derive(Debug, Default)]
struct Slot {
    /// The open decision: its instant and its agents with their slots.
    open: Option<(SimTime, Vec<(AgentId, AgentSlot)>)>,
    /// The refused agents of the open decision, with their reasons.
    inbox: BTreeMap<AgentId, String>,
    /// Each slot's step info of the last call, `None` for a slot that did
    /// not act (DES-MARL 2.2).
    info: Vec<Option<StepInfo>>,
}

/// One agent's step info (DES-MARL 2.2): the mapping's counters and the
/// refusal, if any (ADR 0016 section 15).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepInfo {
    /// Commands dropped by the drop rule.
    pub dropped: u64,
    /// A hedge whose `New` was not sent.
    pub skipped_hedge: bool,
    /// Quote sides not sent for want of an observed touch.
    pub skipped_quote: u64,
    /// The refusal's reason: the action was refused, nothing was submitted.
    pub refused: Option<String>,
    /// The options mapping's own fields (`OptionsInfo`), for the options
    /// environments only.
    pub options: Option<OptionsStepInfo>,
    /// The parent order's progress, for the execution environment only.
    pub execution: Option<ExecutionStepInfo>,
}

/// The parent order's progress as an action was taken (ADR 0030).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionStepInfo {
    /// The lots executed, by the fills delivered so far.
    pub executed: u64,
    /// The lots working after the action.
    pub working: u64,
    /// The lots not executed.
    pub remaining: u64,
    /// A child not sent: nothing left to work, too many working orders or
    /// no price to join.
    pub skipped: bool,
    /// The commands submitted.
    pub commands: u64,
}

/// The fields of the options mapping's info beyond [`StepInfo`]'s
/// (XM6-10c).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionsStepInfo {
    /// The instrument the action named, if its slot was filled.
    pub instrument: Option<u32>,
    /// The action named an empty slot: nothing was sent for it.
    pub empty_slot: bool,
    /// The window cancels added (sent or dropped).
    pub window_cancels: u64,
    /// The commands submitted.
    pub commands: u64,
}

/// Each controlled agent's policy hash.
type Policy = Vec<(AgentId, [u8; 32])>;

/// The state the pool and its instances share: the policy board, the
/// instance counter and each instance's slot.
#[derive(Debug, Default)]
struct Shared {
    next: AtomicU32,
    policy: Mutex<Option<Policy>>,
    slots: Mutex<Vec<Slot>>,
}

/// A lock that a panicking holder does not make unusable: the data under
/// it is plain values, consistent after every write.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn with_slot<R>(&self, i: usize, f: impl FnOnce(&mut Slot) -> R) -> R {
        let mut slots = lock(&self.slots);
        if slots.len() <= i {
            slots.resize_with(i + 1, Slot::default);
        }
        f(&mut slots[i])
    }
}

/// What a mapping needs to stand behind a host (section 16.1): its ids,
/// its environment configuration and its spaces.
pub trait HostMapping: Mapping + std::fmt::Debug + Send + 'static {
    /// The ids for one and two controlled agents.
    const IDS: [&'static str; 2];
    /// The environment's configuration; its `run_dir` is the run root.
    type EnvConfig: Clone + std::fmt::Debug + Send + Sync + 'static;

    /// The number of controlled agents of `cfg`.
    fn agent_count(cfg: &Self::EnvConfig) -> usize;
    /// The run root of `cfg`.
    fn run_dir(cfg: &Self::EnvConfig) -> Option<&PathBuf>;
    /// `cfg` with the run root `dir`.
    fn with_run_dir(cfg: &Self::EnvConfig, dir: Option<PathBuf>) -> Self::EnvConfig;
    /// The evaluation role of `cfg`.
    fn role(cfg: &Self::EnvConfig) -> EvalRole;
    /// The configured policy hash of `cfg`.
    fn policy_hash(cfg: &Self::EnvConfig) -> [u8; 32];
    /// The environment of `cfg`.
    ///
    /// # Errors
    ///
    /// The environment's refusal.
    fn build(cfg: Self::EnvConfig) -> Result<Core<Self>, EnvError>;
    /// The observation space of `cfg`.
    ///
    /// # Errors
    ///
    /// A space the profile does not give.
    fn observation_space(cfg: &Self::EnvConfig) -> Result<Space, SpaceError>;
    /// The action space of `cfg`.
    ///
    /// # Errors
    ///
    /// A space the profile does not give.
    fn action_space(cfg: &Self::EnvConfig) -> Result<Space, SpaceError>;
    /// The placeholder row of a resent refused action: `Hold`, accepted by
    /// [`Mapping::decide`] (section 16.2).
    ///
    /// # Errors
    ///
    /// The reason the profile does not offer it.
    fn hold(cfg: &Self::EnvConfig) -> Result<Vec<usize>, String>;
}

impl HostMapping for ProfileMapping {
    const IDS: [&'static str; 2] = [LOCKSTEP1_ID, LOCKSTEP2_ID];
    type EnvConfig = EnvConfig;

    fn agent_count(cfg: &EnvConfig) -> usize {
        agent_count(cfg)
    }

    fn run_dir(cfg: &EnvConfig) -> Option<&PathBuf> {
        cfg.run_dir.as_ref()
    }

    fn with_run_dir(cfg: &EnvConfig, dir: Option<PathBuf>) -> EnvConfig {
        EnvConfig {
            run_dir: dir,
            ..cfg.clone()
        }
    }

    fn role(cfg: &EnvConfig) -> EvalRole {
        cfg.role
    }

    fn policy_hash(cfg: &EnvConfig) -> [u8; 32] {
        cfg.policy_hash
    }

    fn build(cfg: EnvConfig) -> Result<Core<Self>, EnvError> {
        Core::<Self>::new(cfg)
    }

    fn observation_space(cfg: &EnvConfig) -> Result<Space, SpaceError> {
        cfg.profile.observation_space().map_err(|e| space_error(&e))
    }

    fn action_space(cfg: &EnvConfig) -> Result<Space, SpaceError> {
        cfg.profile.action_space().map_err(|e| space_error(&e))
    }

    fn hold(cfg: &EnvConfig) -> Result<Vec<usize>, String> {
        hold_heads(&cfg.profile).map(|h| h.to_vec())
    }
}

impl HostMapping for OptionsMapping {
    const IDS: [&'static str; 2] = [OPTIONS1_ID, OPTIONS2_ID];
    type EnvConfig = OptionsEnvConfig;

    fn agent_count(cfg: &OptionsEnvConfig) -> usize {
        usize::try_from(cfg.agents).unwrap_or(usize::MAX)
    }

    fn run_dir(cfg: &OptionsEnvConfig) -> Option<&PathBuf> {
        cfg.run_dir.as_ref()
    }

    fn with_run_dir(cfg: &OptionsEnvConfig, dir: Option<PathBuf>) -> OptionsEnvConfig {
        OptionsEnvConfig {
            run_dir: dir,
            ..cfg.clone()
        }
    }

    fn role(cfg: &OptionsEnvConfig) -> EvalRole {
        cfg.role
    }

    fn policy_hash(cfg: &OptionsEnvConfig) -> [u8; 32] {
        cfg.policy_hash
    }

    fn build(cfg: OptionsEnvConfig) -> Result<Core<Self>, EnvError> {
        Core::<Self>::new(cfg)
    }

    /// `Box[observation_len]` of `f32` in `[-1, 1]` (DES-MARL 4.2; 274 at
    /// the gate).
    fn observation_space(cfg: &OptionsEnvConfig) -> Result<Space, SpaceError> {
        let n = cfg.mapping.profile.observation_len();
        let shape = u32::try_from(n).map_err(|_| space_error(&ProfileError::Size))?;
        Ok(Space::Box {
            shape: vec![shape],
            dtype: DType::F32,
            bounds: BoxBounds::Float {
                low: vec![-1.0; n],
                high: vec![1.0; n],
            },
        })
    }

    /// `MultiDiscrete(action_head_sizes)` (DES-MARL 5).
    fn action_space(cfg: &OptionsEnvConfig) -> Result<Space, SpaceError> {
        let nvec = cfg
            .mapping
            .profile
            .action_head_sizes()
            .iter()
            .map(|n| u32::try_from(*n).map_err(|_| space_error(&ProfileError::Size)))
            .collect::<Result<Vec<u32>, _>>()?;
        Ok(Space::MultiDiscrete { nvec })
    }

    fn hold(cfg: &OptionsEnvConfig) -> Result<Vec<usize>, String> {
        let heads = options_hold_heads(&cfg.mapping.profile)?;
        cfg.mapping
            .profile
            .decode_action(&heads)
            .map_err(|e| e.to_string())?;
        Ok(heads)
    }
}

impl HostMapping for ExecutionMapping {
    /// One controlled agent only: the second id is the first, and a host of
    /// two agents is refused by its agent count.
    const IDS: [&'static str; 2] = [EXECUTION1_ID, EXECUTION1_ID];
    type EnvConfig = ExecutionEnvConfig;

    fn agent_count(_cfg: &ExecutionEnvConfig) -> usize {
        1
    }

    fn run_dir(cfg: &ExecutionEnvConfig) -> Option<&PathBuf> {
        cfg.run_dir.as_ref()
    }

    fn with_run_dir(cfg: &ExecutionEnvConfig, dir: Option<PathBuf>) -> ExecutionEnvConfig {
        ExecutionEnvConfig {
            run_dir: dir,
            ..cfg.clone()
        }
    }

    fn role(cfg: &ExecutionEnvConfig) -> EvalRole {
        cfg.role
    }

    fn policy_hash(cfg: &ExecutionEnvConfig) -> [u8; 32] {
        cfg.policy_hash
    }

    fn build(cfg: ExecutionEnvConfig) -> Result<Core<Self>, EnvError> {
        Core::<Self>::new(cfg)
    }

    fn observation_space(_cfg: &ExecutionEnvConfig) -> Result<Space, SpaceError> {
        let shape = u32::try_from(FEATURES).map_err(|_| space_error(&ProfileError::Size))?;
        Ok(Space::Box {
            shape: vec![shape],
            dtype: DType::F32,
            bounds: BoxBounds::Float {
                low: vec![-1.0; FEATURES],
                high: vec![1.0; FEATURES],
            },
        })
    }

    fn action_space(cfg: &ExecutionEnvConfig) -> Result<Space, SpaceError> {
        let nvec = [
            ExecutionKind::ALL.len(),
            cfg.task.sizes.len(),
            cfg.task.offsets.len(),
        ]
        .iter()
        .map(|n| u32::try_from(*n).map_err(|_| space_error(&ProfileError::Size)))
        .collect::<Result<Vec<u32>, _>>()?;
        Ok(Space::MultiDiscrete { nvec })
    }

    fn hold(_cfg: &ExecutionEnvConfig) -> Result<Vec<usize>, String> {
        Ok(vec![0, 0, 0])
    }
}

/// The configuration of a pool: the environment's, with `run_dir` as the
/// run root, the seed rule, and the handle the pool shares with its
/// instances. Built by [`Pool::new`]; a handle cannot be decoded from a
/// config source, so the engine's make-by-id factory is not used.
#[derive(Debug, Clone)]
pub struct HostConfig<M: HostMapping> {
    /// The environment's configuration; `run_dir` is the run root.
    pub env: M::EnvConfig,
    /// The seed rule.
    pub seed_rule: SeedRule,
    shared: Arc<Shared>,
}

impl<M: HostMapping> HostConfig<M> {
    /// A configuration with a fresh handle.
    ///
    /// One pool build per configuration: the instance counter runs on
    /// across builds, so a second `HostPool` from the same value gets
    /// indices `N..`.
    #[must_use]
    pub fn new(env: M::EnvConfig, seed_rule: SeedRule) -> Self {
        Self {
            env,
            seed_rule,
            shared: Arc::new(Shared::default()),
        }
    }
}

impl<M: HostMapping> TesseraConfig for HostConfig<M> {}

/// The configuration of a pool over the M4-01 profile.
pub type LockstepConfig = HostConfig<ProfileMapping>;
/// The configuration of a pool over the options profile.
pub type OptionsConfig = HostConfig<OptionsMapping>;
/// The configuration of a pool over an execution task.
pub type ExecutionConfig = HostConfig<ExecutionMapping>;

/// The number of controlled agents of `cfg`.
#[must_use]
pub const fn agent_count(cfg: &EnvConfig) -> usize {
    if cfg.second_agent { 2 } else { 1 }
}

/// The placeholder heads of a resent refused action: `Hold` on instrument
/// 0 (section 16.2).
///
/// # Errors
///
/// The reason the profile's spec does not offer `Hold`.
pub fn hold_heads(profile: &Profile) -> Result<[usize; ACTION_HEAD_COUNT], String> {
    let hold = InstrumentAction::new(0, RlAction::Hold);
    let heads = profile
        .spec()
        .encode_action(&hold)
        .map_err(|e| e.to_string())?;
    decide_action(profile.spec(), &heads)?;
    Ok(heads)
}

/// The [`SpaceError`] of a profile that gives no space, keeping the cause:
/// one reason per [`ProfileError`] case.
#[must_use]
pub const fn space_error(e: &ProfileError) -> SpaceError {
    let reason = match e {
        ProfileError::Size => "a space size does not fit a u32",
        ProfileError::Spec(_) => "the M4-01 specification refuses the profile",
        ProfileError::Instruments => {
            "one distinct venue instrument per profile instrument is required"
        }
        ProfileError::SpecId(_) => "unknown specification",
        ProfileError::RewardMark => "the reward must be declared at the external venue mark",
        ProfileError::Step => "the profile declares no step_ns",
        ProfileError::Unsupported(_) => "the profile offers an action the environment does not map",
        ProfileError::Venue(_) => "a profile instrument's tick or lot differs from the venue's",
    };
    SpaceError::InvalidBounds { reason }
}

/// The heads of `slot` in `actions`, `heads` of them.
fn row(actions: &Actions<'_, ()>, slot: AgentSlot, heads: usize) -> Vec<usize> {
    (0..heads)
        .map(|h| {
            actions
                .discrete(slot, h)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0)
        })
        .collect()
}

/// One instance: an environment over mapping `M` with `A` controlled
/// agents.
pub struct Host<M: HostMapping, const A: usize> {
    env: Core<M>,
    index: usize,
    seed_rule: SeedRule,
    shared: Arc<Shared>,
    /// The number of action heads.
    heads: usize,
    /// The open decision's agents, in decision order, with their slots.
    deciding: Vec<(AgentId, AgentSlot)>,
    /// Each slot's last observation.
    observations: Vec<Vec<f32>>,
    /// The episode ended at its reset (`Terminated` at `b_0`).
    ended_at_reset: bool,
    /// The pool's evaluation role.
    role: EvalRole,
    /// The configured policy hash.
    default_hash: [u8; 32],
}

/// One instance over the M4-01 profile.
pub type LockstepHost<const A: usize> = Host<ProfileMapping, A>;
/// One instance over the options profile.
pub type OptionsHost<const A: usize> = Host<OptionsMapping, A>;
/// One instance over an execution task.
pub type ExecutionHost = Host<ExecutionMapping, 1>;

impl<M: HostMapping, const A: usize> Host<M, A> {
    /// The agents queued as refused for the open decision, emptied.
    fn drain(&self) -> BTreeMap<AgentId, String> {
        self.shared
            .with_slot(self.index, |s| std::mem::take(&mut s.inbox))
    }

    /// Publishes the open decision to the pool.
    fn publish(&self, t: Option<SimTime>) {
        let open = t.map(|t| (t, self.deciding.clone()));
        self.shared.with_slot(self.index, |s| {
            s.open = open;
            s.inbox.clear();
        });
    }

    fn observed(&mut self, t: SimTime, agents: Vec<M::Observation>) {
        self.deciding.clear();
        for o in agents {
            let (agent, slot) = M::identity(&o);
            if let Some(row) = self.observations.get_mut(slot.index()) {
                row.clear();
                row.extend_from_slice(M::values(&o));
            }
            self.deciding.push((agent, slot));
        }
        self.publish(Some(t));
    }

    /// Ends the episode on a run fault (section 16.2): the run is sealed
    /// `Abandoned` if it is still running, and `out` carries the code.
    fn abort(&mut self, e: &EnvError, out: &mut HostOut<'_>) {
        let _ = self.env.abandon();
        if let Some(code) = AbortCode::new(abort_code(e)) {
            out.abort(code);
        }
        self.deciding.clear();
        self.ended_at_reset = false;
        self.publish(None);
    }

    /// The policy hashes of the next episode: the zero hash for a pool of
    /// role `None` (section 16.5), else the board, else the configured
    /// hash.
    fn policy(&self) -> Policy {
        let zero = |hash: [u8; 32]| -> Policy {
            self.env
                .controlled()
                .into_iter()
                .map(|a| (a, hash))
                .collect()
        };
        if self.role == EvalRole::None {
            return zero([0; 32]);
        }
        if let Some(board) = lock(&self.shared.policy).as_ref() {
            return board.clone();
        }
        zero(self.default_hash)
    }
}

impl<M: HostMapping, const A: usize> HostEnvironment for Host<M, A> {
    const ENV_ID: &'static str = if A == 1 { M::IDS[0] } else { M::IDS[1] };
    const ENV_VERSION: u32 = HOST_VERSION;
    const MAX_AGENTS: usize = A;
    const PERFECT_INFORMATION: bool = false;
    const TURNS: TurnStructure = TurnStructure::Mixed;
    const MASKS: bool = false;
    const SPAWNS: bool = false;
    const VALIDATES: bool = true;
    type Config = HostConfig<M>;

    /// Takes the next instance index, and refuses a configuration with
    /// another agent count than `A`, an action space other than the
    /// mapping's discrete heads, a mapping without `Hold`, or one the
    /// environment refuses.
    fn new(cfg: &HostConfig<M>) -> Result<Self, HostError> {
        let refuse = |reason: String| HostError::Construction { reason };
        let index = cfg.shared.next.fetch_add(1, Ordering::Relaxed);
        let index = usize::try_from(index).map_err(|e| refuse(e.to_string()))?;
        let count = M::agent_count(&cfg.env);
        if count != A {
            return Err(refuse(format!(
                "{count} controlled agents for an environment of {A}"
            )));
        }
        let hold =
            M::hold(&cfg.env).map_err(|e| refuse(format!("the spec does not offer Hold: {e}")))?;
        let space = Self::action_space(cfg)?;
        let heads = space.heads().map_err(|e| refuse(e.what().to_owned()))?;
        if heads.discrete().len() != hold.len() || !heads.continuous().is_empty() {
            return Err(refuse(
                "the action space is not the profile's heads".to_owned(),
            ));
        }
        let run_dir = M::run_dir(&cfg.env).map(|r| r.join(index.to_string()));
        // The run counter starts at 0 with every pool: a directory left by
        // an earlier pool would make every seal fail.
        if run_dir.as_ref().is_some_and(|d| d.exists()) {
            return Err(refuse(
                "the instance run directory already exists".to_owned(),
            ));
        }
        let env = M::build(M::with_run_dir(&cfg.env, run_dir))
            .map_err(|e| refuse(e.to_string()))?
            .with_counter_dirs();
        cfg.shared.with_slot(index, |s| *s = Slot::default());
        Ok(Self {
            env,
            index,
            seed_rule: cfg.seed_rule,
            shared: Arc::clone(&cfg.shared),
            heads: hold.len(),
            deciding: Vec::new(),
            observations: vec![Vec::new(); A],
            ended_at_reset: false,
            role: M::role(&cfg.env),
            default_hash: M::policy_hash(&cfg.env),
        })
    }

    fn observation_space(cfg: &HostConfig<M>) -> Result<Space, SpaceError> {
        M::observation_space(&cfg.env)
    }

    fn action_space(cfg: &HostConfig<M>) -> Result<Space, SpaceError> {
        M::action_space(&cfg.env)
    }

    /// The episode of the run seed of [`SeedRule`]. A running episode is
    /// sealed `Abandoned` first, with the refusals queued for its open
    /// decision.
    fn reset(&mut self, seed: HostSeed, out: &mut HostOut<'_>) {
        self.shared.with_slot(self.index, |s| s.info.clear());
        let queued: Vec<AgentId> = self.drain().into_keys().collect();
        self.env.note_refusals(&queued);
        self.ended_at_reset = false;
        // A slot with no delivery at `b_0` reads zeros, not the last
        // episode's observation.
        for row in &mut self.observations {
            row.clear();
        }
        let policy = self.policy();
        match self
            .env
            .reset_with_policy(self.seed_rule.run_seed(seed), &policy)
        {
            Ok(r) => {
                self.ended_at_reset = r.end.is_some();
                self.observed(r.t, r.agents);
                if self.ended_at_reset {
                    // The run is sealed: no pair may be queued for it.
                    self.publish(None);
                }
            }
            Err(e) => self.abort(&e, out),
        }
    }

    fn step(&mut self, actions: &Actions<'_, ()>, out: &mut HostOut<'_>) {
        if self.ended_at_reset {
            // The account started in `Default`: the run is sealed
            // `Terminated` at `b_0` and this step reports that end.
            self.ended_at_reset = false;
            self.deciding.clear();
            self.publish(None);
            out.end_episode(EpisodeEnd::Terminated);
            return;
        }
        let refused = self.drain();
        // The engine checked every head against its range.
        let joint: Vec<crate::environment::Action> = self
            .deciding
            .iter()
            .map(|(agent, slot)| crate::environment::Action {
                agent: *agent,
                heads: row(actions, *slot, self.heads),
            })
            .collect();
        match self.env.step_refusing(&joint, &refused) {
            Ok(r) => {
                let mut info = vec![None; A];
                for a in &r.agents {
                    let (_, slot) = M::identity(&a.observation);
                    out.set_reward(slot, a.reward_f32);
                    if let Some(i) = info.get_mut(slot.index()) {
                        *i = Some(M::step_info(&a.info));
                    }
                }
                self.shared.with_slot(self.index, |s| s.info = info);
                let observations = r.agents.into_iter().map(|a| a.observation).collect();
                self.observed(r.t, observations);
                if let Some(end) = r.end {
                    self.deciding.clear();
                    self.publish(None);
                    out.end_episode(end);
                }
            }
            Err(e) => {
                // A failure before the submit leaves the decision held: its
                // queued refusals are still taped (section 16.2). Past the
                // submit they are already recorded and this is a no-op.
                let queued: Vec<AgentId> = refused.keys().copied().collect();
                self.env.note_refusals(&queued);
                self.abort(&e, out);
            }
        }
    }

    /// Accepts with no open decision; refuses with [`REFUSED`] when an
    /// acting agent's heads are a refused action of section 15.
    fn validate(&self, actions: &Actions<'_, ()>) -> Result<(), ActionReject> {
        if self.deciding.is_empty() || self.ended_at_reset {
            return Ok(());
        }
        for (_, slot) in &self.deciding {
            if self
                .env
                .mapping()
                .decide(&row(actions, *slot, self.heads))
                .is_err()
            {
                return Err(REFUSED);
            }
        }
        Ok(())
    }

    fn observe(&self, agent: AgentSlot, obs: &mut ObsWriter<'_, '_, ()>) {
        let Some(values) = self.observations.get(agent.index()) else {
            return;
        };
        if let Some(leaf) = obs.leaf(0) {
            for (bytes, v) in leaf.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                bytes.copy_from_slice(&v.to_ne_bytes());
            }
        }
    }

    /// An agent acts when it has a decision delivery at the open decision
    /// (section 16.1, DES-LOCK 2).
    fn acting(&self, agent: AgentSlot) -> bool {
        self.deciding.iter().any(|(_, s)| *s == agent)
    }
}

impl<M: HostMapping, const A: usize> Drop for Host<M, A> {
    /// Tapes the refusals queued for the open decision; the environment's
    /// own drop then seals the run `Abandoned`.
    fn drop(&mut self) {
        let queued: Vec<AgentId> = self.drain().into_keys().collect();
        self.env.note_refusals(&queued);
    }
}

tessera_rl_core::register_host!(LockstepHost<1>, id = LOCKSTEP1_ID);
tessera_rl_core::register_host!(LockstepHost<2>, id = LOCKSTEP2_ID);
tessera_rl_core::register_host!(OptionsHost<1>, id = OPTIONS1_ID);
tessera_rl_core::register_host!(OptionsHost<2>, id = OPTIONS2_ID);
tessera_rl_core::register_host!(ExecutionHost, id = EXECUTION1_ID);

/// Why a [`Pool`] call failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PoolError {
    /// The engine refused the call.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// `SameStep` auto-reset is refused (section 16.4).
    #[error("SameStep auto-reset is refused: one sealed run per episode")]
    SameStep,
    /// `max_episode_steps` is refused: the profile's `max_steps` is the
    /// only step limit.
    #[error("max_episode_steps is refused: the profile's max_steps is the only step limit")]
    StepLimit,
    /// A call that can start an episode, with no policy hash set for a pool
    /// whose role is not `None` (section 16.5).
    #[error("no policy hash is set")]
    NoPolicy,
    /// The policy hashes do not name each controlled agent once.
    #[error("the policy hashes must name each controlled agent once")]
    Policy,
    /// The profile's spec has no `Hold` placeholder.
    #[error("the spec does not offer Hold: {0}")]
    Hold(String),
    /// The environment refuses the configuration.
    #[error("environment: {0}")]
    Env(String),
}

/// A tessera-rl host pool of [`Host`]s, the form a trainer is given
/// (section 16.2): it resends a rejected joint action and carries the
/// policy hashes.
pub struct Pool<M: HostMapping, const A: usize> {
    pool: HostPool<Host<M, A>, A>,
    shared: Arc<Shared>,
    mapping: M,
    role: EvalRole,
    controlled: Vec<AgentId>,
    hold: Vec<i32>,
    scratch: Vec<i32>,
}

/// A pool over the M4-01 profile.
pub type LockstepPool<const A: usize> = Pool<ProfileMapping, A>;
/// A pool over the options profile.
pub type OptionsPool<const A: usize> = Pool<OptionsMapping, A>;
/// A pool over an execution task.
pub type ExecutionPool = Pool<ExecutionMapping, 1>;

impl<M: HostMapping, const A: usize> Pool<M, A> {
    /// A pool of `options.num_envs` instances of `env`, its `run_dir` the
    /// run root.
    ///
    /// # Errors
    ///
    /// [`PoolError::SameStep`], [`PoolError::StepLimit`], [`PoolError::Hold`],
    /// or the engine's error.
    pub fn new(
        env: M::EnvConfig,
        seed_rule: SeedRule,
        options: PoolOptions,
    ) -> Result<Self, PoolError> {
        if options.auto_reset == AutoReset::SameStep {
            return Err(PoolError::SameStep);
        }
        // The engine truncates at `max_episode_steps` without telling the
        // instance, which would leave the run to be sealed `Abandoned`.
        if options.max_episode_steps.is_some() {
            return Err(PoolError::StepLimit);
        }
        let hold = M::hold(&env)
            .map_err(PoolError::Hold)?
            .into_iter()
            .map(|v| i32::try_from(v).map_err(|e| PoolError::Hold(e.to_string())))
            .collect::<Result<Vec<i32>, _>>()?;
        let role = M::role(&env);
        let cfg = HostConfig::<M>::new(env, seed_rule);
        let shared = Arc::clone(&cfg.shared);
        let pool = HostPool::<Host<M, A>, A>::new(&cfg, options)?;
        // A probe of the configuration, in memory: the controlled agents
        // and the mapping that names the refused rows.
        let probe =
            M::build(M::with_run_dir(&cfg.env, None)).map_err(|e| PoolError::Env(e.to_string()))?;
        let controlled = probe.controlled();
        let mapping = probe.mapping().clone();
        drop(probe);
        Ok(Self {
            pool,
            shared,
            mapping,
            role,
            controlled,
            hold,
            scratch: Vec::new(),
        })
    }

    /// The engine pool, for reading its layout and counters.
    #[must_use]
    pub const fn pool(&self) -> &HostPool<Host<M, A>, A> {
        &self.pool
    }

    /// The mapping of every instance.
    #[must_use]
    pub const fn mapping(&self) -> &M {
        &self.mapping
    }

    /// The controlled agents, in slot order.
    #[must_use]
    pub fn controlled(&self) -> &[AgentId] {
        &self.controlled
    }

    /// The placeholder row of a resent refused action.
    #[must_use]
    pub fn hold(&self) -> &[i32] {
        &self.hold
    }

    /// Instance `i`'s step info of the last call, per slot: `None` for a
    /// slot that did not act, or for every slot after a reset or an
    /// auto-reset step (DES-MARL 2.2).
    #[must_use]
    pub fn step_info(&self, i: usize) -> Vec<Option<StepInfo>> {
        let mut info = lock(&self.shared.slots)
            .get(i)
            .map(|s| s.info.clone())
            .unwrap_or_default();
        info.resize(A, None);
        info
    }

    /// Sets the policy hash of each controlled agent for the episodes the
    /// next calls start (section 16.5).
    ///
    /// # Errors
    ///
    /// [`PoolError::Policy`] unless `policy` names each controlled agent
    /// once.
    pub fn set_policy(&mut self, policy: &[(AgentId, [u8; 32])]) -> Result<(), PoolError> {
        let named: BTreeSet<AgentId> = policy.iter().map(|(a, _)| *a).collect();
        if policy.len() != self.controlled.len()
            || named.len() != policy.len()
            || self.controlled.iter().any(|a| !named.contains(a))
        {
            return Err(PoolError::Policy);
        }
        *lock(&self.shared.policy) = Some(policy.to_vec());
        Ok(())
    }

    fn check_policy(&self) -> Result<(), PoolError> {
        if self.role != EvalRole::None && lock(&self.shared.policy).is_none() {
            return Err(PoolError::NoPolicy);
        }
        Ok(())
    }

    /// Resets every instance.
    ///
    /// # Errors
    ///
    /// [`PoolError::NoPolicy`], or the engine's error.
    pub fn reset_all(&mut self, reseed: Reseed<'_>) -> Result<&Outputs, PoolError> {
        self.check_policy()?;
        Ok(self.pool.reset_all(reseed)?)
    }

    /// Resets the instances `ids`.
    ///
    /// # Errors
    ///
    /// [`PoolError::NoPolicy`], or the engine's error.
    pub fn reset(&mut self, ids: &[u32], reseed: Reseed<'_>) -> Result<&Outputs, PoolError> {
        self.check_policy()?;
        Ok(self.pool.reset(ids, reseed)?)
    }

    /// Steps every instance with `discrete`, row-major `[N, A, heads]`. A
    /// joint action the validation hook rejects is resent with each
    /// refused agent's heads replaced by `Hold`, after queueing it as
    /// refused in its instance's inbox (section 16.2): the trainer never
    /// sees the rejection.
    ///
    /// # Errors
    ///
    /// [`PoolError::NoPolicy`] (a `NextStep` step can start an episode), or
    /// the engine's error.
    pub fn step(&mut self, discrete: &[i32]) -> Result<&Outputs, PoolError> {
        self.check_policy()?;
        // An instance the engine does not step this call has no step info.
        for slot in lock(&self.shared.slots).iter_mut() {
            slot.info.clear();
        }
        let input = ActionInput {
            discrete,
            continuous: &[],
        };
        match self.pool.step(input) {
            Ok(_) => {}
            Err(EngineError::ActionRejected { .. }) => {
                self.queue_refusals(discrete);
                let input = ActionInput {
                    discrete: &self.scratch,
                    continuous: &[],
                };
                self.pool.step(input)?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(self.pool.outputs()?)
    }

    /// Names the refused agents of every instance, queues them, and leaves
    /// in `scratch` the actions with their heads replaced by `Hold`.
    fn queue_refusals(&mut self, discrete: &[i32]) {
        self.scratch.clear();
        self.scratch.extend_from_slice(discrete);
        let n = self.hold.len();
        let mut slots = lock(&self.shared.slots);
        for (i, slot) in slots.iter_mut().enumerate() {
            let Some((_, agents)) = slot.open.as_ref() else {
                continue;
            };
            for (agent, s) in agents {
                let start = (i * A + s.index()) * n;
                let Some(row) = discrete.get(start..start + n) else {
                    continue;
                };
                let heads: Vec<usize> = row
                    .iter()
                    .map(|v| usize::try_from(*v).unwrap_or(usize::MAX))
                    .collect();
                if let Err(reason) = self.mapping.decide(&heads) {
                    slot.inbox.insert(*agent, reason);
                    if let Some(dst) = self.scratch.get_mut(start..start + n) {
                        dst.copy_from_slice(&self.hold);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{abort_code, space_error};
    use crate::environment::EnvError;
    use crate::profile::ProfileError;
    use tessera_rl_core::SpaceError;

    #[test]
    fn space_error_keeps_each_cause() {
        let cases = [
            ProfileError::Size,
            ProfileError::Spec("x".to_owned()),
            ProfileError::Instruments,
            ProfileError::SpecId("x".to_owned()),
            ProfileError::RewardMark,
            ProfileError::Step,
            ProfileError::Unsupported("x"),
            ProfileError::Venue(0),
        ];
        let mut reasons = Vec::new();
        for e in &cases {
            let SpaceError::InvalidBounds { reason } = space_error(e) else {
                unreachable!("every case carries its reason");
            };
            reasons.push(reason);
        }
        let mut distinct = reasons.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), cases.len(), "one reason per case");
    }

    #[test]
    fn each_run_fault_has_its_code() {
        assert_eq!(abort_code(&EnvError::Lockstep("x".to_owned())), 1);
        assert_eq!(abort_code(&EnvError::RunEnded), 2);
        assert_eq!(abort_code(&EnvError::Write("x".to_owned())), 3);
        assert_eq!(abort_code(&EnvError::Scenario("x".to_owned())), 4);
        assert_eq!(abort_code(&EnvError::Observation("x".to_owned())), 1);
    }
}
