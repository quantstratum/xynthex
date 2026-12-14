//! The common core of the environments (XM6-10c): `reset` and `step` over a
//! lockstep run, generic over the agent's view and the action mapping
//! ([`Mapping`]). [`crate::Env`] is the core over the M4-01 profile and its
//! [`crate::account::AccountView`]; [`crate::options_env::OptionsEnv`] is
//! the core over the options profile and its
//! [`crate::options::OptionsView`]. Everything that is not the view or the
//! mapping lives here once: the per episode policy hashes (ADR 0016 section
//! 7), the refusals of sections 15 and 16.2, the episode ends of section 3,
//! the rewards of section 6, the run directories of 16.5 and the seal.

use crate::environment::{Action, EnvError, Given, reward_f32};
use crate::host::{Config, Run, ViewDecision, ViewReport};
use crate::reward::{RewardError, StepReward, TimedOutput, in_default, step_reward};
use crate::tessera::StepInfo;
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tessera_rl_core::{AgentSlot as Slot, EpisodeEnd};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::Feed;
use xynthex_driver::lockstep::{Actions, DecisionDelivery, LockstepResults, Step};
use xynthex_scenarios::lockstep::Decide;
use xynthex_tape::manifest::{EvalRole, Lockstep, LockstepEnd, Manifest};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{AccountId, AgentId, SimTime};

/// One decision delivery in the view's form.
pub type Delivery = DecisionDelivery<Decide, ViewReport, Feed>;

/// What an observation is computed at.
#[derive(Debug, Clone, Copy)]
pub struct At<'a> {
    /// The agent.
    pub agent: AgentId,
    /// Its slot.
    pub slot: Slot,
    /// Its account.
    pub account: AccountId,
    /// The decision instant.
    pub t: SimTime,
    /// The decisions it appeared in before this one.
    pub decisions: u64,
    /// The run's outputs so far.
    pub outputs: &'a [TimedOutput],
}

/// The view and the mapping an environment is generic over.
pub trait Mapping: Clone {
    /// One agent's view of its delivered reports.
    type View: Clone + Send;
    /// One agent's observation at a decision.
    type Observation: Clone + std::fmt::Debug + PartialEq + Send;
    /// The mapping of one agent's action.
    type Info: Clone + Default + std::fmt::Debug + PartialEq + Send;

    /// The view of `agent` at the start of an episode.
    fn view(&self, agent: AgentId) -> Self::View;
    /// The sizes of the `MultiDiscrete` heads.
    fn head_sizes(&self) -> Vec<usize>;
    /// The rejection penalty of the reward.
    fn penalty(&self) -> Decimal;
    /// The `f32` unit of the reward.
    fn f32_unit(&self) -> Decimal;
    /// The reward of `agent` on `account` over `(from, to]`: ADR 0016
    /// section 6 ([`step_reward`]) unless the mapping says otherwise (the
    /// options trading equity, XM6-10d).
    ///
    /// # Errors
    ///
    /// [`RewardError`].
    #[allow(clippy::too_many_arguments)]
    fn reward(
        &self,
        outputs: &[TimedOutput],
        account: AccountId,
        agent: AgentId,
        from: SimTime,
        to: SimTime,
        penalty: Decimal,
        refused: &[(AgentId, SimTime)],
    ) -> Result<StepReward, RewardError> {
        step_reward(outputs, account, agent, from, to, penalty, refused)
    }
    /// A termination of the mapping beside `Default` (ADR 0016 section
    /// 3): none unless the mapping says otherwise (the options endowment
    /// traded, XM6-10d).
    fn ended(&self, outputs: &[TimedOutput], account: AccountId, t: SimTime) -> bool {
        let _ = (outputs, account, t);
        false
    }
    /// Decisions per episode before the truncation.
    fn max_steps(&self) -> u64;
    /// Why `heads` (inside the space) are a refused action of ADR 0016
    /// section 15, if they are: a pure function of the heads.
    ///
    /// # Errors
    ///
    /// The refusal's reason.
    fn decide(&self, heads: &[usize]) -> Result<(), String>;
    /// Absorbs `deliveries` into `view` and computes the observation.
    ///
    /// # Errors
    ///
    /// [`EnvError`].
    fn observe(
        &self,
        at: &At<'_>,
        view: &mut Self::View,
        deliveries: &[Delivery],
    ) -> Result<Self::Observation, EnvError>;
    /// Maps `heads` (inside the space) on `view` at `t`: the commands, or a
    /// refusal that sends nothing.
    ///
    /// # Errors
    ///
    /// [`EnvError`]: nothing is submitted.
    fn map(
        &self,
        view: &mut Self::View,
        feed: &Feed,
        heads: &[usize],
        t: SimTime,
        max_commands: u64,
    ) -> Result<Self::Info, EnvError>;
    /// The info of a refused action.
    fn refused(reason: String) -> Self::Info;
    /// The refusal of `info`, if any.
    fn refusal(info: &Self::Info) -> Option<&String>;
    /// The commands `info` submits.
    fn commands(info: &Self::Info) -> &[AgentCommand];
    /// The commands `info` asked for: sent plus dropped.
    fn asked(info: &Self::Info) -> u64;
    /// The step info the host reports (DES-MARL 2.2).
    fn step_info(info: &Self::Info) -> StepInfo;
    /// The agent and slot of an observation.
    fn identity(o: &Self::Observation) -> (AgentId, Slot);
    /// The policy input of an observation, `f32` in `[-1, 1]`.
    fn values(o: &Self::Observation) -> &[f32];
}

