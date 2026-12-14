//! Lockstep (CORE 4.2; `docs/design/lockstep.md`, XM5-08).
//!
//! Lockstep is AFAP with controlled agents. A controlled agent is an
//! in-process agent whose `on_event` is replaced by the [`Shim`]: the
//! scenario's hooks deliver its class 4 events as usual and call the shim
//! where they would have called `on_event`. The commands it would have
//! submitted come from an outside controller through [`LockstepRun`]:
//!
//! - [`LockstepRun::run_until_decision`] dispatches in key order until the
//!   end of an instant `t` at which a decision delivery was made, and
//!   returns the [`Decision`]: every controlled agent with a decision
//!   delivery at `t`, in the key order of its first one, each with its
//!   deliveries and the observation as of each one.
//! - [`LockstepRun::submit`] validates the whole batch, then pushes each
//!   command as `AgentApi::submit` would (CORE 5.4): a class 3 arrival at
//!   `t + max(think + L, 1 ns)`, with an `ins` from the block its delivery
//!   reserved in place (lockstep.md 4.1).
//! - [`LockstepRun::end`] pushes a class 0 stop at `t_last + 1 ns` and runs
//!   the loop until the run ends (lockstep.md 6).
//!
//! There is no ingress queue, no other thread and no wall clock.

use crate::agent::{AgentArrival, AgentCommand, AgentSlot, Prepared, SubmitError};
use crate::scheduler::run::NoIngress;
use crate::scheduler::{
    AbortCause, Afap, AgentCx, ControlEvent, CoreMachine, CoreOutput, Dispatch, Dispatcher,
    EventQueue, Hooks, InputTape, Limits, RunEnd, RunError, RunResults, ScheduleError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::num::NonZeroU64;
use xynthex_core::BookClockSetter;
use xynthex_tape::manifest::{LockstepEnd, LockstepOutcome, Tier};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{AgentId, ClOrdId, SimDuration, SimTime};

/// One decision delivery: the event and the observation as of it
/// (lockstep.md 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionDelivery<E, R, F> {
    /// The class 4 event.
    pub event: E,
    /// The agent's feed replica as of this delivery.
    pub feed: F,
    /// The reports recorded since the agent's previous decision delivery,
    /// in delivery order.
    pub reports: Vec<R>,
}

/// One agent of a decision, with its decision deliveries in key order.
pub type AgentDeliveries<E, R, F> = (AgentId, Vec<DecisionDelivery<E, R, F>>);

/// A decision point: every controlled agent with a decision delivery at
/// `t`, in the key order of its first one (lockstep.md 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision<E, R, F> {
    /// The decision instant.
    pub t: SimTime,
    /// Each agent with its decision deliveries at `t`, in key order.
    pub agents: Vec<AgentDeliveries<E, R, F>>,
}

/// The actions of one `submit`: per agent of the decision, in its order,
/// the commands of each of its deliveries by delivery index.
pub type Actions = Vec<(AgentId, Vec<(usize, Vec<AgentCommand>)>)>;

/// What `run_until_decision` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step<E, R, F> {
    /// A decision is held: the run is Pending.
    Decision(Decision<E, R, F>),
    /// The run ended inside the driver and is sealed.
    Ended(LockstepResults),
}

/// The results of a sealed lockstep run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockstepResults {
    /// What the tape was sealed with.
    pub run: RunResults,
    /// The lockstep end and the decision counts, as recorded.
    pub lockstep: LockstepOutcome,
}

