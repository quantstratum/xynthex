//! Paced real time (CORE 4.3; `docs/design/gateway.md` section 3).
//!
//! [`Paced`] is the [`ClockMode`] that dispatches each event when an
//! injected [`WallSource`] reaches the event's wall instant under the
//! pacing map
//!
//! ```text
//! wall(t) = w0 + (t - t0) / k        t_now(w) = t0 + (w - w0) * k
//! ```
//!
//! with the speed factor `k` ([`Speed`]) and the anchor `(w0, t0)`. Both
//! directions are computed in integers from the mantissa and scale of `k`:
//! `wall(t)` rounds up (so `t_now(wall(t)) >= t`) and `t_now` rounds down
//! and is never below `t0`.
//!
//! What the pacing component never does: change the order key, skip an
//! event, or write a wall reading anywhere but [`PacedDiag`]. When the core
//! falls behind, `wait_until` returns at once and the event runs in key
//! order, so a paced run without ingress gives the AFAP tape (gateway.md
//! 3.3, invariants I2 and I11).
//!
//! A speed change is a class 0 control input ([`ControlEvent::speed_change`]).
//! After it is taped and applied, the dispatcher calls
//! [`ClockMode::on_speed_change`], and `Paced` reads the wall source once,
//! `w_d`, and re-anchors at `(w_d, t_now_old(w_d))` before taking the new
//! `k`: the map is continuous at the reading where it changes (I10), also
//! under lag.
//!
//! [`ControlEvent::speed_change`]: super::run::ControlEvent::speed_change

use super::run::{ClockMode, IngressClock, Wait};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use xynthex_types::{Decimal, SimTime};

/// A wall reading: nanoseconds of a monotonic counter with an arbitrary
/// origin. It never enters a record or a hash.
pub type WallNanos = u64;

/// Nanoseconds of wall time in one wall second.
const WALL_SECOND: WallNanos = 1_000_000_000;

/// The decimal places a speed factor may have.
pub const SPEED_MAX_SCALE: u32 = 6;

/// A speed factor `k`: a [`Decimal`] with at most 6 decimal places in
/// `[0.001, 1_000_000]` (CORE 4.3). There is no `k = 0`: an operator who
/// wants to stop time stops the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Speed {
    value: Decimal,
    /// `k = mantissa / 10^scale`, normalised, `mantissa > 0`.
    mantissa: u128,
    scale: u32,
}

/// Why a speed factor was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SpeedError {
    /// Below 0.001 or above 1 000 000 (zero and negative values included).
    #[error("speed factor {0} is outside [0.001, 1000000]")]
    OutOfRange(Decimal),
    /// More than 6 decimal places.
    #[error("speed factor {0} has more than 6 decimal places")]
    TooPrecise(Decimal),
}

impl Speed {
    /// The smallest factor, 0.001.
    pub const MIN: Decimal = Decimal::from_parts(1, 0, 0, false, 3);
    /// The largest factor, 1 000 000.
    pub const MAX: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 0);

    /// Validates `k`.
    ///
    /// # Errors
    ///
    /// [`SpeedError`] for a value outside the range or with more than 6
    /// decimal places.
    pub fn new(k: Decimal) -> Result<Self, SpeedError> {
        if k < Self::MIN || k > Self::MAX {
            return Err(SpeedError::OutOfRange(k));
        }
        let value = k.normalize();
        if value.scale() > SPEED_MAX_SCALE {
            return Err(SpeedError::TooPrecise(k));
        }
        let mantissa = u128::try_from(value.mantissa()).map_err(|_| SpeedError::OutOfRange(k))?;
        Ok(Self {
            value,
            mantissa,
            scale: value.scale(),
        })
    }

    /// The factor, normalised.
    #[must_use]
    pub const fn value(&self) -> Decimal {
        self.value
    }

    /// `10^scale`.
    fn denominator(self) -> u128 {
        10u128.pow(self.scale)
    }
}

