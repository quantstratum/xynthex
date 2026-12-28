//! The options quoting agent's environment (XM6-10b; DES-MARL 3, 4, 5 and
//! 6): `reset` and `step` over an R-FULL lockstep run whose controlled
//! agents quote option series through the in process mapping of XM6-10a
//! ([`crate::options`]), not the 8-arm bandit. It is the common core
//! ([`crate::core_env::Core`]) over [`OptionsMapping`] (XM6-10c), so it
//! has what [`crate::Env`] has, and stands behind the host ids
//! `xynthex/Options1-v1` and `xynthex/Options2-v1` ([`crate::tessera`]).
//!
//! - **Spaces.** Those of market-maker-rs's [`OptionsProfile`] (ADR 0011:
//!   no local copy): the observation of `option_slots` slots of
//!   [`SlotFeature::ALL`](market_maker_rs::rl::SlotFeature::ALL), the hedge
//!   lane's M4-01 features and the three agent features; the action heads
//!   of [`OptionsProfile::action_head_sizes`].
//! - **View.** Each agent's [`OptionsView`] of its delivered reports names
//!   the slots, their books, marks, positions and orders; a second
//!   [`AccountView`] over [`crate::rfull_gate_profile`] gives the hedge
//!   lane's M4-01 row (the perpetual) with its feature memory. That view
//!   never sends, so its `OpenOrders` and `AwaitingCancel` features stay 0:
//!   the hedge is an IOC whose report comes back at the reports latency,
//!   before the next decision.
//! - **`max_commands`.** [`gate_max_commands`] of the profile (9 for the
//!   gate profile), declared to the run; every decision's asked commands
//!   (sent plus dropped) are recorded so a test measures them against it
//!   (XM6-17d2 entry condition).
//! - **Reward.** Per agent, over its own account (DES-MARL 6): ADR 0016
//!   section 6 with the refusals of section 15, no team term, on the
//!   trading equity of XM6-10d ([`trading_equity_at`]: the ECON 10.3
//!   equity less the endowment at the spot lane's published mark, the
//!   definition of `account.trading_net`), over [`OPTIONS_F32_UNIT`]. Its
//!   sum over an episode is the change of the trading equity between the
//!   views read at `b_0` and `b_N`, less the penalties: what trades after
//!   the last view and before the stop is in the score and in no reward.
//!   The episode ends on `Default` of any controlled account, when one of
//!   them no longer holds its endowment ([`endowment_traded`]) or at
//!   `max_steps`. [`crate::replay::recompute_trading_for`] recomputes it
//!   from the tape.
//! - **Agent features.** `EquityChange` is the trading equity of the
//!   agent's own account at the decision minus at `b_0`, each read from
//!   the account's collateral view as an account report at the marks
//!   latency (ADR 0016 section 4 as amended by XM6-10b): the last view
//!   published strictly more than `marks_latency` before the decision
//!   ([`observed_trading_equity`]), never a later one. `NetDelta` is DES-MARL 4.4
//!   of the view; `Decisions` counts the agent's decisions.

use crate::account::AccountView;
pub use crate::core_env::Episode as OptionsEpisode;
use crate::core_env::{AgentStepOf, At, Core, Delivery, Mapping, ResetOf, Settings, StepResultOf};
use crate::environment::{EnvError, controlled_descriptor};
use crate::host::Config;
use crate::options::{OptionsInfo, OptionsMappingConfig, OptionsView, gate_max_commands};
use crate::profile::Profile;
use crate::reward::{
    RewardError, StepReward, TimedOutput, endowment_traded, trading_equity_at, trading_step_reward,
};
use crate::tessera::{OptionsStepInfo, StepInfo};
use market_maker_rs::backtest::kernel::Observation;
use market_maker_rs::rl::PreviousRow;
use market_maker_rs::rl::{
    AgentInput, Lane, OptionsAction, OptionsKind, OptionsObservation, OptionsProfile, SlotInput,
};
use rust_decimal::Decimal;
use std::num::NonZeroU64;
use std::path::PathBuf;
use tessera_rl_core::AgentSlot as Slot;
use xynthex_core::orders::Side;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::Feed;
use xynthex_scenarios::lockstep_rfull::LockstepRFull;
use xynthex_scenarios::rfull::{self, RFullConfig, RFullControlled};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::{AccountId, AgentId, InstrumentKind, SimDuration, SimTime};

