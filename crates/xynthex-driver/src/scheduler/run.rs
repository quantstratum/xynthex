//! The dispatch loop (CORE 2.3) and the AFAP clock mode (CORE 4.1). Paced
//! real time (CORE 4.3) is in [`super::paced`].
//!
//! The loop is generic over the core, the input tape and the driver hooks,
//! so the order, the write-ahead protocol and the class split are fixed
//! here once, before the real core (XM2-06a on), tape (XM2-05) and agents
//! exist.
//!
//! For every core input, in this order: `seq += 1`, assemble the input,
//! [`step_core`] (append the input to the tape, set the book clock, apply,
//! append the outputs), then route the outputs and re-arm the calendars.
//! Class 4 events go to the agents only.
//!
//! How a run ends:
//!
//! | End | When | Tape |
//! |---|---|---|
//! | [`RunEnd::Completed`] | the queue is empty | sealed |
//! | [`RunEnd::Stopped`] | a control stop was applied; nothing after it runs, not even at the same `t` | sealed |
//! | [`RunEnd::Fatal`] | the core emitted a fatal output; its outputs are appended, no hook or agent runs after it | sealed |
//! | [`RunEnd::Aborted`] | a terminal driver error: a hook's rejected schedule request, the class 4 limit per instant, or `seq` exhausted | sealed |
//! | [`RunError`] | the tape failed, or the book clock refused to move | not sealed |
//!
//! The tape is sealed with the [`RunResults`] (end reason, last `seq`,
//! final `t`), which the manifest records (CORE 10.2). [`Dispatcher::run`]
//! consumes the dispatcher, so no end can be resumed.

use super::hub::HubSink;
use super::ingress::IngressPort;
use super::paced::{Speed, WallNanos};
use super::queue::{CoreEvent, Dispatch, EventQueue, OrderKey, Reservation, ScheduleError};
use super::slot::{Slot, SystemStep};
use std::num::NonZeroU64;
use xynthex_core::{BookClockSetter, ClockBackwards};
use xynthex_types::{SimDuration, SimTime};

/// A class 0 control payload.
pub trait ControlEvent {
    /// True for the run stop: the loop applies it, seals the tape and
    /// dispatches nothing more.
    fn is_stop(&self) -> bool;

    /// True for a stop the operator sent through ingress (run control), as
    /// against the scheduled stop condition: the run ends
    /// `RunEnd::Stopped { by_operator: true, .. }`, recorded as `Stopped`
    /// (XM4-16). False by default.
    fn is_operator_stop(&self) -> bool {
        false
    }

    /// The new speed factor if this is a speed change (CORE 4.3): after the
    /// input is taped and applied, the loop hands it to
    /// [`ClockMode::on_speed_change`]. None by default.
    fn speed_change(&self) -> Option<Speed> {
        None
    }
}

/// A core output.
pub trait CoreOutput {
    /// True if the core reports a broken invariant (CORE 2.3): the run
    /// seals the tape and stops.
    fn is_fatal(&self) -> bool;
}

/// The core state machine. `apply` is total: an invalid input yields a
/// reject output, never a panic (CORE 2.3).
pub trait CoreMachine<I> {
    /// One output.
    type Output: CoreOutput;
    /// Applies input `seq` at `t` and returns its ordered outputs.
    fn apply(&mut self, seq: u64, t: SimTime, input: &I) -> Vec<Self::Output>;
}

/// The input tape, write-ahead (CORE 10.1).
pub trait InputTape<I, O> {
    /// A tape failure.
    type Error;
    /// Records input `seq` before the core executes it. `key` is the key
    /// the scheduler popped, not one taken from the assembled input, so the
    /// frame header `(seq, t, class, sub)` is the dispatched one; a writer
    /// can check that `(t, class, sub)` never decreases (CORE 10.3).
    ///
    /// # Errors
    ///
    /// A tape failure; the input is then not applied.
    fn append_input(&mut self, seq: u64, key: OrderKey, input: &I) -> Result<(), Self::Error>;
    /// Records the outputs of input `seq`. In the XM2-05 tape this also
    /// closes the input's frame (its end of input checkpoint).
    ///
    /// # Errors
    ///
    /// A tape failure.
    fn append_outputs(&mut self, seq: u64, outputs: &[O]) -> Result<(), Self::Error>;
    /// Seals the tape at the end of the run, with the results that the
    /// manifest records (CORE 10.2).
    ///
    /// # Errors
    ///
    /// A tape failure.
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error>;
}

/// The driver side of the loop.
pub trait Hooks<C, A, D, O> {
    /// The core input that an event of classes 0 to 3 becomes.
    type Input;

    /// Builds the core input of a dispatched event. For classes 1 and 2
    /// this is the one owner of the sub-step's work at `key.t`, assembled
    /// from the state in the CORE 2.2 rule 5 order.
    fn assemble(&mut self, key: OrderKey, event: CoreEvent<C, A>) -> Self::Input;