/// An injected monotonic wall clock (gateway.md 3.1): the driver's only
/// wall clock reader. Production uses [`SystemWall`]; tests use
/// [`ScriptedWall`].
pub trait WallSource {
    /// One reading.
    fn now(&mut self) -> WallNanos;

    /// Blocks until a reading reaches `deadline` or `signal` reports a push,
    /// whichever comes first, and says which. With no signal, only the
    /// deadline wakes it.
    fn sleep_until(&mut self, deadline: WallNanos, signal: Option<&PushSignal>) -> Woke;

    /// Blocks until `signal` is raised, with no deadline: a run with an
    /// ingress queue and nothing scheduled waits here (CORE 2.3). The
    /// default waits on the signal in real time, for every source: a
    /// scripted wall is not moved by it.
    fn wait_push(&mut self, signal: &PushSignal) {
        while !signal.wait_for(Duration::from_secs(1)) {}
    }
}

/// What ended a [`WallSource::sleep_until`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woke {
    /// The deadline was reached.
    Deadline,
    /// A push was signalled first.
    Push,
}

/// The wake-up an ingress producer raises after a push (gateway.md 3.2).
///
/// This slice has no ingress queue (XM4-06): the signal is the part of it
/// the pacing component waits on, so `wait_until` can return
/// [`Wait::IngressArrived`]. A raised signal stays raised until the pacing
/// component takes it, so a push between two waits is never lost.
#[derive(Debug, Clone, Default)]
pub struct PushSignal {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl PushSignal {
    /// A signal not raised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Raises the signal: called by a producer after each push.
    pub fn raise(&self) {
        let (flag, wake) = &*self.inner;
        *flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        wake.notify_all();
    }

