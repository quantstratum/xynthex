//! XM4-09, first part: the session registry against the real core
//! (`docs/design/gateway.md` 5.2, 5.5, 8.1 and 11): I18 with
//! `max_sessions = 1`, a close then an immediate reconnect and `L > 0`; a
//! dead pending open closed once by the registry (I12); `Dispatched` pairs
//! each open's trace with its output; the in-flight count is released from
//! the hub's notice; traces are unique; and the run replays.
//!
//! The harness drives the R-M2 venue with no agents: class 0 is the
//! scheduled end and the admitted ingress items, class 3 the session items.
//! The hub runs inline on the driver's thread ([`InlineHub`]), so the order
//! of edge actions and notices is fixed by the script.

use std::num::NonZeroU64;
use std::sync::Arc;
use xynthex_core::sessions::{CloseReason, OpenReject, SessionClose};
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::scheduler::{
    Admitted, AgentCx, ArrivalFromIngress, CalendarCx, ClockMode, ControlEvent, CoreEvent,
    CoreMachine, CoreOutput, Dispatcher, EventQueue, FromIngress, Hooks, IngressClock, IngressKind,
    IngressLimits, InputTape, Limits, OrderKey, Paced, RouteCx, RunEnd, RunResults, ScheduleError,
    ScriptedWall, SessionAdmitted, Slowed, Speed, Trace, Wait, WallNanos,
};
use xynthex_driver::session::{IngressSession, core_input};
use xynthex_gateway::hub::{InlineHub, VenueOutputs};
use xynthex_gateway::{
    ExternalAccount, GatewaySession, LogonOutcome, LogonRefused, PendingLogon, Registry, RequestRef,
};
use xynthex_scenarios::rm2::{Rm2Config, START, external_venue};
use xynthex_types::{
    AccountId, BaseQ, CashQ, Decimal, FeedId, Seq, SessionId, SimDuration, SimTime,
};

/// An external account: one of the venue's accounts, whose agent the
/// harness does not run (the venue refuses an external account it does not
/// hold, XM4-07a).
const EXT: AccountId = AccountId(3);
const MS: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    End,
    Item(Admitted<IngressSession>),
}

impl ControlEvent for Ctl {
    fn is_stop(&self) -> bool {
        matches!(
            self,
            Self::End
                | Self::Item(Admitted {
                    item: xynthex_driver::scheduler::IngressItem {
                        kind: IngressKind::Stop,
                        ..
                    },
                    ..
                })
        )
    }
}

impl FromIngress<IngressSession> for Ctl {
    fn from_ingress(admitted: Admitted<IngressSession>) -> Self {
        Self::Item(admitted)
    }
    fn ingress_trace(&self) -> Option<Trace> {
        match self {
            Self::Item(a) => Some(a.item.trace),
            Self::End => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Arr(SessionAdmitted<IngressSession>);

impl ArrivalFromIngress<IngressSession> for Arr {
    fn from_session(admitted: SessionAdmitted<IngressSession>) -> Self {
        Self(admitted)
    }
    fn ingress_trace(&self) -> Option<Trace> {
        Some(self.0.trace)
    }
}

struct SessionHooks {
    listings: Vec<(xynthex_types::ValidatedSpec, xynthex_types::Ticks)>,
}

impl Hooks<Ctl, Arr, (), Out> for SessionHooks {
    type Input = VenueInput;
    fn assemble(&mut self, _key: OrderKey, event: CoreEvent<Ctl, Arr>) -> VenueInput {
        match event {
            CoreEvent::System(xynthex_driver::scheduler::SystemStep::Listing) => VenueInput::Step(
                xynthex_core::venue::VenueStep::Listing(std::mem::take(&mut self.listings)),
            ),
            CoreEvent::Control(Ctl::End) => VenueInput::Stop,
            CoreEvent::Control(Ctl::Item(a)) => match a.item.kind {
                IngressKind::Session(item) => core_input(item, a.item.from),
                IngressKind::Stop => VenueInput::Stop,
                IngressKind::SpeedChange(k) => VenueInput::SpeedChange(k.value()),
                IngressKind::AccountOpen(open) => VenueInput::AccountOpen(open),
                IngressKind::AccountAdjust(adjust) => VenueInput::AccountAdjust(adjust),
            },
            CoreEvent::Arrival(Arr(a)) => core_input(a.session, a.from),
            other => panic!("unexpected event {other:?}"),
        }
    }
    fn route(
        &mut self,
        _cx: &mut RouteCx<'_, Ctl, Arr, ()>,
        _key: OrderKey,
        _outputs: &[Out],
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn on_dispatched(
        &mut self,
        _cx: &mut CalendarCx<'_, Ctl, Arr, ()>,
        _key: OrderKey,
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
    fn on_delivery(
        &mut self,
        _cx: &mut AgentCx<'_, Ctl, Arr, ()>,
        _key: OrderKey,
        _delivery: (),
    ) -> Result<(), ScheduleError> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Out(VenueOutput);

impl CoreOutput for Out {
    fn is_fatal(&self) -> bool {
        self.0.is_fatal()
    }
}

impl VenueOutputs for Out {
    fn venue_output(&self) -> &VenueOutput {
        &self.0
    }
}

struct Core(xynthex_core::venue::Venue);

impl CoreMachine<VenueInput> for Core {
    type Output = Out;
    fn apply(&mut self, seq: u64, t: SimTime, input: &VenueInput) -> Vec<Out> {
        self.0
            .apply(Seq(seq), t, input)
            .into_iter()
            .map(Out)
            .collect()
    }
}

#[derive(Default)]
struct Tape {
    inputs: Vec<(u64, OrderKey, VenueInput)>,
    outputs: Vec<(u64, Vec<VenueOutput>)>,
    sealed: Option<RunResults>,
}

impl InputTape<VenueInput, Out> for Tape {
    type Error = std::convert::Infallible;
    fn append_input(
        &mut self,
        seq: u64,
        key: OrderKey,
        input: &VenueInput,
    ) -> Result<(), Self::Error> {
        self.inputs.push((seq, key, input.clone()));
        Ok(())
    }
    fn append_outputs(&mut self, seq: u64, outputs: &[Out]) -> Result<(), Self::Error> {
        self.outputs
            .push((seq, outputs.iter().map(|o| o.0.clone()).collect()));
        Ok(())
    }
    fn seal(&mut self, results: &RunResults) -> Result<(), Self::Error> {
        self.sealed = Some(*results);
        Ok(())
    }
}

/// A clock mode that runs one step of the edge script before each wait.
struct Scripted<M, F> {
    inner: M,
    step: F,
}

impl<M: ClockMode, F: FnMut()> ClockMode for Scripted<M, F> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        (self.step)();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock, F: FnMut()> IngressClock for Scripted<M, F> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        (self.step)();
        self.inner.wait_ingress()
    }
}

/// The operator's handle, from the ingress handles: the composition root
/// holds it, never the registry (review F4).
type Operator = xynthex_driver::scheduler::OperatorHandle<IngressSession>;

/// A logon's proof: only a credential check builds one (review F6).
fn auth(account: AccountId) -> xynthex_gateway::Authenticated {
    xynthex_gateway::Credentials::new([(account, b"pw".to_vec())])
        .unwrap()
        .authenticate(account, b"pw")
        .expect("the right secret")
}

fn tiny() -> Rm2Config {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(10_000).unwrap();
    cfg
}

/// Runs the venue with external account `EXT` (`max_sessions = 1`,
/// inbound latency `latency_ms`) until `end_ms`, the edge script `step`
/// running before each wait. Returns the tape.
fn run(
    latency_ms: u64,
    end_ms: u64,
    registry_of: impl FnOnce(&Arc<Registry>, Operator) -> Box<dyn FnMut()>,
) -> (Tape, Arc<Registry>) {
    let account = ExternalAccount {
        account: EXT,
        inbound_latency_ns: latency_ms * MS,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), [account]);
    let hub = InlineHub::new(Arc::clone(&registry));
    let step = registry_of(&registry, ingress.handles().operator());
    let tape = run_on(ingress, &registry, end_ms, step, hub);
    (tape, registry)
}

/// The run of [`run`] with a given ingress, script and hub sink, on a
/// scripted wall.
fn run_on<B: xynthex_driver::scheduler::HubSink<Out>>(
    ingress: xynthex_driver::scheduler::Ingress<IngressSession>,
    registry: &Arc<Registry>,
    end_ms: u64,
    step: Box<dyn FnMut()>,
    hub: B,
) -> Tape {
    let _ = registry;
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1)).unwrap(), START)
        .with_signal(ingress.signal());
    let mode = Scripted {
        inner: Slowed {
            inner: paced,
            script,
            cost: MS,
        },
        step,
    };
    drive(ingress, &[(EXT, 1)], end_ms, mode, hub)
}

/// [`run_on`] with the declared external accounts `external`.
fn run_on_accounts<B: xynthex_driver::scheduler::HubSink<Out>>(
    ingress: xynthex_driver::scheduler::Ingress<IngressSession>,
    external: &[(AccountId, u32)],
    end_ms: u64,
    step: Box<dyn FnMut()>,
    hub: B,
) -> Tape {
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1)).unwrap(), START)
        .with_signal(ingress.signal());
    let mode = Scripted {
        inner: Slowed {
            inner: paced,
            script,
            cost: MS,
        },
        step,
    };
    drive(ingress, external, end_ms, mode, hub)
}

/// The dispatch loop over the venue with `external` accounts, until a stop.
fn drive<M: IngressClock, B: xynthex_driver::scheduler::HubSink<Out>>(
    mut ingress: xynthex_driver::scheduler::Ingress<IngressSession>,
    external: &[(AccountId, u32)],
    end_ms: u64,
    mut mode: M,
    mut hub: B,
) -> Tape {
    let cfg = tiny();
    let (venue, mut setter) = external_venue(&cfg, external);
    let mut core = Core(venue);
    let mut queue: EventQueue<Ctl, Arr, ()> = EventQueue::new();
    queue.push_control(SimTime(end_ms * MS), Ctl::End).unwrap();
    queue
        .reserve_system(START, xynthex_driver::scheduler::SystemStep::Listing)
        .unwrap();
    let limits = Limits {
        class4_per_instant: NonZeroU64::new(1_000).unwrap(),
    };
    let mut tape = Tape::default();
    let results = Dispatcher::new(queue, limits)
        .run_with_ingress_and_hub(
            &mut SessionHooks {
                listings: xynthex_scenarios::rm2::listings(&cfg),
            },
            &mut core,
            &mut tape,
            &mut setter,
            &mut mode,
            &mut ingress,
            &mut hub,
        )
        .unwrap();
    assert!(matches!(results.end, RunEnd::Stopped { .. }), "{results:?}");
    tape
}

/// As [`drive`], returning the results whatever the end.
fn drive_to_end<M: IngressClock, B: xynthex_driver::scheduler::HubSink<Out>>(
    mut ingress: xynthex_driver::scheduler::Ingress<IngressSession>,
    external: &[(AccountId, u32)],
    end_ms: u64,
    mut mode: M,
    mut hub: B,
) -> (Tape, RunResults) {
    let cfg = tiny();
    let (venue, mut setter) = external_venue(&cfg, external);
    let mut core = Core(venue);
    let mut queue: EventQueue<Ctl, Arr, ()> = EventQueue::new();
    queue.push_control(SimTime(end_ms * MS), Ctl::End).unwrap();
    queue
        .reserve_system(START, xynthex_driver::scheduler::SystemStep::Listing)
        .unwrap();
    let limits = Limits {
        class4_per_instant: NonZeroU64::new(1_000).unwrap(),
    };
    let mut tape = Tape::default();
    let results = Dispatcher::new(queue, limits)
        .run_with_ingress_and_hub(
            &mut SessionHooks {
                listings: xynthex_scenarios::rm2::listings(&cfg),
            },
            &mut core,
            &mut tape,
            &mut setter,
            &mut mode,
            &mut ingress,
            &mut hub,
        )
        .unwrap();
    (tape, results)
}

fn outputs(tape: &Tape) -> Vec<VenueOutput> {
    tape.outputs.iter().flat_map(|(_, o)| o.clone()).collect()
}