    /// Routes the outputs of a core input: schedules their class 4
    /// deliveries.
    ///
    /// # Errors
    ///
    /// A rejected schedule request, which ends the run.
    fn route(
        &mut self,
        cx: &mut RouteCx<'_, C, A, D>,
        key: OrderKey,
        outputs: &[O],
    ) -> Result<(), ScheduleError>;

    /// Called after every core input is routed: the calendars push their
    /// next occurrence, one at a time (no run is materialised in advance).
    ///
    /// # Errors
    ///
    /// A rejected schedule request, which ends the run.
    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, C, A, D>,
        key: OrderKey,
    ) -> Result<(), ScheduleError>;

    /// Delivers a class 4 event to the agents.
    ///
    /// # Errors
    ///
    /// A rejected schedule request, which ends the run.
    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, C, A, D>,
        key: OrderKey,
        delivery: D,
    ) -> Result<(), ScheduleError>;

    /// The external feed release a class 4 delivery is, if any: `(feed,
    /// seq)` (`docs/design/gateway.md` 6.2). When it is dispatched the loop
    /// sends the hub `Release { feed, seq, t }` before
    /// [`Hooks::on_delivery`]. None by default.
    fn release_of(&self, _delivery: &D) -> Option<(u32, u64)> {
        None
    }
}

/// What a clock mode's wait returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The next event's time has been reached in wall time.
    Reached,
    /// An ingress item was pushed before it was reached: the loop admits
    /// it and peeks again (CORE 2.3). [`Afap`] never returns it.
    IngressArrived,
    /// The composition root aborted the run (`PacedAbort`, XM4-16): the
    /// loop ends at once with [`RunError::Aborted`], the tape not sealed.
    Aborted,
}

/// A clock mode: when, in wall time, the next event is dispatched. It
/// never changes the order key or the core's behaviour (CORE 4).
pub trait ClockMode {
    /// Called once when [`Dispatcher::run`] starts, before the first wait:
    /// a paced mode takes its first anchor here. Does nothing by default.
    fn start(&mut self) {}

    /// Waits until `t` may be dispatched.
    fn wait_until(&mut self, t: SimTime) -> Wait;

    /// Called after a speed change input is taped and applied (CORE 4.3).
    /// Does nothing by default: the factor changes no order and no output.
    fn on_speed_change(&mut self, _k: Speed) {}

    /// Called once when the tape is sealed. Does nothing by default.
    fn on_seal(&mut self) {}

    /// The driver status of the last lag sample, once (XM4-16): the loop
    /// sends it to the hub after a dispatch. None by default (AFAP has no
    /// wall clock).
    fn take_status(&mut self) -> Option<super::paced::DriverStatus> {
        None
    }
}

/// A clock mode that can admit ingress (CORE 7.3): it gives `t_now` and
/// can wait for a push. [`Dispatcher::run_with_ingress`] requires it, so a
/// mode without a wall clock cannot run with ingress (AFAP takes none,
/// CORE 4.1).
pub trait IngressClock: ClockMode {
    /// `t_now` and the wall reading it was taken at; read once per drain,
    /// and only when something is queued.
    fn t_now(&mut self) -> (SimTime, WallNanos);

    /// With nothing scheduled: waits for a push and returns
    /// [`Wait::IngressArrived`], or [`Wait::Reached`] when no push can come
    /// (the run then completes).
    fn wait_ingress(&mut self) -> Wait;
}

/// No ingress, for [`Dispatcher::run`].
pub(crate) struct NoIngress;

impl<C, A, D> IngressPort<C, A, D> for NoIngress {
    fn drain(
        &mut self,
        _queue: &mut EventQueue<C, A, D>,
        _now: &mut dyn FnMut() -> (SimTime, WallNanos),
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn trace(&self, _event: &CoreEvent<C, A>) -> Option<super::ingress::Trace> {
        None
    }
    fn dispatched(&mut self, _trace: super::ingress::Trace, _seq: u64, _wall: WallNanos) {}
    fn seal(&mut self) {}
}

/// As fast as possible (CORE 4.1): no wait and no ingress.
#[derive(Debug, Clone, Copy, Default)]
pub struct Afap;

impl ClockMode for Afap {
    fn wait_until(&mut self, _t: SimTime) -> Wait {
        Wait::Reached
    }
}

/// Run limits, declared in the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most class 4 events dispatched at one instant. A timer at `now`
    /// is allowed (CORE 2.2 rule 7), so an agent that re-arms one forever
    /// would never let time advance; this limit turns that into a terminal,
    /// recorded error.
    pub class4_per_instant: NonZeroU64,
}

/// Why a run was aborted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortCause {
    /// A hook's schedule request was rejected.
    Schedule(ScheduleError),
    /// More than `limit` class 4 events at instant `t`.
    Class4Limit {
        /// The instant.
        t: SimTime,
        /// The limit from the manifest.
        limit: u64,
    },
    /// The input sequence number is exhausted.
    SeqExhausted,
    /// The hub is gone (its end dropped, its thread ended): the driver
    /// cannot keep the hub replica equal to the core books, so the run ends
    /// (`docs/design/gateway.md` 6.1; XM4-09).
    HubGone,
}

