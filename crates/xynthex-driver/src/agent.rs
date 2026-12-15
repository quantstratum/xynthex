//! The in-process agent API (XM2-15a, CORE 5.1, 5.2, 5.4, 5.6).
//!
//! An [`Agent`] decides; the driver turns each decision into a class 3
//! arrival through [`AgentApi::submit`], at `t + max(think + L, 1 ns)`. A
//! command reaches the core only as that arrival (CORE 5.4). Calls are
//! synchronous on the driver thread.
//!
//! The inbound latency is the fixed one of the slot, or one drawn from a
//! [`LatencyModel`] on the agent's `LAT_IN` stream (XM5-08,
//! `docs/design/lockstep.md` 4): a `Fixed` model draws nothing, so a run
//! with fixed latencies is unchanged. Market data feeds are XM2-15b.

use crate::feed::{Latency, LatencyModel};
use crate::scheduler::{AgentCx, OrderKey, ScheduleError};
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif,
};
use xynthex_kernels::rng::Domain;
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks,
};

/// What an agent is (CORE 5.1, 5.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDescriptor {
    /// Its kind, for example `market-maker`.
    pub kind: String,
    /// The crate that implements it.
    pub crate_name: String,
    /// That crate's version.
    pub version: String,
    /// Its determinism tier.
    pub tier: Tier,
    /// Its decision latency `think`, added to the inbound latency.
    pub think: SimDuration,
}

/// One command (CORE 5.2). Post-only, iceberg, GTD and mass cancel are not
/// in the core's order flow yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCommand {
    /// A new order.
    New {
        /// The instrument.
        instrument: InstrumentId,
        /// The side.
        side: Side,
        /// Quantity in lots.
        qty: Lots,
        /// A limit with its time in force, or a market order.
        kind: OrderKind,
        /// The agent's own id; the driver assigns the next one if `None`.
        cl_ord_id: Option<ClOrdId>,
    },
    /// Cancel an order.
    Cancel {
        /// The order.
        order: OrderId,
    },
    /// Replace an order's price and open quantity.
    Replace {
        /// The order.
        order: OrderId,
        /// New price in ticks.
        price: Ticks,
        /// New open quantity.
        qty: Lots,
    },
}

/// A class 3 arrival from an agent: who sent it and the core command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentArrival {
    /// The sender.
    pub agent: AgentId,
    /// The command.
    pub command: OrderCommand,
}

/// Why a command was not submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SubmitError {
    /// A `ClOrdId` this agent already used, or one below its counter.
    #[error("client order id {0:?} is not new for this agent")]
    DuplicateClOrdId(ClOrdId),
    /// The client order id space is exhausted.
    #[error("client order ids exhausted")]
    ClOrdIdExhausted,
    /// The arrival could not be scheduled.
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
}

/// Where submissions go: the dispatch loop's [`AgentCx`], or a test sink.
pub trait ArrivalSink<A> {
    /// The time of the event being handled.
    fn now(&self) -> SimTime;
    /// Schedules a class 3 arrival at `t >= now + 1 ns`.
    ///
    /// # Errors
    ///
    /// A scheduling rejection.
    fn push_arrival(&mut self, t: SimTime, arrival: A) -> Result<OrderKey, ScheduleError>;
}

/// An agent's arrival goes into any arrival type that wraps it, so a host
/// whose class 3 payload also carries external session items (XM4-07b-2)
/// keeps the agent API unchanged.
impl<C, A: From<AgentArrival>, D> ArrivalSink<AgentArrival> for AgentCx<'_, C, A, D> {
    fn now(&self) -> SimTime {
        AgentCx::now(self)
    }
    fn push_arrival(
        &mut self,
        t: SimTime,
        arrival: AgentArrival,
    ) -> Result<OrderKey, ScheduleError> {
        AgentCx::push_arrival(self, t, arrival.into())
    }
}

/// An agent's identity and counters on the driver side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSlot {
    /// The agent.
    pub agent: AgentId,
    /// The account it trades for.
    pub account: AccountId,
    /// Its descriptor.
    pub descriptor: AgentDescriptor,
    /// Fixed inbound latency `L`, used when no model is drawn from.
    pub inbound: SimDuration,
    /// The drawn inbound latency, if any: `L` is then drawn at each
    /// submission (CORE 5.3, 6).
    drawn: Option<Latency>,
    /// The last `ClOrdId` used.
    last_cl_ord_id: u64,
}

/// A command ready to push: its arrival instant, the arrival and the
/// `ClOrdId` of a new order.
pub(crate) struct Prepared {
    pub(crate) at: SimTime,
    pub(crate) arrival: AgentArrival,
    pub(crate) id: Option<ClOrdId>,
}

impl AgentSlot {
    /// A slot with no order sent yet.
    #[must_use]
    pub const fn new(
        agent: AgentId,
        account: AccountId,
        descriptor: AgentDescriptor,
        inbound: SimDuration,
    ) -> Self {
        Self {
            agent,
            account,
            descriptor,
            inbound,
            drawn: None,
            last_cl_ord_id: 0,
        }
    }

    /// A slot whose inbound latency follows `model`, on the stream
    /// `(LAT_IN, agent, 0)` of `run_seed`. A `Fixed` model draws nothing and
    /// is the same as [`Self::new`] with that latency.
    #[must_use]
    pub fn with_latency(
        agent: AgentId,
        account: AccountId,
        descriptor: AgentDescriptor,
        model: LatencyModel,
        run_seed: u64,
    ) -> Self {
        match model {
            LatencyModel::Fixed(inbound) => Self::new(agent, account, descriptor, inbound),
            LatencyModel::Exponential { .. } => Self {
                agent,
                account,
                descriptor,
                inbound: SimDuration(0),
                drawn: Some(Latency::new(model, run_seed, Domain::LAT_IN, agent.0)),
                last_cl_ord_id: 0,
            },
        }
    }