/// I18: with `max_sessions = 1` and `L = 5 ms`, a close and an immediate
/// reconnect. The reconnect is refused at the edge (`SessionLimit`,
/// untaped) until the hub has seen `SessionClosed`, then accepted by the
/// core; the core's own `SessionLimit` is never hit.
#[test]
fn a_reconnect_waits_for_the_close_and_the_core_accepts_it() {
    #[derive(Default)]
    struct Edge {
        first: Option<PendingLogon>,
        session: Option<GatewaySession>,
        closed: bool,
        refused: u32,
        second: Option<PendingLogon>,
        reopened: Option<GatewaySession>,
        stopped: bool,
    }
    let edge = Arc::new(std::sync::Mutex::new(Edge::default()));
    let e = Arc::clone(&edge);
    let (tape, registry) = run(5, 5_000, move |registry, operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut edge = e.lock().unwrap();
            if edge.first.is_none() && edge.session.is_none() {
                edge.first = Some(registry.logon(auth(EXT), None).unwrap());
                return;
            }
            if let Some(p) = &edge.first
                && let Some(answer) = p.try_answer()
            {
                edge.first = None;
                match answer {
                    LogonOutcome::Opened(s) => edge.session = Some(s),
                    other => panic!("first open: {other:?}"),
                }
            }
            if let Some(s) = &edge.session
                && !edge.closed
            {
                s.close(CloseReason::Logout).unwrap();
                edge.closed = true;
            }
            if edge.closed && edge.second.is_none() && edge.reopened.is_none() {
                match registry.logon(auth(EXT), None) {
                    Ok(p) => edge.second = Some(p),
                    Err(LogonRefused::SessionLimit) => edge.refused += 1,
                    Err(other) => panic!("reconnect: {other:?}"),
                }
            }
            if let Some(p) = &edge.second
                && let Some(answer) = p.try_answer()
            {
                edge.second = None;
                match answer {
                    LogonOutcome::Opened(s) => edge.reopened = Some(s),
                    other => panic!("reconnect open: {other:?}"),
                }
            }
            if edge.reopened.is_some() && !edge.stopped {
                operator.stop().unwrap();
                edge.stopped = true;
            }
        })
    });
    let edge = edge.lock().unwrap();
    assert!(
        edge.refused >= 1,
        "the reconnect was never refused at the edge"
    );
    let reopened = edge.reopened.as_ref().expect("the reconnect opened");
    assert_eq!(reopened.id(), SessionId(2));
    let out = outputs(&tape);
    assert!(
        !out.iter().any(|o| matches!(
            o,
            VenueOutput::SessionOpenRejected {
                reason: OpenReject::SessionLimit,
                ..
            }
        )),
        "the core's SessionLimit backstop was hit: {out:?}"
    );
    // The close (class 3 at t_adm + 5 ms) is taped before the reopen.
    let close = tape
        .inputs
        .iter()
        .position(|(_, _, i)| matches!(i, VenueInput::SessionClose(c) if c.session == SessionId(1)))
        .unwrap();
    let reopen = tape
        .inputs
        .iter()
        .rposition(|(_, _, i)| matches!(i, VenueInput::SessionOpen(_)))
        .unwrap();
    assert!(close < reopen);
    assert_eq!(registry.sessions_of(EXT), 1);
}

/// I12: a logon dropped before its `SessionOpened` arrives gets exactly
/// one `SessionClose { Disconnect }` from the registry, and the account's
/// slot is freed by it.
#[test]
fn a_dead_pending_open_is_closed_once_by_the_registry() {
    let pushed = Arc::new(std::sync::Mutex::new(false));
    let p = Arc::clone(&pushed);
    let (tape, registry) = run(3, 200, move |registry, _operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut pushed = p.lock().unwrap();
            if !*pushed {
                // The client is gone before the answer: drop the logon.
                drop(registry.logon(auth(EXT), None).unwrap());
                *pushed = true;
            }
        })
    });
    let closes: Vec<SessionClose> = tape
        .inputs
        .iter()
        .filter_map(|(_, _, i)| match i {
            VenueInput::SessionClose(c) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(
        closes,
        [SessionClose {
            session: SessionId(1),
            reason: CloseReason::Disconnect
        }]
    );
    assert_eq!(registry.dead_opens_closed(), 1);
    assert_eq!(registry.sessions_of(EXT), 0, "the slot was not freed");
    assert!(outputs(&tape).iter().any(|o| matches!(
        o,
        VenueOutput::SessionClosed {
            session: SessionId(1),
            ..
        }
    )));
}

/// The in-flight count is released from the hub's `Dispatched` notice,
/// not by the driver: three commands of an open session count three until
/// each is dispatched, then zero. The core refuses them (taped), which
/// changes nothing here.
#[test]
fn the_in_flight_count_is_released_from_the_dispatched_notice() {
    use xynthex_core::orders::{CancelOrder, OrderCommand, Owner};
    use xynthex_types::OrderId;
    #[derive(Default)]
    struct Edge {
        logon: Option<PendingLogon>,
        session: Option<GatewaySession>,
        pushed: Vec<Trace>,
        seen: Vec<usize>,
        stopped: bool,
    }
    let edge = Arc::new(std::sync::Mutex::new(Edge::default()));
    let e = Arc::clone(&edge);
    let (tape, _) = run(2, 5_000, move |registry, operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut edge = e.lock().unwrap();
            if edge.logon.is_none() && edge.session.is_none() {
                edge.logon = Some(registry.logon(auth(EXT), None).unwrap());
                return;
            }
            if let Some(p) = &edge.logon
                && let Some(LogonOutcome::Opened(s)) = p.try_answer()
            {
                edge.logon = None;
                for n in 1..=3 {
                    let trace = s
                        .command(
                            OrderCommand::Cancel(CancelOrder {
                                owner: Owner::Session(s.id()),
                                order: OrderId(n),
                            }),
                            RequestRef::default(),
                        )
                        .unwrap();
                    edge.pushed.push(trace);
                }
                edge.session = Some(s);
            }
            if let Some(s) = &edge.session {
                let n = s.in_flight();
                edge.seen.push(n);
                if n == 0 && !edge.stopped {
                    operator.stop().unwrap();
                    edge.stopped = true;
                }
            }
        })
    });
    let edge = edge.lock().unwrap();
    assert_eq!(edge.seen.first(), Some(&3), "{:?}", edge.seen);
    assert_eq!(edge.seen.last(), Some(&0), "{:?}", edge.seen);
    assert!(
        edge.seen.windows(2).all(|w| w[1] <= w[0]),
        "{:?}",
        edge.seen
    );
    let commands = tape
        .inputs
        .iter()
        .filter(|(_, _, i)| matches!(i, VenueInput::Order(_)))
        .count();
    assert_eq!(commands, 3);
    // The three command traces are distinct.
    let mut traces = edge.pushed.clone();
    traces.sort_unstable();
    traces.dedup();
    assert_eq!(traces.len(), 3);
}

/// Traces come from the registry's one counter: logons of two threads at
/// once never share one.
#[test]
fn traces_are_unique_across_threads() {
    let accounts = (0..8).map(|n| ExternalAccount {
        account: AccountId(1_000 + n),
        inbound_latency_ns: 0,
        max_sessions: 100,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    });
    let (_ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), accounts);
    let threads: Vec<_> = (0..8)
        .map(|n| {
            let registry = Arc::clone(&registry);
            std::thread::spawn(move || {
                (0..50)
                    .map(|_| {
                        registry
                            .logon(auth(AccountId(1_000 + n)), None)
                            .unwrap()
                            .trace()
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut all: Vec<Trace> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    let n = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), n);
    assert_eq!(n, 400);
}

/// A full hub queue delays the driver and leaves the hashes unchanged
/// (gateway.md 6.1): a one-notice queue read by a slow hub thread gives the
/// R-M2 tape of the run without a hub, and the hub sees every input.
#[test]
fn a_full_hub_queue_delays_the_driver_and_leaves_the_tape() {
    use xynthex_driver::scheduler::{Afap, HubNotice, hub_queue};
    use xynthex_scenarios::rm2::{run, run_with_hub};
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(60_000).unwrap();
    let plain = run(&cfg);
    let (mut sender, rx) = hub_queue(1);
    let hub = std::thread::spawn(move || {
        let (mut committed, mut last, mut sealed) = (0_u64, 0_u64, None);
        while let Ok(notice) = rx.recv() {
            if committed < 200 {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            match notice {
                HubNotice::Committed { seq, .. } => {
                    assert_eq!(seq, last + 1, "a committed notice skipped");
                    last = seq;
                    committed += 1;
                }
                HubNotice::Sealed { results } => sealed = Some(results),
                HubNotice::Dispatched { .. } | HubNotice::Release { .. } | HubNotice::Status(_) => {
                }
            }
        }
        (committed, sealed)
    });
    let slow = run_with_hub(&cfg, &mut Afap, &mut sender);
    drop(sender);
    let (committed, sealed) = hub.join().unwrap();
    // Whatever the hub's speed: the tape of the run without a hub, and the
    // hub saw every input (review F9: no assertion on timing).
    assert_eq!(slow.tape.encoded, plain.tape.encoded);
    assert_eq!(slow.tape.inputs, plain.tape.inputs);
    assert_eq!(committed, plain.tape.recorded.len() as u64);
    assert_eq!(sealed.map(|r| r.last_seq), Some(committed));
}

/// The hub wait cannot deadlock (gateway.md 6.1): a one-notice hub queue
/// read by a slow hub thread that calls the registry, four edge threads
/// logging on and closing without pause against a small ingress queue (so
/// pushes are refused and closes retry), and the driver waiting on the hub.
/// Nothing in the hub waits on an edge or on the driver, and the registry
/// lock is never held across a wait, so the run reaches its stop; a
/// watchdog fails the test if it does not within a minute.
#[test]
fn the_hub_wait_does_not_deadlock_with_the_registry_or_the_edges() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use xynthex_gateway::hub::{Hub, inbox, spawn};
    let accounts: Vec<ExternalAccount> = (1..=3)
        .map(|n| ExternalAccount {
            account: AccountId(n),
            inbound_latency_ns: u64::from(n - 1) * MS,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        })
        .collect();
    let limits = IngressLimits::new(8, 2, 4).unwrap();
    let (ingress, registry) = Registry::with_ingress(limits, START, (), accounts);
    // The real hub thread on a one-notice inbox.
    let (sender, _requests, notices) = inbox::<Out>(1, 8);
    let hub = spawn(notices, Hub::new(Arc::clone(&registry)));
    let stop = Arc::new(AtomicBool::new(false));
    let opens = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let edges: Vec<_> = (1..=3)
        .map(|n| {
            let registry = Arc::clone(&registry);
            let stop = Arc::clone(&stop);
            let opens = Arc::clone(&opens);
            std::thread::spawn(move || {
                let mut opened = 0_u32;
                while !stop.load(Ordering::SeqCst) {
                    let Ok(logon) = registry.logon(auth(AccountId(n)), None) else {
                        std::thread::yield_now();
                        continue;
                    };
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while std::time::Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
                        match logon.try_answer() {
                            Some(LogonOutcome::Opened(s)) => {
                                opened += 1;
                                opens.fetch_add(1, Ordering::SeqCst);
                                let _ = s.close(CloseReason::Logout);
                                break;
                            }
                            Some(_) => break,
                            None => std::thread::yield_now(),
                        }
                    }
                }
                opened
            })
        })
        .collect();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let driver = {
        let registry = Arc::clone(&registry);
        let operator = ingress.handles().operator();
        let opens = Arc::clone(&opens);
        std::thread::spawn(move || {
            // Stop once every edge has opened and closed a few sessions
            // (or after a long cap), so the pressure lasts.
            let mut sent = false;
            let step: Box<dyn FnMut()> = Box::new(move || {
                if !sent && opens.load(Ordering::SeqCst) >= 12 {
                    sent = operator.stop().is_ok();
                }
            });
            // A real wall at k = 1000: the scheduled end is an hour of
            // simulated time away, so only the operator's stop ends the run.
            let paced = Paced::new(
                xynthex_driver::scheduler::SystemWall::new(),
                Speed::new(Decimal::from(1_000)).unwrap(),
                START,
            )
            .with_signal(ingress.signal());
            let external: Vec<(AccountId, u32)> = (1..=3).map(|n| (AccountId(n), 1)).collect();
            let mode = Scripted { inner: paced, step };
            let _ = &registry;
            let tape = drive(ingress, &external, 3_600_000, mode, sender);
            let _ = done_tx.send(());
            tape
        })
    };
    let finished = done_rx.recv_timeout(std::time::Duration::from_secs(60));
    stop.store(true, Ordering::SeqCst);
    assert!(finished.is_ok(), "the run did not end: a deadlock");
    let tape = driver.join().unwrap();
    let opened: u32 = edges.into_iter().map(|e| e.join().unwrap()).sum();
    let hub = hub.join().unwrap();
    // What does not depend on timing: the run ended (no deadlock), the hub
    // read every input and the seal, and the stop came after twelve opens.
    assert_eq!(hub.status().seq, tape.inputs.len() as u64);
    assert!(hub.sealed().is_some());
    assert!(opened >= 12, "{opened}");
}

/// A slow session yields exactly one `SessionClose { SlowConsumer }`
/// (gateway.md 8.3): its outbound queue overflows, two edge tasks race to
/// end it, and only the one that takes the duty pushes the close.
#[test]
fn a_slow_session_is_closed_exactly_once() {
    use xynthex_gateway::outbound::{ConnectionKind, Outbound, PushRefused};
    #[derive(Default)]
    struct Edge {
        logon: Option<PendingLogon>,
        session: Option<GatewaySession>,
        queue: Option<Outbound<u32>>,
        closes: u32,
        stopped: bool,
    }
    let edge = Arc::new(std::sync::Mutex::new(Edge::default()));
    let e = Arc::clone(&edge);
    let (tape, registry) = run(1, 5_000, move |registry, operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut edge = e.lock().unwrap();
            if edge.logon.is_none() && edge.session.is_none() {
                edge.logon = Some(registry.logon(auth(EXT), None).unwrap());
                return;
            }
            if let Some(p) = &edge.logon
                && let Some(LogonOutcome::Opened(s)) = p.try_answer()
            {
                edge.logon = None;
                // The hub fills the session's queue; nobody drains it.
                let q = Outbound::new(ConnectionKind::Session, 4, || {});
                let mut overflowed = false;
                for n in 0..10 {
                    if q.try_push(n) == Err(PushRefused::Overflow) {
                        overflowed = true;
                    }
                }
                assert!(overflowed);
                edge.queue = Some(q);
                edge.session = Some(s);
            }
            if let (Some(q), Some(s)) = (edge.queue.clone(), edge.session.clone()) {
                // Two tasks of the connection race on the slow mark.
                let racers: Vec<_> = (0..2)
                    .map(|_| {
                        let (q, s) = (q.clone(), s.clone());
                        std::thread::spawn(move || {
                            q.take_slow_close() && s.close(CloseReason::SlowConsumer).is_ok()
                        })
                    })
                    .collect();
                for r in racers {
                    if r.join().unwrap() {
                        edge.closes += 1;
                    }
                }
                if registry.sessions_of(EXT) == 0 && !edge.stopped {
                    operator.stop().unwrap();
                    edge.stopped = true;
                }
            }
        })
    });
    assert_eq!(edge.lock().unwrap().closes, 1);
    let slow: Vec<_> = tape
        .inputs
        .iter()
        .filter(|(_, _, i)| {
            matches!(
                i,
                VenueInput::SessionClose(SessionClose {
                    reason: CloseReason::SlowConsumer,
                    ..
                })
            )
        })
        .collect();
    assert_eq!(slow.len(), 1);
    assert_eq!(registry.sessions_of(EXT), 0);
}

