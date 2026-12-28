//! The environment: `reset` and `step` over a lockstep run (ADR 0016
//! section 3; `docs/design/lockstep.md` 2).

use crate::account::{AccountView, MappingInfo};
pub use crate::core_env::Episode;
use crate::core_env::{AgentStepOf, At, Core, Delivery, Mapping, ResetOf, Settings, StepResultOf};
use crate::host::{Config, Scenario};
use crate::profile::{Profile, ProfileError};
use crate::reward::{RewardError, StepReward};
use crate::tessera::StepInfo;
use market_maker_rs::rl::FeatureVector;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::num::NonZeroU64;
use std::path::PathBuf;
use tessera_rl_core::{AgentSlot as Slot, EpisodeEnd};
use xynthex_core::risk::RateLimit;
use xynthex_driver::agent::{AgentCommand, AgentDescriptor};
use xynthex_driver::feed::Feed;
use xynthex_kernels::rng::{Domain, StreamKey};
use xynthex_scenarios::lockstep::LockstepRm2;
use xynthex_scenarios::lockstep_rfull::LockstepRFull;
use xynthex_scenarios::rfull::{self, RFullControlled};
use xynthex_scenarios::rm2::{self, ControlledConfig};
use xynthex_scenarios::run_files::RunFileError;
use xynthex_tape::manifest::{EvalRole, Tier};
use xynthex_types::{AgentId, SimDuration, SimTime};

/// The interval of R-M2's collateral views: a decision step is a multiple
/// of it, so every decision instant has a view (ADR 0016 section 6).
pub const COLLATERAL_GRID_NS: u64 = 1_000_000_000;

/// The stream domain of the episode seeds (ADR 0016 section 3): a constant
/// of `xynthex-rl`, outside the CORE 6.2 domains.
pub const EPISODE: Domain = Domain(0x0100);

/// The run seed of training episode `k` (ADR 0016 section 3):
/// `keyed(training_seed, (EPISODE, 0, k))`, the CORE 6.1 stream seed.
#[must_use]
pub fn episode_seed(training_seed: u64, k: u32) -> u64 {
    StreamKey::new(EPISODE, 0, k).stream_seed(training_seed)
}

/// The descriptor of a controlled agent: the shim of this crate, tier
/// `External` (CORE 5.6; `docs/design/lockstep.md` 8).
#[must_use]
pub fn controlled_descriptor() -> AgentDescriptor {
    AgentDescriptor {
        kind: "rl-controlled".to_owned(),
        crate_name: "xynthex-rl".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        tier: Tier::External,
        think: SimDuration(0),
    }
}

/// What the environment is built from.
#[derive(Debug, Clone)]
pub struct EnvConfig {
    /// The scenario (XM6-23): the R-M2 lockstep variant, whose arbitrageur
    /// is off, or R-FULL, an R-M3 variant or a library scenario. Its seed
    /// is replaced by each episode's; the environment declares its
    /// controlled agents.
    pub scenario: Scenario,
    /// The profile.
    pub profile: Profile,
    /// Where each sealed episode is written, one directory per episode;
    /// `None` keeps the episodes in memory only.
    pub run_dir: Option<PathBuf>,
    /// The evaluation role recorded in each episode's manifest.
    pub role: EvalRole,
    /// The training block hash, if any.
    pub training_ref: Option<[u8; 32]>,
    /// The policy hash of every controlled agent, unless
    /// [`Core::reset_with_policy`] gives the episode its own.
    pub policy_hash: [u8; 32],
    /// A second controlled agent: on R-M2 agent 3 on the noise trader's
    /// account (ADR 0016 section 9 test 7; the base's noise trader must be
    /// off), on R-FULL agent 42 on its own account.
    pub second_agent: bool,
    /// The venue's per-agent rate limit (ADR 0016 section 9 test 4); R-M2
    /// only.
    pub rate_limit: Option<RateLimit>,
    /// A zero-latency `DirectView` of core state for the controlled agents
    /// (CORE 5.1): always refused (ADR 0016 section 4).
    pub direct_view: bool,
}

/// The domain tag of the policy hash (ADR 0016 section 7).
pub const POLICY_DOMAIN: &str = "xynthex-rl/1 policy";