    /// The last `ClOrdId` used, 0 before the first.
    #[must_use]
    pub const fn last_cl_ord_id(&self) -> u64 {
        self.last_cl_ord_id
    }

    /// The `ClOrdId` `command` would take after `last`, without taking it:
    /// `None` for a cancel or a replace.
    ///
    /// # Errors
    ///
    /// [`SubmitError::DuplicateClOrdId`] or [`SubmitError::ClOrdIdExhausted`].
    pub(crate) fn next_cl_ord_id(
        last: u64,
        command: &AgentCommand,
    ) -> Result<Option<ClOrdId>, SubmitError> {
        let AgentCommand::New { cl_ord_id, .. } = command else {
            return Ok(None);
        };
        let next = last.checked_add(1).ok_or(SubmitError::ClOrdIdExhausted)?;
        match cl_ord_id {
            Some(id) if id.0 < next => Err(SubmitError::DuplicateClOrdId(*id)),
            Some(id) => Ok(Some(*id)),
            None => Ok(Some(ClOrdId(next))),
        }
    }

    /// Checks `command`, takes `L` (one draw for a drawn latency) and builds
    /// its arrival at `now + max(think + L, 1 ns)`. Nothing is committed:
    /// [`Self::commit`] takes the `ClOrdId` once the arrival is pushed.
    pub(crate) fn prepare(
        &mut self,
        now: SimTime,
        command: AgentCommand,
    ) -> Result<Prepared, SubmitError> {
        let exhausted = ScheduleError::TimeExhausted { now };
        let id = Self::next_cl_ord_id(self.last_cl_ord_id, &command)?;
        let inbound = match &mut self.drawn {
            Some(latency) => latency.draw().map_err(|_| exhausted)?,
            None => self.inbound,
        };
        let delay = self
            .descriptor
            .think
            .0
            .checked_add(inbound.0)
            .ok_or(exhausted)?
            .max(1);
        let at = now.checked_add(SimDuration(delay)).map_err(|_| exhausted)?;
        let owner = Owner::Agent(self.agent);
        let command = match command {
            AgentCommand::New {
                instrument,
                side,
                qty,
                kind,
                ..
            } => OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner,
                account: self.account,
                cl_ord_id: id.unwrap_or(ClOrdId(0)),
                instrument,
                side,
                qty,
                kind,
            }),
            AgentCommand::Cancel { order } => OrderCommand::Cancel(CancelOrder { owner, order }),
            AgentCommand::Replace { order, price, qty } => OrderCommand::Replace(ReplaceOrder {
                owner,
                order,
                price,
                qty,
            }),
        };
        Ok(Prepared {
            at,
            arrival: AgentArrival {
                agent: self.agent,
                command,
            },
            id,
        })
    }

    /// Takes the `ClOrdId` of a pushed arrival.
    pub(crate) const fn commit(&mut self, id: Option<ClOrdId>) {
        if let Some(id) = id {
            self.last_cl_ord_id = id.0;
        }
    }
}

/// What an agent may do in a call: the time, and submit.
pub struct AgentApi<'a, S> {
    slot: &'a mut AgentSlot,
    sink: &'a mut S,
}

impl<'a, S: ArrivalSink<AgentArrival>> AgentApi<'a, S> {
    /// The API of `slot` over `sink`.
    pub fn new(slot: &'a mut AgentSlot, sink: &'a mut S) -> Self {
        Self { slot, sink }
    }

    /// The time of the event being handled.
    #[must_use]
    pub fn now(&self) -> SimTime {
        self.sink.now()
    }

    /// Submits `command`; it arrives at `now + max(think + L, 1 ns)` and
    /// returns its `ClOrdId` for a new order. `ClOrdId`s are increasing per
    /// agent, so a repeat is refused here, before any arrival and any
    /// latency draw.
    ///
    /// # Errors
    ///
    /// [`SubmitError`].
    pub fn submit(&mut self, command: AgentCommand) -> Result<Option<ClOrdId>, SubmitError> {
        let now = self.sink.now();
        let Prepared { at, arrival, id } = self.slot.prepare(now, command)?;
        self.sink.push_arrival(at, arrival)?;
        self.slot.commit(id);
        Ok(id)
    }
}

/// An in-process agent (CORE 5.1).
pub trait Agent<E> {
    /// What it is.
    fn descriptor(&self) -> AgentDescriptor;
    /// At run start: initial orders and timers.
    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>);
    /// At each class 4 delivery to it.
    fn on_event<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>, event: &E);
}

/// The run's tier: the weakest of its fundamental and its agents (CORE
/// 5.6).
#[must_use]
pub fn run_tier<'a>(
    fundamental: Tier,
    agents: impl IntoIterator<Item = &'a AgentDescriptor>,
) -> Tier {
    agents
        .into_iter()
        .map(|d| d.tier)
        .fold(fundamental, Ord::max)
}

/// The tier of the XM2-14 fundamental: `libm` and a Xynthex stream, with its
/// golden test on both reference targets.
pub const FUNDAMENTAL_TIER: Tier = Tier::CrossPlatform;

/// A limit order kind, for agents' convenience.
#[must_use]
pub const fn limit(price: Ticks, tif: Tif) -> OrderKind {
    OrderKind::Limit { price, tif }
}
