//! XM4-06 acceptance on the driver (`docs/design/gateway.md` 4, 8.1 and
//! 11): admission at `t_adm`, the drain before the peek, the watermark as
//! `t_last`, operator items ahead of the backlog, I1, I3, I4, I7, I20, the
//! speed change counterexample, the closed queue, the producer
//! rules, real producer threads, and replay of the recorded tape.
//!
//! The session items here are a stand-in ([`Sess`]): the session records
//! are XM4-07a's.

use proptest::prelude::*;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;
use xynthex_core::SimBookClock;
use xynthex_driver::scheduler::{
    AdmissionLine, Admitted, Afap, AgentCx, ArrivalFromIngress, BadLimits, CalendarCx, ClockMode,
    ControlEvent, CoreEvent, CoreMachine, CoreOutput, Dispatcher, EventQueue, FromIngress, Ingress,
    IngressClock, IngressDiag, IngressHandles, IngressItem, IngressKind, IngressLimits,
    IngressLine, InputTape, Limits, OperatorHandle, OrderKey, Paced, Position, Producer, PushError,
    RouteCx, RunEnd, RunResults, ScheduleError, ScriptedWall, SessionAdmitted, SessionHandle,
    SessionItem, SessionKind, Slowed, Speed, SystemWall, Trace, Wait, WallNanos, WallScript,
};
use xynthex_types::{AccountId, Decimal, SessionId, SimDuration, SimTime};

const MS: u64 = 1_000_000;

fn ms(n: u64) -> SimTime {
    SimTime(n * MS)
}

/// The stand-in session item: an open, a numbered command, a close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sess {
    Open,
    Cmd(u32),
    Close,
}

impl SessionItem for Sess {
    fn kind(&self) -> SessionKind {
        match self {
            Self::Open => SessionKind::Open,
            Self::Cmd(_) => SessionKind::Command,
            Self::Close => SessionKind::Close,
        }
    }
}

/// Class 0 payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    /// The scheduled end of the run.
    End,
    Ingress(Admitted<Sess>),
}

impl ControlEvent for Ctl {
    fn is_stop(&self) -> bool {
        matches!(
            self,
            Self::End
                | Self::Ingress(Admitted {
                    item: IngressItem {
                        kind: IngressKind::Stop,
                        ..
                    },
                    ..
                })
        )
    }
    fn speed_change(&self) -> Option<Speed> {
        match self {
            Self::Ingress(a) => match a.item.kind {
                IngressKind::SpeedChange(k) => Some(k),
                _ => None,
            },
            Self::End => None,
        }
    }
}

impl FromIngress<Sess> for Ctl {
    fn from_ingress(admitted: Admitted<Sess>) -> Self {
        Self::Ingress(admitted)
    }
    fn ingress_trace(&self) -> Option<Trace> {
        match self {
            Self::Ingress(a) => Some(a.item.trace),
            Self::End => None,
        }
    }
}

/// Class 3 payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Arr(SessionAdmitted<Sess>);

impl ArrivalFromIngress<Sess> for Arr {
    fn from_session(admitted: SessionAdmitted<Sess>) -> Self {
        Self(admitted)
    }
    fn ingress_trace(&self) -> Option<Trace> {
        Some(self.0.trace)
    }
}

/// Class 4: a timer chain, `left` more ticks every `every` ns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tick {
    left: u32,
    every: u64,
}

