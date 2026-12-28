//! The lockstep host over R-FULL and the library scenarios (X-M6 slice
//! XM6-22; ADR 0016 sections 3, 12, 13; DES-MARL 1, 3 and 4.1).
//!
//! The driver of [`crate::lockstep::LockstepRm2`] generalised to an
//! [`RFullConfig`] with controlled agents ([`RFullConfig::controlled`]):
//! R-FULL, the R-M3 variants and the five library scenarios of DES-SCEN.
//! The R-FULL hooks run unchanged; these hooks wrap them and hand the
//! controlled agents' class 4 events to the lockstep [`Shim`]:
//!
//! - a recurring decision timer ([`Delivery::Decide`]) every `step` from
//!   the run start is the only decision delivery (DES-MARL 1, the schedule
//!   rule): every controlled agent has the same timer, so every decision
//!   holds every controlled agent;
//! - execution reports, the published marks with the index, the listings
//!   and the settlements are other deliveries (DES-MARL 4.1: the series
//!   window is resolved from what the agent was delivered), recorded as
//!   [`Report`]s for the next decision delivery;
//! - the funding flows of a controlled account are deliveries at the marks
//!   latency after their funding event (ADR 0016 sections 4 and 12);
//! - so are its lifecycle events (XM6-23): the settlement or exercise rows
//!   of its account, its own liquidation records (a `Due` list cut to it)
//!   and its side of an ADL, never another account's ids, ranks or lots
//!   ([`Lifecycle`]);
//! - the fills of the venue's liquidation orders on its account (a
//!   `ReduceOnly` pass) are execution reports at the marks latency
//!   ([`liquidation_reports`]), as its `AdlClose` reports change its position;
//! - the feed replica is the host's feed 0: every book, every delta.
//!
//! Each controlled agent trades on its own account (DES-MARL 3). A run
//! with controlled agents has tier `External` (DES-MARL 1); it replays
//! with the R-FULL replay of its configuration
//! ([`crate::run_files::replay_rfull_dir`]), its manifest carrying the
//! lockstep group ([`crate::run_files::write_rfull_lockstep_run`]).

use crate::live::Arrival;
use crate::lockstep::{Decide, funding_flows, reward_output};
use crate::rfull::{self, Core, Delivery, RFullConfig, RFullControlled, RFullHooks, Tape};
use crate::rm2::{Control, Out, constants};
use rust_decimal::Decimal;
use std::collections::BTreeSet;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
pub use xynthex_agents::account::{AdlFigures, AdlSide, Lifecycle, PublicTrade};
use xynthex_core::ledger::CcpFlow;
use xynthex_core::liquidation::{AdlRecord, AdlRecordLine, LiquidationRecord};
use xynthex_core::orders::Owner;
use xynthex_core::outputs::CoreOutput as Order;
use xynthex_core::reference::MarkEvent;
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::agent::AgentSlot;
use xynthex_driver::feed::Feed;
use xynthex_driver::lockstep::{
    LockstepConfig, LockstepHooks, LockstepParts, LockstepRun, LockstepTape, NotExternal, Shim,
};
use xynthex_driver::scheduler::{
    AgentCx, CalendarCx, CoreEvent, Hooks, InputTape, OrderKey, RouteCx, RunResults, ScheduleError,
};
use xynthex_tape::manifest::LockstepOutcome;
use xynthex_types::{AccountId, AgentId, InstrumentId, Lots, OrderId, SimDuration, SimTime};

