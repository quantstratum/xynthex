//! The execution agent's environment (ADR 0030): one controlled agent
//! works a parent order, a side and a number of lots of one linear
//! instrument, inside a window of decisions, over an R-FULL lockstep run.
//! It is the common core ([`crate::core_env::Core`]) over
//! [`ExecutionMapping`], behind the host id `xynthex/Execution1-v1`
//! ([`crate::tessera`]).
//!
//! - **Action.** Three heads, `[kind, size, offset]`: `Hold`, `Market`,
//!   `Limit` or `Cancel` ([`ExecutionKind`]); the child's size as a share of
//!   the parent; a limit's distance behind the best price of its own side.
//!   A child never exceeds what is neither executed nor working, so no
//!   sequence of actions executes more than the parent. Every row of the
//!   space is accepted: this environment refuses none.
//! - **Observation.** [`FEATURES`] values in `[-1, 1]`, from the delivered
//!   reports and the feed replica alone ([`Feature`]).
//! - **Reward.** The change of the parent order's result against its
//!   arrival price, fees included, and at the end of the window a charge on
//!   what is left ([`crate::reward::execution_step_reward`]).
//! - **End.** `Terminated` when the parent is executed, or on `Default`;
//!   `Truncated` at `max_steps`.

use crate::core_env::{AgentStepOf, At, Core, Delivery, Mapping, ResetOf, Settings, StepResultOf};
use crate::environment::{COLLATERAL_GRID_NS, EnvError, controlled_descriptor};
use crate::host::{Config, ViewReport};
use crate::reward::{
    ExecutionTerms, RewardError, StepReward, TimedOutput, executed_lots, execution_step_reward,
};
use crate::tessera::{ExecutionStepInfo, StepInfo};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::path::PathBuf;
use tessera_rl_core::AgentSlot as Slot;
pub use xynthex_core::orders::Side;
use xynthex_core::orders::{OrderKind, Owner, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::scenario_margin::MarginRule;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::{Feed, Top};
use xynthex_scenarios::lockstep_rfull::LockstepRFull;
use xynthex_scenarios::rfull::{self, RFullConfig, RFullControlled};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks,
};

/// The most orders the agent has working at once: the most cancels one
/// `Cancel` sends, so the run's `max_commands`.
pub const MAX_WORKING: u64 = 8;

/// The window's margin before the scenario's stop, in seconds.
const TAIL_SECONDS: u64 = 5;

/// The levels a side of the near imbalance and of the opposite depth.
const NEAR_LEVELS: usize = 5;

/// What an action does: the values of the first head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionKind {
    /// Nothing: working orders stay.
    Hold,
    /// A market order of the child size.
    Market,
    /// A GTC limit order of the child size, `offset` ticks behind the best
    /// price of its own side.
    Limit,
    /// Cancels every working order.
    Cancel,
}

impl ExecutionKind {
    /// Every kind, by head value.
    pub const ALL: [Self; 4] = [Self::Hold, Self::Market, Self::Limit, Self::Cancel];
}

/// The observation's values, in order. A price move is positive when it
/// goes against the order: up for a buy, down for a sell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// The share of the parent executed.
    Executed,
    /// The share of the window gone.
    Time,
    /// `Executed - Time`: ahead of an even schedule, or behind it.
    Schedule,
    /// The share of the parent working in the book.
    Working,
    /// `(bid - ask) / (bid + ask)` lots over every level.
    ImbalanceAll,
    /// The same over the five best levels.
    ImbalanceNear,
    /// The spread, over 50 ticks.
    Spread,
    /// What is left against the five best levels it would take:
    /// `left / (left + depth)`.
    Demand,
    /// The mid's move since the arrival, over 50 basis points.
    Impact,
    /// The average executed price against the arrival mid, over 50 basis
    /// points.
    Average,
    /// The order's side: 1 to buy, -1 to sell.
    Direction,
    /// The mid's move over the last decision, over 10 basis points.
    Return1,
    /// The move of the decision before.
    Return2,
    /// The move of the one before that.
    Return3,
}