/// What the core sees: the key, and for ingress items the producer and the
/// request (the trace is dropped, as a real assembler does).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum In {
    End,
    Fundamental,
    Item {
        from: Producer,
        kind: IngressKind<Sess>,
        t_adm: SimTime,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Input {
    key: OrderKey,
    input: In,
}

struct Out;
impl CoreOutput for Out {
    fn is_fatal(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct Core {
    applied: Vec<(u64, Input)>,
}
impl CoreMachine<Input> for Core {
    type Output = Out;
    fn apply(&mut self, seq: u64, _t: SimTime, input: &Input) -> Vec<Out> {
        self.applied.push((seq, *input));
        Vec::new()
    }
}

#[derive(Default)]
struct Tape {
    inputs: Vec<(u64, OrderKey, Input)>,
    sealed: Option<RunResults>,
}
impl InputTape<Input, Out> for Tape {
    type Error = ();
    fn append_input(&mut self, seq: u64, key: OrderKey, input: &Input) -> Result<(), ()> {
        self.inputs.push((seq, key, *input));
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

/// The hooks: a fundamental step every `every` ns until `until`, and the
/// timer chains.
struct Hooks {
    every: u64,
    until: SimTime,
    delivered: Vec<OrderKey>,
}

impl xynthex_driver::scheduler::Hooks<Ctl, Arr, Tick, Out> for Hooks {
    type Input = Input;
    fn assemble(&mut self, key: OrderKey, event: CoreEvent<Ctl, Arr>) -> Input {
        let input = match event {
            CoreEvent::Control(Ctl::End) => In::End,
            CoreEvent::Control(Ctl::Ingress(a)) => In::Item {
                from: a.item.from,
                kind: a.item.kind,
                t_adm: a.t_adm,
            },
            CoreEvent::Arrival(Arr(a)) => In::Item {
                from: a.from,
                kind: IngressKind::Session(a.session),
                t_adm: a.t_adm,
            },
            CoreEvent::Fundamental | CoreEvent::System(_) => In::Fundamental,
        };
        Input { key, input }
    }
    fn route(
        &mut self,
        _cx: &mut RouteCx<'_, Ctl, Arr, Tick>,
        _key: OrderKey,
        _outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn on_dispatched(
        &mut self,
        cx: &mut CalendarCx<'_, Ctl, Arr, Tick>,
        key: OrderKey,
    ) -> Result<(), ScheduleError> {
        if key.class == 1 {
            let next = SimTime(key.t.0 + self.every);
            if next < self.until {
                cx.reserve_fundamental(next)?;
            }
        }
        Ok(())
    }
    fn on_delivery(
        &mut self,
        cx: &mut AgentCx<'_, Ctl, Arr, Tick>,
        key: OrderKey,
        tick: Tick,
    ) -> Result<(), ScheduleError> {
        self.delivered.push(key);
        if tick.left > 0 {
            cx.push_timer(
                SimTime(cx.now().0 + tick.every),
                Tick {
                    left: tick.left - 1,
                    every: tick.every,
                },
            )?;
        }
        Ok(())
    }
}

/// Records every `diag/` line; shareable across threads.
#[derive(Default, Clone)]
struct Lines(Arc<Mutex<Vec<IngressLine>>>);
impl IngressDiag for Lines {
    fn line(&mut self, line: IngressLine) {
        self.0.lock().unwrap().push(line);
    }
}

impl Lines {
    fn get(&self) -> Vec<IngressLine> {
        self.0.lock().unwrap().clone()
    }
}

/// One push of a script.
#[derive(Debug, Clone, Copy)]
enum Push {
    /// Session `h` (1..) opens through a pending handle.
    Open(usize),
    /// Session `h` sends command `n`.
    Cmd(usize, u32),
    /// Session `h` closes.
    Close(usize),
    Speed(Decimal),
    Stop,
}

/// The producers of a bench: the operator and sessions 1.. with their
/// latencies.
struct Producers {
    factory: IngressHandles<Sess>,
    op: OperatorHandle<Sess>,
    sessions: Vec<SessionHandle<Sess>>,
    latencies: Vec<u64>,
    ok: Vec<Trace>,
    refused: usize,
}

impl Producers {
    fn new(ingress: &Ingress<Sess, Lines>, latencies: &[u64]) -> Self {
        let factory = ingress.handles();
        let sessions = latencies
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let n = u32::try_from(i).unwrap() + 1;
                factory.session(SessionId(n), AccountId(n), SimDuration(*l))
            })
            .collect();
        Self {
            op: factory.operator(),
            factory,
            sessions,
            latencies: latencies.to_vec(),
            ok: Vec::new(),
            refused: 0,
        }
    }

    fn push(&mut self, p: Push) {
        let result = match p {
            Push::Open(h) => {
                let account = AccountId(u32::try_from(h).unwrap());
                let pending = self
                    .factory
                    .pending(account, SimDuration(self.latencies[h - 1]));
                pending.open(Sess::Open).map_err(|(e, _)| e)
            }
            Push::Cmd(h, n) => self.sessions[h - 1].command(Sess::Cmd(n)),
            Push::Close(h) => self.sessions[h - 1].try_close(Sess::Close),
            Push::Speed(k) => self.op.try_speed_change(k),
            Push::Stop => self.op.try_stop(),
        };
        match result {
            Ok(trace) => self.ok.push(trace),
            Err(_) => self.refused += 1,
        }
    }
}

/// One scripted step: pushes made by producers, then the `t_now` the next
/// drain reads.
#[derive(Debug, Clone, Default)]
struct Step {
    pushes: Vec<Push>,
    t_now: Option<SimTime>,
}

/// A clock mode that plays a script: at each wait it makes the next step's
/// pushes and sets `t_now`; it returns `IngressArrived` when it pushed.
/// Single threaded and deterministic: the interleaving is the script's.
struct Script {
    steps: std::vec::IntoIter<Step>,
    producers: Producers,
    t_now: SimTime,
}

impl Script {
    fn play(&mut self) -> bool {
        let Some(step) = self.steps.next() else {
            return false;
        };
        if let Some(t) = step.t_now {
            self.t_now = t;
        }
        let any = !step.pushes.is_empty();
        for p in step.pushes {
            self.producers.push(p);
        }
        any
    }
}

impl ClockMode for Script {
    fn wait_until(&mut self, _t: SimTime) -> Wait {
        if self.play() {
            Wait::IngressArrived
        } else {
            Wait::Reached
        }
    }
}

impl IngressClock for Script {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        (self.t_now, 0)
    }
    fn wait_ingress(&mut self) -> Wait {
        if self.play() {
            Wait::IngressArrived
        } else {
            Wait::Reached
        }
    }
}

fn limits() -> Limits {
    Limits {
        class4_per_instant: NonZeroU64::new(10_000).unwrap(),
    }
}

/// The result of one bench run.
struct Run {
    results: RunResults,
    tape: Vec<(u64, OrderKey, Input)>,
    lines: Vec<IngressLine>,
    ok: Vec<Trace>,
    refused: usize,
}

/// The bench queue: a fundamental step every 10 ms below 200 ms, an end at
/// 300 ms, and an optional timer chain.
fn bench_queue(timers: Option<Tick>) -> EventQueue<Ctl, Arr, Tick> {
    let mut queue = EventQueue::new();
    queue.reserve_fundamental(ms(0)).unwrap();
    queue.push_control(ms(300), Ctl::End).unwrap();
    if let Some(tick) = timers {
        queue.push_delivery(ms(0), tick).unwrap();
    }
    queue
}

fn hooks() -> Hooks {
    Hooks {
        every: 10 * MS,
        until: ms(200),
        delivered: Vec::new(),
    }
}

fn run_script_with(
    limits_: IngressLimits,
    latencies: &[u64],
    steps: Vec<Step>,
    timers: Option<Tick>,
) -> Run {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(limits_, ms(0), lines.clone());
    let mut mode = Script {
        steps: steps.into_iter(),
        producers: Producers::new(&ingress, latencies),
        t_now: SimTime(0),
    };
    let mut hooks = hooks();
    let (_clock, mut setter) = SimBookClock::pair();
    let (mut core, mut tape) = (Core::default(), Tape::default());
    let results = Dispatcher::new(bench_queue(timers), limits())
        .run_with_ingress(
            &mut hooks,
            &mut core,
            &mut tape,
            &mut setter,
            &mut mode,
            &mut ingress,
        )
        .unwrap();
    assert_eq!(tape.sealed, Some(results));
    assert!(ingress.is_closed());
    Run {
        results,
        tape: tape.inputs,
        lines: lines.get(),
        ok: mode.producers.ok,
        refused: mode.producers.refused,
    }
}

fn run_script(latencies: &[u64], steps: Vec<Step>, timers: Option<Tick>) -> Run {
    run_script_with(IngressLimits::default(), latencies, steps, timers)
}

fn admissions(lines: &[IngressLine]) -> Vec<AdmissionLine> {
    lines
        .iter()
        .filter_map(|l| match l {
            IngressLine::Admission(a) => Some(*a),
            _ => None,
        })
        .collect()
}

fn traces_of(lines: &[IngressLine], f: fn(&IngressLine) -> Option<Trace>) -> Vec<Trace> {
    let mut v: Vec<Trace> = lines.iter().filter_map(f).collect();
    v.sort_unstable();
    v
}

fn dispatched(lines: &[IngressLine]) -> Vec<Trace> {
    traces_of(lines, |l| match l {
        IngressLine::Dispatch { trace, .. } => Some(*trace),
        _ => None,
    })
}

fn undispatched(lines: &[IngressLine]) -> Vec<Trace> {
    traces_of(lines, |l| match l {
        IngressLine::Undispatched { trace, .. } => Some(*trace),
        _ => None,
    })
}

fn unadmitted(lines: &[IngressLine]) -> Vec<Trace> {
    traces_of(lines, |l| match l {
        IngressLine::Unadmitted { trace } => Some(*trace),
        _ => None,
    })
}

/// I20 and no loss: every accepted push is exactly one of dispatched
/// (taped and applied), admitted and undispatched, or never admitted; and
/// the taped ingress items are exactly the dispatched ones.
fn check_partition(ok: &[Trace], lines: &[IngressLine], tape: &[(u64, OrderKey, Input)]) {
    let (d, u, n) = (dispatched(lines), undispatched(lines), unadmitted(lines));
    let mut all: Vec<Trace> = d.iter().chain(&u).chain(&n).copied().collect();
    all.sort_unstable();
    let mut ok = ok.to_vec();
    ok.sort_unstable();
    assert_eq!(all, ok, "an accepted push was lost or listed twice");
    assert_eq!(items(tape).len(), d.len());
}

fn items(tape: &[(u64, OrderKey, Input)]) -> Vec<(OrderKey, Producer, IngressKind<Sess>, SimTime)> {
    tape.iter()
        .filter_map(|(_, key, i)| match i.input {
            In::Item { from, kind, t_adm } => Some((*key, from, kind, t_adm)),
            _ => None,
        })
        .collect()
}

fn session_of(from: Producer) -> Option<u32> {
    match from {
        Producer::Session { session, .. } => Some(session.0),
        _ => None,
    }
}

/// I1: taped keys never decrease, and every admission is at or above the
/// watermark plus 1 ns. I3: session `t_adm` never decreases in admission
/// (queue) order. I4: per session, the taped commands keep their push order
/// and its close is its last taped input. Every taped item was dispatched
/// at or after its admission time.
fn check_i1_i3_i4(tape: &[(u64, OrderKey, Input)], lines: &[IngressLine]) {
    let positions: Vec<_> = tape.iter().map(|(_, k, _)| k.position()).collect();
    assert!(
        positions.windows(2).all(|w| w[0] <= w[1]),
        "I1: keys decrease"
    );
    let seqs: Vec<u64> = tape.iter().map(|(s, ..)| *s).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    let adm = admissions(lines);
    assert!(
        adm.iter().all(|a| a.t_adm >= a.floor),
        "I1: below the watermark"
    );
    let session: Vec<SimTime> = adm
        .iter()
        .filter(|a| a.from != Producer::Operator)
        .map(|a| a.t_adm)
        .collect();
    assert!(session.windows(2).all(|w| w[0] <= w[1]), "I3: {session:?}");
    let mut per: BTreeMap<u32, Vec<Sess>> = BTreeMap::new();
    for (key, from, kind, t_adm) in items(tape) {
        // gateway.md 4.2 step 4: a command or close is class 3 at exactly
        // t_adm + L of its producer; an open, a speed change or a stop is
        // class 0 at exactly t_adm.
        let latency = match from {
            Producer::Session { latency, .. } | Producer::PendingSession { latency, .. } => {
                latency.0
            }
            Producer::Operator => 0,
        };
        match kind {
            IngressKind::Session(Sess::Cmd(_) | Sess::Close) => {
                assert_eq!(
                    (key.class, key.t),
                    (3, SimTime(t_adm.0 + latency)),
                    "{kind:?}"
                );
            }
            _ => assert_eq!((key.class, key.t), (0, t_adm), "{kind:?}"),
        }
        if let (Some(s), IngressKind::Session(item)) = (session_of(from), kind) {
            per.entry(s).or_default().push(item);
        }
    }
    for (s, items) in &per {
        let numbers: Vec<u32> = items
            .iter()
            .filter_map(|i| match i {
                Sess::Cmd(n) => Some(*n),
                _ => None,
            })
            .collect();
        assert!(
            numbers.windows(2).all(|w| w[0] < w[1]),
            "I4: session {s} {numbers:?}"
        );
        if let Some(at) = items.iter().position(|i| *i == Sess::Close) {
            assert_eq!(
                at,
                items.len() - 1,
                "I4: session {s} after its close: {items:?}"
            );
        }
    }
}

/// An item admitted with `t_adm` below the key the loop had peeked is
/// dispatched before it (CORE 17 item 10); the drain runs before the peek.
#[test]
fn an_item_admitted_below_the_peeked_key_is_dispatched_first() {
    let steps = vec![
        Step::default(),
        Step {
            pushes: vec![Push::Cmd(1, 1)],
            t_now: Some(ms(3)),
        },
    ];
    let run = run_script(&[0], steps, None);
    let order: Vec<SimTime> = run.tape.iter().map(|(_, k, _)| k.t).collect();
    assert_eq!(&order[..3], &[ms(0), ms(3), ms(10)]);
    let it = items(&run.tape);
    assert_eq!(it.len(), 1);
    assert_eq!((it[0].0.class, it[0].3), (3, ms(3)));
}

/// `t_last` is the queue watermark: after a class 4 dispatch at a later `t`
/// than the last taped input, an item admitted with `t_now` below it sorts
/// at the watermark plus 1 ns, not at the last taped input plus 1 ns (which
/// would sort below the watermark and be refused as backwards).
#[test]
fn t_last_is_the_watermark_after_a_later_class_4_dispatch() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let mut mode = PushAt {
        at: ms(300),
        session: Producers::new(&ingress, &[0]).sessions.remove(0),
        done: false,
    };
    let mut hooks = hooks();
    let tick = Tick {
        left: 25,
        every: 10 * MS,
    };
    let (_clock, mut setter) = SimBookClock::pair();
    let (mut core, mut tape) = (Core::default(), Tape::default());
    Dispatcher::new(bench_queue(Some(tick)), limits())
        .run_with_ingress(
            &mut hooks,
            &mut core,
            &mut tape,
            &mut setter,
            &mut mode,
            &mut ingress,
        )
        .unwrap();
    assert_eq!(hooks.delivered.last().unwrap().t, ms(250));
    let it = items(&tape.inputs);
    assert_eq!(it.len(), 1);
    let (key, .., t_adm) = it[0];
    assert_eq!(
        (key.t, t_adm),
        (SimTime(250 * MS + 1), SimTime(250 * MS + 1))
    );
    let before = &tape.inputs[tape.inputs.len() - 3];
    assert_eq!(before.1.t, ms(190), "the last taped input before it");
    assert_eq!(admissions(&lines.get())[0].t_now, SimTime(0));
}

/// Issue #7: under lag (`t_now` past the queue's next event) a session item
/// is admitted just before that event, not at `t_now` behind the whole
/// backlog, so it is the next input dispatched; on time (`t_now` before the
/// next event) it is admitted at `t_now`, as before. The admission is taped,
/// so replay gives the same order.
#[test]
fn under_lag_a_session_item_is_admitted_before_the_backlog() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0]);
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    for i in 1..=20 {
        queue.push_control(ms(10 * i), Ctl::End).unwrap();
    }
    // Lagging: the wall maps to 250 ms, the next event is due at 10 ms.
    p.sessions[0].command(Sess::Cmd(1)).unwrap();
    ingress.drain(&mut queue, || (ms(250), 0)).unwrap();
    let a = admissions(&lines.get());
    assert_eq!(a[0].t_now, ms(250), "diag keeps the clock's t_now");
    assert_eq!(a[0].t_adm, SimTime(10 * MS - 1));
    let next = queue.peek_key().unwrap();
    assert_eq!((next.t, next.class), (SimTime(10 * MS - 1), 3));
    // The session floor still holds: a later item never sorts earlier.
    p.sessions[0].command(Sess::Cmd(2)).unwrap();
    ingress.drain(&mut queue, || (ms(1), 0)).unwrap();
    assert_eq!(admissions(&lines.get())[1].t_adm, SimTime(10 * MS - 1));
    // On time: the next event is after t_now, which is the admission.
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0]);
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    queue.push_control(ms(10), Ctl::End).unwrap();
    p.sessions[0].command(Sess::Cmd(1)).unwrap();
    ingress.drain(&mut queue, || (ms(5), 0)).unwrap();
    assert_eq!(admissions(&lines.get())[0].t_adm, ms(5));
}