/// Where and how each episode is recorded.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Where each sealed episode is written; `None` keeps it in memory.
    pub run_dir: Option<PathBuf>,
    /// The evaluation role of each manifest.
    pub role: EvalRole,
    /// The training block hash, if any.
    pub training_ref: Option<[u8; 32]>,
    /// The policy hash of every controlled agent, unless
    /// [`Core::reset_with_policy`] gives the episode its own.
    pub policy_hash: [u8; 32],
}

/// One agent's result of a step.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentStepOf<O, I> {
    /// The observation of its next decision.
    pub observation: O,
    /// The exact reward.
    pub reward: StepReward,
    /// `reward / f32_unit`, converted once.
    pub reward_f32: f32,
    /// The mapping of the action that led here.
    pub info: I,
}

/// What `reset` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct ResetOf<O> {
    /// The decision instant `b_0`.
    pub t: SimTime,
    /// The observations, in decision order.
    pub agents: Vec<O>,
    /// `Terminated` if a controlled account starts in `Default`.
    pub end: Option<EpisodeEnd>,
}

/// What `step` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct StepResultOf<O, I> {
    /// The decision instant `b_(j+1)`.
    pub t: SimTime,
    /// The agents of the next decision.
    pub agents: Vec<AgentStepOf<O, I>>,
    /// The episode end, if this step ended it.
    pub end: Option<EpisodeEnd>,
}

/// A finished episode.
#[derive(Debug, Clone)]
pub struct Episode {
    /// Its run seed.
    pub seed: u64,
    /// Its results.
    pub results: LockstepResults,
    /// Its directory and sealed manifest, when written.
    pub written: Option<(PathBuf, Manifest)>,
    /// The rewards and flags given, in order.
    pub given: Vec<Given>,
    /// The commands each decision of each agent asked for (sent plus
    /// dropped), with its instant: what `max_commands` is measured on.
    pub asked: Vec<(AgentId, SimTime, u64)>,
}

#[derive(Debug, Clone)]
struct AgentState<V> {
    slot: Slot,
    view: V,
    /// Decisions in which it appeared.
    decisions: u64,
    /// Its last decision instant.
    last: SimTime,
}

/// The environment over mapping `M`.
pub struct Core<M: Mapping> {
    mapping: M,
    settings: Settings,
    scenario: Config,
    max_commands: u64,
    run: Option<Run>,
    decision: Option<ViewDecision>,
    finished: bool,
    agents: BTreeMap<AgentId, AgentState<M::View>>,
    seed: u64,
    given: Vec<Given>,
    asked: Vec<(AgentId, SimTime, u64)>,
    /// The refused actions of the episode, `(agent, b_j)`, in order (ADR
    /// 0016 section 15).
    refusals: Vec<(AgentId, SimTime)>,
    episodes: u64,
    last: Option<Episode>,
    /// The controlled agents with their accounts, ascending.
    controlled: Vec<(AgentId, AccountId)>,
    /// The policy hash of each controlled agent in the running episode.
    policy: BTreeMap<AgentId, [u8; 32]>,
    /// Name each run directory by the run counter alone (ADR 0016 section
    /// 16.5) instead of `episode-<counter>-<seed>`.
    counter_dirs: bool,
}