/// The policy hash of `params` (ADR 0016 section 7): BLAKE3 of the domain
/// tag [`POLICY_DOMAIN`] as an `xenc` string, followed by each parameter, in
/// its declared order, as `f32` little endian.
#[must_use]
pub fn policy_hash(params: &[f32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    let len = u32::try_from(POLICY_DOMAIN.len()).unwrap_or(u32::MAX);
    h.update(&len.to_le_bytes());
    h.update(POLICY_DOMAIN.as_bytes());
    for p in params {
        h.update(&p.to_le_bytes());
    }
    *h.finalize().as_bytes()
}

/// A refused or failed call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvError {
    /// A controlled agent with `DirectView` (ADR 0016 section 4).
    #[error("a controlled agent with DirectView is refused")]
    DirectView,
    /// A policy hash for an agent that is not controlled, or a controlled
    /// agent without one.
    #[error("the policy hashes must name each controlled agent once")]
    Policy,
    /// The profile is refused, or does not fit the scenario.
    #[error(transparent)]
    Profile(#[from] ProfileError),
    /// The scenario is refused.
    #[error("scenario: {0}")]
    Scenario(String),
    /// The episode is `Finished`: only `reset` starts a new one.
    #[error("the episode is finished")]
    Finished,
    /// No episode was started.
    #[error("no episode was started")]
    NotStarted,
    /// The actions do not name exactly the agents of the decision, in its
    /// order.
    #[error("the actions must name the agents of the decision, in order")]
    Agents,
    /// An action outside the declared space: nothing is submitted
    /// (`InvalidActionPolicy::Mask`).
    #[error("agent {agent:?}: action outside the space: {reason}")]
    Action {
        /// The agent.
        agent: AgentId,
        /// Why.
        reason: String,
    },
    /// A configuration the environment refuses (ADR 0016 section 3).
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
    /// The run refused a call or failed; never for an action in the space.
    #[error("lockstep: {0}")]
    Lockstep(String),
    /// The run ended inside the driver (a fatal output, an abort or the
    /// scenario stop before truncation): not an episode end.
    #[error("the run ended inside the driver")]
    RunEnded,
    /// The reward could not be computed.
    #[error(transparent)]
    Reward(#[from] RewardError),
    /// An observation could not be computed.
    #[error("observation: {0}")]
    Observation(String),
    /// The episode could not be written.
    #[error("episode: {0}")]
    Write(String),
}

impl From<RunFileError> for EnvError {
    fn from(e: RunFileError) -> Self {
        Self::Write(format!("{e:?}"))
    }
}

/// One agent's action: a row of head values (`ActionHead::ALL` order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    /// The agent.
    pub agent: AgentId,
    /// The head values.
    pub heads: Vec<usize>,
}

/// One agent's observation at a decision.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentObservation {
    /// The agent.
    pub agent: AgentId,
    /// Its slot: the `i`-th controlled agent in ascending id order.
    pub slot: Slot,
    /// The policy input, `f32` in `[-1, 1]`.
    pub values: Vec<f32>,
    /// The feature vectors, one per profile instrument, with their exact
    /// values.
    pub features: Vec<FeatureVector>,
}

/// One recorded step of an episode, for the replay check (ADR 0016
/// section 9 test 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Given {
    /// The agent.
    pub agent: AgentId,
    /// `b_j`.
    pub from: SimTime,
    /// `b_(j+1)`.
    pub to: SimTime,
    /// The reward given to the trainer.
    pub reward: StepReward,
    /// The flags given with it.
    pub end: Option<EpisodeEnd>,
}

/// One agent's result of a step.
pub type AgentStep = AgentStepOf<AgentObservation, MappingInfo>;

/// What `reset` returns.
pub type Reset = ResetOf<AgentObservation>;

/// What `step` returns.
pub type StepResult = StepResultOf<AgentObservation, MappingInfo>;

/// The view and mapping of the M4-01 profile (ADR 0016 sections 4 and 5):
/// the [`AccountView`] of each agent and the spec's action rows.
#[derive(Debug, Clone)]
pub struct ProfileMapping {
    profile: Profile,
}

impl ProfileMapping {
    /// The mapping of `profile`.
    #[must_use]
    pub const fn new(profile: Profile) -> Self {
        Self { profile }
    }

    /// The profile.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        &self.profile
    }
}

impl Mapping for ProfileMapping {
    type View = AccountView;
    type Observation = AgentObservation;
    type Info = MappingInfo;

    fn view(&self, agent: AgentId) -> AccountView {
        AccountView::new(agent, &self.profile)
    }

    fn head_sizes(&self) -> Vec<usize> {
        self.profile.spec().action_head_sizes().to_vec()
    }

