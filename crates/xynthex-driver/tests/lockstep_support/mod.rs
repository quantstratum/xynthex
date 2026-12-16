//! A small lockstep scenario (XM5-08, `docs/design/lockstep.md` 10): a toy
//! core over real run directories, agents that decide on timers and on a
//! wake event a hook delivers to several agents in turn, execution reports
//! and a feed, and a scripted controller.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::BufReader;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use xynthex_core::SimBookClock;
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif,
};
use xynthex_driver::agent::{
    AgentApi, AgentArrival, AgentCommand, AgentDescriptor, AgentSlot, SubmitError, limit, run_tier,
};
use xynthex_driver::feed::LatencyModel;
use xynthex_driver::lockstep::{
    Actions, LockstepConfig, LockstepHooks, LockstepParts, LockstepResults, LockstepRun,
    LockstepTape, Shim, Step,
};
use xynthex_driver::scheduler::{
    AbortCause, Afap, AgentCx, CalendarCx, ControlEvent, CoreEvent, CoreMachine, CoreOutput,
    Dispatcher, EventQueue, Hooks, InputTape, Limits, OrderKey, RouteCx, RunEnd, RunResults,
    ScheduleError,
};
use xynthex_tape::manifest::{
    Block, Build, ClockMode, CrateRef, Dependencies, EndReason, EvalRole, FingerprintInput, Format,
    Lockstep, LockstepOutcome, Manifest, Run, StopCondition, Tier,
};
use xynthex_tape::reader::InputReader;
use xynthex_tape::run::{INPUTS, RunWriter, verify_dir};
use xynthex_tape::{InputHeader, OutputMode, TapeError, TapeWriter};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, Seq, SimDuration, SimTime,
    Ticks,
};

// ---------------------------------------------------------------- core

/// A class 0 control: the scheduled stop, or the stop of `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ctl {
    /// The stop of `end`, recorded as `Stopped`.
    pub operator: bool,
}

impl ControlEvent for Ctl {
    fn is_stop(&self) -> bool {
        true
    }
    fn is_operator_stop(&self) -> bool {
        self.operator
    }
}

/// A core input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum In {
    /// A stop.
    Stop(Ctl),
    /// An agent's command.
    Order(AgentArrival),
}

/// A core output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// The run stopped.
    Halt,
    /// An order accepted or cancelled.
    Ack {
        /// The owner.
        agent: u32,
        /// The order.
        order: u64,
    },
    /// A command refused.
    Reject {
        /// The owner.
        agent: u32,
    },
    /// The book changed.
    Book {
        /// Resting orders.
        count: u64,
        /// Last price.
        px: u64,
    },
}

impl CoreOutput for Out {
    fn is_fatal(&self) -> bool {
        false
    }
}

impl Out {
    fn bytes(&self) -> Vec<u8> {
        let mut v = Vec::new();
        match self {
            Self::Halt => v.push(0),
            Self::Ack { agent, order } => {
                v.push(1);
                v.extend(agent.to_le_bytes());
                v.extend(order.to_le_bytes());
            }
            Self::Reject { agent } => {
                v.push(2);
                v.extend(agent.to_le_bytes());
            }
            Self::Book { count, px } => {
                v.push(3);
                v.extend(count.to_le_bytes());
                v.extend(px.to_le_bytes());
            }
        }
        v
    }
}

/// A book with no matching: orders rest until cancelled.
#[derive(Debug, Default)]
pub struct Core {
    next_order: u64,
    live: BTreeSet<u64>,
}

impl CoreMachine<In> for Core {
    type Output = Out;
    fn apply(&mut self, _seq: u64, _t: SimTime, input: &In) -> Vec<Out> {
        let In::Order(arrival) = input else {
            return vec![Out::Halt];
        };
        let agent = arrival.agent.0;
        match arrival.command {
            OrderCommand::New(o) => {
                self.next_order += 1;
                self.live.insert(self.next_order);
                let OrderKind::Limit { price, .. } = o.kind else {
                    return vec![Out::Reject { agent }];
                };
                vec![
                    Out::Ack {
                        agent,
                        order: self.next_order,
                    },
                    Out::Book {
                        count: self.live.len() as u64,
                        px: u64::try_from(price.0).unwrap_or(0),
                    },
                ]
            }
            OrderCommand::Cancel(c) if self.live.remove(&c.order.0) => vec![
                Out::Ack {
                    agent,
                    order: c.order.0,
                },
                Out::Book {
                    count: self.live.len() as u64,
                    px: 0,
                },
            ],
            OrderCommand::Cancel(_) | OrderCommand::Replace(_) | OrderCommand::MassCancel(_) => {
                vec![Out::Reject { agent }]
            }
        }
    }
}