impl<M: Mapping> Core<M> {
    /// The core of a validated scenario.
    ///
    /// # Errors
    ///
    /// [`EnvError::Scenario`] if its controlled agents cannot be named.
    pub(crate) fn build(
        mapping: M,
        settings: Settings,
        scenario: Config,
    ) -> Result<Self, EnvError> {
        let controlled = scenario.agents().map_err(EnvError::Scenario)?;
        let max_commands = scenario.max_commands();
        Ok(Self {
            mapping,
            settings,
            scenario,
            max_commands,
            run: None,
            decision: None,
            finished: false,
            agents: BTreeMap::new(),
            seed: 0,
            given: Vec::new(),
            asked: Vec::new(),
            refusals: Vec::new(),
            episodes: 0,
            last: None,
            controlled,
            policy: BTreeMap::new(),
            counter_dirs: false,
        })
    }

    /// The environment with each sealed run written to `<run_dir>/<run
    /// counter>/`, the counter counting every run this environment started
    /// (ADR 0016 section 16.5, one run directory per host pool instance).
    #[must_use]
    pub fn with_counter_dirs(mut self) -> Self {
        self.counter_dirs = true;
        self
    }

    /// The mapping.
    #[must_use]
    pub const fn mapping(&self) -> &M {
        &self.mapping
    }

    /// The `max_commands` declared to the run.
    #[must_use]
    pub const fn max_commands(&self) -> u64 {
        self.max_commands
    }

    /// The controlled agents, in slot order.
    #[must_use]
    pub fn controlled(&self) -> Vec<AgentId> {
        self.controlled.iter().map(|(a, _)| *a).collect()
    }

    /// The controlled agents with their accounts, in slot order.
    #[must_use]
    pub fn accounts(&self) -> &[(AgentId, AccountId)] {
        &self.controlled
    }

    /// The view of controlled agent `agent`: what it has been delivered so
    /// far.
    #[must_use]
    pub fn agent_view(&self, agent: AgentId) -> Option<&M::View> {
        self.agents.get(&agent).map(|s| &s.view)
    }

    /// The policy hash of each controlled agent in the running episode.
    #[must_use]
    pub const fn policy(&self) -> &BTreeMap<AgentId, [u8; 32]> {
        &self.policy
    }

    /// The last finished episode.
    #[must_use]
    pub const fn last_episode(&self) -> Option<&Episode> {
        self.last.as_ref()
    }

    /// True once the episode is `Finished`.
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// The seed free scenario hash (CORE 7.1) every episode of this
    /// environment records, whatever its seed, role or policy.
    ///
    /// # Errors
    ///
    /// [`EnvError::Write`] if the manifest does not build.
    pub fn scenario_hash(&self) -> Result<[u8; 32], EnvError> {
        self.scenario.scenario_hash().map_err(EnvError::Write)
    }

    /// Records refused actions of the open decision that never reached
    /// [`Core::step_refusing`] (ADR 0016 section 16.2): each `(agent, b_j)`
    /// pair joins the episode's refusals once, so a run sealed by a reset
    /// over it or by `Drop` still tapes them. A pair of an agent that is not
    /// in the open decision, or with no open decision, is ignored.
    pub fn note_refusals(&mut self, agents: &[AgentId]) {
        let Some(decision) = self.decision.as_ref() else {
            return;
        };
        let t = decision.t;
        for agent in agents {
            let deciding = decision.agents.iter().any(|(a, _)| a == agent);
            if deciding && !self.refusals.contains(&(*agent, t)) {
                self.refusals.push((*agent, t));
            }
        }
    }

    /// Ends a running episode as `Abandoned` and seals it; nothing if no
    /// episode is running.
    ///
    /// # Errors
    ///
    /// [`EnvError`] if the run cannot be ended or written.
    pub fn abandon(&mut self) -> Result<(), EnvError> {
        if self.run.is_some() && !self.finished {
            self.finish(LockstepEnd::Abandoned)?;
        }
        Ok(())
    }

    fn account(&self, agent: AgentId) -> Result<AccountId, EnvError> {
        self.controlled
            .iter()
            .find(|(a, _)| *a == agent)
            .map(|(_, acc)| *acc)
            .ok_or(EnvError::Agents)
    }

    fn in_default(&self, t: SimTime) -> bool {
        self.controlled.iter().any(|(_, acc)| {
            in_default(self.outputs(), *acc, t) || self.mapping.ended(self.outputs(), *acc, t)
        })
    }