// ---- The session close differential ----

/// F1: an answer sent and never read (a logon timer firing as it arrives)
/// gets exactly one `SessionClose { Disconnect }`, and the account is not
/// locked out: a later logon opens.
#[test]
fn an_answer_never_read_is_closed_once_and_frees_the_slot() {
    #[derive(Default)]
    struct E {
        first: Option<PendingLogon>,
        held: u32,
        second: Option<PendingLogon>,
        reopened: bool,
        stopped: bool,
    }
    let edge = Arc::new(std::sync::Mutex::new(E::default()));
    let e = Arc::clone(&edge);
    let (tape, registry) = run(2, 5_000, move |registry, operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut e = e.lock().unwrap();
            if e.first.is_none() && e.held == 0 {
                e.first = Some(registry.logon(auth(EXT), None).unwrap());
            }
            if e.first.is_some() {
                // Hold the logon, unread, until its answer is in it (the
                // inline hub answers while the open is dispatched, between
                // this script's second and third steps); then drop it with
                // the answer still unread.
                e.held += 1;
                if e.held == 3 {
                    assert_eq!(registry.sessions_of(EXT), 1);
                    e.first = None;
                }
                return;
            }
            if e.second.is_none() && !e.reopened {
                if let Ok(p) = registry.logon(auth(EXT), None) {
                    e.second = Some(p);
                }
                return;
            }
            if let Some(p) = &e.second
                && let Some(LogonOutcome::Opened(s)) = p.try_answer()
            {
                e.reopened = true;
                s.close(CloseReason::Logout).unwrap();
                e.second = None;
            }
            if e.reopened && !e.stopped && registry.sessions_of(EXT) == 0 {
                operator.stop().unwrap();
                e.stopped = true;
            }
        })
    });
    assert!(
        edge.lock().unwrap().reopened,
        "the account stayed locked out"
    );
    let closes: Vec<SessionClose> = tape
        .inputs
        .iter()
        .filter_map(|(_, _, i)| match i {
            VenueInput::SessionClose(c) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(
        closes,
        [
            SessionClose {
                session: SessionId(1),
                reason: CloseReason::Disconnect
            },
            SessionClose {
                session: SessionId(2),
                reason: CloseReason::Logout
            }
        ]
    );
    assert_eq!(registry.dead_opens_closed(), 1);
}

/// F1: a session an edge loses (every clone dropped) without closing gets
/// exactly one close; a session closed and then dropped gets no second.
#[test]
fn a_lost_session_is_closed_once_and_a_closed_one_is_not_closed_again() {
    #[derive(Default)]
    struct E {
        a: Option<PendingLogon>,
        phase: u32,
        stopped: bool,
    }
    let edge = Arc::new(std::sync::Mutex::new(E::default()));
    let e = Arc::clone(&edge);
    let (tape, registry) = run(1, 5_000, move |registry, operator| {
        let registry = Arc::clone(registry);
        Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.a = Some(registry.logon(auth(EXT), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(LogonOutcome::Opened(s)) =
                        e.a.as_ref().and_then(PendingLogon::try_answer)
                    {
                        // Lost: two clones, both dropped, no close.
                        let other = s.clone();
                        drop(s);
                        drop(other);
                        e.a = None;
                        e.phase = 2;
                    }
                }
                2 => {
                    if let Ok(p) = registry.logon(auth(EXT), None) {
                        e.a = Some(p);
                        e.phase = 3;
                    }
                }
                3 => {
                    if let Some(LogonOutcome::Opened(s)) =
                        e.a.as_ref().and_then(PendingLogon::try_answer)
                    {
                        // Closed, then dropped: one close only.
                        s.close(CloseReason::Logout).unwrap();
                        drop(s);
                        e.a = None;
                        e.phase = 4;
                    }
                }
                _ => {
                    if registry.sessions_of(EXT) == 0 && !e.stopped {
                        operator.stop().unwrap();
                        e.stopped = true;
                    }
                }
            }
        })
    });
    let closes: Vec<SessionClose> = tape
        .inputs
        .iter()
        .filter_map(|(_, _, i)| match i {
            VenueInput::SessionClose(c) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(
        closes,
        [
            SessionClose {
                session: SessionId(1),
                reason: CloseReason::Disconnect
            },
            SessionClose {
                session: SessionId(2),
                reason: CloseReason::Logout
            }
        ]
    );
    assert_eq!(registry.dead_opens_closed(), 1);
    assert_eq!(registry.sessions_of(EXT), 0);
}

/// F2: a gone hub ends the run with `HubGone`, after the input it could
/// not hear of.
#[test]
fn a_gone_hub_ends_the_run() {
    use xynthex_driver::scheduler::AbortCause;
    use xynthex_gateway::hub::inbox;
    let (ingress, _registry) = Registry::with_ingress(
        IngressLimits::default(),
        START,
        (),
        [ExternalAccount {
            account: EXT,
            inbound_latency_ns: 0,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        }],
    );
    let (sink, _requests, notices) = inbox::<Out>(4, 4);
    drop(notices);
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1)).unwrap(), START)
        .with_signal(ingress.signal());
    let mode = Scripted {
        inner: Slowed {
            inner: paced,
            script,
            cost: MS,
        },
        step: Box::new(|| {}) as Box<dyn FnMut()>,
    };
    let (tape, results) = drive_to_end(ingress, &[(EXT, 1)], 5_000, mode, sink);
    assert!(
        matches!(
            results.end,
            RunEnd::Aborted {
                cause: AbortCause::HubGone,
                last_seq: 1
            }
        ),
        "{results:?}"
    );
    assert_eq!(tape.inputs.len(), 1);
}

/// F3: when the driver's end goes without a seal, the hub tells the
/// registry: a pending logon gets `RunEnded`, a later one is refused.
#[test]
fn a_driver_gone_without_a_seal_ends_pending_logons() {
    use xynthex_gateway::hub::{Hub, inbox, spawn};
    let (_ingress, registry) = Registry::with_ingress(
        IngressLimits::default(),
        START,
        (),
        [ExternalAccount {
            account: EXT,
            inbound_latency_ns: 0,
            max_sessions: 2,
            cancel_on_disconnect: true,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        }],
    );
    let pending = registry.logon(auth(EXT), None).unwrap();
    let (sink, _requests, notices) = inbox::<Out>(4, 4);
    let hub = spawn(notices, Hub::new(Arc::clone(&registry)));
    drop(sink);
    let _ = hub.join().unwrap();
    assert!(matches!(pending.wait(), LogonOutcome::RunEnded));
    assert_eq!(
        registry.logon(auth(EXT), None).err(),
        Some(LogonRefused::Closed)
    );
}

/// F5: the replica equals the core after a session with resting orders is
/// closed with cancel on disconnect: the cancels and their level deltas.
#[test]
fn the_replica_follows_a_cancel_on_disconnect_close() {
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
    use xynthex_driver::scheduler::HubNotice;
    use xynthex_gateway::hub::Hub;
    use xynthex_scenarios::rm2::{MM, SPOT_ID};
    use xynthex_types::{ClOrdId, Lots, Ticks};
    let account = ExternalAccount {
        account: MM,
        inbound_latency_ns: MS,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), [account]);
    let operator = ingress.handles().operator();
    #[derive(Default)]
    struct E {
        p: Option<PendingLogon>,
        phase: u32,
    }
    let e = Arc::new(std::sync::Mutex::new(E::default()));
    let r = Arc::clone(&registry);
    let step: Box<dyn FnMut()> = Box::new(move || {
        let mut e = e.lock().unwrap();
        match e.phase {
            0 => {
                e.p = Some(r.logon(auth(MM), None).unwrap());
                e.phase = 1;
            }
            1 => {
                if let Some(LogonOutcome::Opened(s)) =
                    e.p.as_ref().and_then(PendingLogon::try_answer)
                {
                    for (n, price) in [(1, 10_010_u128), (2, 10_020), (3, 10_020), (4, 10_030)] {
                        let cmd = OrderCommand::New(NewOrder {
                            flags: xynthex_core::orders::OrderFlags::NONE,
                            owner: Owner::Session(s.id()),
                            account: MM,
                            cl_ord_id: ClOrdId(n),
                            instrument: SPOT_ID,
                            side: Side::Sell,
                            qty: Lots(2),
                            kind: OrderKind::Limit {
                                price: Ticks(price),
                                tif: Tif::Gtc,
                            },
                        });
                        s.command(cmd, RequestRef::default()).unwrap();
                    }
                    s.close(CloseReason::Disconnect).unwrap();
                    e.p = None;
                    e.phase = 2;
                }
            }
            2 if r.sessions_of(MM) == 0 => {
                operator.stop().unwrap();
                e.phase = 3;
            }
            _ => {}
        }
    });
    let tape = run_on_accounts(
        ingress,
        &[(MM, 1)],
        60_000,
        step,
        InlineHub::new(Arc::clone(&registry)),
    );
    let cancels = outputs(&tape)
        .iter()
        .filter(|o| {
            matches!(
                o,
                VenueOutput::Core(xynthex_core::outputs::CoreOutput::Done { .. })
            )
        })
        .count();
    assert_eq!(cancels, 4, "{:?}", outputs(&tape));
    // Pass two: the taped inputs into a fresh venue, the same notices into
    // a fresh hub, compared after every input.
    let cfg = tiny();
    let (mut venue, mut setter) = external_venue(&cfg, &[(MM, 1)]);
    let mut hub = Hub::without_sessions();
    let mut seen_levels = false;
    for ((seq, key, input), (oseq, outs)) in tape.inputs.iter().zip(&tape.outputs) {
        assert_eq!(seq, oseq);
        setter.set(key.t).unwrap();
        let _ = venue.apply(Seq(*seq), key.t, input);
        hub.on_notice(&HubNotice::Committed {
            seq: *seq,
            t: key.t,
            outputs: outs.clone(),
        });
        let router = venue.exchange().exchange().router();
        let mut core = xynthex_gateway::replica::Levels::new();
        for n in 0..64 {
            let id = xynthex_types::InstrumentId(n);
            if let Some(slot) = router.slot(id) {
                for (side, price, qty) in slot.book.levels().unwrap() {
                    core.insert((id, side, price), qty);
                    seen_levels = true;
                }
            }
        }
        assert_eq!(hub.replica_differs_from(&core), None, "at seq {seq}");
    }
    assert!(seen_levels, "the session's orders never rested");
    assert_eq!(hub.fault(), None);
}

