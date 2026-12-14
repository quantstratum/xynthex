//! The lockstep variant of R-M2 (X-M5 slice XM5-14; `docs/design/lockstep.md`,
//! ADR 0016).
//!
//! R-M2 without the arbitrageur, whose account ([`rm2::ARB`]) is traded by a
//! controlled agent, agent 2, and optionally a second one, agent 3 on the
//! noise trader's account (XM5-14b), declared in [`Rm2Config::controlled`] with its
//! descriptor and decision step (config schema 9, so both are in the
//! manifest and the step enters the scenario hash and the `RunId`). The R-M2 hooks run unchanged; these hooks
//! wrap them and hand the controlled agents' class 4 events to the lockstep
//! [`Shim`]:
//!
//! - a recurring decision timer ([`Delivery::Decide`]) every `step` from the
//!   run start is the only decision delivery (ADR 0016 section 3, the gate
//!   profile): the shim snapshots the agent's feed replica and the timer is
//!   re-armed right after it;
//! - execution reports and the published marks are other deliveries: the
//!   shim records them as [`Report`]s for the next decision delivery;
//! - the funding flows of a controlled account are deliveries too, at the
//!   marks latency after their funding event (ADR 0016 sections 4 and 12;
//!   XM5-14b): the shim records them as [`Report::Funding`];
//! - feed messages update the replica, which is the R-M2 feed replica.
//!
//! Nothing else differs from R-M2, so a run replays with the R-M2 replay of
//! its configuration ([`crate::run_files::replay_run_dir`]); its manifest
//! carries the lockstep group ([`crate::run_files::write_lockstep_run`]).

use crate::live::Arrival;
use crate::rm2::{self, Control, ControlledConfig, Delivery, Out, Rm2Config, Rm2Hooks, Tape};
use std::num::NonZeroU64;
use xynthex_core::ledger::{CcpFlow, LedgerInput};
use xynthex_core::outputs::CoreOutput as Order;
use xynthex_core::reference::MarkEvent;
use xynthex_core::venue::{Venue, VenueInput, VenueOutput};
use xynthex_driver::agent::AgentSlot;
use xynthex_driver::feed::Feed;
use xynthex_driver::lockstep::{
    LockstepConfig, LockstepHooks, LockstepParts, LockstepRun, LockstepTape, NotExternal, Shim,
};
use xynthex_driver::scheduler::{
    AgentCx, CalendarCx, CoreEvent, CoreMachine, EventQueue, Hooks, InputTape, Limits, OrderKey,
    RouteCx, RunResults, ScheduleError, SystemStep,
};
use xynthex_tape::manifest::LockstepOutcome;
use xynthex_types::{AccountId, AgentId, SimDuration, SimTime};

/// The class 4 event of a decision delivery: the decision timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decide;

/// A delivery recorded for a controlled agent and returned with its next
/// decision delivery (`docs/design/lockstep.md` 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// An execution report of its account, at its report latency.
    Order(Order),
    /// The marks published by one input, at the marks latency.
    Marks(Vec<MarkEvent>),
    /// A funding flow of the agent's account, at the marks latency after
    /// the funding event at `t`.
    Funding {
        /// The funding instant.
        t: SimTime,
        /// The flow, as booked.
        flow: CcpFlow,
    },
}

/// The configuration of a lockstep R-M2 run.
#[derive(Debug, Clone)]
pub struct LockstepRm2 {
    /// The R-M2 configuration, with its controlled agent (agent 2 on
    /// [`rm2::ARB`]; the arbitrageur off) and its decision step: decision `j` is
    /// at `(j + 1) * step`. Its seed is replaced by the episode seed.
    pub base: Rm2Config,
    /// The run limit `max_commands`.
    pub max_commands: NonZeroU64,
}

/// Why a lockstep R-M2 cannot start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LockstepRm2Error {
    /// The R-M2 configuration is invalid.
    #[error("invalid R-M2 configuration: {0}")]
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

/// The venue as the lockstep loop's core.
pub struct VenueCore {
    /// The venue.
    pub venue: Venue,
}

impl CoreMachine<VenueInput> for VenueCore {
    type Output = Out;
    fn apply(&mut self, seq: u64, t: SimTime, input: &VenueInput) -> Vec<Out> {
        self.venue
            .apply(xynthex_types::Seq(seq), t, input)
            .into_iter()
            .map(Out)
            .collect()
    }
}

/// The in-memory tape of an episode: the R-M2 tape, the lockstep outcome
/// for the seal and, with their instants, the outputs a reward reads (ADR
/// 0016 section 6): the collateral views, the spot lane's marks (XM6-10d)
/// and the rejections. The others
/// are not cloned.
#[derive(Debug, Default)]
pub struct EpisodeTape {
    /// The R-M2 tape.
    pub tape: Tape,
    /// The lockstep outcome recorded at the seal.
    pub lockstep: Option<LockstepOutcome>,
    /// The outputs [`reward_output`] keeps, with their sequence and instant,
    /// in tape order.
    pub outputs: Vec<(u64, SimTime, VenueOutput)>,
    last_t: Option<SimTime>,
}