    fn outputs(&self) -> &[TimedOutput] {
        self.run.as_ref().map_or(&[], Run::outputs)
    }

    /// Starts the episode of run seed `seed` with the configured policy
    /// hash and returns the observations of its first decision, at `b_0`
    /// (ADR 0016 section 3). A running episode is ended first as
    /// `Abandoned`.
    ///
    /// # Errors
    ///
    /// [`EnvError`].
    pub fn reset(&mut self, seed: u64) -> Result<ResetOf<M::Observation>, EnvError> {
        let policy: Vec<(AgentId, [u8; 32])> = self
            .controlled()
            .into_iter()
            .map(|a| (a, self.settings.policy_hash))
            .collect();
        self.reset_with_policy(seed, &policy)
    }

    /// [`Core::reset`] with the policy hash each controlled agent's learner
    /// emits at the start of this episode, which the episode's manifest
    /// carries (ADR 0016 section 7). `policy` names each controlled agent
    /// once.
    ///
    /// # Errors
    ///
    /// [`EnvError::Policy`], or as [`Core::reset`].
    pub fn reset_with_policy(
        &mut self,
        seed: u64,
        policy: &[(AgentId, [u8; 32])],
    ) -> Result<ResetOf<M::Observation>, EnvError> {
        // Exactly one hash per controlled agent: a wrong length or a
        // repeated id is refused before anything is collected.
        if policy.len() != self.controlled.len() {
            return Err(EnvError::Policy);
        }
        let mut map: BTreeMap<AgentId, [u8; 32]> = BTreeMap::new();
        for (agent, hash) in policy {
            if map.insert(*agent, *hash).is_some() {
                return Err(EnvError::Policy);
            }
        }
        if self.controlled.iter().any(|(a, _)| !map.contains_key(a)) {
            return Err(EnvError::Policy);
        }
        if self.run.is_some() && !self.finished {
            self.finish(LockstepEnd::Abandoned)?;
        }
        let run = self.scenario.start(seed).map_err(EnvError::Scenario)?;
        self.run = Some(run);
        self.policy = map;
        self.seed = seed;
        self.finished = false;
        self.given.clear();
        self.asked.clear();
        self.refusals.clear();
        self.decision = None;
        let controlled = self.controlled();
        let mut agents = BTreeMap::new();
        for (i, agent) in controlled.iter().enumerate() {
            let slot = u16::try_from(i)
                .ok()
                .and_then(|i| Slot::new(i, controlled.len()))
                .ok_or(EnvError::Agents)?;
            agents.insert(
                *agent,
                AgentState {
                    slot,
                    view: self.mapping.view(*agent),
                    decisions: 0,
                    last: SimTime(0),
                },
            );
        }
        self.agents = agents;
        let decision = self.next_decision()?;
        let t = decision.t;
        let agents = self.observe(&decision)?;
        let end = self.in_default(t).then_some(EpisodeEnd::Terminated);
        self.decision = Some(decision);
        if end.is_some() {
            self.finish(LockstepEnd::Terminated)?;
        }
        Ok(ResetOf { t, agents, end })
    }

    fn next_decision(&mut self) -> Result<ViewDecision, EnvError> {
        let run = self.run.as_mut().ok_or(EnvError::NotStarted)?;
        match run.run_until_decision() {
            Ok(Step::Decision(d)) => Ok(d),
            Ok(Step::Ended(results)) => {
                self.finished = true;
                self.record(results)?;
                Err(EnvError::RunEnded)
            }
            Err(e) => Err(EnvError::Lockstep(e)),
        }
    }

    /// Absorbs the reports of each agent of `decision` and computes its
    /// observation as of its (last) decision delivery.
    fn observe(&mut self, decision: &ViewDecision) -> Result<Vec<M::Observation>, EnvError> {
        let mut out = Vec::with_capacity(decision.agents.len());
        for (agent, deliveries) in &decision.agents {
            let account = self.account(*agent)?;
            let outputs = self.run.as_ref().map_or(&[][..], Run::outputs);
            let state = self.agents.get_mut(agent).ok_or(EnvError::Agents)?;
            let at = At {
                agent: *agent,
                slot: state.slot,
                account,
                t: decision.t,
                decisions: state.decisions,
                outputs,
            };
            let observation = self.mapping.observe(&at, &mut state.view, deliveries)?;
            state.decisions = state.decisions.saturating_add(1);
            state.last = decision.t;
            out.push(observation);
        }
        Ok(out)
    }