/// One command of session 1 drained at `t_now` against a queue with an
/// `End` at each of `events` (after `pops` pops); its admission line.
fn admit_one(events: &[SimTime], pops: usize, t_now: SimTime, latency: u64) -> AdmissionLine {
    admit_one_with_queue(events, pops, t_now, latency).0
}

/// [`admit_one`] with the queue after the drain.
fn admit_one_with_queue(
    events: &[SimTime],
    pops: usize,
    t_now: SimTime,
    latency: u64,
) -> (AdmissionLine, EventQueue<Ctl, Arr, Tick>) {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), SimTime(0), lines.clone());
    let p = Producers::new(&ingress, &[latency]);
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    for t in events {
        queue.push_control(*t, Ctl::End).unwrap();
    }
    for _ in 0..pops {
        let _ = queue.pop();
    }
    p.sessions[0].command(Sess::Cmd(1)).unwrap();
    ingress.drain(&mut queue, || (t_now, 0)).unwrap();
    (admissions(&lines.get())[0], queue)
}

/// The clamp's boundaries (XM8-BE1, review D7): at `t_now == t_head` no
/// clamp; one nanosecond past it the clamp; the floor wins when the head
/// is at the watermark's `t`; `t_head = 0` saturates; and a class 3 item
/// with `L > 0` lands `L` after its admission, behind the head.
#[test]
fn the_clamp_at_its_boundaries() {
    let a = admit_one(&[ms(10)], 0, ms(10), 0);
    assert_eq!(
        (a.t_head, a.t_adm),
        (Some(ms(10)), ms(10)),
        "t_now == t_head"
    );
    let a = admit_one(&[ms(10)], 0, SimTime(10 * MS + 1), 0);
    assert_eq!(a.t_adm, SimTime(10 * MS - 1), "t_now = t_head + 1 ns");
    // Two events at 10 ms, one popped: the watermark is at 10 ms and so is
    // the head; the floor, 10 ms + 1 ns, wins over the clamp.
    let a = admit_one(&[ms(10), ms(10)], 1, ms(250), 0);
    assert_eq!(
        (a.floor, a.t_adm),
        (SimTime(10 * MS + 1), SimTime(10 * MS + 1))
    );
    // A head at 0: `t_head - 1 ns` saturates at 0, the run start floor.
    let a = admit_one(&[SimTime(0)], 0, SimTime(5), 0);
    assert_eq!((a.t_head, a.t_adm), (Some(SimTime(0)), SimTime(0)));
    // An empty queue: no clamp.
    let a = admit_one(&[], 0, ms(7), 0);
    assert_eq!((a.t_head, a.t_adm), (None, ms(7)));
    // L = 3 ms under lag: admitted just before the head, arriving 3 ms
    // later, behind the head as the latency requires.
    let (a, mut queue) = admit_one_with_queue(&[ms(10)], 0, ms(250), 3 * MS);
    assert_eq!(
        (a.t_adm, a.latency),
        (SimTime(10 * MS - 1), SimDuration(3 * MS))
    );
    assert_eq!(queue.peek_key().unwrap().t, ms(10), "the head first");
    let _ = queue.pop();
    let arrival = queue.peek_key().unwrap();
    assert_eq!((arrival.t, arrival.class), (SimTime(13 * MS - 1), 3));
}