/// A delivery recorded for a controlled agent of an R-FULL run and
/// returned with its next decision delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// An execution report of its account, at its report latency.
    Order(Order),
    /// The marks published by one input and the published index after
    /// them, at the marks latency.
    Marks(Vec<MarkEvent>, Decimal),
    /// Instruments listed by one input, at the marks latency (DES-MARL
    /// 4.1).
    Listed(Vec<xynthex_types::ValidatedSpec>),
    /// Instruments settled by one input, at the marks latency: their
    /// delisting (DES-MARL 4.1).
    Expired(Vec<InstrumentId>),
    /// A funding flow of the agent's account, at the marks latency after
    /// the funding event at `t`.
    Funding {
        /// The funding instant.
        t: SimTime,
        /// The flow, as booked.
        flow: CcpFlow,
    },
    /// A lifecycle event of the agent's account, at the marks latency
    /// after its input (XM6-23; ADR 0016 section 12).
    Lifecycle(Lifecycle),
    /// The public trades of one input, delivered with the feed batch that
    /// carries its levels, at that batch's market data latency (XM6-17b0;
    /// DES-BENCH 4.3, DES-MARL 4.1).
    Trades(Vec<PublicTrade>),
}

/// The part of `record` that `account` may see, if it names it: a `Due`
/// list cut to the account, its own pass records, its side of an ADL.
fn own_part(record: &LiquidationRecord, account: AccountId, t: SimTime) -> Option<Lifecycle> {
    let own = |record: LiquidationRecord| Some(Lifecycle::Liquidation { t, record });
    match record {
        LiquidationRecord::Due(list) if list.contains(&account) => {
            own(LiquidationRecord::Due(vec![account]))
        }
        LiquidationRecord::Started(view) if view.account == account => own(record.clone()),
        LiquidationRecord::Plan { account: a, .. }
        | LiquidationRecord::Earmark { account: a, .. }
        | LiquidationRecord::Ended { account: a, .. }
            if *a == account =>
        {
            own(record.clone())
        }
        LiquidationRecord::Adl(r) => adl_part(r, account, t),
        _ => None,
    }
}

/// `account`'s side of the ADL `r`, if it takes part.
fn adl_part(r: &AdlRecord, account: AccountId, t: SimTime) -> Option<Lifecycle> {
    let figures = AdlFigures {
        y: r.y,
        y_prime: r.y_prime,
        n: r.n,
        n_all: r.n_all,
    };
    let side = if r.account == account {
        let mut closes: std::collections::BTreeMap<InstrumentId, u64> =
            std::collections::BTreeMap::new();
        for l in &r.lines {
            let lots = closes.entry(l.instrument).or_insert(0);
            *lots = lots.saturating_add(l.lots.0);
        }
        AdlSide::Bankrupt {
            closes: closes.into_iter().map(|(i, n)| (i, Lots(n))).collect(),
        }
    } else {
        let lines: Vec<AdlRecordLine> = r
            .lines
            .iter()
            .filter(|l| l.counterparty == account)
            .copied()
            .collect();
        if lines.is_empty() {
            return None;
        }
        AdlSide::Counterparty { lines }
    };
    Some(Lifecycle::Adl { t, figures, side })
}