    /// Submits the actions of the held decision and runs to the next one
    /// (ADR 0016 section 3). An action outside the `MultiDiscrete` space is
    /// refused with [`EnvError::Action`] before anything is submitted, and
    /// the state does not change. An action inside the space that the
    /// mapping refuses is a refused action (ADR 0016 section 15): that
    /// agent submits nothing, the refusal is taped and charged as a
    /// rejection, and the episode continues.
    ///
    /// # Errors
    ///
    /// [`EnvError`]. A mapping error before the submit leaves the decision
    /// held and nothing submitted.
    pub fn step(
        &mut self,
        actions: &[Action],
    ) -> Result<StepResultOf<M::Observation, M::Info>, EnvError> {
        self.step_refusing(actions, &BTreeMap::new())
    }

    /// [`Core::step`] where each agent of `refused` is a refused action
    /// with the given reason, whatever its heads (ADR 0016 section 16.2:
    /// the host's validation hook refused its heads and the call was resent
    /// with a placeholder). Its heads must still lie in the space; they are
    /// not decoded or mapped.
    ///
    /// # Errors
    ///
    /// As [`Core::step`].
    pub fn step_refusing(
        &mut self,
        actions: &[Action],
        refused: &BTreeMap<AgentId, String>,
    ) -> Result<StepResultOf<M::Observation, M::Info>, EnvError> {
        if self.finished {
            return Err(EnvError::Finished);
        }
        let decision = self.decision.as_ref().ok_or(EnvError::NotStarted)?;
        if actions.len() != decision.agents.len()
            || actions
                .iter()
                .zip(&decision.agents)
                .any(|(a, (id, _))| a.agent != *id)
        {
            return Err(EnvError::Agents);
        }
        // An action outside the declared `MultiDiscrete` space (a wrong head
        // count, or a head past its size) is refused before anything is
        // submitted, and the state does not change.
        let sizes = self.mapping.head_sizes();
        if let Some(a) = actions.iter().find(|a| {
            a.heads.len() != sizes.len() || a.heads.iter().zip(&sizes).any(|(h, n)| h >= n)
        }) {
            return Err(EnvError::Action {
                agent: a.agent,
                reason: "outside the MultiDiscrete space".to_owned(),
            });
        }
        let t = decision.t;
        // The mapping runs on copies of the views, which replace them only
        // once the run took the batch: a refused submit changes nothing.
        let mut infos = BTreeMap::new();
        let mut views = Vec::with_capacity(actions.len());
        let mut refusals = Vec::new();
        let mut asked = Vec::with_capacity(actions.len());
        let mut batch: Actions = Vec::with_capacity(actions.len());
        for ((agent, deliveries), action) in decision.agents.iter().zip(actions) {
            let state = self.agents.get(agent).ok_or(EnvError::Agents)?;
            let index = deliveries.len().saturating_sub(1);
            let info = if let Some(reason) = refused.get(agent) {
                M::refused(reason.clone())
            } else {
                let mut view = state.view.clone();
                let feed = &deliveries.get(index).ok_or(EnvError::Agents)?.feed;
                let info =
                    self.mapping
                        .map(&mut view, feed, &action.heads, t, self.max_commands)?;
                views.push((*agent, view));
                info
            };
            if M::refusal(&info).is_some() {
                refusals.push((*agent, t));
            }
            asked.push((*agent, t, M::asked(&info)));
            batch.push((*agent, vec![(index, M::commands(&info).to_vec())]));
            infos.insert(*agent, info);
        }
        let from: BTreeMap<AgentId, SimTime> =
            self.agents.iter().map(|(a, s)| (*a, s.last)).collect();
        let run = self.run.as_mut().ok_or(EnvError::NotStarted)?;
        run.submit(&batch).map_err(EnvError::Lockstep)?;
        self.refusals.extend(refusals);
        self.asked.extend(asked);
        for (agent, view) in views {
            if let Some(state) = self.agents.get_mut(&agent) {
                state.view = view;
            }
        }
        self.decision = None;
        // Past the submit nothing can be undone: a failure ends the episode
        // (`Abandoned`) and returns the error.
        let result = self
            .next_decision()
            .and_then(|next| self.complete(next, &from, infos));
        if result.is_err() && !self.finished {
            let _ = self.finish(LockstepEnd::Abandoned);
        }
        result
    }