// ---------------------------------------------------------------- tape

fn put<const N: usize>(v: &mut Vec<u8>, b: [u8; N]) {
    v.extend(b);
}

/// The tape body of an input.
#[must_use]
pub fn body(input: &In) -> Vec<u8> {
    let mut v = Vec::new();
    match input {
        In::Stop(c) => {
            v.push(0);
            v.push(u8::from(c.operator));
        }
        In::Order(a) => {
            v.push(1);
            put(&mut v, a.agent.0.to_le_bytes());
            match a.command {
                OrderCommand::New(o) => {
                    v.push(0);
                    put(&mut v, o.account.0.to_le_bytes());
                    put(&mut v, o.cl_ord_id.0.to_le_bytes());
                    put(&mut v, o.instrument.0.to_le_bytes());
                    v.push(u8::from(o.side == Side::Sell));
                    put(&mut v, o.qty.0.to_le_bytes());
                    let OrderKind::Limit { price, .. } = o.kind else {
                        unreachable!("limit orders only")
                    };
                    put(&mut v, price.0.to_le_bytes());
                }
                OrderCommand::Cancel(c) => {
                    v.push(1);
                    put(&mut v, c.order.0.to_le_bytes());
                }
                OrderCommand::Replace(r) => {
                    v.push(2);
                    put(&mut v, r.order.0.to_le_bytes());
                    put(&mut v, r.price.0.to_le_bytes());
                    put(&mut v, r.qty.0.to_le_bytes());
                }
                OrderCommand::MassCancel(_) => unreachable!("no mass cancel in this harness"),
            }
        }
    }
    v
}

struct Cursor<'a>(&'a [u8]);
impl Cursor<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_at_checked(N)?;
        self.0 = rest;
        head.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn u128(&mut self) -> Option<u128> {
        self.take().map(u128::from_le_bytes)
    }
}

/// Decodes a body; `None` for one that does not decode.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<In> {
    let mut c = Cursor(bytes);
    let input = match c.u8()? {
        0 => In::Stop(Ctl {
            operator: match c.u8()? {
                0 => false,
                1 => true,
                _ => return None,
            },
        }),
        1 => {
            let agent = AgentId(c.u32()?);
            let owner = Owner::Agent(agent);
            let command = match c.u8()? {
                0 => {
                    let account = AccountId(c.u32()?);
                    let cl_ord_id = ClOrdId(c.u64()?);
                    let instrument = InstrumentId(c.u32()?);
                    let side = match c.u8()? {
                        0 => Side::Buy,
                        1 => Side::Sell,
                        _ => return None,
                    };
                    let qty = Lots(c.u64()?);
                    let price = Ticks(c.u128()?);
                    OrderCommand::New(NewOrder {
                        flags: xynthex_core::orders::OrderFlags::NONE,
                        owner,
                        account,
                        cl_ord_id,
                        instrument,
                        side,
                        qty,
                        kind: limit(price, Tif::Gtc),
                    })
                }
                1 => OrderCommand::Cancel(CancelOrder {
                    owner,
                    order: OrderId(c.u64()?),
                }),
                2 => OrderCommand::Replace(ReplaceOrder {
                    owner,
                    order: OrderId(c.u64()?),
                    price: Ticks(c.u128()?),
                    qty: Lots(c.u64()?),
                }),
                _ => return None,
            };
            In::Order(AgentArrival { agent, command })
        }
        _ => return None,
    };
    c.0.is_empty().then_some(input)
}

/// The recorded end reason (as `run_files::end_reason`).
#[must_use]
pub fn end_reason(end: RunEnd) -> EndReason {
    use xynthex_tape::manifest::AbortCause as Recorded;
    match end {
        RunEnd::Completed { .. }
        | RunEnd::Stopped {
            by_operator: false, ..
        } => EndReason::Completed,
        RunEnd::Stopped {
            by_operator: true, ..
        } => EndReason::Stopped,
        RunEnd::Fatal { seq } => EndReason::Fatal { seq: Seq(seq) },
        RunEnd::Aborted { cause, .. } => EndReason::Aborted {
            cause: match cause {
                AbortCause::Class4Limit { t, limit } => Recorded::Class4Limit { t, limit },
                AbortCause::SeqExhausted => Recorded::SeqExhausted,
                AbortCause::HubGone => Recorded::HubGone,
                AbortCause::Schedule(error) => Recorded::Schedule {
                    error: error.encode(),
                },
            },
        },
    }
}