    fn penalty(&self) -> Decimal {
        self.profile.penalty()
    }

    fn f32_unit(&self) -> Decimal {
        self.profile.f32_unit()
    }

    fn max_steps(&self) -> u64 {
        self.profile.max_steps()
    }

    fn decide(&self, heads: &[usize]) -> Result<(), String> {
        decide_action(self.profile.spec(), heads).map(|_| ())
    }

    fn observe(
        &self,
        at: &At<'_>,
        view: &mut AccountView,
        deliveries: &[Delivery],
    ) -> Result<AgentObservation, EnvError> {
        let profile = &self.profile;
        for d in deliveries {
            for r in &d.reports {
                view.absorb(r);
            }
        }
        let feed = &deliveries.last().ok_or(EnvError::Agents)?.feed;
        let inputs = view.observations(profile, feed, at.t, at.decisions);
        let features = profile
            .spec()
            .profile_observation(&inputs)
            .map_err(|e| EnvError::Observation(e.to_string()))?;
        view.remember(&inputs);
        Ok(AgentObservation {
            agent: at.agent,
            slot: at.slot,
            values: features.iter().flat_map(|f| f.values).collect(),
            features,
        })
    }

    /// A joint action the spec refuses, or decodes to a kind the
    /// environment does not map, is a refused action (ADR 0016 section
    /// 15); decoding is a pure function of the heads, so the same heads are
    /// always refused.
    fn map(
        &self,
        view: &mut AccountView,
        feed: &Feed,
        heads: &[usize],
        _t: SimTime,
        max_commands: u64,
    ) -> Result<MappingInfo, EnvError> {
        Ok(match decide_action(self.profile.spec(), heads) {
            Ok(action) => view.map(&self.profile, feed, &action, max_commands),
            Err(reason) => Self::refused(reason),
        })
    }

    fn refused(reason: String) -> MappingInfo {
        MappingInfo {
            refused: Some(reason),
            ..MappingInfo::default()
        }
    }

    fn refusal(info: &MappingInfo) -> Option<&String> {
        info.refused.as_ref()
    }

    fn commands(info: &MappingInfo) -> &[AgentCommand] {
        &info.commands
    }

    fn asked(info: &MappingInfo) -> u64 {
        u64::try_from(info.commands.len())
            .unwrap_or(u64::MAX)
            .saturating_add(info.dropped)
    }

    fn step_info(info: &MappingInfo) -> StepInfo {
        StepInfo {
            dropped: info.dropped,
            skipped_hedge: info.skipped_hedge,
            skipped_quote: info.skipped_quote,
            refused: info.refused.clone(),
            options: None,
            execution: None,
        }
    }

    fn identity(o: &AgentObservation) -> (AgentId, Slot) {
        (o.agent, o.slot)
    }

    fn values(o: &AgentObservation) -> &[f32] {
        &o.values
    }
}

/// The environment over the M4-01 profile.
pub type Env = Core<ProfileMapping>;

