//! Recording doubles of the core, the tape and the driver hooks.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::Arc;
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_driver::scheduler::{
    AgentCx, CalendarCx, ControlEvent, CoreEvent, CoreMachine, CoreOutput, Dispatcher, EventQueue,
    Hooks, InputTape, Limits, OrderKey, RouteCx, RunResults, ScheduleError, Speed, SystemStep,
};
use xynthex_types::SimTime;

/// Control payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ctl {
    Other(u32),
    Stop,
    /// A speed change (CORE 4.3): the payload carries the validated factor,
    /// read once for the mode and for the record.
    Speed(Speed),
}

impl ControlEvent for Ctl {
    fn is_stop(&self) -> bool {
        matches!(self, Self::Stop)
    }

    fn speed_change(&self) -> Option<Speed> {
        match self {
            Self::Speed(k) => Some(*k),
            _ => None,
        }
    }
}

/// Class 4 payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Del {
    /// Market data or an execution report routed from a core output.
    Report(u64),
    /// An agent's timer; on delivery the agent re-arms it at `now + after`
    /// while `left > 0`.
    Timer { left: u32, after: u64 },
    /// On delivery the agent sends a command at `now + after`.
    Decide { id: u32, after: u64 },
}

/// The core input: the dispatched key and event, as assembled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub key: OrderKey,
    pub event: CoreEvent<Ctl, u32>,
}

/// A core output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Out {
    pub fatal: bool,
    /// Routed as a report delivered at this time.
    pub deliver_at: Option<SimTime>,
}

impl CoreOutput for Out {
    fn is_fatal(&self) -> bool {
        self.fatal
    }
}

/// One step, as observed by the doubles, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    AppendInput {
        seq: u64,
        key: OrderKey,
    },
    Apply {
        seq: u64,
        key: OrderKey,
        clock_ms: u64,
    },
    AppendOutputs {
        seq: u64,
        n: usize,
    },
    Seal(RunResults),
    Route {
        key: OrderKey,
    },
    Calendar {
        key: OrderKey,
    },
    Deliver {
        key: OrderKey,
        delivery: Del,
    },
}

pub type Log = Rc<RefCell<Vec<Step>>>;

/// The outputs the core double returns for an input.
pub type Script = Box<dyn FnMut(u64, &Input) -> Vec<Out>>;

/// An extra request the router double makes, to probe its context.
pub type RouteProbe = Box<dyn FnMut(&mut RouteCx<'_, Ctl, u32, Del>) -> Result<(), ScheduleError>>;

/// The core double: records each input with the book clock it saw, and
/// returns the outputs that `script` gives for that input.
pub struct Core {
    pub log: Log,
    pub clock: Arc<SimBookClock>,
    pub script: Script,
}

impl CoreMachine<Input> for Core {
    type Output = Out;
    fn apply(&mut self, seq: u64, t: SimTime, input: &Input) -> Vec<Out> {
        assert_eq!(t, input.key.t);
        self.log.borrow_mut().push(Step::Apply {
            seq,
            key: input.key,
            clock_ms: self.clock.millis(),
        });
        (self.script)(seq, input)
    }
}

/// Where the tape double fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailAt {
    Never,
    AppendInput(u64),
    AppendOutputs(u64),
    Seal,
}

pub struct Tape {
    pub log: Log,
    pub fail: FailAt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapeFailed;

impl InputTape<Input, Out> for Tape {
    type Error = TapeFailed;
    fn append_input(&mut self, seq: u64, key: OrderKey, _input: &Input) -> Result<(), TapeFailed> {
        if self.fail == FailAt::AppendInput(seq) {
            return Err(TapeFailed);
        }
        // The dispatched key, as the scheduler passes it.
        self.log.borrow_mut().push(Step::AppendInput { seq, key });
        Ok(())
    }
    fn append_outputs(&mut self, seq: u64, outputs: &[Out]) -> Result<(), TapeFailed> {
        if self.fail == FailAt::AppendOutputs(seq) {
            return Err(TapeFailed);
        }
        self.log.borrow_mut().push(Step::AppendOutputs {
            seq,
            n: outputs.len(),
        });
        Ok(())
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), TapeFailed> {
        if self.fail == FailAt::Seal {
            return Err(TapeFailed);
        }
        self.log.borrow_mut().push(Step::Seal(*results));
        Ok(())
    }
}

/// A lazy calendar: one recurring sub-step, from `start` every `every` ns,
/// `count` times. Each occurrence pushes the next when it is dispatched.
#[derive(Debug, Clone, Copy)]
pub struct Recurring {
    pub step: SystemStep,
    pub start: SimTime,
    pub every: u64,
    pub count: u32,
}

/// The hooks double.
pub struct Driver {
    pub log: Log,
    pub calendars: Vec<Recurring>,
    /// Occurrences already pushed, per calendar.
    pub pushed: Vec<u32>,
    /// Requests that a test makes the router send, to probe its context.
    pub route_extra: Option<RouteProbe>,
    /// A buggy assembler that puts a wrong key into the core input.
    pub corrupt_key: bool,
}

impl Driver {
    pub fn new(log: Log, calendars: Vec<Recurring>) -> Self {
        let pushed = vec![0; calendars.len()];
        Self {
            log,
            calendars,
            pushed,
            route_extra: None,
            corrupt_key: false,
        }
    }