    /// Lowers the signal and returns whether it was raised.
    pub fn take(&self) -> bool {
        let (flag, _) = &*self.inner;
        std::mem::take(&mut *flag.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Whether the signal is raised, without lowering it.
    #[must_use]
    pub fn is_raised(&self) -> bool {
        let (flag, _) = &*self.inner;
        *flag.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until the signal is raised or `timeout` passes; true if it was
    /// raised. Does not lower it.
    fn wait_for(&self, timeout: Duration) -> bool {
        let (flag, wake) = &*self.inner;
        let guard = flag.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) = wake
            .wait_timeout_while(guard, timeout, |raised| !*raised)
            .unwrap_or_else(PoisonError::into_inner);
        *guard
    }
}

/// The abort of a paced run (XM4-16): the composition root
/// raises it to end a run unsealed, and the paced mode obeys it at every
/// wait, returning [`Wait::Aborted`]; the loop then ends without sealing the
/// tape. Raising it wakes a wait at once through the push signal.
#[derive(Debug, Clone)]
pub struct PacedAbort {
    flag: Arc<AtomicBool>,
    signal: PushSignal,
}

impl PacedAbort {
    /// An abort, not raised, that wakes waits on `signal`.
    #[must_use]
    pub fn new(signal: PushSignal) -> Self {
        Self {
            flag: Arc::default(),
            signal,
        }
    }

    /// Raises the abort and wakes the paced wait.
    pub fn abort(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.signal.raise();
    }

    /// Whether the abort was raised.
    #[must_use]
    pub fn is_raised(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// The production wall source: [`Instant`], in nanoseconds since the source
/// was created.
#[derive(Debug, Clone, Copy)]
pub struct SystemWall {
    origin: Instant,
}

impl SystemWall {
    /// A source whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemWall {
    fn default() -> Self {
        Self::new()
    }
}

impl WallSource for SystemWall {
    fn now(&mut self) -> WallNanos {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(WallNanos::MAX)
    }

    fn sleep_until(&mut self, deadline: WallNanos, signal: Option<&PushSignal>) -> Woke {
        loop {
            let now = self.now();
            if now >= deadline {
                return Woke::Deadline;
            }
            let left = Duration::from_nanos(deadline - now);
            match signal {
                Some(signal) => {
                    if signal.wait_for(left) {
                        return Woke::Push;
                    }
                }
                None => std::thread::sleep(left),
            }
        }
    }
}

/// A scripted wall source for tests and deterministic runs: its reading
/// changes only when the script sets it ([`WallScript`]), never per read.
/// Sleeping on it is the one other change: a sleep that is not woken by a
/// push moves the reading to the deadline at once, as a real sleep would
/// have, so a scripted run takes no real time.
#[derive(Debug, Clone, Default)]
pub struct ScriptedWall {
    reading: Arc<AtomicU64>,
}

/// The handle a test uses to set a [`ScriptedWall`].
#[derive(Debug, Clone)]
pub struct WallScript {
    reading: Arc<AtomicU64>,
}

impl ScriptedWall {
    /// A source reading `start`, and its script.
    #[must_use]
    pub fn new(start: WallNanos) -> (Self, WallScript) {
        let reading = Arc::new(AtomicU64::new(start));
        (
            Self {
                reading: Arc::clone(&reading),
            },
            WallScript { reading },
        )
    }
}

impl WallScript {
    /// The current reading.
    #[must_use]
    pub fn get(&self) -> WallNanos {
        self.reading.load(Ordering::SeqCst)
    }

    /// Sets the reading. A monotonic source never goes back, so a value
    /// below the current one is ignored.
    pub fn set(&self, w: WallNanos) {
        self.reading.fetch_max(w, Ordering::SeqCst);
    }

    /// Moves the reading forward by `d`, saturating.
    pub fn advance(&self, d: WallNanos) {
        let mut w = self.get();
        while let Err(seen) = self.reading.compare_exchange(
            w,
            w.saturating_add(d),
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            w = seen;
        }
    }
}

impl WallSource for ScriptedWall {
    fn now(&mut self) -> WallNanos {
        self.reading.load(Ordering::SeqCst)
    }

    fn sleep_until(&mut self, deadline: WallNanos, signal: Option<&PushSignal>) -> Woke {
        if self.now() >= deadline {
            return Woke::Deadline;
        }
        if signal.is_some_and(PushSignal::is_raised) {
            return Woke::Push;
        }
        self.reading.fetch_max(deadline, Ordering::SeqCst);
        Woke::Deadline
    }
}

/// One lag sample (gateway.md 3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LagSample {
    /// The wall reading the sample was taken at.
    pub wall: WallNanos,
    /// The lag of the last dispatched event, in wall nanoseconds.
    pub current: WallNanos,
    /// The largest lag since the previous sample.
    pub max: WallNanos,
    /// Events dispatched late since the run started.
    pub late: u64,
}

/// The driver's status for the hub (gateway.md 3.3; XM4-16): the values
/// of a lag sample and the current speed, as a non-taped notice so the
/// frontend shows wall lag apart from simulated time. Not a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverStatus {
    /// The lag sample.
    pub lag: LagSample,
    /// The speed factor `k` when it was taken.
    pub k: Speed,
}

/// A line of the pacing component in `diag/driver.jsonl` (gateway.md
/// section 10). Nothing here enters a record or a hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacedLine {
    /// An anchor: at start and at each speed change.
    Anchor {
        /// The wall reading.
        w0: WallNanos,
        /// The simulated time it maps to.
        t0: SimTime,
        /// The speed factor from here on.
        k: Decimal,
    },
    /// A lag sample, at most once per wall second and at the seal.
    Lag(LagSample),
    /// `wall(t)` overflowed and was saturated: the run waits for ingress
    /// only.
    Overflow {
        /// The event time.
        t: SimTime,
    },
}

/// Where the pacing component writes its `diag/` lines. The XM4-08 diag
/// writer implements it; [`JsonLines`] writes them as JSON lines.
pub trait PacedDiag {
    /// Writes one line. A failing `diag/` never stops the run.
    fn line(&mut self, line: PacedLine);
}

/// No `diag/` output.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoDiag;

impl PacedDiag for NoDiag {
    fn line(&mut self, _line: PacedLine) {}
}

/// Writes each line as one JSON object per line, for
/// `diag/driver.jsonl`. Write errors are counted, not raised.
#[derive(Debug)]
pub struct JsonLines<W> {
    out: W,
    errors: u64,
}

impl<W: io::Write> JsonLines<W> {
    /// A writer over `out`.
    pub const fn new(out: W) -> Self {
        Self { out, errors: 0 }
    }