    /// The rewards, then the observations, of the decision after a submit.
    /// Rewards are computed before anything changes.
    fn complete(
        &mut self,
        next: ViewDecision,
        from: &BTreeMap<AgentId, SimTime>,
        mut infos: BTreeMap<AgentId, M::Info>,
    ) -> Result<StepResultOf<M::Observation, M::Info>, EnvError> {
        let t = next.t;
        let penalty = self.mapping.penalty();
        let unit = self.mapping.f32_unit();
        let max_steps = self.mapping.max_steps();
        let terminated = self.in_default(t);
        let rewards = next
            .agents
            .iter()
            .map(|(agent, _)| {
                let start = from.get(agent).copied().unwrap_or(SimTime(0));
                let account = self.account(*agent)?;
                self.mapping
                    .reward(
                        self.outputs(),
                        account,
                        *agent,
                        start,
                        t,
                        penalty,
                        &self.refusals,
                    )
                    .map(|r| (start, r))
                    .map_err(EnvError::from)
            })
            .collect::<Result<Vec<_>, EnvError>>()?;
        let observations = self.observe(&next)?;
        let mut agents = Vec::with_capacity(observations.len());
        let mut end = None;
        for (observation, (start, reward)) in observations.into_iter().zip(rewards) {
            let (agent, _) = M::identity(&observation);
            let decisions = self.agents.get(&agent).map_or(0, |s| s.decisions);
            let flag = if terminated {
                Some(EpisodeEnd::Terminated)
            } else if decisions > max_steps {
                Some(EpisodeEnd::Truncated)
            } else {
                None
            };
            end = end.or(flag);
            self.given.push(Given {
                agent,
                from: start,
                to: t,
                reward,
                end: flag,
            });
            agents.push(AgentStepOf {
                observation,
                reward,
                reward_f32: reward_f32(reward.reward, unit),
                info: infos.remove(&agent).unwrap_or_default(),
            });
        }
        self.decision = Some(next);
        match end {
            Some(EpisodeEnd::Terminated) => self.finish(LockstepEnd::Terminated)?,
            Some(EpisodeEnd::Truncated) => self.finish(LockstepEnd::Truncated)?,
            None => {}
        }
        Ok(StepResultOf { t, agents, end })
    }

    /// Ends the episode with `reason`, seals and records it.
    fn finish(&mut self, reason: LockstepEnd) -> Result<(), EnvError> {
        self.finished = true;
        self.decision = None;
        let run = self.run.as_mut().ok_or(EnvError::NotStarted)?;
        let results = run.end(reason).map_err(EnvError::Lockstep)?;
        self.record(results)
    }

    fn record(&mut self, results: LockstepResults) -> Result<(), EnvError> {
        // The counter moves before the write, so a run whose write fails
        // never shares its directory with the next.
        let counter = self.episodes;
        self.episodes = self.episodes.saturating_add(1);
        let written = match (&self.settings.run_dir, self.run.as_ref()) {
            (Some(root), Some(run)) => {
                let dir = if self.counter_dirs {
                    // The instance's directory is made with its first run.
                    std::fs::create_dir_all(root)
                        .map_err(|e| EnvError::Write(format!("the run root: {e}")))?;
                    root.join(counter.to_string())
                } else {
                    root.join(format!("episode-{counter:06}-{:016x}", self.seed))
                };
                let manifest = self.write(&dir, run, &results)?;
                Some((dir, manifest))
            }
            _ => None,
        };
        self.last = Some(Episode {
            seed: self.seed,
            results,
            written,
            given: std::mem::take(&mut self.given),
            asked: std::mem::take(&mut self.asked),
        });
        Ok(())
    }

    fn write(
        &self,
        dir: &Path,
        run: &Run,
        results: &LockstepResults,
    ) -> Result<Manifest, EnvError> {
        let group = Lockstep {
            max_commands: self.max_commands,
            role: self.settings.role,
            training_ref: self.settings.training_ref,
            agents: SortedVec::new(self.policy.iter().map(|(a, h)| (a.0, *h)).collect())
                .map_err(|e| EnvError::Write(format!("{e:?}")))?,
        };
        run.write(
            dir,
            &self.scenario,
            self.seed,
            group,
            &self.refusals,
            results,
        )
        .map_err(EnvError::Write)
    }
}

impl<M: Mapping> Drop for Core<M> {
    fn drop(&mut self) {
        if self.run.is_some() && !self.finished {
            let _ = self.finish(LockstepEnd::Abandoned);
        }
    }
}