/// F1, the reviewer's probe as a test: notices fed by hand. The answer is
/// in the channel when the logon is dropped unread: one close is queued at
/// once, and the slot is freed when its `SessionClosed` is seen.
#[test]
fn review_probe_an_answer_delivered_then_dropped_is_closed() {
    use xynthex_driver::scheduler::HubNotice;
    let account = ExternalAccount {
        account: EXT,
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), [account]);
    let logon = registry.logon(auth(EXT), None).unwrap();
    let trace = logon.trace();
    assert_eq!(ingress.queued(), 1);
    registry.on_notice::<VenueOutput>(&HubNotice::Dispatched { trace, seq: 1 });
    registry.on_notice(&HubNotice::Committed {
        seq: 1,
        t: START,
        outputs: vec![VenueOutput::SessionOpened {
            session: SessionId(1),
            account: EXT,
        }],
    });
    drop(logon);
    assert_eq!(ingress.queued(), 2, "the open and its close");
    assert_eq!(registry.dead_opens_closed(), 1);
    assert_eq!(registry.sessions_of(EXT), 1, "held until SessionClosed");
    assert_eq!(
        registry.logon(auth(EXT), None).err(),
        Some(LogonRefused::SessionLimit)
    );
    registry.on_notice(&HubNotice::Committed {
        seq: 2,
        t: START,
        outputs: vec![VenueOutput::SessionClosed {
            session: SessionId(1),
            reason: CloseReason::Disconnect,
            cancelled: 0,
        }],
    });
    assert_eq!(registry.sessions_of(EXT), 0);
    assert!(registry.logon(auth(EXT), None).is_ok());
}

/// F3, the reviewer's probe as a test: the driver's end and the ingress go
/// without a seal; a waiting logon returns `RunEnded` within two seconds,
/// and a new logon is refused.
#[test]
fn review_probe_driver_gone_without_a_seal() {
    use xynthex_gateway::hub::{Hub, inbox, spawn};
    let account = ExternalAccount {
        account: EXT,
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), [account]);
    let (sink, _requests, notices) = inbox::<Out>(4, 4);
    let hub = spawn(notices, Hub::new(Arc::clone(&registry)));
    let logon = registry.logon(auth(EXT), None).unwrap();
    drop(sink);
    drop(ingress);
    let hub = hub.join().unwrap();
    assert!(hub.sealed().is_none());
    assert!(registry.is_ended());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(matches!(logon.wait(), LogonOutcome::RunEnded)));
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(2)),
        Ok(true),
        "the pending logon kept waiting"
    );
    assert_eq!(
        registry.logon(auth(EXT), None).err(),
        Some(LogonRefused::Closed)
    );
}

/// An edge's open wait: `wait_timeout` gives the pending logon back on
/// expiry, and answers when the answer is there.
#[test]
fn a_logon_wait_times_out_and_returns_the_pending_logon() {
    use xynthex_driver::scheduler::HubNotice;
    let account = ExternalAccount {
        account: EXT,
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    let (_ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), [account]);
    assert!(!registry.is_ended());
    let logon = registry.logon(auth(EXT), None).unwrap();
    let trace = logon.trace();
    let logon = logon
        .wait_timeout(std::time::Duration::from_millis(10))
        .expect_err("no answer yet");
    registry.on_notice::<VenueOutput>(&HubNotice::Dispatched { trace, seq: 1 });
    registry.on_notice(&HubNotice::Committed {
        seq: 1,
        t: START,
        outputs: vec![VenueOutput::SessionOpened {
            session: SessionId(1),
            account: EXT,
        }],
    });
    assert!(matches!(
        logon.wait_timeout(std::time::Duration::from_millis(10)),
        Ok(LogonOutcome::Opened(_))
    ));
}

/// A non-blocking close (for an async edge): pushed when there is room,
/// deferred to the registry when the reserve is full, and in every case the
/// session's one close: a second close is refused and the guard adds none.
#[test]
fn a_non_blocking_close_is_the_one_close_even_when_deferred() {
    use xynthex_driver::scheduler::{HubNotice, PushError};
    use xynthex_gateway::CloseQueued;
    let account = ExternalAccount {
        account: EXT,
        inbound_latency_ns: 0,
        max_sessions: 2,
        cancel_on_disconnect: true,
        feed: FeedId(0),
        cash: CashQ(0),
        base: BaseQ(0),
    };
    // Room for three items, one of them reserved for closes.
    let limits = IngressLimits::new(3, 1, 4).unwrap();
    let (ingress, registry) = Registry::with_ingress(limits, START, (), [account]);
    let open = |seq: u64, session: u32| {
        let logon = registry.logon(auth(EXT), None).unwrap();
        registry.on_notice::<VenueOutput>(&HubNotice::Dispatched {
            trace: logon.trace(),
            seq,
        });
        registry.on_notice(&HubNotice::Committed {
            seq,
            t: START,
            outputs: vec![VenueOutput::SessionOpened {
                session: SessionId(session),
                account: EXT,
            }],
        });
        match logon.wait() {
            LogonOutcome::Opened(s) => s,
            other => panic!("{other:?}"),
        }
    };
    let a = open(1, 1);
    let b = open(2, 2);
    assert_eq!(ingress.queued(), 2);
    // A's close takes the reserve's last slot.
    assert!(matches!(
        a.try_close(CloseReason::Logout),
        Ok(CloseQueued::Pushed(_))
    ));
    assert_eq!(ingress.queued(), 3);
    // B's finds the queue full: deferred, never blocking.
    assert_eq!(
        b.try_close(CloseReason::HeartbeatTimeout),
        Ok(CloseQueued::Deferred)
    );
    // Exactly one close each: a second is refused, the guards add none.
    assert_eq!(
        a.close(CloseReason::Logout).err(),
        Some(PushError::Producer)
    );
    assert_eq!(
        b.try_close(CloseReason::Logout).err(),
        Some(PushError::Producer)
    );
    drop(a);
    drop(b);
    assert_eq!(registry.dead_opens_closed(), 0);
    // The deferred close is retried at the next notice; the queue is
    // still full, so it stays deferred, and nothing is pushed twice.
    registry.on_notice(&HubNotice::Committed::<VenueOutput> {
        seq: 3,
        t: START,
        outputs: Vec::new(),
    });
    assert_eq!(ingress.queued(), 3);
}

// ---- 09d: report routing and the account store (gateway.md 12.1 S6, S7) ----

mod reports {
    use super::*;
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
    use xynthex_core::outputs::CoreOutput;
    use xynthex_gateway::reports::{OrderStatus, Record, ReplayCursor, RequestRef};
    use xynthex_scenarios::rm2::{ARB, MM, SPOT_ID};
    use xynthex_types::{ClOrdId, Lots, Ticks};