impl Feature {
    /// Every feature, in the observation's order.
    pub const ALL: [Self; 14] = [
        Self::Executed,
        Self::Time,
        Self::Schedule,
        Self::Working,
        Self::ImbalanceAll,
        Self::ImbalanceNear,
        Self::Spread,
        Self::Demand,
        Self::Impact,
        Self::Average,
        Self::Direction,
        Self::Return1,
        Self::Return2,
        Self::Return3,
    ];
}

/// The length of the observation.
pub const FEATURES: usize = Feature::ALL.len();

/// The parent order and how the agent may work it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTask {
    /// The instrument: a dated future or the perpetual listed at `t_0`.
    pub instrument: InstrumentId,
    /// The side.
    pub side: Side,
    /// The lots to execute.
    pub lots: u64,
    /// The decisions of the window.
    pub max_steps: u64,
    /// The time between two decisions, whole seconds in nanoseconds.
    pub step_ns: u64,
    /// The child sizes, in thousandths of the parent, rounded up to a lot:
    /// the values of the second head.
    pub sizes: Vec<u64>,
    /// A limit's distances behind the best price of its side, in ticks:
    /// the values of the third head.
    pub offsets: Vec<u64>,
    /// The charge on each lot left at the end, in basis points of the
    /// arrival price.
    pub unexecuted_bps: u64,
}

impl ExecutionTask {
    /// The default task: `lots` of the perpetual, one decision a second,
    /// children of 1, 2.5, 5, 10, 25 and 100 % of the parent, limits at the
    /// best price of their side and 5 and 20 ticks behind it, and 100 basis
    /// points on what is left.
    #[must_use]
    pub fn perpetual(side: Side, lots: u64, max_steps: u64) -> Self {
        Self {
            instrument: rfull::PERP,
            side,
            lots,
            max_steps,
            step_ns: COLLATERAL_GRID_NS,
            sizes: vec![10, 25, 50, 100, 250, 1_000],
            offsets: vec![0, 5, 20],
            unexecuted_bps: 100,
        }
    }

    /// The lots of child size `i`.
    fn child(&self, i: usize) -> Option<u64> {
        let share = u128::from(*self.sizes.get(i)?);
        let lots = u128::from(self.lots)
            .checked_mul(share)?
            .div_ceil(1_000)
            .max(1);
        u64::try_from(lots).ok()
    }

    fn validate(&self) -> Result<(), EnvError> {
        let bad = |what| Err(EnvError::Invalid(what));
        if self.instrument.0 == 0 || self.instrument.0 > rfull::PERP.0 {
            return bad("the execution instrument is a future or the perpetual listed at t_0");
        }
        if self.lots == 0 || self.max_steps == 0 {
            return bad("an execution task needs lots and steps");
        }
        if self.step_ns == 0 || !self.step_ns.is_multiple_of(COLLATERAL_GRID_NS) {
            return bad("step_ns is not a multiple of 1 s");
        }
        if self.sizes.is_empty() || self.sizes.iter().any(|s| *s == 0 || *s > 1_000) {
            return bad("the child sizes are 1 to 1000 thousandths of the parent");
        }
        if self.offsets.is_empty() {
            return bad("an execution task needs a limit offset");
        }
        if self.unexecuted_bps > 10_000 {
            return bad("the charge on unexecuted lots is at most 10000 basis points");
        }
        Ok(())
    }
}

/// The market of an execution episode of `seconds`: the live market
/// ([`RFullConfig::live_market`]), under the margin rule it is served with.
/// Its takers' flow moves the index and that move decays by half every
/// minute, so what a child order costs the next ones depends on how fast
/// the agent trades.
#[must_use]
pub fn execution_scenario(seconds: u64) -> RFullConfig {
    RFullConfig {
        margin_rule: MarginRule::M2V4,
        ..RFullConfig::live_market(0, seconds)
    }
}