/// How a run ended. Every variant leaves the tape sealed, and the run
/// cannot be resumed: [`Dispatcher::run`] consumes the dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// The queue ran empty. `last_seq` is 0 if no input was applied.
    Completed {
        /// Last applied input.
        last_seq: u64,
    },
    /// A control stop was applied as input `seq`.
    Stopped {
        /// The stop input.
        seq: u64,
        /// The operator's stop (run control), not the scheduled one.
        by_operator: bool,
    },
    /// Input `seq` produced a fatal output.
    Fatal {
        /// The input.
        seq: u64,
    },
    /// A terminal driver error after input `last_seq`.
    Aborted {
        /// Last applied input.
        last_seq: u64,
        /// The cause.
        cause: AbortCause,
    },
}

/// What the tape seals with: the CORE 10.2 Results fields the scheduler
/// knows. The hashes are the tape's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunResults {
    /// How the run ended.
    pub end: RunEnd,
    /// The last applied input; also the input count, since `seq` runs 1,
    /// 2, 3... without gaps. 0 if no input was applied.
    pub last_seq: u64,
    /// The time of the last input that was taped and applied, `None` if
    /// there was none. It comes from the tape alone, so replay can check it;
    /// class 4 events never set it.
    pub final_t: Option<SimTime>,
}

/// The step of a core input where the tape failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapeStage {
    /// Appending the input: it was not applied.
    AppendInput,
    /// Appending the outputs: the input was applied.
    AppendOutputs,
    /// Sealing.
    Seal,
}

/// A failure that leaves the tape unsealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError<E> {
    /// The tape failed at `stage` of input `seq`.
    Tape {
        /// The input (the last applied one for [`TapeStage::Seal`]).
        seq: u64,
        /// The step.
        stage: TapeStage,
        /// The tape's error.
        error: E,
    },
    /// The book clock refused to move back. The queue's watermark makes
    /// this unreachable; it is checked before the input is taped.
    Clock(ClockBackwards),
    /// The clock mode returned [`Wait::Aborted`]: the run ended unsealed
    /// at the composition root's abort (XM4-16), after the last applied
    /// input `last_seq`. Ingress is sealed: every later push is refused.
    Aborted {
        /// The last applied input.
        last_seq: u64,
    },
}

/// A failed [`step_core`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepError<E> {
    /// The book clock cannot move to `t`; nothing was taped or applied.
    Clock(ClockBackwards),
    /// Appending the input failed; it was not applied and the clock did not
    /// move.
    AppendInput(E),
    /// Appending the outputs failed; the input was applied.
    AppendOutputs(E),
}

/// One core input: tape it (write-ahead), set the book clock to
/// `floor(t / 1 ms)`, apply it and tape its outputs. The loop and the
/// replay oracle (XM2-18) share this function, so both set the clock the
/// same way.
///
/// # Errors
///
/// [`StepError`], each variant stating how far the step got.
pub fn step_core<I, M, T>(
    core: &mut M,
    tape: &mut T,
    clock: &mut BookClockSetter,
    seq: u64,
    key: OrderKey,
    input: &I,
) -> Result<Vec<M::Output>, StepError<T::Error>>
where
    M: CoreMachine<I>,
    T: InputTape<I, M::Output>,
{
    let t = key.t;
    clock.check(t).map_err(StepError::Clock)?;
    tape.append_input(seq, key, input)
        .map_err(StepError::AppendInput)?;
    clock.set(t).map_err(StepError::Clock)?;
    let outputs = core.apply(seq, t, input);
    tape.append_outputs(seq, &outputs)
        .map_err(StepError::AppendOutputs)?;
    Ok(outputs)
}

/// What a router may do: schedule class 4 deliveries at `now` or later.
pub struct RouteCx<'q, C, A, D> {
    queue: &'q mut EventQueue<C, A, D>,
    now: SimTime,
    seq: u64,
}

impl<C, A, D> RouteCx<'_, C, A, D> {
    /// The time of the input being routed.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// The seq of the input being routed (for an external feed's
    /// `FeedRelease { feed, seq }`, `docs/design/gateway.md` 6.2).
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// Schedules a delivery at `t >= now`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooSoon`] before `now`, or a queue rejection.
    pub fn push_delivery(&mut self, t: SimTime, delivery: D) -> Result<OrderKey, ScheduleError> {
        not_before(t, self.now, Slot::Delivery)?;
        self.queue.push_delivery(t, delivery)
    }

    /// Reserves the `ins` of a delivery that may be scheduled later, or
    /// never.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::InsExhausted`].
    pub fn reserve_ins(&mut self) -> Result<u64, ScheduleError> {
        self.queue.reserve_ins(1)
    }

    /// Schedules a delivery at `t >= now` in the place of `ins`, reserved
    /// with [`RouteCx::reserve_ins`] and given once.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooSoon`] before `now`, or a queue rejection.
    pub fn push_delivery_reserved(
        &mut self,
        t: SimTime,
        delivery: D,
        ins: u64,
    ) -> Result<OrderKey, ScheduleError> {
        not_before(t, self.now, Slot::Delivery)?;
        self.queue.push_delivery_reserved(t, delivery, ins)
    }
}