    fn new(s: &GatewaySession, id: u64, side: Side, qty: u64, price: u128) -> OrderCommand {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(s.id()),
            account: s.account(),
            cl_ord_id: ClOrdId(id),
            instrument: SPOT_ID,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        })
    }

    fn accounts() -> [ExternalAccount; 2] {
        [MM, ARB].map(|account| ExternalAccount {
            account,
            inbound_latency_ns: MS,
            max_sessions: 2,
            cancel_on_disconnect: false,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        })
    }

    #[derive(Default)]
    struct Edge {
        logons: Vec<(AccountId, PendingLogon)>,
        sessions: BTreeMap<AccountId, Vec<GatewaySession>>,
        step: u32,
        stopped: bool,
    }

    use std::collections::BTreeMap;

    /// S6 and S7 on a trade between two external sessions: the requester
    /// gets its responses with its reference, the owner its fills and
    /// `Done`, the store numbers every member output from 1, and each
    /// record carries the order as of its output.
    #[test]
    fn reports_go_to_their_sessions_and_the_store_with_their_state() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(Edge::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut edge = e.lock().unwrap();
            edge.step += 1;
            if edge.step == 2 {
                for a in [MM, ARB] {
                    let p = r.logon(auth(a), None).unwrap();
                    edge.logons.push((a, p));
                }
            }
            let mut opened = Vec::new();
            edge.logons.retain(|(a, p)| match p.try_answer() {
                Some(LogonOutcome::Opened(s)) => {
                    opened.push((*a, s));
                    false
                }
                Some(other) => panic!("{other:?}"),
                None => true,
            });
            for (a, s) in opened {
                edge.sessions.entry(a).or_default().push(s);
            }
            let both = edge.sessions.get(&MM).is_some_and(|v| !v.is_empty())
                && edge.sessions.get(&ARB).is_some_and(|v| !v.is_empty());
            if both && !edge.stopped {
                edge.stopped = true;
                let sell = &edge.sessions[&MM][0];
                sell.command(
                    new(sell, 1, Side::Sell, 5, 10_000),
                    RequestRef {
                        opaque: b"sell-1".to_vec(),
                        instrument: Some(SPOT_ID),
                        side: Some(Side::Sell),
                        leg: None,
                    },
                )
                .unwrap();
                let buy = &edge.sessions[&ARB][0];
                buy.command(
                    new(buy, 1, Side::Buy, 5, 10_000),
                    RequestRef {
                        opaque: b"buy-1".to_vec(),
                        instrument: Some(SPOT_ID),
                        side: Some(Side::Buy),
                        leg: None,
                    },
                )
                .unwrap();
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let fills = outputs(&tape)
            .iter()
            .filter(|o| matches!(o, VenueOutput::Core(CoreOutput::Fill(_))))
            .count();
        assert_eq!(
            fills,
            2,
            "the two orders did not trade: {:?}",
            outputs(&tape)
        );
        let edge = edge.lock().unwrap();
        for (account, opaque) in [(MM, b"sell-1".to_vec()), (ARB, b"buy-1".to_vec())] {
            let s = &edge.sessions[&account][0];
            let live: Vec<std::sync::Arc<Record>> = s.reports().drain();
            let store = s.store().unwrap();
            let all = store.replay(1, 1_000);
            // The store numbers its records from 1, without a hole.
            let positions: Vec<u64> = all.records.iter().map(|r| r.acct_seq).collect();
            assert_eq!(positions, (1..=all.latest).collect::<Vec<_>>());
            let kinds: Vec<&str> = all
                .records
                .iter()
                .map(|r| match &r.output {
                    VenueOutput::SessionOpened { .. } => "opened",
                    VenueOutput::Core(CoreOutput::Accepted { .. }) => "accepted",
                    VenueOutput::Core(CoreOutput::Fill(_)) => "fill",
                    VenueOutput::Core(CoreOutput::Done { .. }) => "done",
                    _ => "other",
                })
                .collect();
            assert_eq!(kinds, ["opened", "accepted", "fill", "done"], "{account:?}");
            // The response carries the requester and its reference.
            let accepted = &all.records[1];
            assert_eq!(accepted.requesting_session, Some(s.id()));
            assert_eq!(accepted.request_ref.as_ref().unwrap().opaque, opaque);
            let as_of = accepted.as_of.unwrap();
            assert_eq!(
                (as_of.leaves, as_of.cum_qty, as_of.status),
                (Lots(5), 0, OrderStatus::New)
            );
            // The fill and the done carry the state after them.
            let fill = all.records[2].as_of.unwrap();
            assert_eq!(
                (fill.leaves, fill.cum_qty, fill.status),
                (Lots(0), 5, OrderStatus::Filled)
            );
            assert_eq!(fill.cum_cash, 50_000);
            assert!(all.records[2].requesting_session.is_none() || account == ARB);
            // The live session got its order's reports (its open went to
            // the logon answer).
            let live_kinds: Vec<u64> = live.iter().map(|r| r.acct_seq).collect();
            assert_eq!(live_kinds, [2, 3, 4], "{account:?}");
        }
    }

    /// ADR 0028: a mode change takes its place among the session's commands,
    /// also when one drain admits them all: after those sent before it and
    /// before those sent after it, on the tape and so in a replay.
    #[test]
    fn a_position_mode_change_keeps_its_place_among_the_commands() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let r = Arc::clone(&registry);
        let mut logon: Option<PendingLogon> = None;
        let mut open: Vec<GatewaySession> = Vec::new();
        let mut steps = 0;
        let step: Box<dyn FnMut()> = Box::new(move || {
            steps += 1;
            if steps == 2 {
                logon = Some(r.logon(auth(MM), None).unwrap());
            }
            let Some(answer) = logon.as_ref().and_then(PendingLogon::try_answer) else {
                return;
            };
            logon = None;
            let LogonOutcome::Opened(s) = answer else {
                panic!("not opened")
            };
            // One step: nothing is drained between them.
            s.command(new(&s, 1, Side::Sell, 5, 10_000), RequestRef::default())
                .unwrap();
            s.position_mode(true, RequestRef::default()).unwrap();
            s.command(new(&s, 2, Side::Sell, 5, 10_000), RequestRef::default())
                .unwrap();
            s.position_mode(false, RequestRef::default()).unwrap();
            open.push(s);
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let sent: Vec<_> = tape
            .inputs
            .iter()
            .filter_map(|(_, key, i)| match i {
                VenueInput::Order(xynthex_core::exchange::CoreInput::Order(OrderCommand::New(
                    o,
                ))) => Some((key.t, key.class, format!("order {}", o.cl_ord_id.0))),
                VenueInput::PositionMode(c) => {
                    Some((key.t, key.class, format!("hedge {}", c.hedge)))
                }
                _ => None,
            })
            .collect();
        let names: Vec<&str> = sent.iter().map(|(_, _, n)| n.as_str()).collect();
        assert_eq!(names, ["order 1", "hedge true", "order 2", "hedge false"]);
        assert!(sent.iter().all(|(_, class, _)| *class == 3), "{sent:?}");
        assert!(sent.is_sorted_by_key(|(t, _, _)| *t), "{sent:?}");
        let modes = outputs(&tape)
            .iter()
            .filter(|o| matches!(o, VenueOutput::PositionModeChanged(_)))
            .count();
        assert_eq!(modes, 2, "the resting spot orders hold nothing");
    }

    /// S6 item 3: an order whose owner session closed (without cancel on
    /// disconnect) keeps reporting, to every live session of its account,
    /// and its records stay in the store.
    #[test]
    fn reports_of_a_closed_owner_go_to_the_live_sessions_of_its_account() {
        #[derive(Default)]
        struct E {
            first: Option<PendingLogon>,
            owner: Option<GatewaySession>,
            buyer: Option<PendingLogon>,
            buy: Option<GatewaySession>,
            second: Option<PendingLogon>,
            heir: Option<GatewaySession>,
            phase: u32,
        }
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let take = |p: &mut Option<PendingLogon>| -> Option<GatewaySession> {
            match p.as_ref()?.try_answer()? {
                LogonOutcome::Opened(s) => {
                    *p = None;
                    Some(s)
                }
                other => panic!("{other:?}"),
            }
        };
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.first = Some(r.logon(auth(MM), None).unwrap());
                    e.buyer = Some(r.logon(auth(ARB), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.first) {
                        e.owner = Some(s);
                    }
                    if let Some(s) = take(&mut e.buyer) {
                        e.buy = Some(s);
                    }
                    if let (Some(o), Some(_)) = (&e.owner, &e.buy) {
                        o.command(new(o, 7, Side::Sell, 3, 10_000), RequestRef::default())
                            .unwrap();
                        o.close(CloseReason::Logout).unwrap();
                        e.phase = 2;
                    }
                }
                2 => {
                    if r.sessions_of(MM) == 0 {
                        e.second = Some(r.logon(auth(MM), None).unwrap());
                        e.phase = 3;
                    }
                }
                3 => {
                    if let Some(s) = take(&mut e.second) {
                        e.heir = Some(s);
                        let b = e.buy.as_ref().unwrap();
                        b.command(new(b, 1, Side::Buy, 3, 10_000), RequestRef::default())
                            .unwrap();
                        e.phase = 4;
                    }
                }
                _ => {}
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(
            e.phase,
            4,
            "the script did not finish: {:?}",
            outputs(&tape)
        );
        let heir = e.heir.as_ref().unwrap();
        let got: Vec<std::sync::Arc<Record>> = heir.reports().drain();
        let fill = got
            .iter()
            .find(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Fill(_))))
            .expect("the heir got the closed owner's fill");
        let as_of = fill.as_of.unwrap();
        assert_eq!(as_of.owner_session, e.owner.as_ref().unwrap().id().0);
        assert_eq!((as_of.cum_qty, as_of.status), (3, OrderStatus::Filled));
        assert!(
            got.iter()
                .any(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Done { .. })))
        );
        // The store has the whole story of the account.
        let all = heir.store().unwrap().replay(1, 1_000);
        assert!(
            all.records
                .iter()
                .any(|r| matches!(r.output, VenueOutput::SessionClosed { .. }))
        );
        assert!(
            all.records
                .iter()
                .any(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Fill(_))))
        );
    }

    /// S7 back pressure: a store larger than the session's live queue,
    /// replayed from 1 through the cursor while live traffic flows; every
    /// report is delivered across requests, and the session is never
    /// closed as a slow consumer.
    #[test]
    fn a_replay_larger_than_the_live_queue_delivers_everything() {
        use xynthex_gateway::outbound::{ConnectionKind, Outbound};
        use xynthex_gateway::reports::{AccountStore, ReplayAnswer};
        let store = Arc::new(AccountStore::new(10_000));
        // 300 records, as a long session would leave.
        let registry = {
            let (_i, r) = Registry::with_ingress(IngressLimits::default(), START, (), accounts());
            r
        };
        let _ = registry;
        for n in 0..300_u64 {
            let _ = store_append(&store, n);
        }
        let live: Outbound<u64> = Outbound::new(ConnectionKind::Session, 8, || {});
        let mut cursor = ReplayCursor::new(Arc::clone(&store), 1);
        let mut got: Vec<u64> = Vec::new();
        let mut answers = 0;
        let mut live_seen = 0;
        while !cursor.done() {
            // Live traffic: fill the queue to six, then the task drains it.
            for k in 0..6 {
                let _ = live.try_push(k);
            }
            assert!(
                cursor.step(&live, 64).is_none(),
                "a replay above half the queue"
            );
            live_seen += live.drain().len();
            let ReplayAnswer {
                records,
                through,
                latest,
                gap,
            } = cursor.step(&live, 64).unwrap();
            assert_eq!(gap, None);
            assert_eq!(latest, 300);
            got.extend(records.iter().map(|r| r.acct_seq));
            assert_eq!(got.last(), Some(&through));
            answers += 1;
        }
        assert_eq!(got, (1..=300).collect::<Vec<_>>());
        assert!(answers >= 5);
        assert!(live_seen > 0);
        assert_eq!(live.state(), xynthex_gateway::outbound::OutboundState::Open);
        // A request older than the oldest kept answers with the gap first.
        let small = AccountStore::new(10);
        for n in 0..30 {
            let _ = store_append(&small, n);
        }
        let a = small.replay(1, 1_000);
        assert_eq!(a.gap, Some(21));
        assert_eq!(a.records.first().map(|r| r.acct_seq), Some(21));
        assert_eq!((a.through, a.latest), (30, 30));
        assert_eq!(small.dropped(), 20);
    }

    fn store_append(store: &xynthex_gateway::reports::AccountStore, n: u64) -> u64 {
        store.append_for_test(n)
    }
}

/// Probe P3: the registry drives a live host. A registry
/// session logs on, sends two market buys and logs out during a paced
/// R-M2 run that takes ingress and the hub together
/// (`rm2::run_with_ingress_and_hub`, the shape of `serve`); the core opens,
/// fills and closes it, the registry's slot is freed, and the run files
/// replay to the recorded hash with external participants recorded.
#[test]
fn a_registry_session_trades_on_the_live_rm2_host_and_replays() {
    use std::path::Path;
    use xynthex_core::exchange::CoreInput;
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Side};
    use xynthex_core::sessions::CloseReason;
    use xynthex_driver::scheduler::{ClockMode, IngressClock, ScriptedWall};
    use xynthex_gateway::hub::InlineHub;
    use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
    use xynthex_tape::manifest::Tier;

    struct Scripted<M, F> {
        inner: M,
        step: F,
    }
    impl<M: ClockMode, F: FnMut()> ClockMode for Scripted<M, F> {
        fn start(&mut self) {
            self.inner.start();
        }
        fn wait_until(&mut self, t: SimTime) -> Wait {
            (self.step)();
            self.inner.wait_until(t)
        }
        fn on_speed_change(&mut self, k: Speed) {
            self.inner.on_speed_change(k);
        }
        fn on_seal(&mut self) {
            self.inner.on_seal();
        }
    }
    impl<M: IngressClock, F: FnMut()> IngressClock for Scripted<M, F> {
        fn t_now(&mut self) -> (SimTime, WallNanos) {
            self.inner.t_now()
        }
        fn wait_ingress(&mut self) -> Wait {
            (self.step)();
            self.inner.wait_ingress()
        }
    }

    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg.external = vec![ExternalAccount {
        account: AccountId(100),
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    let ext = AccountId(100);
    let (instrument, qty) = xynthex_scenarios::rm2::run(&cfg)
        .tape
        .recorded
        .iter()
        .find_map(|r| match &r.input {
            VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => {
                Some((o.instrument, o.qty))
            }
            _ => None,
        })
        .unwrap();
    let (mut ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let mut hub = InlineHub::new(Arc::clone(&registry));
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1)).unwrap(), START)
        .with_signal(ingress.signal());
    let r = Arc::clone(&registry);
    let (mut calls, mut phase, mut at) = (0_u64, 0, 0_u64);
    let mut pending: Option<PendingLogon> = None;
    let mut session: Option<GatewaySession> = None;
    let step = move || {
        calls += 1;
        match phase {
            0 if calls == 200 => {
                pending = Some(r.logon(auth(ext), None).unwrap());
                phase = 1;
            }
            1 => {
                if let Some(LogonOutcome::Opened(s)) =
                    pending.as_ref().and_then(PendingLogon::try_answer)
                {
                    for cl in [1, 2] {
                        s.command(
                            OrderCommand::New(NewOrder {
                                flags: xynthex_core::orders::OrderFlags::NONE,
                                owner: xynthex_core::orders::Owner::Session(s.id()),
                                account: ext,
                                cl_ord_id: xynthex_types::ClOrdId(cl),
                                instrument,
                                side: Side::Buy,
                                qty,
                                kind: OrderKind::Market,
                            }),
                            RequestRef::default(),
                        )
                        .unwrap();
                    }
                    session = Some(s);
                    at = calls;
                    phase = 2;
                }
            }
            2 if calls == at + 200 => {
                session.take().unwrap().close(CloseReason::Logout).unwrap();
                phase = 3;
            }
            _ => {}
        }
    };
    let mut mode = Scripted {
        inner: Slowed {
            inner: paced,
            script,
            cost: 1_000_000,
        },
        step,
    };
    let run =
        xynthex_scenarios::rm2::run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut hub);
    let out = &run.tape.outputs;
    assert!(out.iter().any(|l| l.contains("SessionOpened { session: SessionId(1), account: AccountId(100) }")));
    assert!(
        out.iter()
            .any(|l| l.contains("Fill(") && l.contains("account: AccountId(100)"))
    );
    assert!(
        out.iter()
            .any(|l| l.contains("SessionClosed { session: SessionId(1), reason: Logout"))
    );
    assert!(ingress.undispatched().is_empty());
    assert_eq!(registry.sessions_of(ext), 0, "the slot is freed");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("gateway-live-rm2");
    let _ = std::fs::remove_dir_all(&dir);
    let manifest = write_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
    assert!(manifest.run.external_participants);
    assert_eq!(manifest.run.tier, Tier::External);
    let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, manifest.results.unwrap().output_hash);
}