/// What the execution environment is built from.
#[derive(Debug, Clone)]
pub struct ExecutionEnvConfig {
    /// The market; the environment declares its controlled agent. Its seed
    /// is each episode's.
    pub scenario: RFullConfig,
    /// The parent order.
    pub task: ExecutionTask,
    /// Where each sealed episode is written; `None` keeps it in memory.
    pub run_dir: Option<PathBuf>,
    /// The evaluation role of each manifest.
    pub role: EvalRole,
    /// The training block hash, if any.
    pub training_ref: Option<[u8; 32]>,
    /// The policy hash of the controlled agent, unless
    /// [`Core::reset_with_policy`] gives the episode its own.
    pub policy_hash: [u8; 32],
}

impl ExecutionEnvConfig {
    /// `task` over [`execution_scenario`], long enough for its window, in
    /// memory, role `Training`.
    #[must_use]
    pub fn new(task: ExecutionTask) -> Self {
        let window = task
            .max_steps
            .saturating_add(1)
            .saturating_mul(task.step_ns / COLLATERAL_GRID_NS);
        Self {
            scenario: execution_scenario(window.saturating_add(TAIL_SECONDS)),
            task,
            run_dir: None,
            role: EvalRole::Training,
            training_ref: None,
            policy_hash: [0; 32],
        }
    }
}

/// The agent's view: its parent order's progress and the prices it saw.
#[derive(Debug, Clone)]
pub struct ExecutionView {
    agent: AgentId,
    instrument: InstrumentId,
    side: Side,
    /// Sent and not yet answered.
    pending: BTreeMap<ClOrdId, u64>,
    /// Open orders with their open lots.
    open: BTreeMap<OrderId, u64>,
    /// Cancels sent and not yet answered.
    cancelling: BTreeSet<OrderId>,
    last_cl: u64,
    executed: u64,
    /// Price in ticks times lots, over the fills.
    paid: u128,
    /// Twice the mid in ticks at the arrival.
    arrival: Option<u128>,
    /// Twice the mid in ticks at the last decisions, the newest first.
    mids: Vec<u128>,
}

impl ExecutionView {
    const fn new(agent: AgentId, instrument: InstrumentId, side: Side) -> Self {
        Self {
            agent,
            instrument,
            side,
            pending: BTreeMap::new(),
            open: BTreeMap::new(),
            cancelling: BTreeSet::new(),
            last_cl: 0,
            executed: 0,
            paid: 0,
            arrival: None,
            mids: Vec::new(),
        }
    }

    /// The parent's lots executed, by the delivered fills.
    #[must_use]
    pub const fn executed(&self) -> u64 {
        self.executed
    }

    /// The lots sent or open and not executed.
    #[must_use]
    pub fn working(&self) -> u64 {
        self.pending
            .values()
            .chain(self.open.values())
            .fold(0, |n, l| n.saturating_add(*l))
    }

    /// The orders sent or open.
    #[must_use]
    pub fn orders(&self) -> usize {
        self.pending.len().saturating_add(self.open.len())
    }

    fn absorb(&mut self, report: &ViewReport) {
        let ViewReport::Order(output) = report else {
            return;
        };
        let mine = |owner: &Owner| *owner == Owner::Agent(self.agent);
        match output {
            CoreOutput::Accepted {
                order,
                owner,
                cl_ord_id,
                ..
            } if mine(owner) => {
                if let Some(lots) = self.pending.remove(cl_ord_id) {
                    self.open.insert(*order, lots);
                }
            }
            CoreOutput::Rejected {
                owner, cl_ord_id, ..
            } if mine(owner) => {
                self.pending.remove(cl_ord_id);
            }
            CoreOutput::CancelRejected { owner, order, .. } if mine(owner) => {
                self.cancelling.remove(order);
            }
            CoreOutput::Fill(f) if f.instrument == self.instrument && f.side == self.side => {
                self.executed = self.executed.saturating_add(f.qty.0);
                self.paid = self
                    .paid
                    .saturating_add(f.price.0.saturating_mul(u128::from(f.qty.0)));
                if let Some(lots) = self.open.get_mut(&f.order) {
                    *lots = f.leaves.0;
                }
            }
            CoreOutput::Done { order, .. } => {
                self.open.remove(order);
                self.cancelling.remove(order);
            }
            _ => {}
        }
    }
}