/// A refused or failed lockstep call (lockstep.md 7). A refusal changes
/// nothing: a refused `submit` pushes nothing, consumes no `ClOrdId` and no
/// latency draw, and leaves the run Pending with the same decision.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LockstepError<E> {
    /// `submit` with no decision held.
    #[error("no decision is held")]
    NotPending,
    /// `run_until_decision` with a decision held.
    #[error("a decision is held")]
    Pending,
    /// Any call after the run is sealed (or failed on its tape).
    #[error("the run is sealed")]
    Sealed,
    /// An agent in the actions is not in the decision.
    #[error("agent {0:?} is not in the decision")]
    NotInDecision(AgentId),
    /// An agent in the decision is not in the actions.
    #[error("agent {0:?} is missing from the actions")]
    Missing(AgentId),
    /// An agent appears twice in the actions.
    #[error("agent {0:?} appears twice")]
    Repeated(AgentId),
    /// The actions do not follow the decision's order.
    #[error("the actions do not follow the decision's order")]
    OutOfOrder,
    /// The index names no decision delivery of that agent at `t`.
    #[error("agent {agent:?} has no decision delivery {index}")]
    UnknownDelivery {
        /// The agent.
        agent: AgentId,
        /// The index.
        index: usize,
    },
    /// An agent's delivery indexes are not strictly increasing.
    #[error("agent {agent:?}: delivery index {index} out of order")]
    DeliveryOrder {
        /// The agent.
        agent: AgentId,
        /// The index.
        index: usize,
    },
    /// More than `max_commands` commands for one delivery.
    #[error("agent {agent:?}: {n} commands for delivery {index}, at most {max}")]
    TooManyCommands {
        /// The agent.
        agent: AgentId,
        /// The delivery.
        index: usize,
        /// Commands given.
        n: usize,
        /// `max_commands`.
        max: u64,
    },
    /// A supplied `ClOrdId` is not above the agent's last (CORE 5.4).
    #[error("agent {0:?}: client order id {1:?} is not new")]
    DuplicateClOrdId(AgentId, ClOrdId),
    /// The agent's `ClOrdId` counter overflows.
    #[error("agent {0:?}: client order ids exhausted")]
    ClOrdIdExhausted(AgentId),
    /// An arrival instant of `submit`, or the stop instant of `end`,
    /// overflows simulated time: the run aborted with cause `Schedule` and
    /// is sealed with these results.
    #[error("simulated time exhausted; the run aborted")]
    TimeExhausted(Box<LockstepResults>),
    /// The tape failed: the run is left unsealed (as in AFAP).
    #[error("the run failed on its tape")]
    Run(RunError<E>),
}

/// A controlled agent on the driver side.
#[derive(Debug, Clone)]
struct Controlled<R> {
    slot: AgentSlot,
    /// Reports recorded since the last decision delivery.
    reports: Vec<R>,
    /// Decisions in which it appeared.
    decisions: u64,
}

/// The decision being built or held, with the first `ins` of each
/// delivery's block.
#[derive(Debug, Clone)]
struct Held<E, R, F> {
    decision: Decision<E, R, F>,
    blocks: Vec<Vec<u64>>,
}

/// A controlled agent whose descriptor tier is not `External`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("controlled agent {0:?} does not declare tier External")]
pub struct NotExternal(pub AgentId);

/// The shim of the controlled agents (lockstep.md 1, 3). The scenario's
/// hooks own it and call it where a controlled agent's `on_event` would
/// have been called.
#[derive(Debug, Clone)]
pub struct Shim<E, R, F> {
    max_commands: NonZeroU64,
    agents: BTreeMap<AgentId, Controlled<R>>,
    held: Option<Held<E, R, F>>,
}

impl<E, R, F> Shim<E, R, F> {
    /// The shim of `slots`, with the run limit `max_commands`.
    ///
    /// # Errors
    ///
    /// [`NotExternal`] for a slot whose descriptor tier is not `External`:
    /// a controlled agent declares tier `External` (CORE 5.6; lockstep.md 1).
    pub fn new(
        max_commands: NonZeroU64,
        slots: impl IntoIterator<Item = AgentSlot>,
    ) -> Result<Self, NotExternal> {
        let slots: Vec<AgentSlot> = slots.into_iter().collect();
        if let Some(slot) = slots.iter().find(|s| s.descriptor.tier != Tier::External) {
            return Err(NotExternal(slot.agent));
        }
        Ok(Self {
            max_commands,
            agents: slots
                .into_iter()
                .map(|slot| {
                    (
                        slot.agent,
                        Controlled {
                            slot,
                            reports: Vec::new(),
                            decisions: 0,
                        },
                    )
                })
                .collect(),
            held: None,
        })
    }