    /// The writes that failed.
    #[must_use]
    pub const fn errors(&self) -> u64 {
        self.errors
    }

    /// The writer.
    pub const fn get_ref(&self) -> &W {
        &self.out
    }

    /// The writer, by value.
    pub fn into_inner(self) -> W {
        self.out
    }
}

impl<W: io::Write> PacedDiag for JsonLines<W> {
    fn line(&mut self, line: PacedLine) {
        self.write_line(&paced_text(line));
    }
}

/// The JSON text of a pacing line in `diag/driver.jsonl`.
#[must_use]
pub fn paced_text(line: PacedLine) -> String {
    {
        match line {
            PacedLine::Anchor { w0, t0, k } => {
                format!(
                    "{{\"kind\":\"anchor\",\"w0\":{w0},\"t0\":\"{}\",\"k\":\"{k}\"}}",
                    t0.0
                )
            }
            PacedLine::Lag(s) => format!(
                "{{\"kind\":\"lag\",\"wall\":{},\"current\":{},\"max\":{},\"late\":{}}}",
                s.wall, s.current, s.max, s.late
            ),
            PacedLine::Overflow { t } => {
                format!(
                    "{{\"kind\":\"warning\",\"what\":\"wall_overflow\",\"t\":\"{}\"}}",
                    t.0
                )
            }
        }
    }
}

impl<W: io::Write> JsonLines<W> {
    /// Writes one line and flushes; a failure is counted.
    pub(crate) fn write_line(&mut self, text: &str) {
        if writeln!(self.out, "{text}")
            .and_then(|()| self.out.flush())
            .is_err()
        {
            self.errors = self.errors.saturating_add(1);
        }
    }
}

/// A test aid: a clock mode that moves a scripted wall forward by `cost`
/// before each wait of `inner`, as if dispatching the previous event took
/// that long. The script sets the wall; no read changes it. It is how the
/// tests make a run lag.
#[doc(hidden)]
#[derive(Debug)]
pub struct Slowed<M> {
    /// The mode it wraps.
    pub inner: M,
    /// The script of the wall `inner` reads.
    pub script: WallScript,
    /// Wall nanoseconds added before each wait.
    pub cost: WallNanos,
}

impl<M: ClockMode> ClockMode for Slowed<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.script.advance(self.cost);
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
    fn take_status(&mut self) -> Option<DriverStatus> {
        self.inner.take_status()
    }
}

/// The lag meter (gateway.md 3.3).
#[derive(Debug, Clone, Copy, Default)]
struct Lag {
    current: WallNanos,
    max: WallNanos,
    late: u64,
    last_sample: Option<WallNanos>,
}

/// Paced real time (CORE 4.3).
#[derive(Debug)]
pub struct Paced<W, G = NoDiag> {
    wall: W,
    k: Speed,
    /// The run start instant, the first `t0`.
    start: SimTime,
    /// `(w0, t0)`, `None` until the run starts.
    anchor: Option<(WallNanos, SimTime)>,
    signal: Option<PushSignal>,
    /// The composition root's abort, obeyed at every wait.
    abort: Option<PacedAbort>,
    /// An `IngressArrived` was returned for the pending event after its
    /// deadline had passed: the next wait returns `Reached` (gateway.md
    /// 3.2). Cleared on every `Reached`.
    yielded: bool,
    /// The overflow warning was written: it is written once per run.
    overflow_warned: bool,
    lag: Lag,
    diag: G,
    /// The status of the last lag sample, until the loop takes it.
    status: Option<DriverStatus>,
    /// Told once when the run starts, just before its first drain (the
    /// composition root's "taking inputs" signal, XM4-16).
    started: Option<std::sync::mpsc::Sender<()>>,
}

impl<W: WallSource> Paced<W> {
    /// A paced mode at `k` over `wall`, with no ingress signal and no
    /// `diag/`. `start` is the run start instant: the first anchor is
    /// `(wall reading, start)`, taken when the run starts.
    #[must_use]
    pub const fn new(wall: W, k: Speed, start: SimTime) -> Self {
        Self::with_diag(wall, k, start, NoDiag)
    }
}

impl<W: WallSource, G: PacedDiag> Paced<W, G> {
    /// As [`Paced::new`], writing its `diag/` lines to `diag`.
    #[must_use]
    pub const fn with_diag(wall: W, k: Speed, start: SimTime, diag: G) -> Self {
        Self {
            wall,
            k,
            start,
            anchor: None,
            signal: None,
            abort: None,
            yielded: false,
            overflow_warned: false,
            lag: Lag {
                current: 0,
                max: 0,
                late: 0,
                last_sample: None,
            },
            diag,
            status: None,
            started: None,
        }
    }