/// What a calendar may do: reserve class 1 and 2 slots and schedule class 0
/// events, at `now` or later.
pub struct CalendarCx<'q, C, A, D> {
    queue: &'q mut EventQueue<C, A, D>,
    now: SimTime,
}

impl<C, A, D> CalendarCx<'_, C, A, D> {
    /// The time of the input just dispatched.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// Reserves the fundamental step at `t`.
    ///
    /// # Errors
    ///
    /// A queue rejection.
    pub fn reserve_fundamental(&mut self, t: SimTime) -> Result<Reservation, ScheduleError> {
        self.queue.reserve_fundamental(t)
    }

    /// Reserves sub-step `step` at `t`.
    ///
    /// # Errors
    ///
    /// A queue rejection.
    pub fn reserve_system(
        &mut self,
        t: SimTime,
        step: SystemStep,
    ) -> Result<Reservation, ScheduleError> {
        self.queue.reserve_system(t, step)
    }

    /// Schedules a control event at `t`.
    ///
    /// # Errors
    ///
    /// A queue rejection.
    pub fn push_control(&mut self, t: SimTime, control: C) -> Result<OrderKey, ScheduleError> {
        self.queue.push_control(t, control)
    }
}

/// What an agent may do while handling a class 4 event (CORE 5.4).
pub struct AgentCx<'q, C, A, D> {
    queue: &'q mut EventQueue<C, A, D>,
    now: SimTime,
}

impl<C, A, D> AgentCx<'_, C, A, D> {
    /// The time of the event being handled.
    #[must_use]
    pub const fn now(&self) -> SimTime {
        self.now
    }

    /// Sends a command, arriving at `t >= now + 1 ns`.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TimeExhausted`] if `now + 1 ns` does not exist,
    /// [`ScheduleError::TooSoon`] before it, or a queue rejection.
    pub fn push_arrival(&mut self, t: SimTime, arrival: A) -> Result<OrderKey, ScheduleError> {
        let earliest = self
            .now
            .checked_add(SimDuration(1))
            .map_err(|_| ScheduleError::TimeExhausted { now: self.now })?;
        not_before(t, earliest, Slot::Arrival)?;
        self.queue.push_arrival(t, arrival)
    }

    /// Reserves `n` consecutive `ins` values in place, for a lockstep
    /// decision delivery (`docs/design/lockstep.md` 4.1). Returns the first.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::InsExhausted`].
    pub fn reserve_ins(&mut self, n: u64) -> Result<u64, ScheduleError> {
        self.queue.reserve_ins(n)
    }

    /// Sets a timer or wakeup at `t >= now`; `now` itself is allowed.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooSoon`] before `now`, or a queue rejection.
    pub fn push_timer(&mut self, t: SimTime, timer: D) -> Result<OrderKey, ScheduleError> {
        not_before(t, self.now, Slot::Delivery)?;
        self.queue.push_delivery(t, timer)
    }

    /// Schedules a delivery at `t >= now` in the place of `ins`, reserved
    /// with [`RouteCx::reserve_ins`] and given once.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooSoon`] before `now`, or a queue rejection.
    pub fn push_delivery_reserved(
        &mut self,
        t: SimTime,
        delivery: D,
        ins: u64,
    ) -> Result<OrderKey, ScheduleError> {
        not_before(t, self.now, Slot::Delivery)?;
        self.queue.push_delivery_reserved(t, delivery, ins)
    }
}

fn not_before(t: SimTime, earliest: SimTime, slot: Slot) -> Result<(), ScheduleError> {
    if t < earliest {
        Err(ScheduleError::TooSoon { t, slot, earliest })
    } else {
        Ok(())
    }
}

/// Counts class 4 events at the current instant.
#[derive(Debug, Clone, Copy)]
struct Class4Count {
    t: SimTime,
    count: u64,
}

/// The dispatch loop over one queue (CORE 2.3).
pub struct Dispatcher<C, A, D> {
    queue: EventQueue<C, A, D>,
    limits: Limits,
    last_seq: u64,
    last_t: Option<SimTime>,
    class4: Option<Class4Count>,
}