    /// The run limit `max_commands`.
    #[must_use]
    pub const fn max_commands(&self) -> NonZeroU64 {
        self.max_commands
    }

    /// True for a controlled agent.
    #[must_use]
    pub fn is_controlled(&self, agent: AgentId) -> bool {
        self.agents.contains_key(&agent)
    }

    /// The controlled agents, by id.
    pub fn controlled(&self) -> impl Iterator<Item = AgentId> + '_ {
        self.agents.keys().copied()
    }

    /// A controlled agent's slot.
    #[must_use]
    pub fn slot(&self, agent: AgentId) -> Option<&AgentSlot> {
        self.agents.get(&agent).map(|c| &c.slot)
    }

    /// The decision count of each controlled agent, by id.
    #[must_use]
    pub fn decisions(&self) -> Vec<(AgentId, u64)> {
        self.agents
            .iter()
            .map(|(id, c)| (*id, c.decisions))
            .collect()
    }

    /// A decision delivery of `event` to `agent` at `cx.now()`, with the
    /// agent's feed replica as of it (lockstep.md 3): takes the reports
    /// recorded since its previous decision delivery, reserves its block of
    /// `max_commands` insertion values in place, and records the delivery
    /// in the pending decision. A recurring timer is re-armed by the caller
    /// after this call, where the in-process agent would re-arm it after
    /// its submissions. A call for an agent that is not controlled does
    /// nothing.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::InsExhausted`], which ends the run.
    pub fn decide<C, A, D>(
        &mut self,
        cx: &mut AgentCx<'_, C, A, D>,
        agent: AgentId,
        event: E,
        feed: F,
    ) -> Result<(), ScheduleError> {
        let Some(controlled) = self.agents.get_mut(&agent) else {
            debug_assert!(
                false,
                "a decision delivery to an agent that is not controlled"
            );
            return Ok(());
        };
        let first = cx.reserve_ins(self.max_commands.get())?;
        let reports = std::mem::take(&mut controlled.reports);
        let t = cx.now();
        let held = self.held.get_or_insert_with(|| Held {
            decision: Decision {
                t,
                agents: Vec::new(),
            },
            blocks: Vec::new(),
        });
        debug_assert_eq!(held.decision.t, t, "a decision spans one instant");
        let delivery = DecisionDelivery {
            event,
            feed,
            reports,
        };
        if let Some(i) = held.decision.agents.iter().position(|(a, _)| *a == agent) {
            held.decision.agents[i].1.push(delivery);
            held.blocks[i].push(first);
        } else {
            held.decision.agents.push((agent, vec![delivery]));
            held.blocks.push(vec![first]);
        }
        Ok(())
    }

    /// Records a report (an execution report or another account event) to
    /// a controlled agent: it is returned with its next decision delivery.
    /// A call for an agent that is not controlled does nothing.
    pub fn report(&mut self, agent: AgentId, report: R) {
        if let Some(controlled) = self.agents.get_mut(&agent) {
            controlled.reports.push(report);
        }
    }

    fn held_t(&self) -> Option<SimTime> {
        self.held.as_ref().map(|h| h.decision.t)
    }
}