/// One observation.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionObservation {
    /// The agent.
    pub agent: AgentId,
    /// Its slot.
    pub slot: Slot,
    /// The values, by [`Feature`].
    pub values: Vec<f32>,
}

/// The mapping of one action.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecutionInfo {
    /// The commands sent.
    pub commands: Vec<AgentCommand>,
    /// A child not sent: nothing left to work, too many working orders or
    /// no price to join.
    pub skipped: bool,
    /// The lots executed as the action was taken.
    pub executed: u64,
    /// The lots working after it.
    pub working: u64,
    /// The lots of the parent not executed as the action was taken.
    pub remaining: u64,
    /// The refusal's reason, if the action was refused.
    pub refused: Option<String>,
}

/// The result of a step.
pub type ExecutionStep = AgentStepOf<ExecutionObservation, ExecutionInfo>;
/// What `reset` returns.
pub type ExecutionReset = ResetOf<ExecutionObservation>;
/// What `step` returns.
pub type ExecutionStepResult = StepResultOf<ExecutionObservation, ExecutionInfo>;

/// `n / d` in `[-1, 1]`, 0 for a zero `d`.
fn ratio(n: Decimal, d: Decimal) -> f32 {
    n.checked_div(d)
        .map(|r| r.clamp(Decimal::NEGATIVE_ONE, Decimal::ONE))
        .and_then(|r| r.to_f32())
        .unwrap_or(0.0)
}

/// `(to - from) / from` in units of `bps` basis points, in `[-1, 1]`,
/// positive against `side`.
fn adverse(side: Side, from: u128, to: u128, bps: u64) -> f32 {
    let d = |v: u128| u64::try_from(v).ok().map(Decimal::from);
    let (Some(from), Some(to)) = (d(from), d(to)) else {
        return 0.0;
    };
    let moved = match side {
        Side::Buy => to.checked_sub(from),
        Side::Sell => from.checked_sub(to),
    };
    let unit = from
        .checked_mul(Decimal::from(bps))
        .and_then(|v| v.checked_div(Decimal::from(10_000)));
    match (moved, unit) {
        (Some(m), Some(u)) => ratio(m, u),
        _ => 0.0,
    }
}

/// Twice the mid of `top`, in ticks.
fn mid2(top: &Top) -> Option<u128> {
    top.bid?.0.0.checked_add(top.ask?.0.0)
}

fn depth(levels: &[(Ticks, Lots)]) -> u64 {
    levels.iter().fold(0, |n, (_, l)| n.saturating_add(l.0))
}

/// The view and the mapping of an execution task.
#[derive(Debug, Clone)]
pub struct ExecutionMapping {
    task: ExecutionTask,
    terms: ExecutionTerms,
    unit: Decimal,
}

impl ExecutionMapping {
    /// The task.
    #[must_use]
    pub const fn task(&self) -> &ExecutionTask {
        &self.task
    }

    /// What the reward is measured against.
    #[must_use]
    pub const fn terms(&self) -> &ExecutionTerms {
        &self.terms
    }