    /// Seeds the first occurrence of every calendar.
    pub fn seed(&mut self, queue: &mut EventQueue<Ctl, u32, Del>) {
        for (i, cal) in self.calendars.iter().enumerate() {
            if cal.count > 0 {
                queue.reserve_system(cal.start, cal.step).unwrap();
                self.pushed[i] = 1;
            }
        }
    }
}

impl Hooks<Ctl, u32, Del, Out> for Driver {
    type Input = Input;

    fn assemble(&mut self, key: OrderKey, event: CoreEvent<Ctl, u32>) -> Input {
        let key = if self.corrupt_key {
            OrderKey {
                ins: key.ins + 1_000,
                ..key
            }
        } else {
            key
        };
        Input { key, event }
    }

    fn route(
        &mut self,
        cx: &mut RouteCx<'_, Ctl, u32, Del>,
        key: OrderKey,
        outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        self.log.borrow_mut().push(Step::Route { key });
        for (i, out) in outputs.iter().enumerate() {
            if let Some(at) = out.deliver_at {
                cx.push_delivery(at, Del::Report(key.ins * 100 + u64::try_from(i).unwrap()))?;
            }
        }
        if let Some(extra) = self.route_extra.as_mut() {
            extra(cx)?;
        }
        Ok(())
    }

    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, Ctl, u32, Del>,
        key: OrderKey,
    ) -> Result<(), ScheduleError> {
        self.log.borrow_mut().push(Step::Calendar { key });
        for (i, cal) in self.calendars.iter().enumerate() {
            let k = self.pushed[i];
            if k == 0 {
                continue;
            }
            // Re-arm a calendar when its pending occurrence ran.
            let current = cal.start.0 + u64::from(k - 1) * cal.every;
            if k < cal.count && key.t.0 == current && key.class == 2 && key.sub == cal.step.sub() {
                cx.reserve_system(SimTime(current + cal.every), cal.step)?;
                self.pushed[i] = k + 1;
            }
        }
        Ok(())
    }

    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Ctl, u32, Del>,
        key: OrderKey,
        delivery: Del,
    ) -> Result<(), ScheduleError> {
        self.log.borrow_mut().push(Step::Deliver {
            key,
            delivery: delivery.clone(),
        });
        match delivery {
            Del::Report(_) => Ok(()),
            Del::Timer { left, after } => {
                if left > 0 {
                    cx.push_timer(
                        SimTime(cx.now().0 + after),
                        Del::Timer {
                            left: left - 1,
                            after,
                        },
                    )?;
                }
                Ok(())
            }
            Del::Decide { id, after } => {
                cx.push_arrival(SimTime(cx.now().0 + after), id).map(|_| ())
            }
        }
    }
}

/// A full test bench.
pub struct Bench {
    pub log: Log,
    pub clock: Arc<SimBookClock>,
    pub setter: BookClockSetter,
    pub core: Core,
    pub tape: Tape,
    pub driver: Driver,
}

impl Bench {
    pub fn new(calendars: Vec<Recurring>) -> Self {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (clock, setter) = SimBookClock::pair();
        Self {
            core: Core {
                log: Rc::clone(&log),
                clock: Arc::clone(&clock),
                script: Box::new(|_, _| Vec::new()),
            },
            tape: Tape {
                log: Rc::clone(&log),
                fail: FailAt::Never,
            },
            driver: Driver::new(Rc::clone(&log), calendars),
            log,
            clock,
            setter,
        }
    }

    pub fn steps(&self) -> Vec<Step> {
        self.log.borrow().clone()
    }
}

pub fn limits(n: u64) -> Limits {
    Limits {
        class4_per_instant: NonZeroU64::new(n).unwrap(),
    }
}

pub fn dispatcher(queue: EventQueue<Ctl, u32, Del>, n: u64) -> Dispatcher<Ctl, u32, Del> {
    Dispatcher::new(queue, limits(n))
}

/// The keys of the inputs the core applied, in order, with their `seq`.
pub fn applied(steps: &[Step]) -> Vec<(u64, OrderKey)> {
    steps
        .iter()
        .filter_map(|s| match s {
            Step::Apply { seq, key, .. } => Some((*seq, *key)),
            _ => None,
        })
        .collect()
}

/// The keys of the class 4 events delivered, in order.
pub fn delivered(steps: &[Step]) -> Vec<OrderKey> {
    steps
        .iter()
        .filter_map(|s| match s {
            Step::Deliver { key, .. } => Some(*key),
            _ => None,
        })
        .collect()
}

/// Inputs by `seq`, for lookups.
pub fn by_seq(steps: &[Step]) -> BTreeMap<u64, OrderKey> {
    applied(steps).into_iter().collect()
}

/// True for a seal step.
pub fn is_seal(step: &Step) -> bool {
    matches!(step, Step::Seal(_))
}