/// A run directory as the input tape.
pub struct DirTape {
    writer: RunWriter,
    /// Fail when appending this input (a tape failure).
    pub fail_at: Option<u64>,
    lockstep: Option<LockstepOutcome>,
    /// The sealed manifest.
    pub sealed: Option<Manifest>,
}

impl InputTape<In, Out> for DirTape {
    type Error = TapeError;
    fn append_input(&mut self, seq: u64, key: OrderKey, input: &In) -> Result<(), TapeError> {
        if self.fail_at == Some(seq) {
            return Err(TapeError::Misuse {
                reason: "injected tape failure",
            });
        }
        let header = InputHeader {
            seq: Seq(seq),
            t: key.t,
            class: key.class,
            sub: key.sub,
        };
        let b = body(input);
        self.writer
            .tape()
            .begin_input(header, u16::from(b[0]) + 1, &b)
    }
    fn append_outputs(&mut self, _seq: u64, outputs: &[Out]) -> Result<(), TapeError> {
        for o in outputs {
            self.writer.tape().append_output(1, &o.bytes())?;
        }
        self.writer.tape().end_input()
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), TapeError> {
        let sealed = self
            .writer
            .seal_with(end_reason(results.end), self.lockstep.clone())?;
        self.sealed = Some(sealed.manifest);
        Ok(())
    }
}

impl LockstepTape<In, Out> for DirTape {
    fn set_lockstep(&mut self, outcome: &LockstepOutcome) {
        self.lockstep = Some(outcome.clone());
    }
}

// ---------------------------------------------------------------- agents

/// What an agent's feed replica holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replica {
    /// Resting orders as last delivered.
    pub count: u64,
    /// Last price delivered.
    pub px: u64,
    /// Messages applied.
    pub msgs: u64,
}

/// A decision event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ev {
    /// The agent's recurring timer.
    Timer,
    /// The wake event a hook delivers to several agents in turn.
    Wake,
}

/// A class 4 delivery.
#[derive(Debug, Clone)]
pub enum Del {
    /// An agent's timer.
    Timer(AgentId),
    /// The wake event.
    Wake,
    /// An execution report.
    Report(AgentId, Out),
    /// A feed message.
    Md(AgentId, Out),
}

/// A deterministic strategy: decides on decision deliveries only, from the
/// event, the feed as of it and the reports since the previous one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Logic {
    /// Submits zero to three commands.
    Active {
        /// Decisions so far.
        n: u64,
        /// A per agent salt.
        salt: u64,
        /// The last order it saw acknowledged.
        last: Option<u64>,
    },
    /// Never submits.
    Silent,
}

impl Logic {
    /// An active strategy.
    #[must_use]
    pub const fn active(salt: u64) -> Self {
        Self::Active {
            n: 0,
            salt,
            last: None,
        }
    }

    /// The commands of one decision delivery.
    pub fn decide(
        &mut self,
        agent: AgentId,
        ev: Ev,
        feed: &Replica,
        reports: &[Out],
    ) -> Vec<AgentCommand> {
        let Self::Active { n, salt, last } = self else {
            return Vec::new();
        };
        *n += 1;
        for r in reports {
            if let Out::Ack { agent: a, order } = r
                && *a == agent.0
            {
                *last = Some(*order);
            }
        }
        let wake = u64::from(ev == Ev::Wake);
        let k = (*n * 7 + *salt + feed.count + reports.len() as u64 + wake) % 3;
        let mut out: Vec<AgentCommand> = (0..k)
            .map(|j| AgentCommand::New {
                instrument: InstrumentId(1),
                side: if (*n + j) % 2 == 0 {
                    Side::Buy
                } else {
                    Side::Sell
                },
                qty: Lots(1 + j),
                kind: limit(Ticks(u128::from(100 + feed.px % 5 + j)), Tif::Gtc),
                cl_ord_id: None,
            })
            .collect();
        if *n % 3 == 0 {
            // A cancel, of a live order or of one that does not exist.
            let order = last.take().unwrap_or(9_999);
            out.push(AgentCommand::Cancel {
                order: OrderId(order),
            });
        }
        out
    }
}