/// Under lag with the head just past the floor, an open and a stop in one
/// drain are both admitted at the floor in class 0, and dispatched in push
/// order (review D7).
#[test]
fn under_lag_an_open_and_a_stop_tie_at_the_floor_in_push_order() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), SimTime(0), lines.clone());
    let mut p = Producers::new(&ingress, &[0]);
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    queue.push_control(ms(10), Ctl::End).unwrap();
    queue.push_control(SimTime(10 * MS + 1), Ctl::End).unwrap();
    let _ = queue.pop();
    p.push(Push::Open(1));
    p.push(Push::Stop);
    assert_eq!(p.ok.len(), 2);
    ingress.drain(&mut queue, || (ms(250), 0)).unwrap();
    let a = admissions(&lines.get());
    let floor = SimTime(10 * MS + 1);
    assert!(a.iter().all(|a| a.t_adm == floor), "{a:?}");
    let mut order = Vec::new();
    while let Some(d) = queue.pop() {
        if let xynthex_driver::scheduler::Dispatch::Core {
            key,
            event: xynthex_driver::scheduler::CoreEvent::Control(c),
        } = d
            && let Some(trace) = <Ctl as FromIngress<Sess>>::ingress_trace(&c)
        {
            assert_eq!((key.t, key.class), (floor, 0));
            order.push(trace);
        }
    }
    assert_eq!(order, p.ok, "push order");
}

/// Issue #7 through the loop: commands pushed while the run is far behind
/// (`t_now` 250 ms with the backlog at 10 ms steps) are each dispatched as
/// the next input after their admission, and the invariants hold.
#[test]
fn under_lag_commands_are_dispatched_next() {
    let steps = vec![
        Step::default(),
        Step {
            pushes: vec![Push::Cmd(1, 1)],
            t_now: Some(ms(250)),
        },
        Step::default(),
        Step::default(),
        Step {
            pushes: vec![Push::Cmd(1, 2)],
            t_now: Some(ms(260)),
        },
    ];
    let run = run_script(&[0], steps, None);
    check_i1_i3_i4(&run.tape, &run.lines);
    let it = items(&run.tape);
    assert_eq!(it.len(), 2);
    for (key, _, _, t_adm) in &it {
        assert!(key.t < ms(250), "behind the backlog: {key:?}");
        assert_eq!(key.t, *t_adm);
        // The input before it in the tape is the last one popped before
        // the drain: nothing of the backlog sorts between.
        let at = run.tape.iter().position(|(_, k, _)| k == key).unwrap();
        assert!(run.tape[at - 1].1.t < key.t);
        assert!(run.tape[at + 1].1.t > key.t);
    }
}

/// Pushes one command when the loop first waits for `at`; `t_now` is 0.
struct PushAt {
    at: SimTime,
    session: SessionHandle<Sess>,
    done: bool,
}

impl ClockMode for PushAt {
    fn wait_until(&mut self, t: SimTime) -> Wait {
        if t == self.at && !self.done {
            self.done = true;
            self.session.command(Sess::Cmd(1)).unwrap();
            return Wait::IngressArrived;
        }
        Wait::Reached
    }
}

impl IngressClock for PushAt {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        (SimTime(0), 0)
    }
    fn wait_ingress(&mut self) -> Wait {
        Wait::Reached
    }
}