/// The lifecycle events of the controlled `accounts` among `outputs`,
/// applied at `t`, as `(delivery instant, agent, event)`: each at
/// `t + latency`, the marks latency, in output order (XM6-23).
///
/// # Errors
///
/// [`ScheduleError::TimeExhausted`] if `t + latency` overflows.
pub fn lifecycle_events(
    accounts: &[(AgentId, AccountId)],
    latency: SimDuration,
    t: SimTime,
    outputs: &[Out],
) -> Result<Vec<(SimTime, AgentId, Lifecycle)>, ScheduleError> {
    let mut out = Vec::new();
    let at = || {
        t.checked_add(latency)
            .map_err(|_| ScheduleError::TimeExhausted { now: t })
    };
    for o in outputs {
        match &o.0 {
            VenueOutput::Expiry(e) => {
                for s in &e.settlements {
                    for row in &s.rows {
                        if let Some((agent, _)) = accounts.iter().find(|(_, a)| *a == row.account) {
                            out.push((
                                at()?,
                                *agent,
                                Lifecycle::Settlement {
                                    t,
                                    instrument: s.instrument,
                                    expiry: s.expiry,
                                    price: s.price,
                                    row: *row,
                                },
                            ));
                        }
                    }
                }
            }
            VenueOutput::Liquidation(record) => {
                for (agent, account) in accounts {
                    if let Some(event) = own_part(record, *account, t) {
                        out.push((at()?, *agent, event));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The execution reports of the venue's liquidation orders on the
/// controlled `accounts` among `outputs`, applied at `t`, as
/// `(delivery instant, agent, report)`: each at `t + latency`, the marks
/// latency, in output order (XM6-23). A `ReduceOnly` pass closes positions
/// with IOC orders of `Owner::Liquidation`, which the agents' report router
/// does not route; their fills change the account's position, so its view
/// receives them as it receives an `AdlClose`. `liquidation` holds the
/// liquidation orders accepted and not yet done, across calls.
///
/// # Errors
///
/// [`ScheduleError::TimeExhausted`] if `t + latency` overflows.
pub fn liquidation_reports(
    accounts: &[(AgentId, AccountId)],
    latency: SimDuration,
    t: SimTime,
    outputs: &[Out],
    liquidation: &mut BTreeSet<OrderId>,
) -> Result<Vec<(SimTime, AgentId, Order)>, ScheduleError> {
    let mut out = Vec::new();
    let at = || {
        t.checked_add(latency)
            .map_err(|_| ScheduleError::TimeExhausted { now: t })
    };
    for o in outputs {
        let VenueOutput::Core(core) = &o.0 else {
            continue;
        };
        match core {
            Order::Accepted {
                order,
                owner: Owner::Liquidation,
                ..
            } => {
                liquidation.insert(*order);
            }
            Order::Fill(fill) if liquidation.contains(&fill.order) => {
                if let Some((agent, _)) = accounts.iter().find(|(_, a)| *a == fill.account) {
                    out.push((at()?, *agent, core.clone()));
                }
            }
            Order::Done { order, .. } => {
                liquidation.remove(order);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The configuration of a lockstep R-FULL run.
#[derive(Debug, Clone)]
pub struct LockstepRFull {
    /// The R-FULL configuration, with its controlled agents. Its seed is
    /// replaced by the episode seed.
    pub base: RFullConfig,
    /// The run limit `max_commands`, per agent and decision delivery.
    pub max_commands: NonZeroU64,
}

/// Why a lockstep R-FULL run cannot start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LockstepRFullError {
    /// The R-FULL configuration is invalid.
    #[error("invalid R-FULL configuration: {0}")]
    Config(&'static str),
    /// The configuration declares no controlled agent.
    #[error("the configuration declares no controlled agent")]
    NoControlled,
    /// A controlled agent does not declare tier `External`.
    #[error(transparent)]
    Tier(#[from] NotExternal),
    /// The first events could not be queued.
    #[error("schedule: {0:?}")]
    Schedule(ScheduleError),
}

/// True for an output a reward of an R-FULL run reads: those of
/// [`reward_output`], and what an execution reward needs (ADR 0030), the
/// fills of the controlled `accounts` and the published marks of the linear
/// instruments listed at `t_0` (ids 0 to [`rfull::PERP`]).
#[must_use]
pub fn rfull_reward_output(output: &VenueOutput, accounts: &[AccountId]) -> bool {
    match output {
        VenueOutput::Core(Order::Fill(fill)) => accounts.contains(&fill.account),
        VenueOutput::Mark(mark) => mark.instrument.0 <= rfull::PERP.0,
        other => reward_output(other),
    }
}

/// The in-memory tape of an R-FULL episode: the R-FULL tape (recording
/// every input, hashing every output line and journal entry as the run
/// file will), the lockstep outcome for the seal, the outputs a reward
/// reads with their instants, and the tape summary at the seal.
pub struct RFullEpisodeTape {
    /// The R-FULL tape.
    pub tape: Tape,
    /// The lockstep outcome recorded at the seal.
    pub lockstep: Option<LockstepOutcome>,
    /// The outputs [`rfull_reward_output`] keeps, with their sequence and
    /// instant, in tape order.
    pub outputs: Vec<(u64, SimTime, VenueOutput)>,
    /// The controlled agents' accounts, whose fills `outputs` keeps.
    accounts: Vec<AccountId>,
    /// The tape's hashes and lengths, once sealed.
    pub summary: Option<xynthex_tape::writer::SealSummary>,
    last_t: Option<SimTime>,
}

impl RFullEpisodeTape {
    /// The inputs of the episode, in order.
    #[must_use]
    pub fn recorded(&self) -> &[(u64, OrderKey, VenueInput)] {
        self.tape.recorded.as_deref().unwrap_or(&[])
    }
}

impl InputTape<VenueInput, Out> for RFullEpisodeTape {
    type Error = xynthex_tape::TapeError;
    fn append_input(
        &mut self,
        seq: u64,
        key: OrderKey,
        input: &VenueInput,
    ) -> Result<(), Self::Error> {
        self.last_t = Some(key.t);
        self.tape.append_input(seq, key, input)
    }
    fn append_outputs(&mut self, seq: u64, outputs: &[Out]) -> Result<(), Self::Error> {
        let t = self.last_t.unwrap_or(SimTime(0));
        self.outputs.extend(
            outputs
                .iter()
                .filter(|o| rfull_reward_output(&o.0, &self.accounts))
                .map(|o| (seq, t, o.0.clone())),
        );
        self.tape.append_outputs(seq, outputs)
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error> {
        self.tape.seal(results)?;
        self.summary = Some(self.tape.seal_writer()?);
        Ok(())
    }
}

impl LockstepTape<VenueInput, Out> for RFullEpisodeTape {
    fn set_lockstep(&mut self, outcome: &LockstepOutcome) {
        self.lockstep = Some(outcome.clone());
    }
}

/// The hooks of the lockstep R-FULL host: R-FULL's, with the shim of the
/// controlled agents.
pub struct LockstepRFullHooks {
    inner: RFullHooks,
    shim: Shim<Decide, Report, Feed>,
    step: SimDuration,
    /// The controlled agents' accounts.
    accounts: Vec<(AgentId, AccountId)>,
    /// The latency of the funding and lifecycle deliveries: the marks
    /// latency.
    marks_latency: SimDuration,
    /// The liquidation orders accepted and not yet done.
    liquidation: BTreeSet<OrderId>,
}

impl LockstepRFullHooks {
    fn controlled(&self, agent: AgentId) -> bool {
        self.shim.is_controlled(agent)
    }

    fn report_all(&mut self, report: &Report) {
        let controlled: Vec<AgentId> = self.shim.controlled().collect();
        for agent in controlled {
            self.shim.report(agent, report.clone());
        }
    }
}

impl Hooks<Control, Arrival, Delivery, Out> for LockstepRFullHooks {
    type Input = VenueInput;

    fn assemble(&mut self, key: OrderKey, event: CoreEvent<Control, Arrival>) -> VenueInput {
        self.inner.assemble(key, event)
    }

    fn route(
        &mut self,
        cx: &mut RouteCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
        outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        self.inner.route(cx, key, outputs)?;
        for (at, agent, flow, t) in
            funding_flows(&self.accounts, self.marks_latency, key.t, outputs)?
        {
            cx.push_delivery(at, Delivery::AccountFunding(agent, flow, t))?;
        }
        for (at, agent, event) in
            lifecycle_events(&self.accounts, self.marks_latency, key.t, outputs)?
        {
            cx.push_delivery(at, Delivery::AccountLifecycle(agent, event))?;
        }
        for (at, agent, report) in liquidation_reports(
            &self.accounts,
            self.marks_latency,
            key.t,
            outputs,
            &mut self.liquidation,
        )? {
            cx.push_delivery(at, Delivery::Report(agent, report))?;
        }
        Ok(())
    }

    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
    ) -> Result<(), ScheduleError> {
        self.inner.on_dispatched(cx, key)
    }

    fn release_of(&self, delivery: &Delivery) -> Option<(u32, u64)> {
        self.inner.release_of(delivery)
    }

    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Control, Arrival, Delivery>,
        key: OrderKey,
        delivery: Delivery,
    ) -> Result<(), ScheduleError> {
        match delivery {
            Delivery::Decide(agent) if self.controlled(agent) => {
                let feed = self.inner.feed0().clone();
                self.shim.decide(cx, agent, Decide, feed)?;
                // Re-armed after the shim call, where an in-process agent
                // re-arms after its submissions (lockstep.md 3 step 4).
                let next = key
                    .t
                    .checked_add(self.step)
                    .map_err(|_| ScheduleError::TimeExhausted { now: key.t })?;
                if next <= self.inner.end() {
                    cx.push_timer(next, Delivery::Decide(agent))?;
                }
                Ok(())
            }
            Delivery::Report(agent, report) if self.controlled(agent) => {
                self.shim.report(agent, Report::Order(report));
                Ok(())
            }
            Delivery::AccountFunding(agent, flow, t) => {
                if self.controlled(agent) {
                    self.shim.report(agent, Report::Funding { t, flow });
                }
                Ok(())
            }
            Delivery::AccountLifecycle(agent, event) => {
                if self.controlled(agent) {
                    self.shim.report(agent, Report::Lifecycle(event));
                }
                Ok(())
            }
            Delivery::Marks(marks, index) => {
                self.report_all(&Report::Marks(marks.clone(), index));
                self.inner
                    .on_delivery(cx, key, Delivery::Marks(marks, index))
            }
            Delivery::Listed(specs) => {
                self.report_all(&Report::Listed(specs.clone()));
                self.inner.on_delivery(cx, key, Delivery::Listed(specs))
            }
            Delivery::Expired(ids) => {
                self.report_all(&Report::Expired(ids.clone()));
                self.inner.on_delivery(cx, key, Delivery::Expired(ids))
            }
            Delivery::Feed(0, msg, index, trades) => {
                if !trades.is_empty() {
                    self.report_all(&Report::Trades(trades));
                }
                self.inner
                    .on_delivery(cx, key, Delivery::Feed(0, msg, index, Vec::new()))
            }
            other => self.inner.on_delivery(cx, key, other),
        }
    }
}

impl LockstepHooks<Control, Arrival, Delivery, Out> for LockstepRFullHooks {
    type Event = Decide;
    type Report = Report;
    type Feed = Feed;
    fn shim(&mut self) -> &mut Shim<Decide, Report, Feed> {
        &mut self.shim
    }
    fn shim_ref(&self) -> &Shim<Decide, Report, Feed> {
        &self.shim
    }
    fn feed(&self, agent: AgentId) -> Option<&Feed> {
        self.controlled(agent).then_some(self.inner.feed0())
    }
    fn end_stop(&mut self) -> Control {
        Control::EndStop
    }
}

/// A lockstep R-FULL run.
pub type LockstepRFullRun = LockstepRun<
    Control,
    Arrival,
    Delivery,
    LockstepRFullHooks,
    Core,
    RFullEpisodeTape,
    VenueInput,
    Out,
>;

/// The parts of a lockstep R-FULL run.
pub type LockstepRFullParts =
    LockstepParts<Control, Arrival, Delivery, LockstepRFullHooks, Core, RFullEpisodeTape>;

impl LockstepRFull {
    /// The R-FULL configuration of the episode of `seed`.
    #[must_use]
    pub fn config(&self, seed: u64) -> RFullConfig {
        let mut cfg = self.base.clone();
        cfg.seed = seed;
        cfg
    }

    fn controlled(&self) -> Result<&RFullControlled, LockstepRFullError> {
        self.base
            .controlled
            .as_ref()
            .ok_or(LockstepRFullError::NoControlled)
    }

    /// The controlled agents with their accounts, ascending.
    ///
    /// # Errors
    ///
    /// [`LockstepRFullError::NoControlled`].
    pub fn agents(&self) -> Result<Vec<(AgentId, AccountId)>, LockstepRFullError> {
        Ok(self.controlled()?.agents())
    }

    /// The decision step.
    ///
    /// # Errors
    ///
    /// [`LockstepRFullError::NoControlled`].
    pub fn step(&self) -> Result<SimDuration, LockstepRFullError> {
        Ok(self.controlled()?.step)
    }

    fn slots(&self) -> Result<Vec<AgentSlot>, LockstepRFullError> {
        let inbound = constants().inbound_latency;
        let c = self.controlled()?;
        Ok(c.agents()
            .into_iter()
            .map(|(agent, account)| AgentSlot::new(agent, account, c.descriptor(), inbound))
            .collect())
    }

    /// Checks the configuration.
    ///
    /// # Errors
    ///
    /// A [`LockstepRFullError`].
    pub fn validate(&self) -> Result<(), LockstepRFullError> {
        self.base.validate().map_err(LockstepRFullError::Config)?;
        Shim::<Decide, Report, Feed>::new(self.max_commands, self.slots()?)?;
        Ok(())
    }
}

impl LockstepConfig for LockstepRFull {
    type Parts = LockstepRFullParts;
    type Error = LockstepRFullError;

    fn build(&self, seed: u64) -> Result<LockstepRFullParts, LockstepRFullError> {
        self.validate()?;
        let cfg = self.config(seed);
        // The seed changes the fundamental and the agents, not the rules.
        cfg.validate().map_err(LockstepRFullError::Config)?;
        let shim = Shim::new(self.max_commands, self.slots()?)?;
        let step = self.step()?;
        let start = cfg.start;
        let sched = LockstepRFullError::Schedule;
        // The R-FULL host's first events and limits.
        let (mut queue, limits) = rfull::first_events(&cfg).map_err(sched)?;
        let offset = self.controlled()?.decision_offset;
        let first = start
            .checked_add(step)
            .and_then(|t| t.checked_add(offset))
            .map_err(|_| sched(ScheduleError::TimeExhausted { now: start }))?;
        let accounts = self.agents()?;
        if first <= cfg.end() {
            for (agent, _) in &accounts {
                queue
                    .push_delivery(first, Delivery::Decide(*agent))
                    .map_err(sched)?;
            }
        }
        let (venue, clock) = rfull::fresh_venue(&cfg);
        let journal = Arc::new(Mutex::new(Vec::new()));
        let accounts_kept = accounts.iter().map(|(_, a)| *a).collect();
        Ok(LockstepParts {
            queue,
            limits,
            hooks: LockstepRFullHooks {
                inner: RFullHooks::new(&cfg),
                shim,
                step,
                accounts,
                marks_latency: constants().marks_latency,
                liquidation: BTreeSet::new(),
            },
            core: Core::replaying(&cfg, venue, Arc::clone(&journal)),
            tape: RFullEpisodeTape {
                tape: Tape::recording(journal),
                lockstep: None,
                outputs: Vec::new(),
                accounts: accounts_kept,
                summary: None,
                last_t: None,
            },
            clock,
            start,
        })
    }
}

/// The last index a controlled agent was delivered among `reports`, if
/// any: the index of its latest [`Report::Marks`] (DES-MARL 4.1).
#[must_use]
pub fn delivered_index<'a>(reports: impl IntoIterator<Item = &'a Report>) -> Option<Decimal> {
    reports.into_iter().fold(None, |last, r| match r {
        Report::Marks(_, index) => Some(*index),
        _ => last,
    })
}

impl From<&Report> for xynthex_agents::account::ViewReport {
    fn from(r: &Report) -> Self {
        use Report as R;
        match r {
            R::Order(o) => Self::Order(o.clone()),
            R::Marks(m, index) => Self::Marks(
                Some(*index),
                m.iter().map(|e| (e.instrument, e.value)).collect(),
            ),
            R::Listed(specs) => Self::Listed(specs.clone()),
            R::Expired(ids) => Self::Expired(ids.clone()),
            R::Funding { t, flow } => Self::Funding {
                t: *t,
                flow: flow.clone(),
            },
            R::Lifecycle(e) => Self::Lifecycle(e.clone()),
            R::Trades(t) => Self::Trades(t.clone()),
        }
    }
}