/// The `f32_unit` of the options reward, in USDC (XM6-10d): on the scale
/// of the trading result, not of the endowment's revaluation. No `SpecId`
/// fingerprints it; the training block records it (XM6-10c). Measured on
/// the five library rows of 16 decisions: step rewards -43.32 to 0.62,
/// pinned under 50 by `tests/options_env.rs`.
pub const OPTIONS_F32_UNIT: Decimal = Decimal::TEN;

/// What the options environment is built from.
#[derive(Debug, Clone)]
pub struct OptionsEnvConfig {
    /// R-FULL, an R-M3 variant or a library scenario; the environment
    /// declares its controlled agents. Its seed is each episode's.
    pub scenario: RFullConfig,
    /// The options mapping: profile, hedge lane and calendar day.
    pub mapping: OptionsMappingConfig,
    /// The hedge lane's M4-01 profile: [`crate::rfull_gate_profile`] of
    /// the same `max_steps`; its penalty is the reward's. Its `f32_unit` is
    /// not read: the options reward's is [`OPTIONS_F32_UNIT`] (XM6-10d).
    pub hedge: Profile,
    /// Controlled agents, 1 or 2 (DES-MARL 3), each on its own account.
    pub agents: u32,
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

impl OptionsEnvConfig {
    /// The gate configuration over `scenario`: the options gate profile
    /// of [`crate::options::gate_config`] on the perpetual and the
    /// scenario's calendar day ([`crate::options::options_gate_config`] on
    /// the library rows), [`crate::rfull_gate_profile`] of `max_steps`,
    /// `agents` agents, in memory, role `Training`.
    ///
    /// # Errors
    ///
    /// [`EnvError::Scenario`] for a refused profile.
    pub fn gate(scenario: RFullConfig, max_steps: u64, agents: u32) -> Result<Self, EnvError> {
        Ok(Self {
            mapping: crate::options::gate_config(max_steps, rfull::PERP, scenario.calendar.day.0)
                .map_err(|e| EnvError::Scenario(e.to_string()))?,
            hedge: crate::rfull_gate_profile(max_steps)?,
            scenario,
            agents,
            run_dir: None,
            role: EvalRole::Training,
            training_ref: None,
            policy_hash: [0; 32],
        })
    }
}

/// One agent's observation at a decision.
#[derive(Debug, Clone, PartialEq)]
pub struct OptionsAgentObservation {
    /// The agent.
    pub agent: AgentId,
    /// Its slot: the `i`-th controlled agent in ascending id order.
    pub slot: Slot,
    /// The policy input and its exact values.
    pub observation: OptionsObservation,
}

/// One agent's result of a step.
pub type OptionsAgentStep = AgentStepOf<OptionsAgentObservation, OptionsInfo>;

/// What `reset` returns.
pub type OptionsReset = ResetOf<OptionsAgentObservation>;

/// What `step` returns.
pub type OptionsStepResult = StepResultOf<OptionsAgentObservation, OptionsInfo>;

/// One agent's view: its [`OptionsView`], the hedge lane's
/// [`AccountView`] and its observed equity at `b_0`.
#[derive(Debug, Clone)]
pub struct OptionsAgentView {
    /// The options view.
    pub view: OptionsView,
    /// The hedge lane's M4-01 view.
    pub hedge: AccountView,
    /// The observed equity at `b_0`.
    pub b0: Option<Decimal>,
}

/// The view and mapping of the options profile (DES-MARL 4 and 5).
#[derive(Debug, Clone)]
pub struct OptionsMapping {
    mapping: OptionsMappingConfig,
    hedge: Profile,
}

impl OptionsMapping {
    /// The mapping of `mapping` with the hedge lane's profile `hedge`.
    #[must_use]
    pub const fn new(mapping: OptionsMappingConfig, hedge: Profile) -> Self {
        Self { mapping, hedge }
    }

    /// The options mapping configuration.
    #[must_use]
    pub const fn config(&self) -> &OptionsMappingConfig {
        &self.mapping
    }