    fn values(&self, view: &ExecutionView, feed: &Feed, decisions: u64) -> Vec<f32> {
        let task = &self.task;
        let (parent, side) = (Decimal::from(task.lots), task.side);
        let of_parent = |lots: u64| ratio(Decimal::from(lots), parent);
        let bids = feed.levels(task.instrument, Side::Buy);
        let asks = feed.levels(task.instrument, Side::Sell);
        let near = |l: &[(Ticks, Lots)]| depth(&l[..l.len().min(NEAR_LEVELS)]);
        let imbalance = |b: u64, a: u64| {
            let (b, a) = (Decimal::from(b), Decimal::from(a));
            ratio(b.saturating_sub(a), b.saturating_add(a))
        };
        let top = feed.top(task.instrument);
        let spread = match (top.bid, top.ask) {
            (Some((b, _)), Some((a, _))) => u64::try_from(a.0.saturating_sub(b.0)).unwrap_or(0),
            _ => 0,
        };
        let executed = of_parent(view.executed);
        let time = ratio(Decimal::from(decisions), Decimal::from(task.max_steps));
        let left = task.lots.saturating_sub(view.executed);
        let against = near(match side {
            Side::Buy => &asks,
            Side::Sell => &bids,
        });
        let mid = view.mids.first().copied();
        let since = |from: Option<u128>, to: Option<u128>, bps: u64| match (from, to) {
            (Some(f), Some(t)) => adverse(side, f, t, bps),
            _ => 0.0,
        };
        let average = view
            .paid
            .checked_mul(2)
            .and_then(|p| p.checked_div(u128::from(view.executed)));
        let back = |k: usize| {
            since(
                view.mids.get(k.saturating_add(1)).copied(),
                view.mids.get(k).copied(),
                10,
            )
        };
        Feature::ALL
            .iter()
            .map(|f| match f {
                Feature::Executed => executed,
                Feature::Time => time,
                Feature::Schedule => (executed - time).clamp(-1.0, 1.0),
                Feature::Working => of_parent(view.working()),
                Feature::ImbalanceAll => imbalance(depth(&bids), depth(&asks)),
                Feature::ImbalanceNear => imbalance(near(&bids), near(&asks)),
                Feature::Spread => ratio(Decimal::from(spread), Decimal::from(50)),
                Feature::Demand => ratio(
                    Decimal::from(left),
                    Decimal::from(left).saturating_add(Decimal::from(against)),
                ),
                Feature::Impact => since(view.arrival, mid, 50),
                Feature::Average => since(view.arrival, average, 50),
                Feature::Direction => match side {
                    Side::Buy => 1.0,
                    Side::Sell => -1.0,
                },
                Feature::Return1 => back(0),
                Feature::Return2 => back(1),
                Feature::Return3 => back(2),
            })
            .collect()
    }

    /// The child of `kind` on `view`, if one can be sent.
    fn child(
        &self,
        view: &ExecutionView,
        feed: &Feed,
        market: bool,
        size: usize,
        offset: usize,
    ) -> Option<(OrderKind, u64)> {
        let task = &self.task;
        // What is neither executed nor working: the parent is never passed.
        let free = task
            .lots
            .saturating_sub(view.executed)
            .saturating_sub(view.working());
        let lots = task.child(size)?.min(free);
        if lots == 0 || u64::try_from(view.orders()).ok()? >= MAX_WORKING {
            return None;
        }
        if market {
            return Some((OrderKind::Market, lots));
        }
        let top = feed.top(task.instrument);
        let off = u128::from(*task.offsets.get(offset)?);
        let price = match task.side {
            Side::Buy => top.bid?.0.0.checked_sub(off)?,
            Side::Sell => top.ask?.0.0.checked_add(off)?,
        };
        (price > 0).then_some((
            OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
            lots,
        ))
    }
}

impl Mapping for ExecutionMapping {
    type View = ExecutionView;
    type Observation = ExecutionObservation;
    type Info = ExecutionInfo;

    fn view(&self, agent: AgentId) -> ExecutionView {
        ExecutionView::new(agent, self.task.instrument, self.task.side)
    }

    fn head_sizes(&self) -> Vec<usize> {
        vec![
            ExecutionKind::ALL.len(),
            self.task.sizes.len(),
            self.task.offsets.len(),
        ]
    }