/// The probes Q1, Q2, Q3 and Q11
/// as tests (H1, M1, M2, S6).
mod probes_q {
    use super::*;
    use std::collections::BTreeMap;
    use xynthex_core::liquidation::{LiquidationRecord, PlanOrder};
    use xynthex_core::orders::{
        CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif,
    };
    use xynthex_core::outputs::{CoreOutput, RejectReason};
    use xynthex_gateway::outbound::Outbound;
    use xynthex_gateway::reports::{
        AccountStore, Record, Reports, Request, RequestRef, SessionDirectory,
    };
    use xynthex_scenarios::rm2::{ARB, MM, SPOT_ID};
    use xynthex_types::{ClOrdId, InstrumentId, Lots, OrderId, Ticks};

    fn accounts(cod: bool) -> [ExternalAccount; 2] {
        [MM, ARB].map(|account| ExternalAccount {
            account,
            inbound_latency_ns: MS,
            max_sessions: 2,
            cancel_on_disconnect: cod,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        })
    }

    fn sell(s: &GatewaySession, id: u64) -> OrderCommand {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(s.id()),
            account: s.account(),
            cl_ord_id: ClOrdId(id),
            instrument: SPOT_ID,
            side: Side::Sell,
            qty: Lots(5),
            kind: OrderKind::Limit {
                price: Ticks(10_000),
                tif: Tif::Gtc,
            },
        })
    }

    fn rref(tag: &str) -> RequestRef {
        RequestRef {
            opaque: tag.as_bytes().to_vec(),
            instrument: None,
            side: None,
            leg: None,
        }
    }

    fn take(p: &mut Option<PendingLogon>) -> Option<GatewaySession> {
        match p.as_ref()?.try_answer()? {
            LogonOutcome::Opened(s) => {
                *p = None;
                Some(s)
            }
            other => panic!("{other:?}"),
        }
    }

    fn resting(s: &GatewaySession) -> Option<OrderId> {
        s.store()?
            .replay(1, 1_000)
            .records
            .iter()
            .find_map(|r| match r.output {
                VenueOutput::Core(CoreOutput::Accepted { order, .. }) => Some(order),
                _ => None,
            })
    }

    #[derive(Default)]
    struct E {
        p1: Option<PendingLogon>,
        p2: Option<PendingLogon>,
        a: Option<GatewaySession>,
        b: Option<GatewaySession>,
        phase: u32,
    }

    /// Q1: a cancel and a replace by OrderId of another ACCOUNT's order.
    #[test]
    fn q1_a_cancel_of_another_accounts_order() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(false));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.p2 = Some(r.logon(auth(ARB), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                    }
                    if let Some(s) = take(&mut e.p2) {
                        e.b = Some(s);
                    }
                    if let (Some(a), Some(_)) = (&e.a, &e.b) {
                        a.command(sell(a, 1), rref("mm-sell")).unwrap();
                        e.phase = 2;
                    }
                }
                2 => {
                    if let Some(order) = resting(e.a.as_ref().unwrap()) {
                        let b = e.b.as_ref().unwrap();
                        b.command(
                            OrderCommand::Cancel(CancelOrder {
                                owner: Owner::Session(b.id()),
                                order,
                            }),
                            rref("arb-cancel"),
                        )
                        .unwrap();
                        b.command(
                            OrderCommand::Replace(ReplaceOrder {
                                owner: Owner::Session(b.id()),
                                order,
                                price: Ticks(10_001),
                                qty: Lots(1),
                            }),
                            rref("arb-replace"),
                        )
                        .unwrap();
                        e.phase = 3;
                    }
                }
                _ => {}
            }
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let (mm, arb) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        // H1: the rejects are the requester's, with its reference and no
        // order fields; the owner's account hears nothing of them.
        let rejects = |rs: &[Arc<Record>]| {
            rs.iter()
                .filter(|r| {
                    matches!(
                        r.output,
                        VenueOutput::Core(
                            CoreOutput::CancelRejected { .. } | CoreOutput::ReplaceRejected { .. }
                        )
                    )
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        assert!(rejects(&mm.reports().drain()).is_empty());
        assert!(rejects(&mm.store().unwrap().replay(1, 1_000).records).is_empty());
        let heard = rejects(&arb.reports().drain());
        assert_eq!(heard.len(), 2);
        for (r, tag) in heard.iter().zip(["arb-cancel", "arb-replace"]) {
            assert_eq!(r.requesting_session, Some(arb.id()));
            assert_eq!(r.request_ref.as_ref().unwrap().opaque, tag.as_bytes());
            assert!(
                r.as_of.is_none(),
                "no order fields of another account's order"
            );
        }
        assert_eq!(
            rejects(&arb.store().unwrap().replay(1, 1_000).records),
            heard
        );
    }

    /// Q2: a cancel by OrderId of another live session of the same account.
    #[test]
    fn q2_a_cancel_of_another_sessions_order() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(false));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.p2 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                    }
                    if let Some(s) = take(&mut e.p2) {
                        e.b = Some(s);
                    }
                    if let (Some(a), Some(_)) = (&e.a, &e.b) {
                        a.command(sell(a, 1), rref("a-sell")).unwrap();
                        e.phase = 2;
                    }
                }
                2 => {
                    if let Some(order) = resting(e.a.as_ref().unwrap()) {
                        let b = e.b.as_ref().unwrap();
                        b.command(
                            OrderCommand::Cancel(CancelOrder {
                                owner: Owner::Session(b.id()),
                                order,
                            }),
                            rref("b-cancel"),
                        )
                        .unwrap();
                        e.phase = 3;
                    }
                }
                _ => {}
            }
        });
        let _tape = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let (a, b) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        // S6: a cancel by OrderId from another session of the same account:
        // the `Done` goes to the requester and to the live owner, with the
        // requester's reference and the order's fields.
        let done = |rs: Vec<Arc<Record>>| {
            rs.into_iter()
                .filter(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Done { .. })))
                .collect::<Vec<_>>()
        };
        let (to_a, to_b) = (done(a.reports().drain()), done(b.reports().drain()));
        assert_eq!(to_a.len(), 1);
        assert_eq!(to_a, to_b);
        let d = &to_a[0];
        assert_eq!(
            (d.owner_session, d.requesting_session),
            (a.id().0, Some(b.id()))
        );
        assert_eq!(d.request_ref.as_ref().unwrap().opaque, b"b-cancel");
        assert_eq!(d.as_of.unwrap().leaves, Lots(0));
    }

    /// Q11: a session with a resting order is dropped (cancel on
    /// disconnect) while a sibling session of its account is live.
    #[test]
    fn q11_a_dropped_sessions_cancels_and_its_sibling() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.p2 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                    }
                    if let Some(s) = take(&mut e.p2) {
                        e.b = Some(s);
                    }
                    if let (Some(a), Some(_)) = (&e.a, &e.b) {
                        a.command(sell(a, 1), rref("a-sell")).unwrap();
                        e.phase = 2;
                    }
                }
                2 if resting(e.a.as_ref().unwrap()).is_some() => {
                    // The client is gone: the session's guard closes it.
                    e.a = None;
                    e.phase = 3;
                }
                _ => {}
            }
        });
        let _tape = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let b = e.b.as_ref().unwrap();
        // M2: the dropped session is not live once its close is taken, so
        // its cancel on disconnect `Done` goes to the sibling session.
        let heard = b.reports().drain();
        assert!(heard.iter().any(|r| matches!(
            r.output,
            VenueOutput::Core(CoreOutput::Done {
                terminal: xynthex_core::outputs::Terminal::Cancelled(
                    xynthex_core::outputs::CancelReason::SessionClose
                ),
                ..
            })
        )));
        let stored = b.store().unwrap().replay(1, 1_000).records;
        assert!(
            stored
                .iter()
                .any(|r| matches!(r.output, VenueOutput::SessionClosed { .. }))
        );
    }

    struct Dir(BTreeMap<AccountId, Arc<AccountStore>>);
    impl SessionDirectory for Dir {
        fn account_of(&self, _: SessionId) -> Option<AccountId> {
            None
        }
        fn live(&self, _: AccountId) -> Vec<(SessionId, Outbound<Arc<Record>>)> {
            Vec::new()
        }
        fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
            self.0.get(&account).cloned()
        }
        fn take_request(&self, _: u64) -> Option<Request> {
            None
        }
    }

    /// Q3: a liquidation plan order that the core rejects.
    #[test]
    fn q3_a_rejected_liquidation_order() {
        let acct = AccountId(7);
        let dir = Dir([(acct, Arc::new(AccountStore::new(16)))]
            .into_iter()
            .collect());
        let mut reports = Reports::new();
        let x = InstrumentId(3);
        let order = |qty| PlanOrder {
            instrument: x,
            side: Side::Sell,
            qty: Lots(qty),
            limit: Ticks(1),
        };
        let plan = VenueOutput::Liquidation(LiquidationRecord::Plan {
            account: acct,
            rule: String::new(),
            orders: vec![order(10), order(5)],
        });
        let rejected = VenueOutput::Core(CoreOutput::Rejected {
            owner: Owner::Liquidation,
            cl_ord_id: ClOrdId(1),
            reason: RejectReason::NotActive,
        });
        let accepted = VenueOutput::Core(CoreOutput::Accepted {
            order: OrderId(9),
            owner: Owner::Liquidation,
            cl_ord_id: ClOrdId(2),
            instrument: x,
            limit: Ticks(1),
            side: Side::Sell,
            qty: Lots(5),
            display: None,
        });
        reports.on_committed(&dir, 5, SimTime(5), [&plan, &rejected, &accepted]);
        // M1: the reject is stored; the accept has its own order's 5 lots,
        // not the rejected 10.
        let stored = dir.0[&acct].replay(1, 100).records;
        assert_eq!(stored.len(), 2);
        assert!(matches!(
            stored[0].output,
            VenueOutput::Core(CoreOutput::Rejected {
                owner: Owner::Liquidation,
                ..
            })
        ));
        assert_eq!(stored[1].as_of.unwrap().leaves, Lots(5));
    }

    /// QA P35: the spot sale of a liquidation goes before the plan and is
    /// in no record of it; the account hears it whole, and the plan's order
    /// after it with its own side and quantity.
    #[test]
    fn p35_the_spot_sale_of_a_liquidation_is_reported() {
        use xynthex_core::ledger::collateral::{AccountState, CollateralView};
        use xynthex_core::liquidation::Outcome;
        use xynthex_core::outputs::Terminal;
        let acct = AccountId(7);
        let dir = Dir([(acct, Arc::new(AccountStore::new(16)))]
            .into_iter()
            .collect());
        let mut reports = Reports::new();
        let (spot, perp) = (InstrumentId(0), InstrumentId(3));
        let accepted = |order, instrument, side, qty| {
            VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(order),
                owner: Owner::Liquidation,
                cl_ord_id: ClOrdId(order),
                instrument,
                limit: Ticks(1),
                side,
                qty: Lots(qty),
                display: None,
            })
        };
        let done = |order| {
            VenueOutput::Core(CoreOutput::Done {
                order: OrderId(order),
                terminal: Terminal::Filled,
            })
        };
        let started = VenueOutput::Liquidation(LiquidationRecord::Started(CollateralView {
            account: acct,
            cash_usdc: 0,
            xyz: 3_000,
            equity: 0,
            collateral: 0,
            im: 2,
            mm: 1,
            state: AccountState::ReduceOnly,
            debt: 0,
        }));
        let plan = VenueOutput::Liquidation(LiquidationRecord::Plan {
            account: acct,
            rule: String::new(),
            orders: vec![PlanOrder {
                instrument: perp,
                side: Side::Buy,
                qty: Lots(6),
                limit: Ticks(1),
            }],
        });
        let ended = VenueOutput::Liquidation(LiquidationRecord::Ended {
            account: acct,
            outcome: Outcome::Recovered,
        });
        reports.on_committed(
            &dir,
            5,
            SimTime(5),
            [
                &started,
                &accepted(9, spot, Side::Sell, 150),
                &done(9),
                &plan,
                &accepted(10, perp, Side::Buy, 6),
                &done(10),
                &ended,
            ],
        );
        let stored = dir.0[&acct].replay(1, 100).records;
        assert_eq!(stored.len(), 6, "all but the plan: {stored:?}");
        let orders: Vec<_> = stored
            .iter()
            .filter(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Accepted { .. })))
            .map(|r| {
                let o = r.as_of.expect("its order's fields");
                (o.owner_session, o.instrument, o.side, o.leaves)
            })
            .collect();
        assert_eq!(
            orders,
            [
                (0, spot, Side::Sell, Lots(150)),
                (0, perp, Side::Buy, Lots(6)),
            ]
        );
    }

    /// I23 through a session: a store of 50,000
    /// records, more than the session's outbound capacity, replayed from 1
    /// in bounded steps of its cursor against the session's own live
    /// queue: every record once, in order, none put in the live queue, and
    /// the session never slow.
    #[test]
    fn a_large_store_replays_through_a_session() {
        use xynthex_gateway::outbound::{OUTBOUND_CAPACITY, OutboundState};
        use xynthex_gateway::reports::ReplayCursor;
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(false));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                        e.phase = 2;
                    }
                }
                _ => {}
            }
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        let session = e.a.as_ref().expect("the session opened");
        let store = session.store().unwrap();
        let n = 50_000_u64;
        assert!(usize::try_from(n).unwrap() > OUTBOUND_CAPACITY);
        for k in 0..n {
            let _ = store.append_for_test(k);
        }
        let latest = store.latest();
        let live = session.reports();
        let before = live.len();
        let mut cursor = ReplayCursor::new(Arc::clone(&store), 1);
        let mut got = Vec::new();
        while !cursor.done() {
            let answer = cursor
                .step(live, 1_000)
                .expect("the live queue is below half");
            assert!(answer.records.len() <= 1_000);
            got.extend(answer.records.iter().map(|r| r.acct_seq));
        }
        assert_eq!(got, (1..=latest).collect::<Vec<_>>());
        assert_eq!(live.len(), before, "no replayed record in the live queue");
        assert_eq!(live.state(), OutboundState::Open);
    }

    /// Review of d2d33f6: a session that closes by Logout learns its close
    /// live (its own `SessionClosed`, with the reason, on its queue: the
    /// FIX edge answers the Logout and the WS edge sends its close frame
    /// from it), while the cancel on disconnect `Done` of its resting order
    /// goes to the live sibling, not to it (S6 item 3).
    #[test]
    fn a_logout_reaches_its_session_and_its_cancels_the_sibling() {
        use xynthex_core::outputs::{CancelReason, Terminal};
        use xynthex_core::sessions::CloseReason;
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.p2 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                    }
                    if let Some(s) = take(&mut e.p2) {
                        e.b = Some(s);
                    }
                    if let (Some(a), Some(_)) = (&e.a, &e.b) {
                        a.command(sell(a, 1), rref("a-sell")).unwrap();
                        e.phase = 2;
                    }
                }
                2 if resting(e.a.as_ref().unwrap()).is_some() => {
                    // The connection task drains what it heard so far.
                    let _ = e.a.as_ref().unwrap().reports().drain();
                    e.a.as_ref().unwrap().close(CloseReason::Logout).unwrap();
                    e.phase = 3;
                }
                _ => {}
            }
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let (a, b) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        let to_a = a.reports().drain();
        assert!(
            to_a.iter().any(|r| matches!(
                r.output,
                VenueOutput::SessionClosed { session, reason: CloseReason::Logout, .. } if session == a.id()
            )),
            "the closing session hears its close"
        );
        let cancelled = |r: &Arc<Record>| {
            matches!(
                r.output,
                VenueOutput::Core(CoreOutput::Done {
                    terminal: Terminal::Cancelled(CancelReason::SessionClose),
                    ..
                })
            )
        };
        assert!(
            !to_a.iter().any(cancelled),
            "not a recipient of other outputs"
        );
        assert!(
            b.reports().drain().iter().any(cancelled),
            "the sibling hears the cancel"
        );
        assert_eq!(
            registry.sessions_of(MM),
            1,
            "the closed session's slot is freed"
        );
    }
}