    /// The hedge lane's M4-01 profile.
    #[must_use]
    pub const fn hedge(&self) -> &Profile {
        &self.hedge
    }
}

/// The placeholder row of a resent refused action (ADR 0016 section 16.2):
/// `Hold` on option slot 0.
///
/// # Errors
///
/// The reason the profile does not encode it.
pub fn options_hold_heads(profile: &OptionsProfile) -> Result<Vec<usize>, String> {
    let hold = OptionsAction::new(OptionsKind::Hold, Lane::Option(0), 0, 0, 0);
    profile
        .encode_action(&hold)
        .map(|h| h.to_vec())
        .map_err(|e| e.to_string())
}

impl Mapping for OptionsMapping {
    type View = OptionsAgentView;
    type Observation = OptionsAgentObservation;
    type Info = OptionsInfo;

    fn view(&self, agent: AgentId) -> OptionsAgentView {
        OptionsAgentView {
            view: OptionsView::new(agent),
            hedge: AccountView::new(agent, &self.hedge),
            b0: None,
        }
    }

    fn head_sizes(&self) -> Vec<usize> {
        self.mapping.profile.action_head_sizes().to_vec()
    }

    fn penalty(&self) -> Decimal {
        self.hedge.penalty()
    }

    fn f32_unit(&self) -> Decimal {
        OPTIONS_F32_UNIT
    }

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
        trading_step_reward(outputs, account, agent, from, to, penalty, refused)
    }

    fn ended(&self, outputs: &[TimedOutput], account: AccountId, t: SimTime) -> bool {
        endowment_traded(outputs, account, t)
    }

    fn max_steps(&self) -> u64 {
        self.mapping.profile.max_steps
    }