/// Before the first pop, `t_adm` is at least the run start.
#[test]
fn t_adm_before_the_first_pop_is_at_least_the_run_start() {
    let lines = Lines::default();
    let start = ms(500);
    let mut ingress = Ingress::with_diag(IngressLimits::default(), start, lines.clone());
    let p = Producers::new(&ingress, &[0]);
    p.sessions[0].command(Sess::Cmd(1)).unwrap();
    p.op.stop().unwrap();
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    // A t_now below the start, as a fresh pacing map could give.
    ingress.drain(&mut queue, || (ms(1), 0)).unwrap();
    let t: Vec<SimTime> = admissions(&lines.get()).iter().map(|a| a.t_adm).collect();
    assert_eq!(t, [start, start]);
}

/// A drain pops at most the items present when it starts; one pushed later
/// waits for the next drain. A drain with nothing queued reads no `t_now`.
#[test]
fn a_drain_pops_at_most_the_items_present_at_its_start() {
    let mut ingress: Ingress<Sess, Lines> =
        Ingress::with_diag(IngressLimits::default(), ms(0), Lines::default());
    let s = Producers::new(&ingress, &[0]).sessions.remove(0);
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    let reads = std::cell::Cell::new(0);
    let now = || {
        reads.set(reads.get() + 1);
        (ms(0), 0)
    };
    assert_eq!(ingress.drain(&mut queue, now).unwrap(), 0);
    assert_eq!(reads.get(), 0);
    for i in 0..3 {
        s.command(Sess::Cmd(i)).unwrap();
    }
    assert_eq!(ingress.drain(&mut queue, now).unwrap(), 3);
    assert_eq!(reads.get(), 1);
    s.command(Sess::Cmd(3)).unwrap();
    assert_eq!((queue.len(), ingress.queued()), (3, 1));
    assert_eq!(ingress.drain(&mut queue, now).unwrap(), 1);
}

/// Operator items are admitted at `t_last + 1 ns`, ahead of a lagging
/// backlog, and do not move the session floor; at the stop every admitted
/// item is either taped and applied or untaped and listed (I20).
#[test]
fn operator_items_go_ahead_of_the_backlog_and_i20_holds_at_the_stop() {
    let steps = vec![
        Step::default(),
        Step {
            pushes: vec![Push::Cmd(1, 1), Push::Cmd(2, 1)],
            t_now: Some(ms(250)),
        },
        Step::default(),
        Step {
            pushes: vec![
                Push::Speed(Decimal::new(5, 1)),
                Push::Cmd(1, 2),
                Push::Stop,
                Push::Cmd(2, 2),
            ],
            t_now: Some(ms(260)),
        },
    ];
    let run = run_script(&[0, 2 * MS], steps, None);
    let RunEnd::Stopped { seq, .. } = run.results.end else {
        panic!("{:?}", run.results.end);
    };
    let (last_seq, stop_key, stop) = run.tape.last().unwrap();
    assert_eq!(*last_seq, seq);
    assert!(matches!(
        stop.input,
        In::Item {
            kind: IngressKind::Stop,
            ..
        }
    ));
    // At the watermark plus 1 ns, far below `t_now` (250 ms). Since issue
    // #7 the session items are also admitted ahead of the backlog (just
    // before the next event), so the watermark may be one of them.
    assert!(
        admissions(&run.lines)
            .iter()
            .filter(|a| a.from == Producer::Operator)
            .all(|a| a.t_adm == a.floor)
    );
    assert!(stop_key.t < ms(250));
    let speed = &run.tape[run.tape.len() - 2];
    assert!(matches!(
        speed.2.input,
        In::Item {
            kind: IngressKind::SpeedChange(_),
            ..
        }
    ));
    assert_eq!(run.ok.len(), 6);
    // The speed change and the stop, and the first command of session 1,
    // admitted just before the backlog (issue #7) and dispatched before the
    // stop; the other three are admitted and never taped (I20).
    assert_eq!(
        (dispatched(&run.lines).len(), undispatched(&run.lines).len()),
        (3, 3)
    );
    check_partition(&run.ok, &run.lines, &run.tape);
}

/// I7 and the limits: a full queue refuses commands and opens at `C - R`
/// and lets closes and run control use the reserve; the in-flight count is
/// per session, shared by its handles, and released on dispatch; refused
/// items are never queued; the non-blocking reserved pushes refuse when the
/// reserve is full too; limits are validated.
#[test]
fn i7_the_reserve_and_the_in_flight_limit() {
    assert_eq!(IngressLimits::new(4, 4, 1), Err(BadLimits));
    assert_eq!(IngressLimits::new(4, 1, 0), Err(BadLimits));
    let limits = IngressLimits::new(7, 2, 3).unwrap();
    let mut ingress: Ingress<Sess, Lines> = Ingress::with_diag(limits, ms(0), Lines::default());
    let p = Producers::new(&ingress, &[0, 0]);
    let a = p.sessions[0].clone();
    let a2 = p
        .factory
        .session(SessionId(1), AccountId(1), SimDuration(0));
    for i in 0..2 {
        a.command(Sess::Cmd(i)).unwrap();
    }
    a2.command(Sess::Cmd(2)).unwrap();
    // F = 3 for session 1, across its two handles.
    assert_eq!(a2.command(Sess::Cmd(9)), Err(PushError::Full));
    assert_eq!(a.in_flight(), 3);
    p.sessions[1].command(Sess::Cmd(0)).unwrap();
    p.sessions[1].command(Sess::Cmd(1)).unwrap();
    // C - R = 5 items: commands and opens are refused.
    assert_eq!(p.sessions[1].command(Sess::Cmd(2)), Err(PushError::Full));
    let pending = p.factory.pending(AccountId(3), SimDuration(0));
    let (e, _pending) = pending.open(Sess::Open).unwrap_err();
    assert_eq!(e, PushError::Full);
    // Closes and run control take the reserve; then even it is full.
    p.sessions[1].close(Sess::Close).unwrap();
    p.op.stop().unwrap();
    assert_eq!(p.op.try_stop(), Err(PushError::Full));
    assert_eq!(p.op.try_speed_change(Decimal::ONE), Err(PushError::Full));
    assert!(matches!(
        p.op.speed_change(Decimal::ZERO),
        Err(PushError::Speed(_))
    ));
    assert_eq!(ingress.queued(), 7);
    // Dispatching releases the allowance of the session.
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    ingress.drain(&mut queue, || (ms(0), 0)).unwrap();
    let first = ingress.undispatched()[0].0;
    ingress.dispatched(first, 1, 0);
    assert_eq!(a2.in_flight(), 2);
    a2.command(Sess::Cmd(10)).unwrap();
}