    /// Sends `started` one `()` when the run starts, just before the
    /// driver's first ingress drain (XM4-16): from then on a pushed input
    /// is taken without waiting for the run's setup. It is dropped unsent
    /// if the run never starts.
    #[must_use]
    pub fn with_started(mut self, started: std::sync::mpsc::Sender<()>) -> Self {
        self.started = Some(started);
        self
    }

    /// Wakes the wait on `signal` as well as on the wall deadline: the
    /// ingress queue of XM4-06 raises it after each push.
    #[must_use]
    pub fn with_signal(mut self, signal: PushSignal) -> Self {
        self.signal = Some(signal);
        self
    }

    /// Obeys `abort` at every wait (XM4-16): once it is raised, every wait
    /// returns [`Wait::Aborted`]. Its signal should be the ingress signal
    /// given to [`Self::with_signal`], so raising it wakes a wait at once.
    #[must_use]
    pub fn with_abort(mut self, abort: PacedAbort) -> Self {
        self.abort = Some(abort);
        self
    }

    fn aborted(&self) -> bool {
        self.abort.as_ref().is_some_and(PacedAbort::is_raised)
    }

    /// The speed factor.
    #[must_use]
    pub const fn speed(&self) -> Speed {
        self.k
    }

    /// The anchor `(w0, t0)`, `None` before the run starts.
    #[must_use]
    pub const fn anchor(&self) -> Option<(WallNanos, SimTime)> {
        self.anchor
    }

    /// The `diag/` sink.
    pub const fn diag(&self) -> &G {
        &self.diag
    }

    /// The last measured lag and the count of late events.
    #[must_use]
    pub const fn lag(&self) -> (WallNanos, u64) {
        (self.lag.current, self.lag.late)
    }

    /// Takes the first anchor if the run has not started yet.
    fn ensure_anchor(&mut self) -> (WallNanos, SimTime) {
        if let Some(anchor) = self.anchor {
            return anchor;
        }
        let anchor = (self.wall.now(), self.start);
        self.set_anchor(anchor);
        anchor
    }

    fn set_anchor(&mut self, (w0, t0): (WallNanos, SimTime)) {
        self.anchor = Some((w0, t0));
        self.diag.line(PacedLine::Anchor {
            w0,
            t0,
            k: self.k.value,
        });
    }

    /// `wall(t)` under the current map, rounded up; `None` on overflow.
    /// Before the run starts, the first anchor is taken.
    pub fn wall_of(&mut self, t: SimTime) -> Option<WallNanos> {
        let anchor = self.ensure_anchor();
        wall_at(anchor, self.k, t)
    }

    /// `t_now` at wall reading `w` under the current map, rounded down and
    /// never below `t0`.
    pub fn t_now_at(&mut self, w: WallNanos) -> SimTime {
        let anchor = self.ensure_anchor();
        t_now_at(anchor, self.k, w)
    }