impl Core<ProfileMapping> {
    /// The environment of `cfg`, with one controlled agent trading the
    /// arbitrageur's account of R-M2 (ADR 0016 section 7, D7 a), and a
    /// second on the noise trader's with [`EnvConfig::second_agent`].
    ///
    /// # Errors
    ///
    /// [`EnvError`] for a scenario or a profile that is refused.
    pub fn new(cfg: EnvConfig) -> Result<Self, EnvError> {
        if cfg.direct_view {
            return Err(EnvError::DirectView);
        }
        let max_commands = NonZeroU64::new(cfg.profile.max_commands())
            .ok_or(EnvError::Profile(ProfileError::Size))?;
        let step = cfg.profile.step_ns();
        // ADR 0016 section 6: every decision instant has a collateral view,
        // which R-M2 publishes every second.
        if step == 0 || !step.is_multiple_of(COLLATERAL_GRID_NS) {
            return Err(EnvError::Invalid("step_ns is not a multiple of 1 s"));
        }
        // ADR 0016 section 3: think + L_max < step_ns. R-M2's inbound
        // latency is fixed, so L_max is that value.
        let descriptor = controlled_descriptor();
        let inbound = rm2::constants().inbound_latency;
        if descriptor.think.0.saturating_add(inbound.0) >= step {
            return Err(EnvError::Invalid("think + L_max >= step_ns"));
        }
        // ADR 0016 section 3: the last decision of a full episode exists.
        let last = step
            .checked_mul(cfg.profile.max_steps().saturating_add(1))
            .ok_or(EnvError::Invalid("b_(max_steps) overflows"))?;
        let max_commands_n = max_commands;
        let scenario = match &cfg.scenario {
            Scenario::Rm2(base) => {
                if last >= base.duration.0 {
                    return Err(EnvError::Invalid(
                        "b_(max_steps) is not before the scenario stop",
                    ));
                }
                // As built (section 12): the R-M2 host delivers no settlement,
                // so the last decision comes before the expiry.
                if last >= base.expiry.0 {
                    return Err(EnvError::Invalid("b_(max_steps) is not before the expiry"));
                }
                cfg.profile.check_venue(&rm2::listings(base))?;
                let mut base = base.clone();
                base.controlled = Some(ControlledConfig {
                    kind: descriptor.kind,
                    crate_name: descriptor.crate_name,
                    version: descriptor.version,
                    think: descriptor.think,
                    step: SimDuration(step),
                    second: cfg.second_agent,
                    rate_limit: cfg.rate_limit,
                });
                let s = LockstepRm2 {
                    base,
                    max_commands: max_commands_n,
                };
                s.validate()
                    .map_err(|e| EnvError::Scenario(e.to_string()))?;
                Config::Rm2(s)
            }
            Scenario::RFull(base) => {
                // The R-FULL host delivers settlement and exercise to the
                // account view (XM6-23), so the episode may span an expiry
                // (ADR 0016 section 17); only the stop bounds it.
                let stop = base.end().0.saturating_sub(base.start.0);
                // The R-FULL decisions sit the library rows' decision offset
                // after the grid (XM6-27).
                if last.saturating_add(rfull::LIBRARY_DECISION_OFFSET.0) >= stop {
                    return Err(EnvError::Invalid(
                        "b_(max_steps) is not before the scenario stop",
                    ));
                }
                if cfg.rate_limit.is_some() {
                    return Err(EnvError::Invalid("a rate limit on R-FULL"));
                }
                let mut base = base.clone();
                base.controlled = Some(RFullControlled {
                    count: if cfg.second_agent { 2 } else { 1 },
                    kind: descriptor.kind,
                    crate_name: descriptor.crate_name,
                    version: descriptor.version,
                    think: descriptor.think,
                    step: SimDuration(step),
                    decision_offset: rfull::LIBRARY_DECISION_OFFSET,
                });
                let s = LockstepRFull {
                    base,
                    max_commands: max_commands_n,
                };
                // Validated before the listing: building a venue of an
                // invalid configuration would not return an error.
                s.validate()
                    .map_err(|e| EnvError::Scenario(e.to_string()))?;
                cfg.profile.check_venue(&rfull::initial_listing(&s.base))?;
                Config::RFull(s)
            }
        };
        let settings = Settings {
            run_dir: cfg.run_dir,
            role: cfg.role,
            training_ref: cfg.training_ref,
            policy_hash: cfg.policy_hash,
        };
        Self::build(ProfileMapping::new(cfg.profile), settings, scenario)
    }

    /// The profile.
    #[must_use]
    pub const fn profile(&self) -> &Profile {
        self.mapping().profile()
    }

    /// The view of controlled agent `agent`: what it has been delivered so
    /// far.
    #[must_use]
    pub fn account_view(&self, agent: AgentId) -> Option<&AccountView> {
        self.agent_view(agent)
    }
}

/// The action of `heads` under `spec`, or why it is a refused action (ADR
/// 0016 section 15): the spec refuses the combination, or it decodes to a
/// kind the environment does not map. A pure function of its inputs.
///
/// # Errors
///
/// The reason of the refusal.
pub fn decide_action(
    spec: &market_maker_rs::rl::RlSpec,
    heads: &[usize],
) -> Result<market_maker_rs::rl::InstrumentAction, String> {
    match spec.decode_action(heads) {
        Ok(d) if crate::account::mapped(&d.action) => Ok(d),
        Ok(_) => Err(UNMAPPED.to_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// The refusal reason of a kind the environment does not map.
pub const UNMAPPED: &str = "a kind the environment does not map";

/// The `f32` of an exact reward: `reward / f32_unit`, converted once at the
/// boundary (ADR 0016 section 6); 0 if it does not convert.
#[must_use]
pub fn reward_f32(reward: Decimal, unit: Decimal) -> f32 {
    reward
        .checked_div(unit)
        .and_then(|r| r.to_f32())
        .unwrap_or(0.0)
}