/// M2, the producer rules of gateway.md 4.1 and 5.5, typed: the operator
/// handle has no session method, a pending handle pushes only its open and
/// is consumed by it, an open session pushes commands and one close and
/// nothing after; its handles share the closed state.
#[test]
fn the_producer_rules_are_enforced_by_the_handles() {
    let ingress: Ingress<Sess, Lines> =
        Ingress::with_diag(IngressLimits::default(), ms(0), Lines::default());
    let p = Producers::new(&ingress, &[0]);
    let pending = p.factory.pending(AccountId(9), SimDuration(0));
    let (e, pending) = pending.open(Sess::Cmd(1)).unwrap_err();
    assert_eq!(e, PushError::Producer);
    pending.open(Sess::Open).unwrap();
    let s = p.sessions[0].clone();
    let other = p
        .factory
        .session(SessionId(1), AccountId(1), SimDuration(0));
    assert_eq!(s.command(Sess::Open), Err(PushError::Producer));
    assert_eq!(s.command(Sess::Close), Err(PushError::Producer));
    assert_eq!(s.close(Sess::Cmd(1)), Err(PushError::Producer));
    s.command(Sess::Cmd(1)).unwrap();
    s.close(Sess::Close).unwrap();
    assert_eq!(s.command(Sess::Cmd(2)), Err(PushError::Producer));
    assert_eq!(other.command(Sess::Cmd(2)), Err(PushError::Producer));
    assert_eq!(other.close(Sess::Close), Err(PushError::Producer));
    assert_eq!(ingress.queued(), 3);
}

/// H1: the seal closes the queue. Later pushes are refused, a blocking
/// reserved push waiting on a full queue returns, and the items still
/// queued are listed as never admitted; dropping the driver side closes it
/// too.
#[test]
fn the_seal_closes_the_queue_and_lists_what_it_held() {
    let lines = Lines::default();
    let limits = IngressLimits::new(3, 1, 8).unwrap();
    let mut ingress = Ingress::with_diag(limits, ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0]);
    p.sessions[0].command(Sess::Cmd(1)).unwrap();
    p.sessions[0].command(Sess::Cmd(2)).unwrap();
    p.op.stop().unwrap();
    // The queue is full, reserve included: a blocking stop waits.
    let op = p.op.clone();
    let (tx, rx) = mpsc::channel();
    let waiter = thread::spawn(move || tx.send(op.stop()).unwrap());
    assert!(
        rx.recv_timeout(Duration::from_millis(50)).is_err(),
        "it should wait"
    );
    ingress.seal();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(30)).unwrap(),
        Err(PushError::Closed)
    );
    waiter.join().unwrap();
    assert_eq!(unadmitted(&lines.get()), [1, 2, 3]);
    assert_eq!(p.sessions[0].command(Sess::Cmd(3)), Err(PushError::Closed));
    assert_eq!(p.op.try_stop(), Err(PushError::Closed));
    let pending = p.factory.pending(AccountId(2), SimDuration(0));
    assert_eq!(pending.open(Sess::Open).unwrap_err().0, PushError::Closed);
    assert_eq!(p.sessions[0].close(Sess::Close), Err(PushError::Closed));
    // Dropping the driver side closes a queue that was never sealed.
    let other: Ingress<Sess, Lines> =
        Ingress::with_diag(IngressLimits::default(), ms(0), Lines::default());
    let op = other.handles().operator();
    drop(other);
    assert_eq!(op.stop(), Err(PushError::Closed));
}

/// H1: a drain that fails (time exhausted) keeps the rest of its batch as
/// never admitted, and the seal lists them.
#[test]
fn a_failed_drain_loses_nothing() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0]);
    for i in 0..3 {
        p.sessions[0].command(Sess::Cmd(i)).unwrap();
    }
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    queue
        .push_delivery(SimTime(u64::MAX), Tick { left: 0, every: 0 })
        .unwrap();
    let _ = queue.pop();
    assert!(ingress.drain(&mut queue, || (ms(0), 0)).is_err());
    assert_eq!(ingress.unadmitted(), [1, 2, 3]);
    ingress.seal();
    assert_eq!(unadmitted(&lines.get()), [1, 2, 3]);
}

/// H1 with threads: producers push in tight loops while the run is sealed.
/// Every push is admitted, listed or refused, never lost.
#[test]
fn producers_racing_the_seal_lose_nothing() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0, 0, 0]);
    let workers: Vec<_> = p
        .sessions
        .iter()
        .cloned()
        .map(|s| {
            thread::spawn(move || {
                let mut ok = Vec::new();
                for n in 0..100_000 {
                    match s.command(Sess::Cmd(n)) {
                        Ok(t) => ok.push(t),
                        Err(PushError::Closed) => return ok,
                        Err(_) => thread::yield_now(),
                    }
                }
                ok
            })
        })
        .collect();
    let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
    let mut drained = 0;
    while drained < 200 {
        drained += ingress.drain(&mut queue, || (ms(0), 0)).unwrap();
        for (trace, _) in ingress.undispatched() {
            ingress.dispatched(trace, 0, 0);
        }
    }
    ingress.seal();
    let mut ok: Vec<Trace> = workers
        .into_iter()
        .flat_map(|w| w.join().unwrap())
        .collect();
    ok.sort_unstable();
    let lines = lines.get();
    let mut all: Vec<Trace> = dispatched(&lines)
        .into_iter()
        .chain(undispatched(&lines))
        .chain(unadmitted(&lines))
        .collect();
    all.sort_unstable();
    assert_eq!(all, ok);
    assert!(drained >= 200);
}