/// One agent of the scenario.
#[derive(Debug, Clone)]
pub struct Spec {
    /// Its id (also its account).
    pub id: u32,
    /// `think`, ns.
    pub think: u64,
    /// Its inbound latency.
    pub latency: LatencyModel,
    /// Its timer period, first at one period after the start.
    pub timer: Option<u64>,
    /// Its strategy.
    pub logic: Logic,
    /// Controlled in lockstep.
    pub controlled: bool,
}

struct Hosted {
    slot: Option<AgentSlot>,
    logic: Logic,
    replica: Replica,
    inbox: Vec<Out>,
    timer: Option<u64>,
}

/// The hooks.
pub struct Host {
    agents: BTreeMap<AgentId, Hosted>,
    shim: Shim<Ev, Out, Replica>,
    wake_order: Vec<AgentId>,
    wake_period: u64,
    /// Agents called, in order, for each delivery: `(t, agent)`.
    pub calls: Vec<(u64, u32)>,
}

impl Host {
    fn decide(
        &mut self,
        cx: &mut AgentCx<'_, Ctl, AgentArrival, Del>,
        agent: AgentId,
        ev: Ev,
    ) -> Result<(), ScheduleError> {
        self.calls.push((cx.now().0, agent.0));
        let hosted = self.agents.get_mut(&agent).expect("agent");
        if self.shim.is_controlled(agent) {
            return self.shim.decide(cx, agent, ev, hosted.replica.clone());
        }
        let reports = std::mem::take(&mut hosted.inbox);
        let commands = hosted.logic.decide(agent, ev, &hosted.replica, &reports);
        let slot = hosted.slot.as_mut().expect("in-process slot");
        let mut api = AgentApi::new(slot, cx);
        for c in commands {
            match api.submit(c) {
                Ok(_) => {}
                Err(SubmitError::Schedule(e)) => return Err(e),
                Err(e) => panic!("{e}"),
            }
        }
        Ok(())
    }
}

impl Hooks<Ctl, AgentArrival, Del, Out> for Host {
    type Input = In;
    fn assemble(&mut self, _key: OrderKey, event: CoreEvent<Ctl, AgentArrival>) -> In {
        match event {
            CoreEvent::Control(c) => In::Stop(c),
            CoreEvent::Arrival(a) => In::Order(a),
            CoreEvent::Fundamental | CoreEvent::System(_) => unreachable!("not scheduled"),
        }
    }
    fn route(
        &mut self,
        cx: &mut RouteCx<'_, Ctl, AgentArrival, Del>,
        _key: OrderKey,
        outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        let now = cx.now();
        for o in outputs {
            match o {
                Out::Ack { agent, .. } | Out::Reject { agent } => {
                    if let Some(t) = now.0.checked_add(2) {
                        cx.push_delivery(SimTime(t), Del::Report(AgentId(*agent), o.clone()))?;
                    }
                }
                Out::Book { .. } => {
                    if let Some(t) = now.0.checked_add(1) {
                        for id in self.agents.keys() {
                            cx.push_delivery(SimTime(t), Del::Md(*id, o.clone()))?;
                        }
                    }
                }
                Out::Halt => {}
            }
        }
        Ok(())
    }
    fn on_dispatched(
        &mut self,
        _cx: &mut CalendarCx<'_, Ctl, AgentArrival, Del>,
        _key: OrderKey,
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Ctl, AgentArrival, Del>,
        _key: OrderKey,
        delivery: Del,
    ) -> Result<(), ScheduleError> {
        let now = cx.now().0;
        match delivery {
            Del::Timer(agent) => {
                self.decide(cx, agent, Ev::Timer)?;
                // Re-armed after the decision, as the agent would.
                if let Some(t) = self.agents[&agent].timer.and_then(|p| now.checked_add(p)) {
                    cx.push_timer(SimTime(t), Del::Timer(agent))?;
                }
            }
            Del::Wake => {
                for agent in self.wake_order.clone() {
                    self.decide(cx, agent, Ev::Wake)?;
                }
                if let Some(t) = now.checked_add(self.wake_period) {
                    cx.push_timer(SimTime(t), Del::Wake)?;
                }
            }
            Del::Report(agent, report) => {
                if self.shim.is_controlled(agent) {
                    self.shim.report(agent, report);
                } else if let Some(h) = self.agents.get_mut(&agent) {
                    h.inbox.push(report);
                }
            }
            Del::Md(agent, Out::Book { count, px }) => {
                if let Some(h) = self.agents.get_mut(&agent) {
                    h.replica.count = count;
                    h.replica.px = px;
                    h.replica.msgs += 1;
                }
            }
            Del::Md(..) => {}
        }
        Ok(())
    }
}