impl<C, A, D> Dispatcher<C, A, D>
where
    C: ControlEvent,
{
    /// A dispatcher over `queue`, already seeded with the run's first
    /// events. No input has been applied yet.
    #[must_use]
    pub const fn new(queue: EventQueue<C, A, D>, limits: Limits) -> Self {
        Self {
            queue,
            limits,
            last_seq: 0,
            last_t: None,
            class4: None,
        }
    }

    /// The queue.
    #[must_use]
    pub const fn queue(&self) -> &EventQueue<C, A, D> {
        &self.queue
    }

    /// The queue, for a lockstep `submit` or `end`
    /// (`docs/design/lockstep.md` 4, 6).
    pub(crate) const fn queue_mut(&mut self) -> &mut EventQueue<C, A, D> {
        &mut self.queue
    }

    /// The last applied input, 0 before the first one.
    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// Runs until the run ends, and returns the results the tape was sealed
    /// with.
    ///
    /// `run` consumes the dispatcher, so every end is terminal: a stopped,
    /// completed, fatal or aborted run, or one that failed on the tape,
    /// cannot be resumed. Built from a single call:
    ///
    /// ```
    /// use xynthex_core::BookClockSetter;
    /// use xynthex_driver::scheduler::*;
    ///
    /// fn once<C: ControlEvent, A, D, H, M, T, W, I, O>(
    ///     d: Dispatcher<C, A, D>, h: &mut H, m: &mut M, t: &mut T,
    ///     c: &mut BookClockSetter, w: &mut W,
    /// ) where
    ///     H: Hooks<C, A, D, O, Input = I>, M: CoreMachine<I, Output = O>,
    ///     T: InputTape<I, O>, O: CoreOutput, W: ClockMode,
    /// {
    ///     let _ = d.run(h, m, t, c, w);
    /// }
    /// ```
    ///
    /// A second call does not compile:
    ///
    /// ```compile_fail,E0382
    /// use xynthex_core::BookClockSetter;
    /// use xynthex_driver::scheduler::*;
    ///
    /// fn twice<C: ControlEvent, A, D, H, M, T, W, I, O>(
    ///     d: Dispatcher<C, A, D>, h: &mut H, m: &mut M, t: &mut T,
    ///     c: &mut BookClockSetter, w: &mut W,
    /// ) where
    ///     H: Hooks<C, A, D, O, Input = I>, M: CoreMachine<I, Output = O>,
    ///     T: InputTape<I, O>, O: CoreOutput, W: ClockMode,
    /// {
    ///     let _ = d.run(h, m, t, c, w);
    ///     let _ = d.run(h, m, t, c, w);
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// [`RunError`] if the tape fails or the book clock refuses to move;
    /// the tape is then not sealed.
    pub fn run<H, M, T, W, I, O>(
        self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
    ) -> Result<RunResults, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: ClockMode,
    {
        self.run_loop(
            hooks,
            core,
            tape,
            clock,
            mode,
            None::<(&mut NoIngress, fn(&mut W) -> _, fn(&mut W) -> _)>,
            &mut (),
        )
    }

    /// As [`Self::run`], sending the hub its notices after each input and
    /// at the seal (`docs/design/gateway.md` 6.1; [`super::hub`]).
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    pub fn run_with_hub<H, M, T, W, I, O, B>(
        self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
        hub: &mut B,
    ) -> Result<RunResults, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: ClockMode,
        B: HubSink<O>,
    {
        self.run_loop(
            hooks,
            core,
            tape,
            clock,
            mode,
            None::<(&mut NoIngress, fn(&mut W) -> _, fn(&mut W) -> _)>,
            hub,
        )
    }

    /// As [`Self::run`], draining `ingress` at the top of each iteration,
    /// before the peek (CORE 2.3; `docs/design/gateway.md` 4.2). The mode
    /// must give `t_now` ([`IngressClock`]): admission never falls back to
    /// the watermark floor silently. An empty event queue waits for a push
    /// instead of completing; only a stop ends the run. At every end, a
    /// tape failure included, the ingress is sealed: later pushes are
    /// refused and what will never be taped is listed.
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    pub fn run_with_ingress<H, M, T, W, I, O, P>(
        self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
        ingress: &mut P,
    ) -> Result<RunResults, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: IngressClock,
        P: IngressPort<C, A, D>,
    {
        self.run_with_ingress_and_hub(hooks, core, tape, clock, mode, ingress, &mut ())
    }

    /// As [`Self::run_with_ingress`], sending the hub its notices: for an
    /// input from ingress `Dispatched { trace, seq }` first, then
    /// `Committed`, and `Sealed` after the seal (gateway.md 6.1).
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    #[expect(clippy::too_many_arguments, reason = "the loop's collaborators")]
    pub fn run_with_ingress_and_hub<H, M, T, W, I, O, P, B>(
        self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
        ingress: &mut P,
        hub: &mut B,
    ) -> Result<RunResults, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: IngressClock,
        P: IngressPort<C, A, D>,
        B: HubSink<O>,
    {
        let now: fn(&mut W) -> (SimTime, WallNanos) = W::t_now;
        let idle: fn(&mut W) -> Wait = W::wait_ingress;
        self.run_loop(
            hooks,
            core,
            tape,
            clock,
            mode,
            Some((ingress, now, idle)),
            hub,
        )
    }

    #[expect(
        clippy::type_complexity,
        reason = "the ingress, with the two mode functions it needs, as one optional argument"
    )]
    #[expect(clippy::too_many_arguments, reason = "the loop's collaborators")]
    fn run_loop<H, M, T, W, I, O, P, B>(
        mut self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
        mut ingress: Option<(
            &mut P,
            fn(&mut W) -> (SimTime, WallNanos),
            fn(&mut W) -> Wait,
        )>,
        hub: &mut B,
    ) -> Result<RunResults, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: ClockMode,
        P: IngressPort<C, A, D>,
        B: HubSink<O>,
    {
        mode.start();
        loop {
            if let Some((port, now, _)) = ingress.as_mut() {
                let now = *now;
                if let Err(error) = port.drain(&mut self.queue, &mut || now(mode)) {
                    let end = self.abort(AbortCause::Schedule(error));
                    return self.seal(tape, mode, ingress.map(|(p, ..)| p), end, hub);
                }
            }
            let Some(next) = self.queue.peek_key() else {
                if let Some((_, _, idle)) = ingress.as_ref() {
                    match idle(mode) {
                        Wait::IngressArrived => continue,
                        Wait::Aborted => {
                            return Err(self.aborted(ingress.map(|(p, ..)| p)));
                        }
                        Wait::Reached => {}
                    }
                }
                let end = RunEnd::Completed {
                    last_seq: self.last_seq,
                };
                return self.seal(tape, mode, ingress.map(|(p, ..)| p), end, hub);
            };
            match mode.wait_until(next.t) {
                // Admit it first: it may sort before `next` (CORE 2.3).
                Wait::IngressArrived => continue,
                Wait::Aborted => return Err(self.aborted(ingress.map(|(p, ..)| p))),
                Wait::Reached => {}
            }
            let Some(dispatch) = self.queue.pop() else {
                continue;
            };
            let ended = match dispatch {
                Dispatch::Core { key, event } => {
                    let trace = ingress.as_ref().and_then(|(p, ..)| p.trace(&event));
                    let before = self.last_seq;
                    let ended =
                        self.dispatch_core(hooks, core, tape, clock, mode, key, event, trace, hub);
                    // Taped and applied exactly when `last_seq` moved to it.
                    if let (Some(trace), Some((port, now, _))) = (trace, ingress.as_mut())
                        && self.last_seq != before
                    {
                        // One wall read per dispatched ingress item, for
                        // `diag/` only (gateway.md 10).
                        let wall = now(mode).1;
                        port.dispatched(trace, self.last_seq, wall);
                    }
                    match ended {
                        Ok(ended) => ended,
                        Err(error) => {
                            if let Some((port, ..)) = ingress {
                                port.seal();
                            }
                            return Err(error);
                        }
                    }
                }
                Dispatch::Agent { key, delivery } => self.dispatch_agent(hooks, key, delivery, hub),
            };
            // The driver status of a new lag sample, as a non-taped notice
            // (gateway.md 3.3; XM4-16).
            let ended = match mode.take_status() {
                Some(status) if ended.is_none() && hub.status(&status).is_err() => {
                    Some(self.abort(AbortCause::HubGone))
                }
                _ => ended,
            };
            if let Some(end) = ended {
                return self.seal(tape, mode, ingress.map(|(p, ..)| p), end, hub);
            }
        }
    }

    /// The end at an abort: ingress sealed, the tape left unsealed.
    fn aborted<P: IngressPort<C, A, D>, E>(&self, port: Option<&mut P>) -> RunError<E> {
        if let Some(port) = port {
            port.seal();
        }
        RunError::Aborted {
            last_seq: self.last_seq,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the loop's collaborators, passed through as `run` receives them"
    )]
    pub(crate) fn dispatch_core<H, M, T, W, I, O, B>(
        &mut self,
        hooks: &mut H,
        core: &mut M,
        tape: &mut T,
        clock: &mut BookClockSetter,
        mode: &mut W,
        key: OrderKey,
        event: CoreEvent<C, A>,
        trace: Option<super::ingress::Trace>,
        hub: &mut B,
    ) -> Result<Option<RunEnd>, RunError<T::Error>>
    where
        H: Hooks<C, A, D, O, Input = I>,
        M: CoreMachine<I, Output = O>,
        T: InputTape<I, O>,
        O: CoreOutput,
        W: ClockMode,
        B: HubSink<O>,
    {
        let Some(seq) = self.last_seq.checked_add(1) else {
            return Ok(Some(self.abort(AbortCause::SeqExhausted)));
        };
        let is_stop = matches!(&event, CoreEvent::Control(control) if control.is_stop());
        let by_operator =
            matches!(&event, CoreEvent::Control(control) if control.is_operator_stop());
        let speed = match &event {
            CoreEvent::Control(control) => control.speed_change(),
            _ => None,
        };
        let input = hooks.assemble(key, event);
        let outputs = match step_core(core, tape, clock, seq, key, &input) {
            Ok(outputs) => outputs,
            Err(StepError::Clock(error)) => return Err(RunError::Clock(error)),
            Err(StepError::AppendInput(error)) => {
                return Err(RunError::Tape {
                    seq,
                    stage: TapeStage::AppendInput,
                    error,
                });
            }
            Err(StepError::AppendOutputs(error)) => {
                self.last_seq = seq;
                return Err(RunError::Tape {
                    seq,
                    stage: TapeStage::AppendOutputs,
                    error,
                });
            }
        };
        self.last_seq = seq;
        self.last_t = Some(key.t);
        // Taped and applied: the hub hears of it now (gateway.md 6.1).
        let told = trace
            .map_or(Ok(()), |trace| hub.dispatched(trace, seq))
            .and_then(|()| hub.committed(seq, key.t, &outputs));
        // A fatal input ends the run as fatal, whether or not the hub heard
        // of it (review R2): the core's end is the one recorded.
        if outputs.iter().any(CoreOutput::is_fatal) {
            return Ok(Some(RunEnd::Fatal { seq }));
        }
        if told.is_err() {
            return Ok(Some(self.abort(AbortCause::HubGone)));
        }
        // CORE 4.3: re-anchor after the change is taped and applied.
        if let Some(k) = speed {
            mode.on_speed_change(k);
        }
        if is_stop {
            return Ok(Some(RunEnd::Stopped { seq, by_operator }));
        }
        let mut route = RouteCx {
            queue: &mut self.queue,
            now: key.t,
            seq,
        };
        if let Err(error) = hooks.route(&mut route, key, &outputs) {
            return Ok(Some(self.abort(AbortCause::Schedule(error))));
        }
        let mut calendar = CalendarCx {
            queue: &mut self.queue,
            now: key.t,
        };
        if let Err(error) = hooks.on_dispatched(&mut calendar, key) {
            return Ok(Some(self.abort(AbortCause::Schedule(error))));
        }
        Ok(None)
    }

    pub(crate) fn dispatch_agent<H, O, B>(
        &mut self,
        hooks: &mut H,
        key: OrderKey,
        delivery: D,
        hub: &mut B,
    ) -> Option<RunEnd>
    where
        H: Hooks<C, A, D, O>,
        B: HubSink<O>,
    {
        let count = match self.class4 {
            Some(Class4Count { t, count }) if t == key.t => count.saturating_add(1),
            _ => 1,
        };
        self.class4 = Some(Class4Count { t: key.t, count });
        let limit = self.limits.class4_per_instant.get();
        if count > limit {
            return Some(self.abort(AbortCause::Class4Limit { t: key.t, limit }));
        }
        if let Some((feed, seq)) = hooks.release_of(&delivery)
            && hub.released(feed, seq, key.t).is_err()
        {
            return Some(self.abort(AbortCause::HubGone));
        }
        let mut cx = AgentCx {
            queue: &mut self.queue,
            now: key.t,
        };
        match hooks.on_delivery(&mut cx, key, delivery) {
            Ok(()) => None,
            Err(error) => Some(self.abort(AbortCause::Schedule(error))),
        }
    }

    pub(crate) const fn abort(&self, cause: AbortCause) -> RunEnd {
        RunEnd::Aborted {
            last_seq: self.last_seq,
            cause,
        }
    }

    pub(crate) fn seal<E, I, O, T, W, P, B>(
        &self,
        tape: &mut T,
        mode: &mut W,
        ingress: Option<&mut P>,
        end: RunEnd,
        hub: &mut B,
    ) -> Result<RunResults, RunError<E>>
    where
        T: InputTape<I, O, Error = E>,
        W: ClockMode,
        P: IngressPort<C, A, D>,
        B: HubSink<O>,
    {
        mode.on_seal();
        if let Some(port) = ingress {
            port.seal();
        }
        let results = RunResults {
            end,
            last_seq: self.last_seq,
            final_t: self.last_t,
        };
        tape.seal(&results).map_err(|error| RunError::Tape {
            seq: self.last_seq,
            stage: TapeStage::Seal,
            error,
        })?;
        // The run is over: a hub gone now changes nothing.
        // The last status, of the lag sample taken at the seal, goes before
        // the seal notice (XM4-16).
        if let Some(status) = mode.take_status() {
            let _ = hub.status(&status);
        }
        let _ = hub.sealed(&results);
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::SimBookClock;

    struct Go;
    impl ControlEvent for Go {
        fn is_stop(&self) -> bool {
            false
        }
    }
    struct Out;
    impl CoreOutput for Out {
        fn is_fatal(&self) -> bool {
            false
        }
    }
    #[derive(Default)]
    struct Core {
        applied: u32,
    }
    impl CoreMachine<()> for Core {
        type Output = Out;
        fn apply(&mut self, _seq: u64, _t: SimTime, _input: &()) -> Vec<Out> {
            self.applied += 1;
            Vec::new()
        }
    }
    #[derive(Default)]
    struct Tape {
        inputs: Vec<u64>,
        sealed: Option<RunResults>,
    }
    impl InputTape<(), Out> for Tape {
        type Error = ();
        fn append_input(&mut self, seq: u64, _key: OrderKey, _input: &()) -> Result<(), ()> {
            self.inputs.push(seq);
            Ok(())
        }
        fn append_outputs(&mut self, _seq: u64, _outputs: &[Out]) -> Result<(), ()> {
            Ok(())
        }
        fn seal(&mut self, results: &RunResults) -> Result<(), ()> {
            self.sealed = Some(*results);
            Ok(())
        }
    }
    struct Nop;
    impl<O> Hooks<Go, (), (), O> for Nop {
        type Input = ();
        fn assemble(&mut self, _key: OrderKey, _event: CoreEvent<Go, ()>) {}
        fn route(
            &mut self,
            _cx: &mut RouteCx<'_, Go, (), ()>,
            _key: OrderKey,
            _outputs: &[O],
        ) -> Result<(), ScheduleError> {
            Ok(())
        }
        fn on_dispatched(
            &mut self,
            _cx: &mut CalendarCx<'_, Go, (), ()>,
            _key: OrderKey,
        ) -> Result<(), ScheduleError> {
            Ok(())
        }
        fn on_delivery(
            &mut self,
            _cx: &mut AgentCx<'_, Go, (), ()>,
            _key: OrderKey,
            _delivery: (),
        ) -> Result<(), ScheduleError> {
            Ok(())
        }
    }

    #[test]
    fn a_fatal_input_ends_fatal_even_when_the_hub_is_gone() {
        use super::super::hub::{HubGone, HubSink};
        use super::super::ingress::Trace;
        struct Fatal(bool);
        impl CoreOutput for Fatal {
            fn is_fatal(&self) -> bool {
                self.0
            }
        }
        #[derive(Default)]
        struct FatalCore(u32);
        impl CoreMachine<()> for FatalCore {
            type Output = Fatal;
            fn apply(&mut self, _seq: u64, _t: SimTime, _input: &()) -> Vec<Fatal> {
                self.0 += 1;
                vec![Fatal(self.0 == 2)]
            }
        }
        #[derive(Default)]
        struct FatalTape(Option<RunResults>);
        impl InputTape<(), Fatal> for FatalTape {
            type Error = ();
            fn append_input(&mut self, _seq: u64, _key: OrderKey, _input: &()) -> Result<(), ()> {
                Ok(())
            }
            fn append_outputs(&mut self, _seq: u64, _outputs: &[Fatal]) -> Result<(), ()> {
                Ok(())
            }
            fn seal(&mut self, results: &RunResults) -> Result<(), ()> {
                self.0 = Some(*results);
                Ok(())
            }
        }
        /// A hub that hears the first input, then is gone.
        struct Fails(u32);
        impl HubSink<Fatal> for Fails {
            fn dispatched(&mut self, _trace: Trace, _seq: u64) -> Result<(), HubGone> {
                Ok(())
            }
            fn committed(
                &mut self,
                _seq: u64,
                _t: SimTime,
                _outputs: &[Fatal],
            ) -> Result<(), HubGone> {
                self.0 += 1;
                if self.0 >= 2 { Err(HubGone) } else { Ok(()) }
            }
            fn sealed(&mut self, _results: &RunResults) -> Result<(), HubGone> {
                Err(HubGone)
            }
        }
        let run = |hub: &mut Fails| {
            let mut queue = EventQueue::new();
            for t in 1..=3 {
                queue.push_arrival(SimTime(t), ()).unwrap();
            }
            let limits = Limits {
                class4_per_instant: NonZeroU64::MIN,
            };
            let (_clock, mut setter) = SimBookClock::pair();
            let (mut core, mut tape) = (FatalCore::default(), FatalTape::default());
            Dispatcher::<Go, (), ()>::new(queue, limits)
                .run_with_hub(&mut Nop, &mut core, &mut tape, &mut setter, &mut Afap, hub)
                .unwrap()
        };
        // Input 2 is fatal and its notice fails: the end is the core's.
        assert_eq!(run(&mut Fails(0)).end, RunEnd::Fatal { seq: 2 });
        // A hub gone at input 1 (not fatal): the run ends there.
        assert_eq!(
            run(&mut Fails(1)).end,
            RunEnd::Aborted {
                last_seq: 1,
                cause: AbortCause::HubGone
            }
        );
    }

    #[test]
    fn an_exhausted_seq_aborts_before_the_input_is_taped() {
        let mut queue = EventQueue::new();
        queue.push_arrival(SimTime(1), ()).unwrap();
        queue.push_arrival(SimTime(2), ()).unwrap();
        let limits = Limits {
            class4_per_instant: NonZeroU64::MIN,
        };
        let mut d = Dispatcher::<Go, (), ()>::new(queue, limits);
        d.last_seq = u64::MAX - 1;
        assert_eq!(d.last_seq(), u64::MAX - 1);
        let (clock, mut setter) = SimBookClock::pair();
        let (mut core, mut tape) = (Core::default(), Tape::default());
        let results = d
            .run(&mut Nop, &mut core, &mut tape, &mut setter, &mut Afap)
            .unwrap();
        assert_eq!(
            results,
            RunResults {
                end: RunEnd::Aborted {
                    last_seq: u64::MAX,
                    cause: AbortCause::SeqExhausted
                },
                last_seq: u64::MAX,
                final_t: Some(SimTime(1)),
            }
        );
        // The first input took the last seq; the second was never taped,
        // applied or clocked.
        assert_eq!(tape.inputs, [u64::MAX]);
        assert_eq!(core.applied, 1);
        assert_eq!(tape.sealed, Some(results));
        assert_eq!(clock.millis(), 0);
    }
}