/// The speed change counterexample: a speed change admitted while
/// the run lags, the scripted wall advanced before its dispatch, the speed
/// lowered (and, in the second case, raised), session items of both
/// sessions taped on both sides of it, each admitted at a `t_now` above the
/// watermark floor. With the re-anchor at the dispatch reading and the
/// `t_prev` floor, I1, I3 and I4 hold.
#[test]
fn b1_a_speed_change_under_lag_keeps_i3_and_i4() {
    for (k_old, k_new) in [(10, Decimal::new(1, 1)), (1, Decimal::from(50))] {
        let lines = Lines::default();
        let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
        let producers = Producers::new(&ingress, &[0, MS]);
        let (wall, script) = ScriptedWall::new(0);
        let paced = Paced::new(wall, Speed::new(Decimal::from(k_old)).unwrap(), ms(0))
            .with_signal(ingress.signal());
        let mut plan = Vec::new();
        for (n, call) in (3..60).step_by(4).enumerate() {
            let n = u32::try_from(n).unwrap();
            plan.push((call, vec![Push::Cmd(1, n), Push::Cmd(2, n)]));
        }
        plan.push((30, vec![Push::Speed(k_new)]));
        // Pushed when the run goes idle: the closes, then the stop.
        plan.push((usize::MAX - 1, vec![Push::Close(1), Push::Close(2)]));
        plan.push((usize::MAX, vec![Push::Stop]));
        // Each wait costs 15 ms of simulated time at k_old in wall time, the
        // fundamental steps are 10 ms apart: the run falls behind, mildly
        // before the change, so early items are taped before it.
        let mut mode = Pushing {
            inner: Slowed {
                inner: paced,
                script: script.clone(),
                cost: 15 * MS / k_old,
            },
            script,
            plan,
            jump_after: 31,
            jump: 500 * MS,
            producers,
            calls: 0,
        };
        // No scheduled end: once the steps stop at 2 s and the session
        // items are dispatched, the run idles and the operator stops it.
        let mut queue = EventQueue::new();
        queue.reserve_fundamental(ms(0)).unwrap();
        let mut hooks = Hooks {
            every: 10 * MS,
            until: ms(2_000),
            delivered: Vec::new(),
        };
        let (_clock, mut setter) = SimBookClock::pair();
        let (mut core, mut tape) = (Core::default(), Tape::default());
        let results = Dispatcher::new(queue, limits())
            .run_with_ingress(
                &mut hooks,
                &mut core,
                &mut tape,
                &mut setter,
                &mut mode,
                &mut ingress,
            )
            .unwrap();
        assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
        let lines = lines.get();
        check_i1_i3_i4(&tape.inputs, &lines);
        check_partition(&mode.producers.ok, &lines, &tape.inputs);
        // Session items are admitted at the pacing map's t_now, above the
        // floor, on both sides of the change.
        let change = tape
            .inputs
            .iter()
            .position(|(_, _, i)| {
                matches!(
                    i.input,
                    In::Item {
                        kind: IngressKind::SpeedChange(_),
                        ..
                    }
                )
            })
            .expect("the change is taped");
        for side in [&tape.inputs[..change], &tape.inputs[change..]] {
            for s in [1, 2] {
                assert!(
                    items(side)
                        .iter()
                        .any(|(_, from, ..)| session_of(*from) == Some(s)),
                    "session {s} on one side of the change"
                );
            }
        }
        let above = admissions(&lines)
            .iter()
            .filter(|a| a.from != Producer::Operator)
            .all(|a| a.t_now > a.floor);
        assert!(above, "a session item fell back to the floor");
        assert_eq!(mode.inner.inner.speed(), Speed::new(k_new).unwrap());
        assert!(mode.inner.inner.lag().1 > 0, "the run did not lag");
    }
}

/// Issue #7 under load: a paced run at `k = 1` whose every wait costs
/// 15 ms of wall time while its steps are 10 ms apart falls further behind
/// at each step (about 1 s by the end). A command pushed late in the run is
/// still dispatched within a few events of its admission, in wall time,
/// while `t_now` (and the old admission) is far ahead of the backlog.
#[test]
fn under_load_a_command_waits_for_a_few_events_not_for_the_lag() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let producers = Producers::new(&ingress, &[0]);
    let (wall, script) = ScriptedWall::new(0);
    let paced =
        Paced::new(wall, Speed::new(Decimal::ONE).unwrap(), ms(0)).with_signal(ingress.signal());
    let cost = 15 * MS;
    let plan: Vec<(usize, Vec<Push>)> = (20..200)
        .step_by(20)
        .enumerate()
        .map(|(n, call)| (call, vec![Push::Cmd(1, u32::try_from(n).unwrap())]))
        .chain([(usize::MAX, vec![Push::Stop])])
        .collect();
    let mut mode = Pushing {
        inner: Slowed {
            inner: paced,
            script: script.clone(),
            cost,
        },
        script,
        plan,
        jump_after: usize::MAX,
        jump: 0,
        producers,
        calls: 0,
    };
    let mut queue = EventQueue::new();
    queue.reserve_fundamental(ms(0)).unwrap();
    let mut hooks = Hooks {
        every: 10 * MS,
        until: ms(2_000),
        delivered: Vec::new(),
    };
    let (_clock, mut setter) = SimBookClock::pair();
    let (mut core, mut tape) = (Core::default(), Tape::default());
    let results = Dispatcher::new(queue, limits())
        .run_with_ingress(
            &mut hooks,
            &mut core,
            &mut tape,
            &mut setter,
            &mut mode,
            &mut ingress,
        )
        .unwrap();
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    let lines = lines.get();
    check_i1_i3_i4(&tape.inputs, &lines);
    let admitted: BTreeMap<Trace, AdmissionLine> = admissions(&lines)
        .into_iter()
        .filter(|a| a.from != Producer::Operator)
        .map(|a| (a.trace, a))
        .collect();
    let waits: Vec<(u64, u64)> = lines
        .iter()
        .filter_map(|l| match l {
            IngressLine::Dispatch { trace, wall, .. } => admitted
                .get(trace)
                .map(|a| (wall - a.wall, a.t_now.0.saturating_sub(a.t_adm.0))),
            _ => None,
        })
        .collect();
    assert_eq!(waits.len(), 9, "every command dispatched");
    for (wait, _) in &waits {
        assert!(*wait <= 3 * cost, "admission to dispatch {wait} ns");
    }
    // The old rule admitted at t_now, this far behind the backlog.
    let (_, ahead) = waits.last().unwrap();
    assert!(
        *ahead > 500 * MS,
        "the run lagged by {ahead} ns at the last command"
    );
}

/// A paced mode that also pushes on the waits named in `plan` (by call
/// number), and moves the wall by `jump` after call `jump_after`. When the
/// run goes idle it pushes the next planned entry.
struct Pushing<M> {
    inner: M,
    script: WallScript,
    plan: Vec<(usize, Vec<Push>)>,
    jump_after: usize,
    jump: u64,
    producers: Producers,
    calls: usize,
}

impl<M> Pushing<M> {
    fn tick(&mut self) {
        self.calls += 1;
        let calls = self.calls;
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.plan)
            .into_iter()
            .partition(|(n, _)| *n == calls);
        self.plan = later;
        for (_, pushes) in now {
            for p in pushes {
                self.producers.push(p);
            }
        }
        if self.calls == self.jump_after {
            self.script.advance(self.jump);
        }
    }
}

impl<M: IngressClock> ClockMode for Pushing<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.tick();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Pushing<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.plan.sort_by_key(|(n, _)| *n);
        if self.plan.is_empty() {
            return Wait::Reached;
        }
        let (_, pushes) = self.plan.remove(0);
        for p in pushes {
            self.producers.push(p);
        }
        Wait::IngressArrived
    }
}