    /// None: a rejected child costs the decision it wasted.
    fn penalty(&self) -> Decimal {
        Decimal::ZERO
    }

    /// One basis point of the parent's value at the scenario's initial
    /// price, so the trainer reads basis points of the order.
    fn f32_unit(&self) -> Decimal {
        self.unit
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
        execution_step_reward(
            outputs,
            account,
            agent,
            &self.terms,
            from,
            to,
            penalty,
            refused,
        )
    }

    fn ended(&self, outputs: &[TimedOutput], account: AccountId, t: SimTime) -> bool {
        executed_lots(outputs, account, &self.terms, t) >= self.task.lots
    }

    fn max_steps(&self) -> u64 {
        self.task.max_steps
    }

    fn decide(&self, _heads: &[usize]) -> Result<(), String> {
        Ok(())
    }

    fn observe(
        &self,
        at: &At<'_>,
        view: &mut ExecutionView,
        deliveries: &[Delivery],
    ) -> Result<ExecutionObservation, EnvError> {
        for r in deliveries.iter().flat_map(|d| &d.reports) {
            view.absorb(r);
        }
        let feed = &deliveries.last().ok_or(EnvError::Agents)?.feed;
        if let Some(mid) = mid2(&feed.top(self.task.instrument)) {
            view.arrival.get_or_insert(mid);
            view.mids.insert(0, mid);
            view.mids.truncate(4);
        }
        Ok(ExecutionObservation {
            agent: at.agent,
            slot: at.slot,
            values: self.values(view, feed, at.decisions),
        })
    }

    fn map(
        &self,
        view: &mut ExecutionView,
        feed: &Feed,
        heads: &[usize],
        _t: SimTime,
        _max_commands: u64,
    ) -> Result<ExecutionInfo, EnvError> {
        let outside = || EnvError::Observation("an execution action has three heads".to_owned());
        let [kind, size, offset] = heads else {
            return Err(outside());
        };
        let kind = ExecutionKind::ALL.get(*kind).ok_or_else(outside)?;
        let mut commands = Vec::new();
        let mut skipped = false;
        match kind {
            ExecutionKind::Hold => {}
            ExecutionKind::Cancel => {
                for order in view.open.keys() {
                    if view.cancelling.insert(*order) {
                        commands.push(AgentCommand::Cancel { order: *order });
                    }
                }
            }
            ExecutionKind::Market | ExecutionKind::Limit => {
                let market = *kind == ExecutionKind::Market;
                if let Some((order, lots)) = self.child(view, feed, market, *size, *offset) {
                    view.last_cl = view.last_cl.saturating_add(1);
                    let cl = ClOrdId(view.last_cl);
                    view.pending.insert(cl, lots);
                    commands.push(AgentCommand::New {
                        instrument: self.task.instrument,
                        side: self.task.side,
                        qty: Lots(lots),
                        kind: order,
                        cl_ord_id: Some(cl),
                    });
                } else {
                    skipped = true;
                }
            }
        }
        Ok(ExecutionInfo {
            commands,
            skipped,
            executed: view.executed,
            working: view.working(),
            remaining: self.task.lots.saturating_sub(view.executed),
            refused: None,
        })
    }

    fn refused(reason: String) -> ExecutionInfo {
        ExecutionInfo {
            refused: Some(reason),
            ..ExecutionInfo::default()
        }
    }

    fn refusal(info: &ExecutionInfo) -> Option<&String> {
        info.refused.as_ref()
    }

    fn commands(info: &ExecutionInfo) -> &[AgentCommand] {
        &info.commands
    }

    fn asked(info: &ExecutionInfo) -> u64 {
        u64::try_from(info.commands.len()).unwrap_or(u64::MAX)
    }

    fn step_info(info: &ExecutionInfo) -> StepInfo {
        StepInfo {
            refused: info.refused.clone(),
            execution: Some(ExecutionStepInfo {
                executed: info.executed,
                working: info.working,
                remaining: info.remaining,
                skipped: info.skipped,
                commands: Self::asked(info),
            }),
            ..StepInfo::default()
        }
    }