impl LockstepHooks<Ctl, AgentArrival, Del, Out> for Host {
    type Event = Ev;
    type Report = Out;
    type Feed = Replica;
    fn shim(&mut self) -> &mut Shim<Ev, Out, Replica> {
        &mut self.shim
    }
    fn shim_ref(&self) -> &Shim<Ev, Out, Replica> {
        &self.shim
    }
    fn feed(&self, agent: AgentId) -> Option<&Replica> {
        self.agents.get(&agent).map(|h| &h.replica)
    }
    fn end_stop(&mut self) -> Ctl {
        Ctl { operator: true }
    }
}

// ---------------------------------------------------------------- config

/// The scenario.
#[derive(Debug, Clone)]
pub struct Setup {
    /// The agents, in the order their timers are first pushed.
    pub specs: Vec<Spec>,
    /// The agents the wake hook calls, in turn.
    pub wake_order: Vec<AgentId>,
    /// The wake period, first at one period after the start; 0 for none.
    pub wake_period: u64,
    /// The scheduled stop; `None` for none (stop condition `Manual`).
    pub stop_at: Option<u64>,
    /// `max_commands`.
    pub max_commands: u64,
    /// The class 4 limit per instant.
    pub class4: u64,
    /// The start instant.
    pub start: u64,
    /// A tape failure at this input.
    pub fail_at: Option<u64>,
}

/// Agent ids of [`Setup::standard`].
pub const B: AgentId = AgentId(1);
/// The target agent.
pub const A: AgentId = AgentId(2);
/// Called by the wake hook before `A`.
pub const C: AgentId = AgentId(3);
/// Called by the wake hook after `A`.
pub const D: AgentId = AgentId(4);
/// A second agent that can be controlled.
pub const A2: AgentId = AgentId(5);

const fn drawn(floor: u64) -> LatencyModel {
    LatencyModel::Exponential {
        floor: SimDuration(floor),
        mean: SimDuration(2),
    }
}

impl Setup {
    /// B submits on its timer before A at the same `t` with a tie; the wake
    /// hook calls C, A, D and A2 in turn, and the wake sorts before the
    /// timers at its instants, so D is called between A's wake and timer
    /// deliveries; A and A2 have drawn latencies
    /// and decide on their timers and on the wake event. `controlled` names
    /// the agents a controller drives.
    #[must_use]
    pub fn standard(controlled: &[AgentId]) -> Self {
        let spec = |id: AgentId, think, latency, timer, salt| Spec {
            id: id.0,
            think,
            latency,
            timer,
            logic: Logic::active(salt),
            controlled: controlled.contains(&id),
        };
        Self {
            specs: vec![
                spec(B, 0, LatencyModel::Fixed(SimDuration(10)), Some(10), 1),
                spec(A, 1, drawn(7), Some(10), 2),
                spec(A2, 2, drawn(8), Some(10), 5),
                spec(C, 0, LatencyModel::Fixed(SimDuration(10)), None, 3),
                spec(D, 0, LatencyModel::Fixed(SimDuration(10)), None, 4),
            ],
            wake_order: vec![C, A, D, A2],
            wake_period: 20,
            stop_at: Some(1_000),
            max_commands: 3,
            class4: 10_000,
            start: 0,
            fail_at: None,
        }
    }

    /// The same with `agent`'s strategy silent.
    #[must_use]
    pub fn silent(mut self, agent: AgentId) -> Self {
        for s in &mut self.specs {
            if s.id == agent.0 {
                s.logic = Logic::Silent;
            }
        }
        self
    }

    /// The strategies of the controlled agents, for the controller.
    #[must_use]
    pub fn controller(&self) -> BTreeMap<AgentId, Logic> {
        self.specs
            .iter()
            .filter(|s| s.controlled)
            .map(|s| (AgentId(s.id), s.logic.clone()))
            .collect()
    }

    fn controlled(&self) -> Vec<u32> {
        self.specs
            .iter()
            .filter(|s| s.controlled)
            .map(|s| s.id)
            .collect()
    }