/// The scenario side of a lockstep run: the AFAP hooks, which own the
/// [`Shim`] and call it for the controlled agents.
pub trait LockstepHooks<C, A, D, O>: Hooks<C, A, D, O> {
    /// The class 4 event a controlled agent receives.
    type Event: Clone;
    /// A report recorded for a controlled agent.
    type Report: Clone;
    /// A feed replica and its snapshot.
    type Feed: Clone;
    /// The shim.
    fn shim(&mut self) -> &mut Shim<Self::Event, Self::Report, Self::Feed>;
    /// The shim, read only.
    fn shim_ref(&self) -> &Shim<Self::Event, Self::Report, Self::Feed>;
    /// The live feed replica of `agent`.
    fn feed(&self, agent: AgentId) -> Option<&Self::Feed>;
    /// The class 0 stop of `end`, recorded as an operator stop (`Stopped`).
    fn end_stop(&mut self) -> C;
}

/// A tape that records the lockstep results with the seal (CORE 10.2).
pub trait LockstepTape<I, O>: InputTape<I, O> {
    /// The lockstep end and decision counts the next seal records.
    fn set_lockstep(&mut self, outcome: &LockstepOutcome);
}

/// What a lockstep run is built from: the seeded queue, the limits, the
/// hooks, the core, the tape (its manifest already written) and the
/// book clock setter.
pub struct LockstepParts<C, A, D, H, M, T> {
    /// The queue with the run's first events.
    pub queue: EventQueue<C, A, D>,
    /// The run limits.
    pub limits: Limits,
    /// The hooks.
    pub hooks: H,
    /// The core.
    pub core: M,
    /// The tape.
    pub tape: T,
    /// The book clock setter.
    pub clock: BookClockSetter,
    /// The simulated start instant: the stop of an `end` before the first
    /// dispatch goes there.
    pub start: SimTime,
}

/// A configuration a lockstep run starts from: one episode per seed.
pub trait LockstepConfig {
    /// The parts it builds.
    type Parts;
    /// Why it cannot.
    type Error;
    /// A fresh run for `seed`: its manifest written, nothing run.
    ///
    /// # Errors
    ///
    /// The configuration's error.
    fn build(&self, seed: u64) -> Result<Self::Parts, Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Running,
    Pending,
    Sealed,
}

/// A lockstep run: the state machine of lockstep.md 2.
pub struct LockstepRun<C, A, D, H, M, T, I, O>
where
    C: ControlEvent,
    A: From<AgentArrival>,
    H: LockstepHooks<C, A, D, O, Input = I>,
    M: CoreMachine<I, Output = O>,
    T: LockstepTape<I, O>,
    O: CoreOutput,
{
    dispatcher: Dispatcher<C, A, D>,
    hooks: H,
    core: M,
    tape: T,
    clock: BookClockSetter,
    start: SimTime,
    state: State,
    /// The time of the last dispatched event, of any class.
    last_t: Option<SimTime>,
    end: Option<LockstepEnd>,
    io: PhantomData<fn(I) -> O>,
}

type Res<T, E> = Result<T, LockstepError<E>>;