/// Real threads through `Paced::wait_ingress` and `WallSource::wait_push`:
/// a run with nothing scheduled idles on the push signal; two sessions
/// push from their own threads, then the operator stops the run. Bounded:
/// the run is on its own thread and the test fails, not hangs, after 60 s.
#[test]
fn producer_threads_wake_an_idle_paced_run() {
    let lines = Lines::default();
    let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
    let p = Producers::new(&ingress, &[0, 3 * MS]);
    let k = Speed::new(Decimal::from(1_000)).unwrap();
    let mut mode = Paced::new(SystemWall::new(), k, ms(0)).with_signal(ingress.signal());
    let (tx, rx) = mpsc::channel();
    let runner = thread::spawn(move || {
        let mut hooks = Hooks {
            every: MS,
            until: ms(0),
            delivered: Vec::new(),
        };
        let (_clock, mut setter) = SimBookClock::pair();
        let (mut core, mut tape) = (Core::default(), Tape::default());
        let results = Dispatcher::new(EventQueue::new(), limits())
            .run_with_ingress(
                &mut hooks,
                &mut core,
                &mut tape,
                &mut setter,
                &mut mode,
                &mut ingress,
            )
            .unwrap();
        tx.send((results, tape.inputs)).unwrap();
    });
    let workers: Vec<_> = p
        .sessions
        .iter()
        .cloned()
        .map(|s| {
            thread::spawn(move || {
                let mut ok = Vec::new();
                for n in 0..200 {
                    ok.push(s.command(Sess::Cmd(n)).unwrap());
                    if n % 50 == 0 {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                ok.push(s.close(Sess::Close).unwrap());
                ok
            })
        })
        .collect();
    let mut ok: Vec<Trace> = workers
        .into_iter()
        .flat_map(|w| w.join().unwrap())
        .collect();
    // Wait until the run has dispatched every command, then stop it.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while p.sessions.iter().any(|s| s.in_flight() > 0) {
        assert!(
            std::time::Instant::now() < deadline,
            "the run did not dispatch"
        );
        thread::sleep(Duration::from_millis(1));
    }
    ok.push(p.op.stop().unwrap());
    let (results, tape) = rx
        .recv_timeout(Duration::from_secs(60))
        .expect("the run ended");
    runner.join().unwrap();
    assert!(matches!(results.end, RunEnd::Stopped { .. }));
    let lines = lines.get();
    check_i1_i3_i4(&tape, &lines);
    check_partition(&ok, &lines, &tape);
    assert!(items(&tape).len() > 2, "nothing reached the core");
}

/// Replays a recorded tape under AFAP with no ingress: the ingress-origin
/// inputs are read from the tape (CORE 4.1) and pushed at their recorded
/// instants in tape order; everything else comes from the same seeds.
fn replay(
    recorded: &[(u64, OrderKey, Input)],
    timers: Option<Tick>,
) -> Vec<(u64, OrderKey, Input)> {
    let mut queue = bench_queue(timers);
    for (_, key, i) in recorded {
        if let In::Item { from, kind, t_adm } = i.input {
            match kind {
                IngressKind::Session(session) if key.class == 3 => {
                    let admitted = SessionAdmitted {
                        session,
                        from,
                        trace: 0,
                        t_adm,
                    };
                    queue.push_arrival(key.t, Arr(admitted)).unwrap();
                }
                _ => {
                    let item = IngressItem {
                        from,
                        kind,
                        trace: 0,
                    };
                    queue
                        .push_control(key.t, Ctl::Ingress(Admitted { item, t_adm }))
                        .unwrap();
                }
            }
        }
    }
    let mut hooks = hooks();
    let (_clock, mut setter) = SimBookClock::pair();
    let (mut core, mut tape) = (Core::default(), Tape::default());
    Dispatcher::new(queue, limits())
        .run(&mut hooks, &mut core, &mut tape, &mut setter, &mut Afap)
        .unwrap();
    tape.inputs
}

fn without_ins(tape: &[(u64, OrderKey, Input)]) -> Vec<(u64, Position, In)> {
    tape.iter()
        .map(|(s, k, i)| (*s, k.position(), i.input))
        .collect()
}

fn arb_push() -> impl Strategy<Value = Push> {
    prop_oneof![
        30 => (1usize..4).prop_map(|h| Push::Cmd(h, 0)),
        2 => (1usize..4).prop_map(Push::Open),
        2 => (1usize..4).prop_map(Push::Close),
        2 => (1i64..1_000_000).prop_map(|k| Push::Speed(Decimal::new(k, 3))),
        1 => Just(Push::Speed(Decimal::ZERO)),
        1 => Just(Push::Stop),
    ]
}

fn arb_steps() -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(
        (
            prop::collection::vec(arb_push(), 0..6),
            prop::option::of(0u64..400),
        )
            .prop_map(|(pushes, t)| Step {
                pushes,
                t_now: t.map(|t| SimTime(t * MS + 7)),
            }),
        0..80,
    )
}

/// Numbers each session's commands in push order, so I4 can be read off
/// the tape.
fn numbered(mut steps: Vec<Step>) -> Vec<Step> {
    let mut next = [0u32; 4];
    for step in &mut steps {
        for p in &mut step.pushes {
            if let Push::Cmd(h, n) = p {
                *n = next[*h];
                next[*h] += 1;
            }
        }
    }
    steps
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(160))]

    /// For any interleaving of opens, commands, closes, speed changes (some
    /// refused for their range), stops, and pushes refused by small limits,
    /// with any scripted `t_now` and a timer chain moving the watermark:
    /// I1, I3 and I4 (close last) hold, every accepted push is taped,
    /// listed undispatched or listed unadmitted, exactly once, and the
    /// recorded tape replays under AFAP to the same inputs in the same
    /// order.
    #[test]
    fn any_interleaving_keeps_i1_i3_i4_and_replays(
        steps in arb_steps(),
        timers in any::<bool>(),
        small in any::<bool>(),
    ) {
        let tick = timers.then_some(Tick { left: 29, every: 9 * MS });
        let limits = if small {
            IngressLimits::new(12, 3, 4).unwrap()
        } else {
            IngressLimits::default()
        };
        let run = run_script_with(limits, &[0, MS, 5 * MS], numbered(steps), tick);
        check_i1_i3_i4(&run.tape, &run.lines);
        check_partition(&run.ok, &run.lines, &run.tape);
        let stopped = matches!(run.results.end, RunEnd::Stopped { .. });
        prop_assert!(stopped);
        let _ = run.refused;
        prop_assert_eq!(without_ins(&replay(&run.tape, tick)), without_ins(&run.tape));
    }
}

/// R1: two clones of one session's handle, on two threads, one sending
/// commands, the other the close. In queue order the close is the
/// session's last item, for every interleaving: the session's rules are
/// checked under the queue lock. Every trial must hold, so it cannot flake.
#[test]
fn a_close_racing_commands_is_last_in_queue_order() {
    for _ in 0..300 {
        let lines = Lines::default();
        let mut ingress = Ingress::with_diag(IngressLimits::default(), ms(0), lines.clone());
        let s = Producers::new(&ingress, &[0]).sessions.remove(0);
        let (a, b) = (s.clone(), s);
        let commands = thread::spawn(move || {
            let mut n = 0;
            while a.command(Sess::Cmd(n)).is_ok() {
                n += 1;
            }
        });
        let close = thread::spawn(move || {
            thread::yield_now();
            b.close(Sess::Close).unwrap()
        });
        let close_trace = close.join().unwrap();
        commands.join().unwrap();
        let mut queue: EventQueue<Ctl, Arr, Tick> = EventQueue::new();
        ingress.drain(&mut queue, || (ms(0), 0)).unwrap();
        let last = admissions(&lines.get()).last().unwrap().trace;
        assert_eq!(last, close_trace, "an item after the close");
    }
}