    /// Reads the wall source once and returns `t_now` there: the admission
    /// clock of XM4-06 (CORE 7.3).
    pub fn t_now(&mut self) -> SimTime {
        let anchor = self.ensure_anchor();
        let w = self.wall.now();
        t_now_at(anchor, self.k, w)
    }

    /// Records the lag of an event dispatched at reading `w`. It counts as
    /// late only when its deadline had already passed on entry (`late`) and
    /// the lag is positive: an event
    /// reached after a completed sleep is on time, whatever the sleep
    /// overshot by (a real clock always overshoots a little).
    fn measure(&mut self, w: WallNanos, target: WallNanos, late: bool) {
        let lag = w.saturating_sub(target);
        self.lag.current = lag;
        self.lag.max = self.lag.max.max(lag);
        if late && lag > 0 {
            self.lag.late = self.lag.late.saturating_add(1);
        }
        let due = self
            .lag
            .last_sample
            .is_none_or(|last| w.saturating_sub(last) >= WALL_SECOND);
        if due {
            self.sample(w);
        }
    }

    fn sample(&mut self, w: WallNanos) {
        let sample = LagSample {
            wall: w,
            current: self.lag.current,
            max: self.lag.max,
            late: self.lag.late,
        };
        self.diag.line(PacedLine::Lag(sample));
        self.status = Some(DriverStatus {
            lag: sample,
            k: self.k,
        });
        self.lag.max = 0;
        self.lag.last_sample = Some(w);
    }
}

/// `wall(t) = w0 + ceil((t - t0) * 10^s / m)`; below `t0`,
/// `w0 - floor((t0 - t) * 10^s / m)`, saturating at 0. `None` on overflow.
fn wall_at((w0, t0): (WallNanos, SimTime), k: Speed, t: SimTime) -> Option<WallNanos> {
    let den = k.denominator();
    if t >= t0 {
        let num = u128::from(t.0 - t0.0).checked_mul(den)?;
        let offset = num.div_ceil(k.mantissa);
        let offset = u64::try_from(offset).ok()?;
        w0.checked_add(offset)
    } else {
        let num = u128::from(t0.0 - t.0) * den;
        let offset = u64::try_from(num / k.mantissa).unwrap_or(u64::MAX);
        Some(w0.saturating_sub(offset))
    }
}

/// `t_now(w) = t0 + floor((w - w0) * m / 10^s)`, never below `t0`,
/// saturating at the largest time.
fn t_now_at((w0, t0): (WallNanos, SimTime), k: Speed, w: WallNanos) -> SimTime {
    let elapsed = u128::from(w.saturating_sub(w0));
    let advance = elapsed
        .checked_mul(k.mantissa)
        .map_or(u128::MAX, |n| n / k.denominator());
    let advance = u64::try_from(advance).unwrap_or(u64::MAX);
    SimTime(t0.0.saturating_add(advance))
}

impl<W: WallSource, G: PacedDiag> ClockMode for Paced<W, G> {
    fn start(&mut self) {
        let _ = self.ensure_anchor();
        if let Some(started) = self.started.take() {
            let _ = started.send(());
        }
    }

    fn wait_until(&mut self, t: SimTime) -> Wait {
        if self.aborted() {
            return Wait::Aborted;
        }
        let anchor = self.ensure_anchor();
        let target = wall_at(anchor, self.k, t);
        if target.is_none() && !self.overflow_warned {
            self.overflow_warned = true;
            self.diag.line(PacedLine::Overflow { t });
        }
        let target = target.unwrap_or(WallNanos::MAX);
        let w = self.wall.now();
        let passed = w >= target;
        // Signal first, so an admitted item may sort before the event; but
        // once the deadline has passed, at most one `IngressArrived` per
        // event, so producers pushing in a tight loop cannot stall it
        // (gateway.md 3.2).
        let may_yield = !(passed && self.yielded);
        if may_yield && self.signal.as_ref().is_some_and(PushSignal::take) {
            self.yielded = passed;
            return Wait::IngressArrived;
        }
        if passed {
            // Lag: dispatched at once, in key order (gateway.md 3.3).
            self.yielded = false;
            self.measure(w, target, true);
            return Wait::Reached;
        }
        match self.wall.sleep_until(target, self.signal.as_ref()) {
            Woke::Push if self.aborted() => Wait::Aborted,
            Woke::Push => {
                if let Some(signal) = &self.signal {
                    let _ = signal.take();
                }
                Wait::IngressArrived
            }
            Woke::Deadline => {
                self.yielded = false;
                let w = self.wall.now();
                self.measure(w, target, false);
                Wait::Reached
            }
        }
    }