/// The slow consumer close (R2) and the
/// Logout rule of S6.
mod slow_consumer_recheck {
    use super::*;
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
    use xynthex_core::outputs::CoreOutput;
    use xynthex_gateway::reports::{Record, RequestRef};
    use xynthex_scenarios::rm2::{ARB, MM, SPOT_ID};
    use xynthex_types::{ClOrdId, Lots, Ticks};

    fn accounts(cod: bool) -> [ExternalAccount; 2] {
        [MM, ARB].map(|account| ExternalAccount {
            account,
            inbound_latency_ns: MS,
            max_sessions: 2,
            cancel_on_disconnect: cod,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        })
    }

    fn sell(s: &GatewaySession, id: u64) -> OrderCommand {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(s.id()),
            account: s.account(),
            cl_ord_id: ClOrdId(id),
            instrument: SPOT_ID,
            side: Side::Sell,
            qty: Lots(5),
            kind: OrderKind::Limit {
                price: Ticks(10_000 + u128::from(id)),
                tif: Tif::Gtc,
            },
        })
    }

    fn rref(tag: &str) -> RequestRef {
        RequestRef {
            opaque: tag.as_bytes().to_vec(),
            instrument: None,
            side: None,
            leg: None,
        }
    }

    fn take(p: &mut Option<PendingLogon>) -> Option<GatewaySession> {
        match p.as_ref()?.try_answer()? {
            LogonOutcome::Opened(s) => {
                *p = None;
                Some(s)
            }
            other => panic!("{other:?}"),
        }
    }

    #[derive(Default)]
    struct E {
        p1: Option<PendingLogon>,
        p2: Option<PendingLogon>,
        a: Option<GatewaySession>,
        b: Option<GatewaySession>,
        phase: u32,
    }

    /// Coordinator decision on S6: on a client
    /// Logout the edge waits until the session's in-flight count is zero
    /// (`GatewaySession::in_flight`) before taking the close, so the ack of
    /// an order sent just before the Logout reaches its own session; then
    /// the session hears its close.
    #[test]
    fn a_logout_waits_for_the_acks_of_its_orders() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let heard: Arc<std::sync::Mutex<Vec<Arc<Record>>>> = Arc::default();
        let h = Arc::clone(&heard);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            if let Some(a) = &e.a {
                h.lock().unwrap().extend(a.reports().drain());
            }
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        s.command(sell(&s, 1), rref("a-sell")).unwrap();
                        // The client's Logout arrives now: the edge holds it.
                        e.a = Some(s);
                        e.phase = 2;
                    }
                }
                2 if e.a.as_ref().unwrap().in_flight() == 0 => {
                    e.a.as_ref().unwrap().close(CloseReason::Logout).unwrap();
                    e.phase = 3;
                }
                _ => {}
            }
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let mut heard = heard.lock().unwrap().clone();
        heard.extend(e.a.as_ref().unwrap().reports().drain());
        let accepted = heard
            .iter()
            .position(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Accepted { .. })))
            .expect("the ack reached its own session");
        let closed = heard
            .iter()
            .position(|r| {
                matches!(
                    r.output,
                    VenueOutput::SessionClosed {
                        reason: CloseReason::Logout,
                        ..
                    }
                )
            })
            .expect("then its close");
        assert!(accepted < closed);
    }

    /// R2: a slow session (its queue overflows) closed by
    /// the edge with `SlowConsumer` while a sibling of its account reads:
    /// the slow session leaves the live set, the cancel on disconnect
    /// `Done` of every resting order reaches the sibling, the store records
    /// the close, and the slot is freed.
    #[test]
    fn a_slow_consumer_close_and_its_sibling() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        // A live queue of 4: the slow session overflows on its two acks and
        // three cancel rejects; the sibling, reading at every step, takes
        // the two cancel on disconnect `Done`s of one input.
        let registry = registry.with_limits(1_000, 4);
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let heard: Arc<std::sync::Mutex<Vec<Arc<Record>>>> = Arc::default();
        let h = Arc::clone(&heard);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            // The sibling reads at every step; the slow session never does.
            if let Some(b) = &e.b {
                h.lock().unwrap().extend(b.reports().drain());
            }
            match e.phase {
                0 => {
                    e.p1 = Some(r.logon(auth(MM), None).unwrap());
                    e.p2 = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.p1) {
                        e.a = Some(s);
                    }
                    if let Some(s) = take(&mut e.p2) {
                        e.b = Some(s);
                    }
                    if let (Some(a), Some(_)) = (&e.a, &e.b) {
                        for id in 1..=2 {
                            a.command(sell(a, id), rref("a-sell")).unwrap();
                        }
                        for _ in 0..3 {
                            let cancel = OrderCommand::Cancel(xynthex_core::orders::CancelOrder {
                                owner: Owner::Session(a.id()),
                                order: xynthex_types::OrderId(999),
                            });
                            a.command(cancel, rref("a-cancel")).unwrap();
                        }
                        e.phase = 2;
                    }
                }
                2 if e.a.as_ref().unwrap().reports().take_slow_close() => {
                    let a = e.a.as_ref().unwrap();
                    a.close(CloseReason::SlowConsumer).unwrap();
                    e.phase = 3;
                }
                _ => {}
            }
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        let (a, b) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        let mut heard = heard.lock().unwrap().clone();
        heard.extend(b.reports().drain());
        assert_eq!(
            a.reports().state(),
            xynthex_gateway::outbound::OutboundState::Slow
        );
        assert_eq!(
            b.reports().state(),
            xynthex_gateway::outbound::OutboundState::Open
        );
        let cancels = heard
            .iter()
            .filter(|r| {
                matches!(
                    r.output,
                    VenueOutput::Core(CoreOutput::Done {
                        terminal: xynthex_core::outputs::Terminal::Cancelled(
                            xynthex_core::outputs::CancelReason::SessionClose
                        ),
                        ..
                    })
                )
            })
            .count();
        assert_eq!(
            cancels, 2,
            "every resting order's cancel reaches the sibling"
        );
        assert!(
            a.store()
                .unwrap()
                .replay(1, 1_000)
                .records
                .iter()
                .any(|r| matches!(
                    r.output,
                    VenueOutput::SessionClosed {
                        reason: CloseReason::SlowConsumer,
                        ..
                    }
                ))
        );
        assert_eq!(
            registry.sessions_of(MM),
            1,
            "the slow session's slot is freed"
        );
    }

    /// The hub inline, and a check between two notices: right after the
    /// `Dispatched` of the session's order, before its `Committed`, the
    /// command is still in flight and its ack is not on the queue yet.
    struct Checked {
        inline: InlineHub,
        session: Arc<std::sync::Mutex<Option<GatewaySession>>>,
        /// `in_flight` seen right after each `Dispatched` of the session.
        after_dispatch: Arc<std::sync::Mutex<Vec<usize>>>,
    }

    impl xynthex_driver::scheduler::HubSink<Out> for Checked {
        fn dispatched(
            &mut self,
            trace: xynthex_driver::scheduler::Trace,
            seq: u64,
        ) -> Result<(), xynthex_driver::scheduler::HubGone> {
            xynthex_driver::scheduler::HubSink::<Out>::dispatched(&mut self.inline, trace, seq)?;
            if let Some(s) = self.session.lock().unwrap().as_ref() {
                self.after_dispatch.lock().unwrap().push(s.in_flight());
            }
            Ok(())
        }
        fn committed(
            &mut self,
            seq: u64,
            t: SimTime,
            outputs: &[Out],
        ) -> Result<(), xynthex_driver::scheduler::HubGone> {
            self.inline.committed(seq, t, outputs)
        }
        fn sealed(
            &mut self,
            results: &xynthex_driver::scheduler::RunResults,
        ) -> Result<(), xynthex_driver::scheduler::HubGone> {
            xynthex_driver::scheduler::HubSink::<Out>::sealed(&mut self.inline, results)
        }
    }

    /// The S6 close drain: a session's command stays in flight until the
    /// hub has routed its response to the session, not only until it is
    /// dispatched (between the two notices it is still 1). An edge that
    /// closes as soon as `in_flight` is 0 sees the ack before its
    /// `SessionClosed`. Counting at dispatch (the old rule) fails here.
    #[test]
    fn a_command_is_in_flight_until_its_ack_is_routed() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        let shared: Arc<std::sync::Mutex<Option<GatewaySession>>> = Arc::default();
        let after_dispatch: Arc<std::sync::Mutex<Vec<usize>>> = Arc::default();
        let heard: Arc<std::sync::Mutex<Vec<Arc<Record>>>> = Arc::default();
        let (r, sh, h) = (
            Arc::clone(&registry),
            Arc::clone(&shared),
            Arc::clone(&heard),
        );
        let mut pending: Option<PendingLogon> = None;
        let mut phase = 0;
        let step: Box<dyn FnMut()> = Box::new(move || {
            if let Some(s) = sh.lock().unwrap().as_ref() {
                h.lock().unwrap().extend(s.reports().drain());
            }
            match phase {
                0 => {
                    pending = Some(r.logon(auth(MM), None).unwrap());
                    phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut pending) {
                        s.command(sell(&s, 1), rref("a-sell")).unwrap();
                        *sh.lock().unwrap() = Some(s);
                        phase = 2;
                    }
                }
                // The client's Logout came with the order: the edge closes
                // as soon as nothing is in flight.
                2 if sh.lock().unwrap().as_ref().unwrap().in_flight() == 0 => {
                    sh.lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .close(CloseReason::Logout)
                        .unwrap();
                    phase = 3;
                }
                _ => {}
            }
        });
        let hub = Checked {
            inline: InlineHub::new(Arc::clone(&registry)),
            session: Arc::clone(&shared),
            after_dispatch: Arc::clone(&after_dispatch),
        };
        let _ = run_on_accounts(ingress, &[(MM, 2), (ARB, 2)], 60_000, step, hub);
        let session = shared.lock().unwrap().take().unwrap();
        let mut heard = heard.lock().unwrap().clone();
        heard.extend(session.reports().drain());
        // Between the order's `Dispatched` and `Committed`, still in flight.
        assert_eq!(after_dispatch.lock().unwrap().first(), Some(&1));
        let ack = heard
            .iter()
            .position(|r| matches!(r.output, VenueOutput::Core(CoreOutput::Accepted { .. })))
            .expect("the ack reached the session");
        let closed = heard
            .iter()
            .position(|r| {
                matches!(
                    r.output,
                    VenueOutput::SessionClosed {
                        reason: CloseReason::Logout,
                        ..
                    }
                )
            })
            .expect("then the close");
        assert!(ack < closed);
    }

    /// 13.6: commands pushed and never dispatched are the session's
    /// `pending_commands` after the run has ended, with their request
    /// reference, so the edge answers each `RunEnded`; their allowance is
    /// released.
    #[test]
    fn commands_left_at_the_seal_are_pending() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts(true));
        let shared: Arc<std::sync::Mutex<Option<GatewaySession>>> = Arc::default();
        let (r, sh) = (Arc::clone(&registry), Arc::clone(&shared));
        let op = ingress.handles().operator();
        let mut pending: Option<PendingLogon> = None;
        let mut phase = 0;
        let step: Box<dyn FnMut()> = Box::new(move || match phase {
            0 => {
                pending = Some(r.logon(auth(MM), None).unwrap());
                phase = 1;
            }
            1 => {
                if let Some(s) = take(&mut pending) {
                    // The stop first, then two orders behind it: never
                    // dispatched.
                    op.stop().unwrap();
                    for (cl, tag) in [(1, "late-1"), (2, "late-2")] {
                        s.command(sell(&s, cl), rref(tag)).unwrap();
                    }
                    *sh.lock().unwrap() = Some(s);
                    phase = 2;
                }
            }
            _ => {}
        });
        let _ = run_on_accounts(
            ingress,
            &[(MM, 2), (ARB, 2)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        assert!(registry.is_ended());
        let session = shared.lock().unwrap().take().unwrap();
        let left: Vec<Vec<u8>> = session
            .pending_commands()
            .into_iter()
            .map(|(_, _, r)| r.opaque)
            .collect();
        assert_eq!(left, [b"late-1".to_vec(), b"late-2".to_vec()]);
        assert_eq!(session.in_flight(), 0, "released at the seal");
    }
}