    /// The manifest of the run of `seed`, with its `RunId` (CORE 7.1). Its
    /// blocks are empty: the scenario hash covers the start, the stop and
    /// the controlled ids.
    ///
    /// # Panics
    ///
    /// If the scenario hash cannot be computed.
    #[must_use]
    pub fn manifest(&self, seed: u64) -> Manifest {
        let descriptors: Vec<AgentDescriptor> = self.specs.iter().map(descriptor).collect();
        let controlled = self.controlled();
        let lockstep = !controlled.is_empty();
        let fi = fingerprint_input();
        let mut m = Manifest {
            format: Format::CURRENT,
            run: Run {
                run_id: String::new(),
                seed,
                start: SimTime(self.start),
                stop: self
                    .stop_at
                    .map_or(StopCondition::Manual, |t| StopCondition::AtTime(SimTime(t))),
                clock_mode: if lockstep {
                    ClockMode::Lockstep
                } else {
                    ClockMode::Afap
                },
                speed_factor: Decimal::ONE,
                tier: run_tier(Tier::CrossPlatform, &descriptors),
                external_participants: false,
            },
            build: Build {
                version: "0.1.0".to_owned(),
                git_commit: "test".to_owned(),
                dirty: false,
                rustc: "test".to_owned(),
                target_triple: "test".to_owned(),
                profile: "test".to_owned(),
                opt_level: "0".to_owned(),
                features: SortedVec::new(vec![]).unwrap(),
                cargo_lock: [0; 32],
            },
            dependencies: Dependencies {
                core_set: fi.core_set.clone(),
                agents: SortedVec::new(vec![]).unwrap(),
            },
            core_fingerprint: fi.fingerprint().unwrap(),
            fingerprint_input: fi,
            // Distinct schema ids, as the scenario hash requires.
            initial_config: block(1),
            agents: block(2),
            fundamental: block(3),
            lockstep: lockstep.then(|| Lockstep {
                max_commands: self.max_commands,
                role: EvalRole::Training,
                training_ref: Some([9; 32]),
                agents: SortedVec::new(
                    controlled
                        .iter()
                        .map(|id| (*id, [u8::try_from(*id).unwrap_or(0); 32]))
                        .collect(),
                )
                .unwrap(),
            }),
            library: None,
            refusals: None,
            benchmark: None,
            trigger_cap: None,
            carry: None,
            results: None,
        };
        xynthex_tape::identity::assign_run_id(&mut m).unwrap();
        m
    }

    /// The queue, hooks, core and tape of the run of `seed` in `dir`.
    ///
    /// # Panics
    ///
    /// If the run directory cannot be created.
    #[must_use]
    pub fn parts(
        &self,
        dir: &Path,
        seed: u64,
    ) -> LockstepParts<Ctl, AgentArrival, Del, Host, Core, DirTape> {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        let writer =
            RunWriter::create(dir, self.manifest(seed), OutputMode::HashOnly, false).unwrap();
        // The execution line (CORE 7.1; registry.md 2.1): a random
        // `ExecutionId` in `diag/`, never hashed, as every run directory has.
        let id = uuid::Uuid::new_v4().hyphenated().to_string();
        let mut diag = xynthex_tape::diag::DiagFile::create(
            &dir.join(xynthex_tape::diag::DIAG),
            xynthex_tape::diag::DRIVER,
            &id,
        );
        diag.flush();
        let mut queue = EventQueue::new();
        if let Some(t) = self.stop_at {
            queue
                .push_control(SimTime(t), Ctl { operator: false })
                .unwrap();
        }
        let mut agents = BTreeMap::new();
        let mut controlled = Vec::new();
        for s in &self.specs {
            let id = AgentId(s.id);
            let slot = AgentSlot::with_latency(id, AccountId(s.id), descriptor(s), s.latency, seed);
            if let Some(p) = s.timer {
                queue
                    .push_delivery(SimTime(self.start + p), Del::Timer(id))
                    .unwrap();
            }
            if s.controlled {
                controlled.push(slot.clone());
            }
            agents.insert(
                id,
                Hosted {
                    slot: (!s.controlled).then_some(slot),
                    logic: s.logic.clone(),
                    replica: Replica::default(),
                    inbox: Vec::new(),
                    timer: s.timer,
                },
            );
        }
        if self.wake_period > 0 {
            queue
                .push_delivery(SimTime(self.start + self.wake_period), Del::Wake)
                .unwrap();
        }
        let (_clock, setter) = SimBookClock::pair();
        LockstepParts {
            queue,
            limits: Limits {
                class4_per_instant: NonZeroU64::new(self.class4).unwrap(),
            },
            hooks: Host {
                agents,
                shim: Shim::new(NonZeroU64::new(self.max_commands).unwrap(), controlled).unwrap(),
                wake_order: self.wake_order.clone(),
                wake_period: self.wake_period,
                calls: Vec::new(),
            },
            core: Core::default(),
            tape: DirTape {
                writer,
                fail_at: self.fail_at,
                lockstep: None,
                sealed: None,
            },
            clock: setter,
            start: SimTime(self.start),
        }
    }
}