    fn on_speed_change(&mut self, k: Speed) {
        let anchor = self.ensure_anchor();
        let w_d = self.wall.now();
        let t0 = t_now_at(anchor, self.k, w_d);
        self.k = k;
        self.set_anchor((w_d, t0));
    }

    fn on_seal(&mut self) {
        let w = self.wall.now();
        self.sample(w);
    }

    fn take_status(&mut self) -> Option<DriverStatus> {
        self.status.take()
    }
}

impl<W: WallSource, G: PacedDiag> IngressClock for Paced<W, G> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        let anchor = self.ensure_anchor();
        let w = self.wall.now();
        (t_now_at(anchor, self.k, w), w)
    }

    /// Waits on the push signal; with no signal no push can come, and the
    /// run completes.
    fn wait_ingress(&mut self) -> Wait {
        if self.aborted() {
            return Wait::Aborted;
        }
        let Some(signal) = self.signal.clone() else {
            return Wait::Reached;
        };
        if !signal.is_raised() {
            self.wall.wait_push(&signal);
        }
        let _ = signal.take();
        if self.aborted() {
            return Wait::Aborted;
        }
        Wait::IngressArrived
    }
}

impl<M: IngressClock> IngressClock for Slowed<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(mantissa: i64, scale: u32) -> Speed {
        Speed::new(Decimal::new(mantissa, scale)).unwrap()
    }

    #[test]
    fn the_range_and_precision_of_k() {
        assert!(Speed::new(Decimal::new(1, 3)).is_ok());
        assert!(Speed::new(Decimal::new(1_000_000, 0)).is_ok());
        assert!(Speed::new(Decimal::new(1_500_000, 6)).is_ok());
        // Trailing zeros are not decimal places.
        assert!(Speed::new(Decimal::new(15_000_000, 7)).is_ok());
        for bad in [
            Decimal::ZERO,
            Decimal::new(-1, 0),
            Decimal::new(9, 4),
            Decimal::new(1_000_001, 0),
        ] {
            assert_eq!(Speed::new(bad), Err(SpeedError::OutOfRange(bad)));
        }
        let fine = Decimal::new(10_000_001, 7);
        assert_eq!(Speed::new(fine), Err(SpeedError::TooPrecise(fine)));
    }

    #[test]
    fn the_map_rounds_wall_up_and_t_now_down() {
        let anchor = (100, SimTime(1_000));
        let three = k(3, 0);
        // 10 ns of simulated time at k = 3 is 3.33 wall ns: 4.
        assert_eq!(wall_at(anchor, three, SimTime(1_010)), Some(104));
        assert_eq!(t_now_at(anchor, three, 104), SimTime(1_012));
        assert_eq!(t_now_at(anchor, three, 50), SimTime(1_000));
        // Before t0 (after a re-anchor under lag): already passed.
        assert_eq!(wall_at(anchor, three, SimTime(970)), Some(90));
        let slow = k(1, 3);
        assert_eq!(wall_at(anchor, slow, SimTime(1_001)), Some(1_100));
        assert_eq!(wall_at(anchor, slow, SimTime(u64::MAX)), None);
        assert_eq!(
            t_now_at(anchor, k(1_000_000, 0), u64::MAX),
            SimTime(u64::MAX)
        );
    }
}