/// Session takeover (gateway.md 5.2 step 2a) against the real core: a logon
/// over the account's limit that asks for it closes the account's other
/// session as a `Logout` (its cancel on disconnect cancels its orders) and
/// opens once the hub has seen that close; the core sees a close, then an
/// open, and never refuses it. Only the proved account's sessions are
/// closed; without the flag the logon is refused as before.
mod takeover {
    use super::*;
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
    use xynthex_core::outputs::{CancelReason, CoreOutput, Terminal};
    use xynthex_scenarios::rm2::{ARB, MM, SPOT_ID};
    use xynthex_types::{ClOrdId, Lots, OrderId, Ticks};

    /// `MM` and `ARB`, one session each, cancel on disconnect on.
    fn accounts() -> [ExternalAccount; 2] {
        [MM, ARB].map(|account| ExternalAccount {
            account,
            inbound_latency_ns: MS,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(0),
            cash: CashQ(0),
            base: BaseQ(0),
        })
    }

    fn sell(s: &GatewaySession) -> OrderCommand {
        OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Session(s.id()),
            account: s.account(),
            cl_ord_id: ClOrdId(1),
            instrument: SPOT_ID,
            side: Side::Sell,
            qty: Lots(5),
            kind: OrderKind::Limit {
                price: Ticks(10_000),
                tif: Tif::Gtc,
            },
        })
    }

    fn take(p: &mut Option<PendingLogon>) -> Option<GatewaySession> {
        match p.as_ref()?.try_answer()? {
            LogonOutcome::Opened(s) => {
                *p = None;
                Some(s)
            }
            other => panic!("{other:?}"),
        }
    }

    fn resting(s: &GatewaySession) -> Option<OrderId> {
        s.store()?
            .replay(1, 1_000)
            .records
            .iter()
            .find_map(|r| match r.output {
                VenueOutput::Core(CoreOutput::Accepted { order, .. }) => Some(order),
                _ => None,
            })
    }

    #[derive(Default)]
    struct E {
        first: Option<PendingLogon>,
        a: Option<GatewaySession>,
        refused: Option<LogonRefused>,
        second: Option<PendingLogon>,
        b: Option<GatewaySession>,
        phase: u32,
    }

    fn closes(tape: &Tape) -> Vec<(usize, SessionClose)> {
        tape.inputs
            .iter()
            .enumerate()
            .filter_map(|(n, (_, _, i))| match i {
                VenueInput::SessionClose(c) => Some((n, *c)),
                _ => None,
            })
            .collect()
    }

    fn opens(tape: &Tape) -> Vec<usize> {
        tape.inputs
            .iter()
            .enumerate()
            .filter(|(_, (_, _, i))| matches!(i, VenueInput::SessionOpen(_)))
            .map(|(n, _)| n)
            .collect()
    }

    fn no_core_session_limit(tape: &Tape) {
        let out = outputs(tape);
        assert!(
            !out.iter().any(|o| matches!(
                o,
                VenueOutput::SessionOpenRejected {
                    reason: OpenReject::SessionLimit,
                    ..
                }
            )),
            "the core's SessionLimit backstop was hit: {out:?}"
        );
    }

    /// The same account from another connection: a plain logon is refused
    /// at the edge (untaped, nothing closed); the takeover closes the old
    /// session with `Logout`, its cancel on disconnect cancels its resting
    /// order, and the new session opens after the close.
    #[test]
    fn a_takeover_closes_the_accounts_other_session_and_opens() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.first = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.first) {
                        s.command(sell(&s), RequestRef::default()).unwrap();
                        e.a = Some(s);
                        e.phase = 2;
                    }
                }
                2 if resting(e.a.as_ref().unwrap()).is_some() => {
                    // Without the flag: refused as before, nothing pushed.
                    e.refused = r.logon(auth(MM), None).err();
                    e.second = Some(r.logon_takeover(auth(MM), None, || {}).unwrap());
                    e.phase = 3;
                }
                3 => {
                    if let Some(s) = take(&mut e.second) {
                        e.b = Some(s);
                        e.phase = 4;
                    }
                }
                _ => {}
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 1), (ARB, 1)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 4, "the takeover opened");
        assert_eq!(e.refused, Some(LogonRefused::SessionLimit));
        let (a, b) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        assert!(a.taken_over());
        assert!(!b.taken_over());
        assert_ne!(a.id(), b.id());
        // The core saw the old session's close (a Logout), then the open.
        let closes = closes(&tape);
        assert_eq!(
            closes.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            [SessionClose {
                session: a.id(),
                reason: CloseReason::Logout
            }]
        );
        let opens = opens(&tape);
        assert_eq!(opens.len(), 2);
        assert!(closes[0].0 < opens[1]);
        no_core_session_limit(&tape);
        // Cancel on disconnect: the old session's resting order is cancelled
        // by its close, and its `SessionClosed` counts it.
        let order = resting(a).unwrap();
        let out = outputs(&tape);
        assert!(
            out.iter().any(|o| matches!(
                o,
                VenueOutput::Core(CoreOutput::Done {
                    order: id,
                    terminal: Terminal::Cancelled(CancelReason::SessionClose),
                    ..
                }) if *id == order
            )),
            "{out:?}"
        );
        assert!(out.iter().any(|o| matches!(
            o,
            VenueOutput::SessionClosed { session, cancelled: 1, .. } if *session == a.id()
        )));
        // The old session hears its own close; the slot is the new one's.
        assert!(a.reports().drain().iter().any(|r| matches!(
            r.output,
            VenueOutput::SessionClosed { session, reason: CloseReason::Logout, .. } if session == a.id()
        )));
        assert_eq!(registry.sessions_of(MM), 1);
    }

    /// Another account's session is never closed: a takeover proved for
    /// `ARB` opens `ARB`'s own session and leaves `MM`'s open; at `ARB`'s
    /// own limit with nothing it can close (its open is pending) it is
    /// refused.
    #[test]
    fn a_takeover_never_closes_another_accounts_session() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.first = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.first) {
                        e.a = Some(s);
                        e.second = Some(r.logon_takeover(auth(ARB), None, || {}).unwrap());
                        // ARB's one slot is its pending open: nothing to take.
                        e.refused = r.logon_takeover(auth(ARB), None, || {}).err();
                        e.phase = 2;
                    }
                }
                2 => {
                    if let Some(s) = take(&mut e.second) {
                        e.b = Some(s);
                        e.phase = 3;
                    }
                }
                _ => {}
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 1), (ARB, 1)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.phase, 3);
        assert_eq!(e.refused, Some(LogonRefused::SessionLimit));
        let (a, b) = (e.a.as_ref().unwrap(), e.b.as_ref().unwrap());
        assert_eq!((a.account(), b.account()), (MM, ARB));
        assert!(!a.taken_over());
        assert!(closes(&tape).is_empty(), "no session was closed");
        assert_eq!(
            (registry.sessions_of(MM), registry.sessions_of(ARB)),
            (1, 1)
        );
        no_core_session_limit(&tape);
    }

    /// Without the flag nothing changes: a second logon of the account is
    /// refused at the edge, untaped, and the session it would have taken
    /// stays open.
    #[test]
    fn without_the_flag_the_logon_is_refused_as_before() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.first = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.first) {
                        e.a = Some(s);
                        e.refused = r.logon(auth(MM), None).err();
                        e.phase = 2;
                    }
                }
                _ => {}
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 1), (ARB, 1)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert_eq!(e.refused, Some(LogonRefused::SessionLimit));
        assert!(!e.a.as_ref().unwrap().taken_over());
        assert!(closes(&tape).is_empty());
        assert_eq!(opens(&tape).len(), 1, "the refusal is untaped");
        assert_eq!(registry.sessions_of(MM), 1);
    }

    /// A takeover whose logon is gone before the close is seen (the
    /// client's open wait ended) pushes no open: the slot it waited for is
    /// left free.
    #[test]
    fn a_takeover_given_up_pushes_no_open() {
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), accounts());
        let edge = Arc::new(std::sync::Mutex::new(E::default()));
        let e = Arc::clone(&edge);
        let r = Arc::clone(&registry);
        let step: Box<dyn FnMut()> = Box::new(move || {
            let mut e = e.lock().unwrap();
            match e.phase {
                0 => {
                    e.first = Some(r.logon(auth(MM), None).unwrap());
                    e.phase = 1;
                }
                1 => {
                    if let Some(s) = take(&mut e.first) {
                        e.a = Some(s);
                        drop(r.logon_takeover(auth(MM), None, || {}).unwrap());
                        e.phase = 2;
                    }
                }
                _ => {}
            }
        });
        let tape = run_on_accounts(
            ingress,
            &[(MM, 1), (ARB, 1)],
            60_000,
            step,
            InlineHub::new(Arc::clone(&registry)),
        );
        let e = edge.lock().unwrap();
        assert!(e.a.as_ref().unwrap().taken_over());
        assert_eq!(closes(&tape).len(), 1);
        assert_eq!(opens(&tape).len(), 1, "no open for a logon that is gone");
        assert_eq!(registry.sessions_of(MM), 0);
    }
}