fn descriptor(s: &Spec) -> AgentDescriptor {
    AgentDescriptor {
        kind: if s.controlled {
            "controlled"
        } else {
            "scripted"
        }
        .to_owned(),
        crate_name: "xynthex-driver-tests".to_owned(),
        version: "0.0.0".to_owned(),
        tier: if s.controlled {
            Tier::External
        } else {
            Tier::CrossPlatform
        },
        think: SimDuration(s.think),
    }
}

/// The fingerprint input of every test run.
#[must_use]
pub fn fingerprint_input() -> FingerprintInput {
    let crate_ref = |name: &str| CrateRef {
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        checksum: "sum".to_owned(),
    };
    FingerprintInput {
        tape_format: xynthex_tape::manifest::TAPE_FORMAT,
        xenc: xynthex_types::XENC_VERSION,
        source_trees: SortedVec::new(vec![]).unwrap(),
        core_set: SortedVec::new(vec![crate_ref("blake3")]).unwrap(),
        rustc: "test".to_owned(),
        profile: "test".to_owned(),
        opt_level: "0".to_owned(),
        features: SortedVec::new(vec![]).unwrap(),
        config_schema: 1,
    }
}

/// The run directory of `name`.
#[must_use]
pub fn dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lockstep")
        .join(name)
}

/// A configuration: the setup and the directory root; episode `seed` goes
/// to `<root>/<name>-<seed>`.
pub struct Config {
    /// The scenario.
    pub setup: Setup,
    /// The name of its runs.
    pub name: String,
}

impl LockstepConfig for Config {
    type Parts = LockstepParts<Ctl, AgentArrival, Del, Host, Core, DirTape>;
    type Error = std::convert::Infallible;
    fn build(&self, seed: u64) -> Result<Self::Parts, Self::Error> {
        Ok(self
            .setup
            .parts(&dir(&format!("{}-{seed}", self.name)), seed))
    }
}

/// The lockstep run type of the scenario.
pub type Lr = LockstepRun<Ctl, AgentArrival, Del, Host, Core, DirTape, In, Out>;

/// Starts the lockstep run `name` of `setup` for `seed`.
#[must_use]
pub fn start(setup: &Setup, name: &str, seed: u64) -> Lr {
    let config = Config {
        setup: setup.clone(),
        name: name.to_owned(),
    };
    match Lr::start(&config, seed) {
        Ok(run) => run,
    }
}

/// Runs `setup` for `seed` with every agent in process (the reference),
/// and returns its sealed manifest and the hooks.
#[must_use]
pub fn in_process(setup: &Setup, name: &str, seed: u64) -> (Manifest, Host) {
    let mut s = setup.clone();
    for spec in &mut s.specs {
        spec.controlled = false;
    }
    let p = s.parts(&dir(&format!("{name}-{seed}")), seed);
    let (mut hooks, mut core, mut tape, mut clock) = (p.hooks, p.core, p.tape, p.clock);
    Dispatcher::new(p.queue, p.limits)
        .run(&mut hooks, &mut core, &mut tape, &mut clock, &mut Afap)
        .unwrap();
    (tape.sealed.unwrap(), hooks)
}

/// The actions the controller's strategies return for `decision`.
pub fn actions_of(
    logics: &mut BTreeMap<AgentId, Logic>,
    decision: &xynthex_driver::lockstep::Decision<Ev, Out, Replica>,
) -> Actions {
    decision
        .agents
        .iter()
        .map(|(agent, deliveries)| {
            let logic = logics.get_mut(agent).expect("controlled");
            (
                *agent,
                deliveries
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (i, logic.decide(*agent, d.event, &d.feed, &d.reports)))
                    .collect(),
            )
        })
        .collect()
}