/// True for an output a reward reads: a collateral view, the published
/// mark of the endowment's lane (the spot, [`crate::rm2::SPOT_ID`]: the
/// trading equity of XM6-10d), or the rejection of a new order, a replace
/// or a cancel. The account view receives the
/// funding flows (XM5-14b), but the reward reads the equity of the
/// collateral views, which already carry every booked flow (ADR 0016
/// section 13).
#[must_use]
pub const fn reward_output(output: &VenueOutput) -> bool {
    matches!(
        output,
        VenueOutput::Collateral(_)
            | VenueOutput::Mark(xynthex_core::reference::MarkEvent {
                instrument: crate::rm2::SPOT_ID,
                ..
            })
            | VenueOutput::Core(
                Order::Rejected { .. }
                    | Order::ReplaceRejected { .. }
                    | Order::CancelRejected { .. }
            )
    )
}

/// The deliveries of the funding flows of the controlled `accounts` among
/// `outputs`, applied at `t`: each at `t + latency`, the marks latency
/// (ADR 0016 sections 4 and 13).
///
/// # Errors
///
/// [`ScheduleError::TimeExhausted`] if `t + latency` overflows.
pub fn funding_deliveries(
    accounts: &[(AgentId, AccountId)],
    latency: SimDuration,
    t: SimTime,
    outputs: &[Out],
) -> Result<Vec<(SimTime, Delivery)>, ScheduleError> {
    Ok(funding_flows(accounts, latency, t, outputs)?
        .into_iter()
        .map(|(at, agent, flow, ft)| (at, Delivery::AccountFunding(agent, flow, ft)))
        .collect())
}

/// The funding flows of the controlled `accounts` among `outputs`, applied
/// at `t`, as `(delivery instant, agent, flow, funding instant)`: each at
/// `t + latency` (as [`funding_deliveries`], for any host).
///
/// # Errors
///
/// [`ScheduleError::TimeExhausted`] if `t + latency` overflows.
pub fn funding_flows(
    accounts: &[(AgentId, AccountId)],
    latency: SimDuration,
    t: SimTime,
    outputs: &[Out],
) -> Result<Vec<(SimTime, AgentId, CcpFlow, SimTime)>, ScheduleError> {
    let mut out = Vec::new();
    for o in outputs {
        let VenueOutput::Funding(f) = &o.0 else {
            continue;
        };
        let LedgerInput::CcpFlows { flows, .. } = &f.input else {
            continue;
        };
        for flow in flows {
            if let Some((agent, _)) = accounts.iter().find(|(_, a)| *a == flow.account) {
                let at = t
                    .checked_add(latency)
                    .map_err(|_| ScheduleError::TimeExhausted { now: t })?;
                out.push((at, *agent, flow.clone(), f.t));
            }
        }
    }
    Ok(out)
}

impl InputTape<VenueInput, Out> for EpisodeTape {
    type Error = std::convert::Infallible;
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
                .filter(|o| reward_output(&o.0))
                .map(|o| (seq, t, o.0.clone())),
        );
        self.tape.append_outputs(seq, outputs)
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error> {
        self.tape.seal(results)
    }
}

impl LockstepTape<VenueInput, Out> for EpisodeTape {
    fn set_lockstep(&mut self, outcome: &LockstepOutcome) {
        self.lockstep = Some(outcome.clone());
    }
}

/// The hooks of the variant: R-M2's, with the shim of the controlled
/// agents.
pub struct LockstepRm2Hooks {
    inner: Rm2Hooks,
    shim: Shim<Decide, Report, Feed>,
    step: SimDuration,
    /// The controlled agents' accounts.
    accounts: Vec<(AgentId, AccountId)>,
    /// The latency of a funding flow's delivery: the marks latency.
    funding_latency: SimDuration,
}

impl LockstepRm2Hooks {
    fn controlled(&self, agent: AgentId) -> bool {
        self.shim.is_controlled(agent)
    }
}

impl Hooks<Control, Arrival, Delivery, Out> for LockstepRm2Hooks {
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
        for (at, d) in funding_deliveries(&self.accounts, self.funding_latency, key.t, outputs)? {
            cx.push_delivery(at, d)?;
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
                let feed = self.inner.feed.clone();
                self.shim.decide(cx, agent, Decide, feed)?;
                // Re-armed after the shim call, where an in-process agent
                // re-arms after its submissions (lockstep.md 3 step 4).
                let next = key
                    .t
                    .checked_add(self.step)
                    .map_err(|_| ScheduleError::TimeExhausted { now: key.t })?;
                if next <= self.inner.end {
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
            Delivery::Marks(marks) => {
                let controlled: Vec<AgentId> = self.shim.controlled().collect();
                for agent in controlled {
                    self.shim.report(agent, Report::Marks(marks.clone()));
                }
                self.inner.on_delivery(cx, key, Delivery::Marks(marks))
            }
            other => self.inner.on_delivery(cx, key, other),
        }
    }
}