    fn decide(&self, heads: &[usize]) -> Result<(), String> {
        self.mapping
            .profile
            .decode_action(heads)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The equity is read before the reports are absorbed: an account
    /// report at the marks latency ([`observed_trading_equity`]).
    fn observe(
        &self,
        at: &At<'_>,
        state: &mut OptionsAgentView,
        deliveries: &[Delivery],
    ) -> Result<OptionsAgentObservation, EnvError> {
        let equity = observed_trading_equity(at.outputs, at.account, at.t).map_err(|e| {
            EnvError::Reward(match e {
                RewardError::NoEquity(_) => RewardError::NoEquity(at.t),
                RewardError::NoMark(_) => RewardError::NoMark(at.t),
                other => other,
            })
        })?;
        for d in deliveries {
            for r in &d.reports {
                state.view.absorb(r);
                state.hedge.absorb(r);
            }
        }
        let feed = &deliveries.last().ok_or(EnvError::Agents)?.feed;
        let b0 = *state.b0.get_or_insert(equity);
        let change = equity
            .checked_sub(b0)
            .ok_or(EnvError::Reward(RewardError::Overflow))?;
        let (observation, inputs) = observation(
            &self.mapping,
            &self.hedge,
            &state.view,
            &state.hedge,
            feed,
            at.t,
            at.decisions,
            change,
        )?;
        state.hedge.remember(&inputs);
        Ok(OptionsAgentObservation {
            agent: at.agent,
            slot: at.slot,
            observation,
        })
    }

    /// A row in the space that does not decode is a refused action (ADR
    /// 0016 section 15); a mapping error (a delivered listing that names a
    /// series twice) leaves the decision held and nothing submitted.
    fn map(
        &self,
        state: &mut OptionsAgentView,
        feed: &Feed,
        heads: &[usize],
        t: SimTime,
        max_commands: u64,
    ) -> Result<OptionsInfo, EnvError> {
        state
            .view
            .map_heads(&self.mapping, feed, heads, t, max_commands)
            .map_err(EnvError::Observation)
    }

    fn refused(reason: String) -> OptionsInfo {
        OptionsInfo {
            refused: Some(reason),
            ..OptionsInfo::default()
        }
    }

    fn refusal(info: &OptionsInfo) -> Option<&String> {
        info.refused.as_ref()
    }

    fn commands(info: &OptionsInfo) -> &[AgentCommand] {
        &info.commands
    }

    fn asked(info: &OptionsInfo) -> u64 {
        u64::try_from(info.commands.len())
            .unwrap_or(u64::MAX)
            .saturating_add(info.dropped)
    }

    fn step_info(info: &OptionsInfo) -> StepInfo {
        StepInfo {
            dropped: info.dropped,
            skipped_hedge: info.skipped_hedge,
            skipped_quote: info.skipped_quote,
            refused: info.refused.clone(),
            options: Some(OptionsStepInfo {
                instrument: info.instrument.map(|i| i.0),
                empty_slot: info.empty_slot,
                window_cancels: info.window_cancels,
                commands: u64::try_from(info.commands.len()).unwrap_or(u64::MAX),
            }),
            execution: None,
        }
    }

    fn identity(o: &OptionsAgentObservation) -> (AgentId, Slot) {
        (o.agent, o.slot)
    }

    fn values(o: &OptionsAgentObservation) -> &[f32] {
        &o.observation.values
    }
}

/// The options quoting environment.
pub type OptionsEnv = Core<OptionsMapping>;

impl Core<OptionsMapping> {
    /// The environment of `cfg`, with `max_commands` the profile's
    /// [`gate_max_commands`].
    ///
    /// # Errors
    ///
    /// [`EnvError`] for a refused scenario, profile or cadence (ADR 0016
    /// sections 3 and 12; DES-MARL 5).
    pub fn new(cfg: OptionsEnvConfig) -> Result<Self, EnvError> {
        let p = &cfg.mapping.profile;
        cfg.mapping
            .validate()
            .map_err(|e| EnvError::Scenario(e.to_string()))?;
        if !(1..=2).contains(&cfg.agents) {
            return Err(EnvError::Invalid("one or two controlled agents"));
        }
        if p.step_ns != cfg.hedge.step_ns() || p.max_steps != cfg.hedge.max_steps() {
            return Err(EnvError::Invalid(
                "the hedge profile's cadence is not the options profile's",
            ));
        }
        if !cfg.hedge.venue().contains(&cfg.mapping.hedge) {
            return Err(EnvError::Invalid(
                "the hedge lane is not in the hedge profile",
            ));
        }
        let step = p.step_ns;
        if step == 0 || !step.is_multiple_of(crate::environment::COLLATERAL_GRID_NS) {
            return Err(EnvError::Invalid("step_ns is not a multiple of 1 s"));
        }
        let last = step
            .checked_mul(p.max_steps.saturating_add(1))
            .ok_or(EnvError::Invalid("b_(max_steps) overflows"))?;
        let stop = cfg.scenario.end().0.saturating_sub(cfg.scenario.start.0);
        if last.saturating_add(rfull::LIBRARY_DECISION_OFFSET.0) >= stop {
            return Err(EnvError::Invalid(
                "b_(max_steps) is not before the scenario stop",
            ));
        }
        let max_commands = gate_max_commands(p);
        let descriptor = controlled_descriptor();
        let mut base = cfg.scenario.clone();
        base.controlled = Some(RFullControlled {
            count: cfg.agents,
            kind: descriptor.kind,
            crate_name: descriptor.crate_name,
            version: descriptor.version,
            think: descriptor.think,
            step: SimDuration(step),
            decision_offset: rfull::LIBRARY_DECISION_OFFSET,
        });
        let s = LockstepRFull {
            base,
            max_commands: NonZeroU64::new(max_commands)
                .ok_or(EnvError::Invalid("max_commands is 0"))?,
        };
        s.validate()
            .map_err(|e| EnvError::Scenario(e.to_string()))?;
        let listing = rfull::initial_listing(&s.base);
        let specs: Vec<_> = listing.iter().map(|(v, _)| v.clone()).collect();
        cfg.mapping
            .check_venue(&specs, s.base.calendar.day)
            .map_err(|e| EnvError::Scenario(e.to_string()))?;
        cfg.hedge.check_venue(&listing)?;
        let settings = Settings {
            run_dir: cfg.run_dir,
            role: cfg.role,
            training_ref: cfg.training_ref,
            policy_hash: cfg.policy_hash,
        };
        Self::build(
            OptionsMapping::new(cfg.mapping, cfg.hedge),
            settings,
            Config::RFull(s),
        )
    }

    /// The options profile.
    #[must_use]
    pub const fn profile(&self) -> &OptionsProfile {
        &self.mapping().config().profile
    }