/// Drives `run` to its end with the strategies of `setup`'s controlled
/// agents; returns the results and the decisions seen.
pub fn drive(
    run: &mut Lr,
    setup: &Setup,
) -> (
    LockstepResults,
    Vec<xynthex_driver::lockstep::Decision<Ev, Out, Replica>>,
) {
    let mut logics = setup.controller();
    let mut seen = Vec::new();
    loop {
        match run.run_until_decision().unwrap() {
            Step::Ended(results) => return (results, seen),
            Step::Decision(d) => {
                let actions = actions_of(&mut logics, &d);
                run.submit(&actions).unwrap();
                seen.push(d);
            }
        }
    }
}

/// Every agent in the decision with no commands.
#[must_use]
pub fn silent_actions(d: &xynthex_driver::lockstep::Decision<Ev, Out, Replica>) -> Actions {
    d.agents
        .iter()
        .map(|(a, ds)| (*a, (0..ds.len()).map(|i| (i, Vec::new())).collect()))
        .collect()
}

/// The sealed manifest of the run in `dir`.
#[must_use]
pub fn sealed(dir: &Path) -> Manifest {
    let bytes = std::fs::read(dir.join(xynthex_tape::run::MANIFEST)).unwrap();
    Manifest::from_file(&bytes).unwrap().0
}

/// Replays the run in `dir` under AFAP: verifies the directory, checks
/// the inputs against the schedule (the scheduled stop at its instant; a
/// stop before it only when the manifest declares a controlled agent,
/// CORE 10.3 step 3), re-applies every input to a fresh core and compares
/// the hashes with the recorded ones.
///
/// # Errors
///
/// What refused the replay.
pub fn replay(dir: &Path) -> Result<(), String> {
    let report = verify_dir(dir, &fingerprint_input(), false).map_err(|e| e.to_string())?;
    if !report.sealed {
        return Err("unsealed".to_owned());
    }
    let m = report.manifest;
    let results = m.results.clone().ok_or("no results")?;
    let stop_at = match m.run.stop {
        StopCondition::AtTime(t) => Some(t),
        _ => None,
    };
    let file = File::open(dir.join(INPUTS)).map_err(|e| e.to_string())?;
    let mut reader = InputReader::new(BufReader::new(file));
    let mut core = Core::default();
    let mut again = TapeWriter::new(Vec::new(), None, Vec::new(), false);
    while let Some(rec) = reader.next_input().map_err(|e| e.to_string())? {
        let input = decode(&rec.body).ok_or("body")?;
        if let In::Stop(c) = &input {
            let scheduled = !c.operator && Some(rec.header.t) == stop_at;
            if !scheduled && m.lockstep.is_none() {
                return Err(format!("unexpected stop at seq {}", rec.header.seq));
            }
        }
        again
            .begin_input(rec.header, rec.kind, &rec.body)
            .map_err(|e| e.to_string())?;
        for o in core.apply(rec.header.seq.get(), rec.header.t, &input) {
            again
                .append_output(1, &o.bytes())
                .map_err(|e| e.to_string())?;
        }
        again.end_input().map_err(|e| e.to_string())?;
    }
    let s = again.seal().map_err(|e| e.to_string())?;
    if s.input_hash != results.input_hash {
        return Err("input hash".to_owned());
    }
    if s.output_hash != results.output_hash {
        return Err("output hash".to_owned());
    }
    Ok(())
}

/// The class 3 inputs of the run in `dir`: `(t, agent)` in tape order.
#[must_use]
pub fn arrivals(dir: &Path) -> Vec<(u64, u32)> {
    let file = File::open(dir.join(INPUTS)).unwrap();
    let mut reader = InputReader::new(BufReader::new(file));
    let mut out = Vec::new();
    while let Some(rec) = reader.next_input().unwrap() {
        if let Some(In::Order(a)) = decode(&rec.body) {
            out.push((rec.header.t.0, a.agent.0));
        }
    }
    out
}

/// The inputs of the run in `dir`: `(t, class, input)`.
#[must_use]
pub fn inputs(dir: &Path) -> Vec<(u64, u8, In)> {
    let file = File::open(dir.join(INPUTS)).unwrap();
    let mut reader = InputReader::new(BufReader::new(file));
    let mut out = Vec::new();
    while let Some(rec) = reader.next_input().unwrap() {
        out.push((rec.header.t.0, rec.header.class, decode(&rec.body).unwrap()));
    }
    out
}

/// An empty configuration block with schema id `schema`.
fn block(schema: u16) -> Block {
    Block {
        schema,
        ..Block::default()
    }
}