    fn identity(o: &ExecutionObservation) -> (AgentId, Slot) {
        (o.agent, o.slot)
    }

    fn values(o: &ExecutionObservation) -> &[f32] {
        &o.values
    }
}

/// The execution environment.
pub type ExecutionEnv = Core<ExecutionMapping>;

impl Core<ExecutionMapping> {
    /// The environment of `cfg`.
    ///
    /// # Errors
    ///
    /// [`EnvError`] for a refused task or scenario, or a window that does
    /// not end before the scenario's stop.
    pub fn new(cfg: ExecutionEnvConfig) -> Result<Self, EnvError> {
        let task = cfg.task;
        task.validate()?;
        let offset = rfull::LIBRARY_DECISION_OFFSET.0;
        let start = cfg.scenario.start.0;
        // Decision `j` is at `start + (j + 1) * step + offset`.
        let decision = |j: u64| {
            j.checked_add(1)
                .and_then(|n| n.checked_mul(task.step_ns))
                .and_then(|d| d.checked_add(offset))
                .and_then(|d| d.checked_add(start))
                .map(SimTime)
                .ok_or(EnvError::Invalid("b_(max_steps) overflows"))
        };
        let (first, last) = (decision(0)?, decision(task.max_steps)?);
        if last >= cfg.scenario.end() {
            return Err(EnvError::Invalid(
                "b_(max_steps) is not before the scenario stop",
            ));
        }
        let descriptor = controlled_descriptor();
        let mut base = cfg.scenario;
        base.controlled = Some(RFullControlled {
            count: 1,
            kind: descriptor.kind,
            crate_name: descriptor.crate_name,
            version: descriptor.version,
            think: descriptor.think,
            step: SimDuration(task.step_ns),
            decision_offset: rfull::LIBRARY_DECISION_OFFSET,
        });
        let s = LockstepRFull {
            base,
            max_commands: NonZeroU64::new(MAX_WORKING)
                .ok_or(EnvError::Invalid("max_commands is 0"))?,
        };
        s.validate()
            .map_err(|e| EnvError::Scenario(e.to_string()))?;
        let listing = rfull::initial_listing(&s.base);
        let spec = listing
            .iter()
            .map(|(v, _)| v.spec())
            .find(|v| v.id == task.instrument)
            .ok_or(EnvError::Invalid("the execution instrument is not listed"))?;
        if spec.dated.is_some_and(|d| d.expiry <= last) {
            return Err(EnvError::Invalid(
                "the execution instrument expires inside the window",
            ));
        }
        if task.lots > spec.max_qty.0 {
            return Err(EnvError::Invalid(
                "the parent order is above the instrument's largest order",
            ));
        }
        let overflow = EnvError::Invalid("the parent order's value overflows");
        let lot_base = spec
            .lot
            .checked_mul(spec.contract_size)
            .ok_or_else(|| overflow.clone())?;
        let unit = lot_base
            .checked_mul(Decimal::from(task.lots))
            .and_then(|v| v.checked_mul(s.base.fundamental.s0))
            .and_then(|v| v.checked_div(Decimal::from(10_000)))
            .filter(|v| *v > Decimal::ZERO)
            .ok_or(overflow)?;
        let terms = ExecutionTerms {
            instrument: task.instrument,
            side: task.side,
            lots: task.lots,
            start: first,
            end: last,
            tick: spec.tick,
            lot_base,
            unexecuted_bps: task.unexecuted_bps,
        };
        let settings = Settings {
            run_dir: cfg.run_dir,
            role: cfg.role,
            training_ref: cfg.training_ref,
            policy_hash: cfg.policy_hash,
        };
        Self::build(
            ExecutionMapping { task, terms, unit },
            settings,
            Config::RFull(s),
        )
    }
}