    /// The options view of `agent`.
    #[must_use]
    pub fn view(&self, agent: AgentId) -> Option<&OptionsView> {
        self.agent_view(agent).map(|s| &s.view)
    }
}

/// The hedge lane's M4-01 rows of one decision, with their feature memory.
pub type HedgeRows = Vec<(Observation, Option<PreviousRow>)>;

/// The observation of `view` at decision `t` (DES-MARL 4.2), with the
/// hedge lane's M4-01 rows it read (for [`AccountView::remember`]): the
/// slots, the hedge lane and `NetDelta` from the delivered feed and
/// reports; `equity_change` is the agent's `EquityChange`, which the caller
/// reads with [`observed_trading_equity`].
///
/// # Errors
///
/// [`EnvError::Observation`] for market-maker-rs's refusal.
#[allow(clippy::too_many_arguments)]
pub fn observation(
    mapping: &OptionsMappingConfig,
    hedge_profile: &Profile,
    view: &OptionsView,
    hedge: &AccountView,
    feed: &Feed,
    t: SimTime,
    decisions: u64,
    equity_change: Decimal,
) -> Result<(OptionsObservation, HedgeRows), EnvError> {
    let p = &mapping.profile;
    let slots = view.slots(mapping).map_err(EnvError::Observation)?;
    let inputs: Vec<Option<SlotInput>> = slots
        .iter()
        .map(|s| s.and_then(|i| slot_input(view, feed, i)))
        .collect();
    let lane = hedge_profile
        .venue()
        .iter()
        .position(|i| *i == mapping.hedge)
        .ok_or_else(|| {
            EnvError::Observation("the hedge lane is not in the hedge profile".into())
        })?;
    let rows = hedge.observations(hedge_profile, feed, t, decisions);
    let (obs, previous) = rows
        .get(lane)
        .ok_or_else(|| EnvError::Observation("no hedge lane row".into()))?;
    let tick = hedge_profile.instruments()[lane].tick_size;
    let delta = view.net_delta(mapping, t).map_err(EnvError::Observation)?;
    let observation = p
        .observation(
            t.0,
            view.index_mark(),
            &inputs,
            (obs, *previous, tick),
            &AgentInput::new(equity_change, delta, decisions),
        )
        .map_err(|e| EnvError::Observation(e.to_string()))?;
    Ok((observation, rows))
}

/// The delay of the agent's own collateral view: it is an account report
/// at the marks latency, so a view published at `v` is seen at a decision
/// `t` only when `v < t - marks_latency` (ADR 0016 section 4).
#[must_use]
pub fn equity_lag() -> u64 {
    xynthex_scenarios::rm2::constants()
        .marks_latency
        .0
        .saturating_add(1)
}

/// The trading equity of `account` an agent observes at decision `t`
/// ([`trading_equity_at`], XM6-10d): that of its last collateral view at
/// or before `t - equity_lag()`, less the endowment at the spot lane's mark
/// published before that view. Its errors carry that lagged instant; the
/// environment reports them at the decision instant.
///
/// # Errors
///
/// As [`trading_equity_at`].
pub fn observed_trading_equity(
    outputs: &[TimedOutput],
    account: AccountId,
    t: SimTime,
) -> Result<Decimal, RewardError> {
    trading_equity_at(outputs, account, SimTime(t.0.saturating_sub(equity_lag())))
}

/// The slot input of series `i`: its spec, the feed's touch, its
/// delivered mark, the view's position and order counts.
fn slot_input(
    view: &OptionsView,
    feed: &Feed,
    i: xynthex_types::InstrumentId,
) -> Option<SlotInput> {
    let spec = view.spec(i)?;
    let s = spec.spec();
    let (InstrumentKind::Option { strike, .. }, Some(dated)) = (s.kind, s.dated) else {
        return None;
    };
    let tick = s.tick;
    let top = feed.top(i);
    let px = |ticks: xynthex_types::Ticks| Decimal::from(ticks.0).checked_mul(tick);
    let bid = top
        .bid
        .and_then(|(p, l)| Some((px(p)?, Decimal::from(l.0))));
    let ask = top
        .ask
        .and_then(|(p, l)| Some((px(p)?, Decimal::from(l.0))));
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let known = [
        count(view.known_on(i, Some(Side::Buy)).len()),
        count(view.known_on(i, Some(Side::Sell)).len()),
    ];
    let pending = [
        count(view.pending_on(i, Side::Buy)),
        count(view.pending_on(i, Side::Sell)),
    ];
    let mut input = SlotInput::new(Decimal::from(strike), dated.expiry.0, tick)
        .with_book(bid, ask)
        .with_account(Decimal::from(view.lots(i)), known, pending);
    if let Some(m) = view.mark(i) {
        input = input.with_venue_mark(m);
    }
    Some(input)
}