impl<C, A, D, H, M, T, I, O> LockstepRun<C, A, D, H, M, T, I, O>
where
    C: ControlEvent,
    A: From<AgentArrival>,
    H: LockstepHooks<C, A, D, O, Input = I>,
    M: CoreMachine<I, Output = O>,
    T: LockstepTape<I, O>,
    O: CoreOutput,
{
    /// A fresh run of `config` for `seed`: its manifest written, nothing
    /// run (one episode, lockstep.md 5).
    ///
    /// # Errors
    ///
    /// The configuration's error.
    pub fn start<S>(config: &S, seed: u64) -> Result<Self, S::Error>
    where
        S: LockstepConfig<Parts = LockstepParts<C, A, D, H, M, T>>,
    {
        Ok(Self::from_parts(config.build(seed)?))
    }

    /// A run over `parts`.
    #[must_use]
    pub fn from_parts(parts: LockstepParts<C, A, D, H, M, T>) -> Self {
        Self {
            dispatcher: Dispatcher::new(parts.queue, parts.limits),
            hooks: parts.hooks,
            core: parts.core,
            tape: parts.tape,
            clock: parts.clock,
            start: parts.start,
            state: State::Running,
            last_t: None,
            end: None,
            io: PhantomData,
        }
    }

    /// The hooks, for inspection.
    #[must_use]
    pub const fn hooks(&self) -> &H {
        &self.hooks
    }

    /// The core once the run is sealed, `None` before: a controller cannot
    /// read core state while the run is Running or Pending (ADR 0016
    /// section 4). A host reads it after the seal to write the run
    /// directory, whose journal frames come from the core's ledger (the
    /// venue's endowment postings are not outputs, so the tape alone does
    /// not hold them).
    #[must_use]
    pub fn sealed_core(&self) -> Option<&M> {
        (self.state == State::Sealed).then_some(&self.core)
    }

    /// The tape, for inspection.
    #[must_use]
    pub const fn tape(&self) -> &T {
        &self.tape
    }

    /// The live feed replica of `agent`: in Pending, the state at the end
    /// of the decision instant (lockstep.md 3). For diagnostics; the
    /// observation is the snapshot of each delivery.
    #[must_use]
    pub fn feed(&self, agent: AgentId) -> Option<&H::Feed> {
        self.hooks.feed(agent)
    }

    /// True once the run is sealed (or failed on its tape).
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.state == State::Sealed
    }

    /// Dispatches until the next decision point or a run end.
    ///
    /// # Errors
    ///
    /// [`LockstepError::Pending`] with a decision held,
    /// [`LockstepError::Sealed`] after the seal, and
    /// [`LockstepError::Run`] on a tape failure.
    #[expect(clippy::type_complexity, reason = "the step of the hooks' own types")]
    pub fn run_until_decision(&mut self) -> Res<Step<H::Event, H::Report, H::Feed>, T::Error> {
        match self.state {
            State::Pending => return Err(LockstepError::Pending),
            State::Sealed => return Err(LockstepError::Sealed),
            State::Running => {}
        }
        if let Some(end) = self.advance_or_fail(true)? {
            return self.seal(end).map(Step::Ended);
        }
        let shim = self.hooks.shim();
        let held = shim.held.as_ref().ok_or(LockstepError::NotPending)?;
        let decision = held.decision.clone();
        for (agent, _) in &decision.agents {
            if let Some(c) = shim.agents.get_mut(agent) {
                c.decisions = c.decisions.saturating_add(1);
            }
        }
        self.state = State::Pending;
        Ok(Step::Decision(decision))
    }

    /// Submits the actions of the held decision (lockstep.md 4).
    ///
    /// # Errors
    ///
    /// A refusal of lockstep.md 7, which changes nothing;
    /// [`LockstepError::TimeExhausted`] when an arrival instant overflows,
    /// with the run sealed.
    pub fn submit(&mut self, actions: &Actions) -> Res<(), T::Error> {
        match self.state {
            State::Running => return Err(LockstepError::NotPending),
            State::Sealed => return Err(LockstepError::Sealed),
            State::Pending => {}
        }
        self.validate(actions)?;
        let Some(held) = self.hooks.shim().held.take() else {
            return Err(LockstepError::NotPending);
        };
        let t = held.decision.t;
        let order: BTreeMap<AgentId, usize> = held
            .decision
            .agents
            .iter()
            .enumerate()
            .map(|(i, (a, _))| (*a, i))
            .collect();
        self.state = State::Running;
        for (agent, entries) in actions {
            let blocks = &held.blocks[order[agent]];
            for (index, commands) in entries {
                for (k, command) in commands.iter().enumerate() {
                    let ins = blocks[*index] + k as u64;
                    if let Err(error) = self.push(*agent, t, *command, ins) {
                        let end = self.dispatcher.abort(AbortCause::Schedule(error));
                        return match self.seal(end) {
                            Ok(results) => Err(LockstepError::TimeExhausted(Box::new(results))),
                            Err(e) => Err(e),
                        };
                    }
                }
            }
        }
        Ok(())
    }

    /// Ends the run (lockstep.md 6): in Pending the decision is discarded;
    /// a class 0 stop is pushed at `t_last + 1 ns` (or at the start if
    /// nothing was dispatched) and the loop runs until the run ends.
    ///
    /// # Errors
    ///
    /// [`LockstepError::Sealed`] after the seal,
    /// [`LockstepError::TimeExhausted`] when the stop instant overflows,
    /// and [`LockstepError::Run`] on a tape failure.
    pub fn end(&mut self, reason: LockstepEnd) -> Res<LockstepResults, T::Error> {
        if self.state == State::Sealed {
            return Err(LockstepError::Sealed);
        }
        self.hooks.shim().held = None;
        self.state = State::Running;
        self.end = Some(reason);
        let at = match self.last_t {
            None => Ok(self.start),
            Some(t) => t
                .checked_add(SimDuration(1))
                .map_err(|_| ScheduleError::TimeExhausted { now: t }),
        };
        let stop = self.hooks.end_stop();
        let pushed = at.and_then(|at| self.dispatcher.queue_mut().push_control(at, stop));
        if let Err(error) = pushed {
            let end = self.dispatcher.abort(AbortCause::Schedule(error));
            let results = self.seal(end)?;
            return Err(LockstepError::TimeExhausted(Box::new(results)));
        }
        let end = loop {
            if let Some(end) = self.advance_or_fail(false)? {
                break end;
            }
        };
        self.seal(end)
    }

    fn validate(&self, actions: &Actions) -> Res<(), T::Error> {
        let shim = self.hooks.shim_ref();
        let Some(held) = &shim.held else {
            return Err(LockstepError::NotPending);
        };
        let max = shim.max_commands.get();
        let mut seen = BTreeSet::new();
        let mut last_position = None;
        for (agent, entries) in actions {
            if !seen.insert(*agent) {
                return Err(LockstepError::Repeated(*agent));
            }
            let Some(position) = held.decision.agents.iter().position(|(a, _)| a == agent) else {
                return Err(LockstepError::NotInDecision(*agent));
            };
            if last_position.is_some_and(|p| position < p) {
                return Err(LockstepError::OutOfOrder);
            }
            last_position = Some(position);
            let deliveries = held.decision.agents[position].1.len();
            let mut last_cl = shim.agents[agent].slot.last_cl_ord_id();
            let mut previous = None;
            for (index, commands) in entries {
                if previous.is_some_and(|p| *index <= p) {
                    return Err(LockstepError::DeliveryOrder {
                        agent: *agent,
                        index: *index,
                    });
                }
                previous = Some(*index);
                if *index >= deliveries {
                    return Err(LockstepError::UnknownDelivery {
                        agent: *agent,
                        index: *index,
                    });
                }
                if commands.len() as u64 > max {
                    return Err(LockstepError::TooManyCommands {
                        agent: *agent,
                        index: *index,
                        n: commands.len(),
                        max,
                    });
                }
                for command in commands {
                    match AgentSlot::next_cl_ord_id(last_cl, command) {
                        Ok(Some(id)) => last_cl = id.0,
                        Ok(None) => {}
                        Err(SubmitError::DuplicateClOrdId(id)) => {
                            return Err(LockstepError::DuplicateClOrdId(*agent, id));
                        }
                        Err(_) => return Err(LockstepError::ClOrdIdExhausted(*agent)),
                    }
                }
            }
        }
        if let Some((agent, _)) = held.decision.agents.iter().find(|(a, _)| !seen.contains(a)) {
            return Err(LockstepError::Missing(*agent));
        }
        Ok(())
    }

    /// One command, as `AgentApi::submit` (CORE 5.4), with a reserved `ins`.
    fn push(
        &mut self,
        agent: AgentId,
        t: SimTime,
        command: AgentCommand,
        ins: u64,
    ) -> Result<(), ScheduleError> {
        let Some(controlled) = self.hooks.shim().agents.get_mut(&agent) else {
            return Ok(());
        };
        let Prepared { at, arrival, id } = match controlled.slot.prepare(t, command) {
            Ok(p) => p,
            Err(SubmitError::Schedule(e)) => return Err(e),
            // Validated before any push.
            Err(_) => return Err(ScheduleError::TimeExhausted { now: t }),
        };
        controlled.slot.commit(id);
        self.dispatcher
            .queue_mut()
            .push_arrival_reserved(at, A::from(arrival), ins)?;
        Ok(())
    }

    /// [`Self::advance`]; a tape failure leaves the run unsealed and
    /// refuses every later call.
    fn advance_or_fail(&mut self, pause: bool) -> Res<Option<RunEnd>, T::Error> {
        let r = self.advance(pause);
        if r.is_err() {
            self.state = State::Sealed;
        }
        r
    }

    /// Dispatches in key order. With `pause`, returns `None` at the end of
    /// an instant with a decision held (the next event is later, or there
    /// is none); otherwise runs until the run ends.
    fn advance(&mut self, pause: bool) -> Res<Option<RunEnd>, T::Error> {
        loop {
            let next = self.dispatcher.queue().peek_key();
            let held = self.hooks.shim_ref().held_t();
            if pause
                && let Some(t) = held
                && next.is_none_or(|k| k.t > t)
            {
                return Ok(None);
            }
            if !pause {
                self.hooks.shim().held = None;
            }
            let Some(dispatch) = self.dispatcher.queue_mut().pop() else {
                return Ok(Some(RunEnd::Completed {
                    last_seq: self.dispatcher.last_seq(),
                }));
            };
            let ended = match dispatch {
                Dispatch::Core { key, event } => {
                    self.last_t = Some(key.t);
                    self.dispatcher
                        .dispatch_core(
                            &mut self.hooks,
                            &mut self.core,
                            &mut self.tape,
                            &mut self.clock,
                            &mut Afap,
                            key,
                            event,
                            None,
                            &mut (),
                        )
                        .map_err(LockstepError::Run)?
                }
                Dispatch::Agent { key, delivery } => {
                    self.last_t = Some(key.t);
                    self.dispatcher
                        .dispatch_agent(&mut self.hooks, key, delivery, &mut ())
                }
            };
            if let Some(end) = ended {
                // An abort at `t` (the class 4 limit) discards the decision.
                self.hooks.shim().held = None;
                return Ok(Some(end));
            }
        }
    }

    fn outcome(&self) -> LockstepOutcome {
        let decisions = self
            .hooks
            .shim_ref()
            .decisions()
            .into_iter()
            .map(|(a, n)| (a.0, n))
            .collect();
        LockstepOutcome {
            end: self.end,
            decisions: SortedVec::new(decisions).unwrap_or_default(),
        }
    }

    fn seal(&mut self, end: RunEnd) -> Res<LockstepResults, T::Error> {
        self.state = State::Sealed;
        self.hooks.shim().held = None;
        let lockstep = self.outcome();
        self.tape.set_lockstep(&lockstep);
        let run = self
            .dispatcher
            .seal(
                &mut self.tape,
                &mut Afap,
                None::<&mut NoIngress>,
                end,
                &mut (),
            )
            .map_err(LockstepError::Run)?;
        Ok(LockstepResults { run, lockstep })
    }
}

impl<C, A, D, H, M, T, I, O> Drop for LockstepRun<C, A, D, H, M, T, I, O>
where
    C: ControlEvent,
    A: From<AgentArrival>,
    H: LockstepHooks<C, A, D, O, Input = I>,
    M: CoreMachine<I, Output = O>,
    T: LockstepTape<I, O>,
    O: CoreOutput,
{
    /// A run that is not sealed ends as `end(Abandoned)`; if that fails
    /// the tape is left unsealed, an interrupted run (CORE 10.1).
    fn drop(&mut self) {
        if self.state != State::Sealed {
            let _ = self.end(LockstepEnd::Abandoned);
        }
    }
}