impl LockstepHooks<Control, Arrival, Delivery, Out> for LockstepRm2Hooks {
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
        self.controlled(agent).then_some(&self.inner.feed)
    }
    fn end_stop(&mut self) -> Control {
        Control::EndStop
    }
}

/// A lockstep R-M2 run.
pub type LockstepRm2Run = LockstepRun<
    Control,
    Arrival,
    Delivery,
    LockstepRm2Hooks,
    VenueCore,
    EpisodeTape,
    VenueInput,
    Out,
>;

/// The parts of a lockstep R-M2 run.
pub type LockstepRm2Parts =
    LockstepParts<Control, Arrival, Delivery, LockstepRm2Hooks, VenueCore, EpisodeTape>;

impl LockstepRm2 {
    /// The R-M2 configuration of the episode of `seed`.
    #[must_use]
    pub fn config(&self, seed: u64) -> Rm2Config {
        let mut cfg = self.base.clone();
        cfg.seed = seed;
        cfg
    }

    /// The first controlled agent: agent 2.
    pub const AGENT: AgentId = AgentId(2);

    /// The controlled agents with their accounts, ascending
    /// ([`ControlledConfig::agents`]).
    ///
    /// # Errors
    ///
    /// [`LockstepRm2Error::NoControlled`].
    pub fn agents(&self) -> Result<Vec<(AgentId, AccountId)>, LockstepRm2Error> {
        Ok(self.controlled()?.agents())
    }

    fn controlled(&self) -> Result<&ControlledConfig, LockstepRm2Error> {
        self.base
            .controlled
            .as_ref()
            .ok_or(LockstepRm2Error::NoControlled)
    }

    /// The decision step.
    ///
    /// # Errors
    ///
    /// [`LockstepRm2Error::NoControlled`].
    pub fn step(&self) -> Result<SimDuration, LockstepRm2Error> {
        Ok(self.controlled()?.step)
    }

    /// The controlled agents' slots.
    fn slots(&self) -> Result<Vec<AgentSlot>, LockstepRm2Error> {
        let inbound = rm2::constants().inbound_latency;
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
    /// A [`LockstepRm2Error`].
    pub fn validate(&self) -> Result<(), LockstepRm2Error> {
        // Validation refuses the arbitrageur, external participants and a
        // step or think out of range with a controlled agent.
        self.base.validate().map_err(LockstepRm2Error::Config)?;
        Shim::<Decide, Report, Feed>::new(self.max_commands, self.slots()?)?;
        Ok(())
    }
}

impl LockstepConfig for LockstepRm2 {
    type Parts = LockstepRm2Parts;
    type Error = LockstepRm2Error;

    fn build(&self, seed: u64) -> Result<LockstepRm2Parts, LockstepRm2Error> {
        self.validate()?;
        let cfg = self.config(seed);
        let shim = Shim::new(self.max_commands, self.slots()?)?;
        let step = self.step()?;
        let start = rm2::START;
        let mut queue: EventQueue<Control, Arrival, Delivery> = EventQueue::new();
        let sched = LockstepRm2Error::Schedule;
        queue
            .reserve_system(start, SystemStep::Listing)
            .map_err(sched)?;
        queue
            .push_control(SimTime(cfg.duration.0), Control::Stop)
            .map_err(sched)?;
        queue.push_delivery(start, Delivery::Start).map_err(sched)?;
        let first = start
            .checked_add(step)
            .map_err(|_| sched(ScheduleError::TimeExhausted { now: start }))?;
        let accounts = self.agents()?;
        if first.0 <= cfg.duration.0 {
            for (agent, _) in &accounts {
                queue
                    .push_delivery(first, Delivery::Decide(*agent))
                    .map_err(sched)?;
            }
        }
        let (venue, clock) = rm2::venue(&cfg);
        Ok(LockstepParts {
            queue,
            limits: Limits {
                class4_per_instant: NonZeroU64::new(1_000_000).unwrap_or(NonZeroU64::MIN),
            },
            hooks: LockstepRm2Hooks {
                inner: Rm2Hooks::new(&cfg),
                shim,
                step,
                accounts,
                funding_latency: rm2::constants().marks_latency,
            },
            core: VenueCore { venue },
            tape: EpisodeTape::default(),
            clock,
            start,
        })
    }
}

impl From<&Report> for xynthex_agents::account::ViewReport {
    fn from(r: &Report) -> Self {
        match r {
            Report::Order(o) => Self::Order(o.clone()),
            Report::Marks(m) => {
                Self::Marks(None, m.iter().map(|e| (e.instrument, e.value)).collect())
            }
            Report::Funding { t, flow } => Self::Funding {
                t: *t,
                flow: flow.clone(),
            },
        }
    }
}
