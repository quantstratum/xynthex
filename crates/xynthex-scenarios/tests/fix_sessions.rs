//! XM4-10: FIX sessions over the real core (`docs/design/gateway.md` 12.3
//! and the session fixtures of 12.10), socketless: each client is a raw FIX
//! 4.4 writer and reader on an in-memory stream served by
//! `FixEdge::serve_connection`, and the driver runs paced on the real wall
//! clock on its own thread, with the hub inline, so a logon waits for its
//! real `SessionOpened`.
//!
//! The harness types (control and arrival payloads, hooks, core, tape) are
//! those of `gateway_sessions.rs`.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use xynthex_core::sessions::CloseReason;
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::scheduler::{
    Admitted, AgentCx, ArrivalFromIngress, CalendarCx, ControlEvent, CoreEvent, CoreMachine,
    CoreOutput, Dispatcher, EventQueue, FromIngress, Hooks, IngressKind, IngressLimits, InputTape,
    Limits, OperatorHandle, OrderKey, Paced, RouteCx, RunEnd, RunResults, ScheduleError,
    SessionAdmitted, Speed, SystemWall, Trace,
};
use xynthex_driver::session::{IngressSession, core_input};
use xynthex_fix::{ConnectionEnd, FixConfig, FixEdge, close_reason_of};
use xynthex_gateway::auth::{
    AccountRole, EXPIRED_REASON, REVOKED_REASON, SignedTokenClaims, SignedTokenSigner,
    SignedTokenVerifier, TokenKind, default_scopes, now_unix_secs,
};
use xynthex_gateway::hub::{InlineHub, VenueOutputs};
use xynthex_gateway::{Credentials, ExternalAccount, Registry};
use xynthex_scenarios::rm2::{Rm2Config, START, external_venue};
use xynthex_types::{AccountId, Decimal, Seq, SimTime};

/// The external account: one of the venue's accounts whose agent the
/// harness does not run.
const EXT: AccountId = AccountId(3);
const SECRET: &str = "pw-ext-3";
/// A second external account, the counterparty of the fill fixtures.
const EXT2: AccountId = AccountId(2);
const SECRET2: &str = "pw-ext-2";
const CLIENT_C: &str = "CLIENTC";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    Item(Admitted<IngressSession>),
}

impl ControlEvent for Ctl {
    fn is_stop(&self) -> bool {
        matches!(
            self,
            Self::Item(Admitted {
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

/// The gateway, the FIX edge, and the driver on its own thread.
struct Harness {
    registry: Arc<Registry>,
    /// While set, the feed view gives no answer (a stalled hub).
    stalled: Arc<std::sync::atomic::AtomicBool>,
    /// The definition subscription the edge made (12.5), for the test to
    /// release definitions and status changes into.
    subscribed: Subscribed,
    /// The statuses of the test view.
    statuses: Statuses,
    /// The latch on the test view's answers.
    latch: Arc<Latch>,
    /// Answers the view gave while stalled.
    stalled_calls: Arc<std::sync::atomic::AtomicUsize>,
    operator: OperatorHandle<IngressSession>,
    edge: Arc<FixEdge>,
    driver: Option<JoinHandle<Tape>>,
    /// The `SessionClosed` outputs the hub has seen.
    closed: Closed,
    pending_driver: Option<Box<dyn FnOnce() -> JoinHandle<Tape> + Send>>,
    gate: Gate,
}

/// What a harness may add to the edge: signed tokens, rate limits, and
/// the second account without its declared CompID (issues #27, #28).
#[derive(Default)]
struct Extras {
    verifier: Option<xynthex_gateway::SignedTokenVerifier>,
    limiter: xynthex_gateway::RateLimiter,
    undeclared_ext2: bool,
    /// The first account starts in hedge mode (ADR 0028).
    hedged: bool,
}

/// The CompIDs of the external account: two, so two sessions can coexist.
const CLIENT_A: &str = "CLIENTA";
const CLIENT_B: &str = "CLIENTB";

impl Harness {
    /// `max_sessions` for the account; the driver starts at once unless
    /// `hold` (it then starts with [`Harness::start_driver`]).
    fn new(max_sessions: u32, open_wait: Duration, hold: bool) -> Self {
        Self::with_limits(max_sessions, open_wait, hold, IngressLimits::default())
    }

    /// As [`Harness::new`], with ingress `limits`.
    fn with_limits(
        max_sessions: u32,
        open_wait: Duration,
        hold: bool,
        limits: IngressLimits,
    ) -> Self {
        Self::build(max_sessions, open_wait, hold, limits, None)
    }

    /// As [`Harness::new`], with signed token logons checked by `verifier`
    /// (ADR 0019).
    fn signed(max_sessions: u32, verifier: SignedTokenVerifier) -> Self {
        Self::with_extras(
            max_sessions,
            Extras {
                verifier: Some(verifier),
                ..Extras::default()
            },
        )
    }

    /// As [`Harness::new`], with `retention` records per account store.
    fn with_retention(max_sessions: u32, retention: usize) -> Self {
        Self::build(
            max_sessions,
            Duration::from_secs(10),
            false,
            IngressLimits::default(),
            Some((retention, 8192)),
        )
    }

    /// As [`Harness::new`], with `capacity` messages per session's live
    /// queue.
    fn with_capacity(max_sessions: u32, capacity: usize) -> Self {
        Self::build(
            max_sessions,
            Duration::from_secs(10),
            false,
            IngressLimits::default(),
            Some((1 << 16, capacity)),
        )
    }

    fn build(
        max_sessions: u32,
        open_wait: Duration,
        hold: bool,
        limits: IngressLimits,
        store_limits: Option<(usize, usize)>,
    ) -> Self {
        Self::build_with(
            max_sessions,
            open_wait,
            hold,
            limits,
            store_limits,
            Extras::default(),
        )
    }

    /// As [`Harness::new`], with the edge's `extras`.
    fn with_extras(max_sessions: u32, extras: Extras) -> Self {
        Self::build_with(
            max_sessions,
            Duration::from_secs(10),
            false,
            IngressLimits::default(),
            None,
            extras,
        )
    }

    fn build_with(
        max_sessions: u32,
        open_wait: Duration,
        hold: bool,
        limits: IngressLimits,
        store_limits: Option<(usize, usize)>,
        extras: Extras,
    ) -> Self {
        let account = ExternalAccount {
            account: EXT,
            inbound_latency_ns: 0,
            max_sessions,
            cancel_on_disconnect: true,
            feed: xynthex_types::FeedId(1),
            cash: xynthex_types::CashQ(0),
            base: xynthex_types::BaseQ(0),
        };
        let (ingress, registry) = Registry::with_ingress(
            limits,
            START,
            (),
            [
                account,
                ExternalAccount {
                    account: EXT2,
                    max_sessions: 1,
                    ..account
                },
            ],
        );
        let registry = match store_limits {
            Some((retention, capacity)) => registry.with_limits(retention, capacity),
            None => registry,
        };
        let operator = ingress.handles().operator();
        let credentials = Arc::new(
            Credentials::new([
                (EXT, SECRET.as_bytes().to_vec()),
                (EXT2, SECRET2.as_bytes().to_vec()),
            ])
            .unwrap(),
        );
        let mut comp_ids = BTreeMap::new();
        comp_ids.insert(CLIENT_A.to_owned(), EXT);
        comp_ids.insert(CLIENT_B.to_owned(), EXT);
        if !extras.undeclared_ext2 {
            comp_ids.insert(CLIENT_C.to_owned(), EXT2);
        }
        let config = FixConfig {
            target_comp_id: "XYNTHEX".to_owned(),
            comp_ids,
            open_wait,
            max_heartbeat_secs: xynthex_fix::DEFAULT_MAX_HEARTBEAT_SECS,
            max_connections: 8,
            cash_decimals: 6,
            xyz_quantum: "0.0001".to_owned(),
        };
        let stalled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let subscribed = Subscribed::default();
        let statuses = Statuses::default();
        let latch = Arc::new(Latch::default());
        let stalled_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let views: Arc<dyn xynthex_fix::ViewSource> = Arc::new(SlowView {
            listed: listed(&Rm2Config::short(7)),
            specs: xynthex_scenarios::rm2::listings(&Rm2Config::short(7))
                .into_iter()
                .map(|(spec, _)| spec)
                .collect(),
            latch: Arc::clone(&latch),
            stalled: Arc::clone(&stalled),
            stalled_calls: Arc::clone(&stalled_calls),
            subscribed: subscribed.clone(),
            statuses: statuses.clone(),
        });
        let edge = Arc::new(
            FixEdge::new_with_verifier(
                Arc::clone(&registry),
                credentials,
                extras.verifier,
                config,
                views,
            )
            .unwrap()
            .with_rate_limiter(extras.limiter),
        );
        let hub_registry = Arc::clone(&registry);
        let gate = Gate::default();
        let driver_gate = gate.clone();
        let closed = Closed::default();
        let hub_closed = closed.clone();
        let hedged: &[AccountId] = if extras.hedged { &[EXT] } else { &[] };
        let start = move || {
            std::thread::spawn(move || {
                let hub = Watched {
                    hub: InlineHub::of(
                        xynthex_gateway::hub::Hub::new(hub_registry)
                            .with_hedged(hedged.iter().copied()),
                    ),
                    closed: hub_closed,
                };
                drive(ingress, hub, driver_gate, hedged)
            })
        };
        let mut h = Self {
            registry,
            stalled,
            subscribed,
            statuses,
            latch,
            stalled_calls,
            operator,
            edge,
            gate,
            driver: None,
            closed,
            pending_driver: Some(Box::new(start)),
        };
        if !hold {
            h.start_driver();
        }
        h
    }

    fn start_driver(&mut self) {
        if let Some(start) = self.pending_driver.take() {
            self.driver = Some(start());
        }
    }

    /// Waits until the hub has seen `closes` session closes in all (a
    /// latch, bounded only to fail instead of hanging), then stops the run
    /// and returns its tape. The operator's stop is admitted at
    /// `t_last + 1 ns`, ahead of any session item still queued (ingress,
    /// gateway.md 4), so a close pushed but not yet drained would lose to
    /// it in the same drain and never reach the tape: every test names the
    /// closes it expects, and none is cut off by the stop.
    fn finish(mut self, closes: u64) -> Tape {
        self.start_driver();
        self.closed.wait_for(closes);
        self.operator.stop().unwrap();
        self.driver.take().unwrap().join().unwrap()
    }
}

/// The dispatch loop over the venue, paced on the real wall at `k = 1`,
/// until the operator's stop.
fn drive(
    mut ingress: xynthex_driver::scheduler::Ingress<IngressSession>,
    mut hub: Watched,
    gate: Gate,
    hedged: &[AccountId],
) -> Tape {
    let cfg = Rm2Config::short(7);
    let (venue, mut setter) = external_venue(&cfg, &[(EXT, 2), (EXT2, 2)]);
    let venue = venue
        .with_hedged(hedged.iter().copied(), Vec::new())
        .unwrap();
    let mut core = Core(venue);
    let mut queue: EventQueue<Ctl, Arr, ()> = EventQueue::new();
    queue
        .reserve_system(START, xynthex_driver::scheduler::SystemStep::Listing)
        .unwrap();
    let limits = Limits {
        class4_per_instant: NonZeroU64::new(1_000).unwrap(),
    };
    let mut mode = Gated {
        inner: Paced::new(SystemWall::new(), Speed::new(Decimal::ONE).unwrap(), START)
            .with_signal(ingress.signal()),
        gate,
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

fn opens(tape: &Tape) -> usize {
    tape.inputs
        .iter()
        .filter(|(_, _, i)| matches!(i, VenueInput::SessionOpen(_)))
        .count()
}

fn closes(tape: &Tape) -> Vec<CloseReason> {
    tape.inputs
        .iter()
        .filter_map(|(_, _, i)| match i {
            VenueInput::SessionClose(c) => Some(c.reason),
            _ => None,
        })
        .collect()
}

/// `SendingTime (52)` now, in UTC, `YYYYMMDD-HH:MM:SS.sss`.
fn sending_time() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let secs = now.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = i64::try_from(days).unwrap() + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}:{:02}:{:02}.{:03}",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

/// One FIX 4.4 frame from `fields` (after 35, without header numbers the
/// caller gives).
fn frame(msg_type: &str, sender: &str, seq: u64, body: &[(u32, String)]) -> Vec<u8> {
    let mut b = format!(
        "35={msg_type}\x0149={sender}\x0156=XYNTHEX\x0134={seq}\x0152={}\x01",
        sending_time()
    );
    for (tag, value) in body {
        b.push_str(&format!("{tag}={value}\x01"));
    }
    let mut out = format!("8=FIX.4.4\x019={}\x01{b}", b.len()).into_bytes();
    let sum: u32 = out.iter().map(|&c| u32::from(c)).sum::<u32>() % 256;
    out.extend_from_slice(format!("10={sum:03}\x01").as_bytes());
    out
}

/// A raw FIX client on one end of an in-memory stream.
struct Client {
    io: DuplexStream,
    buf: Vec<u8>,
    /// The last frame read, as bytes.
    last: Vec<u8>,
}

type Msg = BTreeMap<u32, String>;

impl Client {
    async fn send(&mut self, bytes: &[u8]) {
        self.io.write_all(bytes).await.unwrap();
    }

    /// The next frame, or `None` when the server closed the stream.
    async fn recv(&mut self) -> Option<Msg> {
        loop {
            if let Some(end) = find_end(&self.buf) {
                let frame: Vec<u8> = self.buf.drain(..end).collect();
                let text = String::from_utf8_lossy(&frame).into_owned();
                self.last.clone_from(&frame);
                return Some(
                    text.split('\x01')
                        .filter(|f| !f.is_empty())
                        .filter_map(|f| f.split_once('='))
                        .map(|(t, v)| (t.parse().unwrap(), v.to_owned()))
                        .collect(),
                );
            }
            let mut chunk = [0u8; 4096];
            let n = tokio::time::timeout(Duration::from_secs(30), self.io.read(&mut chunk))
                .await
                .expect("the server answered")
                .unwrap_or(0);
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// Reads to the end of the stream (the server's disconnect).
    async fn closed(&mut self) {
        while self.recv().await.is_some() {}
    }
}

/// The end of the first complete frame in `buf` (after `10=xxx\x01`).
fn find_end(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 7 <= buf.len() {
        if (i == 0 || buf[i - 1] == 1) && buf[i..].starts_with(b"10=") {
            return buf[i..].iter().position(|&c| c == 1).map(|p| i + p + 1);
        }
        i += 1;
    }
    None
}

/// A Logon from `sender` with the given overrides.
fn logon(sender: &str, seq: u64, extra: &[(u32, &str)], password: &str, reset: bool) -> Vec<u8> {
    let mut body: Vec<(u32, String)> = vec![(98, "0".into()), (108, "30".into())];
    if reset {
        body.push((141, "Y".into()));
    }
    body.push((553, EXT.0.to_string()));
    body.push((554, password.into()));
    for (t, v) in extra {
        body.retain(|(bt, _)| bt != t);
        body.push((*t, (*v).to_owned()));
    }
    frame("A", sender, seq, &body)
}

/// Connects a client to the edge: the server half runs the connection
/// task, whose end is returned by the join handle.
fn connect(h: &Harness) -> (Client, tokio::task::JoinHandle<ConnectionEnd>) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let edge = Arc::clone(&h.edge);
    let task = tokio::spawn(async move { edge.serve_connection(server).await });
    (
        Client {
            io: client,
            buf: Vec::new(),
            last: Vec::new(),
        },
        task,
    )
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// fix_logon_ok and the logout close: one `SessionOpen`, the ack only
/// after `SessionOpened` (the task holds the open session when the ack is
/// read), with `CashDecimals` and `XyzQuantum`; a client Logout gives one
/// `SessionClose { Logout }`.
#[test]
fn fix_logon_ok() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let end = rt().block_on(async {
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        let ack = c.recv().await.expect("the Logon ack");
        assert_eq!(ack[&35], "A");
        assert_eq!(ack[&20017], "6");
        assert_eq!(ack[&20018], "0.0001");
        assert_eq!(h.registry.sessions_of(EXT), 1);
        c.send(&frame("5", CLIENT_A, 2, &[])).await;
        let bye = c.recv().await.expect("the Logout answer");
        assert_eq!(bye[&35], "5");
        c.closed().await;
        task.await.unwrap()
    });
    assert_eq!(end, ConnectionEnd::Closed(CloseReason::Logout));
    let tape = h.finish(1);
    assert_eq!(opens(&tape), 1);
    assert_eq!(closes(&tape), [CloseReason::Logout]);
    assert!(
        tape.outputs
            .iter()
            .flat_map(|(_, o)| o)
            .any(|o| matches!(o, VenueOutput::SessionOpened { .. }))
    );
}

/// fix_logon_bad_password: `Logout` with `NotAuthorized`, nothing pushed;
/// a wrong account in `Username` the same.
#[test]
fn fix_logon_bad_password() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let ends = rt().block_on(async {
        let mut ends = Vec::new();
        for (extra, pw) in [(vec![], "wrong"), (vec![(553, "4")], SECRET)] {
            let (mut c, task) = connect(&h);
            c.send(&logon(CLIENT_A, 1, &extra, pw, true)).await;
            let out = c.recv().await.expect("a Logout");
            assert_eq!(
                (out[&35].as_str(), out[&58].as_str()),
                ("5", "NotAuthorized")
            );
            c.closed().await;
            ends.push(task.await.unwrap());
        }
        ends
    });
    assert_eq!(ends, [ConnectionEnd::Refused, ConnectionEnd::Refused]);
    let tape = h.finish(0);
    assert_eq!((opens(&tape), closes(&tape).len()), (0, 0));
}

/// fix_logon_no_reset: a Logon without `141=Y`, with `MsgSeqNum` above 1,
/// or with `HeartBtInt` out of range: `Logout` with `Unsupported`, nothing
/// pushed.
#[test]
fn fix_logon_no_reset() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    rt().block_on(async {
        for (seq, extra, reset) in [
            (1, vec![], false),
            (2, vec![], true),
            (1, vec![(108, "100000")], true),
            // 0 means no heartbeat: no dead-peer detection (review M1).
            (1, vec![(108, "0")], true),
            // Above the configured maximum, though under the engine's.
            (1, vec![(108, "600")], true),
        ] {
            let (mut c, task) = connect(&h);
            c.send(&logon(CLIENT_A, seq, &extra, SECRET, reset)).await;
            let out = c.recv().await.expect("a Logout");
            assert_eq!(out[&35], "5", "{seq} {extra:?} {reset}");
            assert_eq!(out[&58], "Unsupported", "{seq} {extra:?} {reset}");
            c.closed().await;
            assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
        }
    });
    let tape = h.finish(0);
    assert_eq!((opens(&tape), closes(&tape).len()), (0, 0));
}

/// fix_logon_over_limit: with `max_sessions = 1` and a session open on
/// one CompID, a Logon on the other gets `Logout (5)` with `Text (58) =
/// SessionLimit`, then the disconnect; nothing pushed for it.
#[test]
fn fix_logon_over_limit() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    rt().block_on(async {
        let (mut a, task_a) = connect(&h);
        a.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        assert_eq!(a.recv().await.unwrap()[&35], "A");
        let (mut b, task_b) = connect(&h);
        b.send(&logon(CLIENT_B, 1, &[], SECRET, true)).await;
        let out = b.recv().await.expect("a Logout");
        assert_eq!(
            (out[&35].as_str(), out[&58].as_str()),
            ("5", "SessionLimit")
        );
        b.closed().await;
        assert_eq!(task_b.await.unwrap(), ConnectionEnd::Refused);
        drop(a);
        assert_eq!(
            task_a.await.unwrap(),
            ConnectionEnd::Closed(CloseReason::Disconnect)
        );
    });
    let tape = h.finish(1);
    assert_eq!(opens(&tape), 1);
    assert_eq!(closes(&tape), [CloseReason::Disconnect]);
}

/// fix_logon_open_wait_expired: the driver holds, so the open is not
/// answered within `open_wait`: `Logout` with `SessionLimit`; once the
/// driver runs, the later `SessionOpened` yields one registry
/// `SessionClose { Disconnect }` (a dead pending open).
#[test]
fn fix_logon_open_wait_expired() {
    let h = Harness::new(1, Duration::from_millis(200), true);
    rt().block_on(async {
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        let out = c.recv().await.expect("a Logout");
        assert_eq!(
            (out[&35].as_str(), out[&58].as_str()),
            ("5", "SessionLimit")
        );
        c.closed().await;
        assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
    });
    // Once the driver runs, the dead open is paired and its close pushed by
    // the registry; `finish` waits until the hub has seen that close (not
    // the registry's push count), so the stop cannot cut it off.
    let registry = Arc::clone(&h.registry);
    let tape = h.finish(1);
    assert_eq!(registry.dead_opens_closed(), 1, "the dead open's close");
    assert_eq!(opens(&tape), 1);
    assert_eq!(closes(&tape), [CloseReason::Disconnect]);
}

/// A timed-out open frees its slot at its taped close (I18 kept,
/// gateway.md 5.2 step 8): with the driver running and `max_sessions = 1`,
/// the driver is held at its gate so a logon's open cannot be answered
/// within `open_wait` (`Logout` with `SessionLimit`); a logon then is
/// refused at once (the slot is held, nothing taped); once the driver
/// goes on, the dead open is opened and closed `Disconnect` by its guard,
/// and after that close (waited on, no sleep) the next logon opens.
#[test]
fn a_timed_out_open_frees_its_slot_at_its_close() {
    let h = Harness::new(1, Duration::from_millis(200), false);
    h.gate.set(true);
    let before = h.closed.count();
    rt().block_on(async {
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        let out = c.recv().await.expect("a Logout");
        assert_eq!(
            (out[&35].as_str(), out[&58].as_str()),
            ("5", "SessionLimit")
        );
        c.closed().await;
        assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
        // The dead open still holds the slot: refused here, untaped.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        let out = c.recv().await.expect("a Logout");
        assert_eq!(
            (out[&35].as_str(), out[&58].as_str()),
            ("5", "SessionLimit")
        );
        c.closed().await;
        assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
    });
    h.gate.set(false);
    h.closed.wait_for(before + 1);
    assert_eq!(h.registry.dead_opens_closed(), 1);
    assert_eq!(h.registry.sessions_of(EXT), 0, "the close freed the slot");
    rt().block_on(async {
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
        c.send(&frame("5", CLIENT_A, 2, &[])).await;
        assert_eq!(c.recv().await.unwrap()[&35], "5");
        c.closed().await;
        assert_eq!(
            task.await.unwrap(),
            ConnectionEnd::Closed(CloseReason::Logout)
        );
    });
    let tape = h.finish(2);
    assert_eq!(opens(&tape), 2);
    assert_eq!(
        closes(&tape),
        [CloseReason::Disconnect, CloseReason::Logout]
    );
}

/// fix_logon_duplicate_while_live: a second Logon on a live CompID pair is
/// refused by the engine, nothing is pushed for it, and the live session
/// is unaffected: it logs out normally afterwards (H2).
#[test]
fn fix_logon_duplicate_while_live() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    rt().block_on(async {
        let (mut a, task_a) = connect(&h);
        a.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        assert_eq!(a.recv().await.unwrap()[&35], "A");
        let (mut dup, task_dup) = connect(&h);
        dup.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        dup.closed().await;
        assert_eq!(task_dup.await.unwrap(), ConnectionEnd::Refused);
        a.send(&frame("5", CLIENT_A, 2, &[])).await;
        assert_eq!(a.recv().await.unwrap()[&35], "5");
        a.closed().await;
        assert_eq!(
            task_a.await.unwrap(),
            ConnectionEnd::Closed(CloseReason::Logout)
        );
    });
    let tape = h.finish(1);
    assert_eq!(opens(&tape), 1);
    assert_eq!(closes(&tape), [CloseReason::Logout]);
}

/// fix_close_reasons: each row of 12.3 through the connection task.
/// `serve_stream` failing with no accepted open pushes nothing; failing
/// after the open was accepted (the client gone before the ack) pushes
/// `Disconnect`; after `wait_closed`, a peer Logout is `Logout`, a lapsed
/// heartbeat `HeartbeatTimeout`, a dropped transport `Disconnect`; and the
/// mapping sends `None` and every other reason to `Disconnect`.
#[test]
fn fix_close_reasons() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let ends = rt().block_on(async {
        let mut ends = Vec::new();
        // Err, no accepted open.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], "wrong", true)).await;
        c.closed().await;
        ends.push(task.await.unwrap());
        // Err after the open was accepted: the client leaves at once.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        drop(c);
        ends.push(task.await.unwrap());
        // Heartbeat lapsed: HeartBtInt 1 and a silent client.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[(108, "1")], SECRET, true))
            .await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
        let end = tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("timed out");
        ends.push(end.unwrap());
        // Transport dropped after logon.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_B, 1, &[], SECRET, true)).await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
        drop(c);
        ends.push(task.await.unwrap());
        ends
    });
    assert_eq!(
        ends,
        [
            ConnectionEnd::Refused,
            ConnectionEnd::HandshakeFailed,
            ConnectionEnd::Closed(CloseReason::HeartbeatTimeout),
            ConnectionEnd::Closed(CloseReason::Disconnect),
        ]
    );
    assert_eq!(close_reason_of(None), CloseReason::Disconnect);
    let tape = h.finish(3);
    assert_eq!(opens(&tape), 3);
    assert_eq!(
        closes(&tape),
        [
            CloseReason::Disconnect,
            CloseReason::HeartbeatTimeout,
            CloseReason::Disconnect
        ]
    );
}

/// Issue #26: revoking an API key logs its open FIX session out at once
/// with `NotAuthorized:revoked` and closes it `Operator`; another key's
/// session of the account stays until the account is revoked (a deleted
/// guest); the revoked key cannot log on again.
#[test]
fn fix_revoked_key_logs_its_session_out() {
    let signer = SignedTokenSigner::from_bytes(&[5_u8; 32]);
    let verifier = signer.verifier().closing_expired().expect("thread");
    let key_for = |jti: &str, secs: u64| {
        signer
            .sign(&SignedTokenClaims {
                sub: "u".into(),
                account_id: EXT.0,
                role: AccountRole::MarketMaker,
                kind: TokenKind::ApiKey,
                exp: now_unix_secs() + secs,
                jti: jti.into(),
                scopes: default_scopes(),
            })
            .unwrap()
    };
    let key = |jti: &str| key_for(jti, 3_600);
    let h = Harness::signed(2, verifier.clone());
    rt().block_on(async {
        let (mut a, a_task) = connect(&h);
        a.send(&logon(CLIENT_A, 1, &[], &key("key-a"), true)).await;
        assert_eq!(a.recv().await.expect("A's ack")[&35], "A");
        let (mut b, b_task) = connect(&h);
        b.send(&logon(CLIENT_B, 1, &[], &key("key-b"), true)).await;
        assert_eq!(b.recv().await.expect("B's ack")[&35], "A");
        assert_eq!(verifier.watching(), 2);

        verifier.revoke_jti("key-a");
        let out = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let m = a.recv().await.expect("a Logout");
                if m[&35] == "5" {
                    return m;
                }
            }
        })
        .await
        .expect("logged out within seconds");
        assert_eq!(out[&58], REVOKED_REASON);
        a.send(&frame("5", CLIENT_A, 2, &[])).await;
        a.closed().await;
        let _ = a_task.await;
        assert!(!b_task.is_finished(), "another key's session stays");

        // The revoked key is refused at the next logon.
        let (mut again, again_task) = connect(&h);
        again
            .send(&logon(CLIENT_A, 1, &[], &key("key-a"), true))
            .await;
        let refused = again.recv().await.expect("a Logout");
        assert_eq!(
            (refused[&35].as_str(), refused[&58].as_str()),
            ("5", "NotAuthorized")
        );
        again.closed().await;
        assert_eq!(again_task.await.unwrap(), ConnectionEnd::Refused);

        // A key that expires logs its session out too (QA P8).
        let (mut c, c_task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], &key_for("key-c", 2), true))
            .await;
        assert_eq!(c.recv().await.expect("C's ack")[&35], "A");
        let out = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let m = c.recv().await.expect("a Logout");
                if m[&35] == "5" {
                    return m;
                }
            }
        })
        .await
        .expect("logged out within seconds of the expiry");
        assert_eq!(out[&58], EXPIRED_REASON);
        c.send(&frame("5", CLIENT_A, 2, &[])).await;
        c.closed().await;
        let _ = c_task.await;

        verifier.revoke_account(EXT);
        let out = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let m = b.recv().await.expect("a Logout");
                if m[&35] == "5" {
                    return m;
                }
            }
        })
        .await
        .expect("logged out within seconds");
        assert_eq!(out[&58], REVOKED_REASON);
        b.send(&frame("5", CLIENT_B, 2, &[])).await;
        b.closed().await;
        let _ = b_task.await;
    });
    assert_eq!(
        closes(&h.finish(2)),
        [
            CloseReason::Operator,
            CloseReason::Operator,
            CloseReason::Operator
        ]
    );
}

/// A Logon after the run ended: `Logout` with `RunEnded`, nothing pushed
/// (the registry refuses once it saw the seal).
#[test]
fn fix_logon_after_run_end() {
    let mut h = Harness::new(1, Duration::from_secs(10), false);
    h.operator.stop().unwrap();
    let tape = h.driver.take().unwrap().join().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !h.registry.is_ended() {
        assert!(
            std::time::Instant::now() < deadline,
            "the seal did not reach the registry"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    rt().block_on(async {
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        let out = c.recv().await.expect("a Logout");
        assert_eq!((out[&35].as_str(), out[&58].as_str()), ("5", "RunEnded"));
        c.closed().await;
        assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
    });
    assert_eq!((opens(&tape), closes(&tape).len()), (0, 0));
}

/// Real logons: a wrong password, a password typed in
/// the wrong field (`Username`, and `Text (58)`), a token sent as the
/// password, and a refused Logon whose error text goes back to the client.
/// None of these secrets reaches the tape (every input and output) or the
/// registry; the client reads only the S1 name. The `diag/` lines of the
/// edge come with the gateway writer (XM4-09): this search then
/// covers `gateway.jsonl` too.
#[test]
fn no_password_or_token_reaches_the_records() {
    const WRONG: &str = "Wr0ng-p4ss-zz91";
    const TYPED_AS_USER: &str = "pw-in-username-77";
    const IN_TEXT: &str = "pw-in-text-58-x3";
    const TOKEN: &str = "tok-6f1c9e2a-bearer";
    let h = Harness::new(1, Duration::from_secs(10), false);
    let texts = rt().block_on(async {
        let mut texts = Vec::new();
        let attempts: [(Vec<(u32, &str)>, &str); 4] = [
            (vec![], WRONG),
            (vec![(553, TYPED_AS_USER)], SECRET),
            (vec![(58, IN_TEXT)], WRONG),
            (vec![], TOKEN),
        ];
        for (extra, pw) in attempts {
            let (mut c, task) = connect(&h);
            c.send(&logon(CLIENT_A, 1, &extra, pw, true)).await;
            let out = c.recv().await.expect("a Logout");
            texts.push(out.get(&58).cloned().unwrap_or_default());
            c.closed().await;
            assert_eq!(task.await.unwrap(), ConnectionEnd::Refused);
        }
        // And one accepted session with the real secret, logged out.
        let (mut c, task) = connect(&h);
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
        c.send(&frame("5", CLIENT_A, 2, &[])).await;
        c.closed().await;
        task.await.unwrap();
        texts
    });
    assert!(texts.iter().all(|t| t == "NotAuthorized"), "{texts:?}");
    let registry = format!("{:?}", h.registry);
    let tape = h.finish(1);
    let mut all = format!("{:?}{:?}{registry}", tape.inputs, tape.outputs);
    all.push_str(&texts.join(" "));
    for secret in [WRONG, TYPED_AS_USER, IN_TEXT, TOKEN, SECRET] {
        assert!(!all.contains(secret), "{secret} reached the records");
    }
}

/// QA P50: a stop resets a connection that has sent nothing yet, and one
/// that logs on over TCP is served as before.
#[test]
fn a_stop_resets_a_connection_not_used_yet() {
    use std::io::{Read, Write};
    let h = Harness::new(1, Duration::from_secs(10), false);
    let serving = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");
    let listener = serving
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    serving.spawn(Arc::clone(&h.edge).run(listener));
    let mut used = std::net::TcpStream::connect(addr).expect("connect");
    used.write_all(&logon(CLIENT_A, 1, &[], SECRET, true))
        .expect("send");
    let mut start = [0; 9];
    used.read_exact(&mut start).expect("an answer");
    assert_eq!(&start, b"8=FIX.4.4");
    let mut unused = std::net::TcpStream::connect(addr).expect("connect");
    std::thread::sleep(Duration::from_millis(200));
    drop(serving);
    let e = unused.read(&mut [0; 8]).expect_err("a reset, not an end");
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset);
    drop(used);
    drop(h.finish(0));
}

/// Review M3: a transient accept error (out of descriptors, an aborted
/// connection) is counted and the loop goes on; only a gone listener ends
/// it.
#[test]
fn the_accept_loop_survives_transient_errors() {
    struct Script(std::collections::VecDeque<std::io::Result<DuplexStream>>);
    impl xynthex_fix::Listen for Script {
        type Stream = DuplexStream;
        async fn accept(&mut self) -> std::io::Result<DuplexStream> {
            self.0
                .pop_front()
                .unwrap_or_else(|| Err(std::io::Error::other("listener gone")))
        }
    }
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (client, server) = tokio::io::duplex(1 << 16);
    let script = Script(
        [
            Err(std::io::Error::from_raw_os_error(24)),
            Err(std::io::Error::from(std::io::ErrorKind::ConnectionAborted)),
            Ok(server),
        ]
        .into_iter()
        .collect(),
    );
    let edge = Arc::clone(&h.edge);
    rt().block_on(async {
        let ended = edge.clone().run_on(script).await;
        assert!(ended.is_err(), "only the gone listener ends the loop");
        assert_eq!(edge.accept_errors(), 2);
        // The connection accepted after the errors is served.
        let mut c = Client {
            io: client,
            buf: Vec::new(),
            last: Vec::new(),
        };
        c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
    });
    drop(h.finish(0));
}

/// Review L5: the reviewer's open-wait race probe as an invariant. Logons
/// with an open_wait from 5 to 110 microseconds race the open's pairing:
/// whichever wins, every taped open gets exactly one close and no session
/// is left counted.
#[test]
fn open_wait_races_leave_one_close_per_open() {
    let mut taped = (0, 0);
    for micros in [5u64, 20, 40, 70, 110] {
        let h = Harness::new(2, Duration::from_micros(micros), false);
        rt().block_on(async {
            for _ in 0..12 {
                let (mut c, task) = connect(&h);
                c.send(&logon(CLIENT_A, 1, &[], SECRET, true)).await;
                if c.recv().await.is_some_and(|m| m[&35] == "A") {
                    c.send(&frame("5", CLIENT_A, 2, &[])).await;
                }
                c.closed().await;
                task.await.unwrap();
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while h.registry.sessions_of(EXT) > 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "a session was left counted"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let tape = h.finish(2);
        assert_eq!(opens(&tape), closes(&tape).len(), "open_wait {micros} us");
        taped.0 += opens(&tape);
        taped.1 += closes(&tape).len();
    }
    assert!(taped.0 > 0);
}

/// Review L1 pinned: `from_admin` called with a Logon outside a connection
/// task (no connection context) refuses it, before any check or push.
#[test]
fn a_logon_outside_a_connection_task_is_refused() {
    use ironfix_engine::Application;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let credentials = Arc::new(Credentials::new([(EXT, SECRET.as_bytes().to_vec())]).unwrap());
    let mut comp_ids = BTreeMap::new();
    comp_ids.insert(CLIENT_A.to_owned(), EXT);
    let config = Arc::new(FixConfig {
        target_comp_id: "XYNTHEX".to_owned(),
        comp_ids,
        open_wait: Duration::from_secs(10),
        max_heartbeat_secs: xynthex_fix::DEFAULT_MAX_HEARTBEAT_SECS,
        max_connections: 8,
        cash_decimals: 6,
        xyz_quantum: "0.0001".to_owned(),
    });
    let views: Arc<dyn xynthex_fix::ViewSource> = Arc::new(listed(&Rm2Config::short(7)));
    let app = xynthex_fix::FixApp::new(Arc::clone(&h.registry), credentials, config, views);
    let bytes = logon(CLIENT_A, 1, &[], SECRET, true);
    let raw = ironfix_tagvalue::Decoder::new(&bytes).decode().unwrap();
    let id = ironfix_engine::SessionId::new("FIX.4.4", "XYNTHEX", CLIENT_A);
    let refused = rt().block_on(app.from_admin(&raw, &id));
    assert_eq!(refused.unwrap_err().text, "Unsupported");
    assert_eq!(h.registry.sessions_of(EXT), 0);
    let tape = h.finish(0);
    assert_eq!(opens(&tape), 0);
}

/// The instruments of R-M2, as a released feed view would list them.
fn listed(cfg: &Rm2Config) -> BTreeMap<xynthex_types::InstrumentId, xynthex_fix::inbound::Listed> {
    xynthex_scenarios::rm2::listings(cfg)
        .into_iter()
        .map(|(spec, _)| {
            let s = spec.spec();
            (
                s.id,
                xynthex_fix::inbound::Listed {
                    id: s.id,
                    symbol: s.symbol.clone(),
                    tick: s.tick,
                },
            )
        })
        .collect()
}

/// A logged-on FIX client: its stream, its connection task and its next
/// `MsgSeqNum`.
/// A fixed feed view whose answers pass a [`Latch`], and which gives no
/// answer while `stalled` (the hub past its timeout).
struct SlowView {
    listed: BTreeMap<xynthex_types::InstrumentId, xynthex_fix::inbound::Listed>,
    specs: Vec<xynthex_types::ValidatedSpec>,
    latch: Arc<Latch>,
    stalled: Arc<std::sync::atomic::AtomicBool>,
    /// Answers given while stalled.
    stalled_calls: Arc<std::sync::atomic::AtomicUsize>,
    subscribed: Subscribed,
    /// Statuses in the released view, `Active` unless set.
    statuses: Statuses,
}

/// A latch on the test view's answers: while closed, every answer waits,
/// so a request is in service for as long as the test decides, with no
/// wall-clock timing. `entered` counts the answers that reached it.
#[derive(Default)]
struct Latch {
    closed: std::sync::Mutex<bool>,
    open: std::sync::Condvar,
    entered: std::sync::atomic::AtomicUsize,
}

impl Latch {
    fn close(&self) {
        *self.closed.lock().unwrap() = true;
    }
    fn open(&self) {
        *self.closed.lock().unwrap() = false;
        self.open.notify_all();
    }
    fn pass(&self) {
        self.entered
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut closed = self.closed.lock().unwrap();
        while *closed {
            closed = self.open.wait(closed).unwrap();
        }
    }
    /// Waits until `n` answers have reached the latch (a condition, polled).
    fn wait_entered(&self, n: usize) {
        for _ in 0..10_000 {
            if self.entered.load(std::sync::atomic::Ordering::SeqCst) >= n {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the view was not asked");
    }
}

/// Instrument statuses of the test view, as the hub's released view would
/// hold them.
#[derive(Clone, Default)]
struct Statuses(
    Arc<
        std::sync::Mutex<
            BTreeMap<xynthex_types::InstrumentId, xynthex_core::router::InstrumentStatus>,
        >,
    >,
);

/// The queue of the edge's definition subscription.
type MdQueue = xynthex_gateway::outbound::Outbound<Arc<xynthex_gateway::feeds::MdMessage>>;

/// A step the test runs on the queue of the edge's next subscription,
/// inside the view's answer.
type OnSubscribe = Box<dyn FnOnce(&MdQueue) + Send>;

/// The edge's definition subscription, and a step armed for the next one.
#[derive(Clone, Default)]
struct Subscribed(
    Arc<std::sync::Mutex<Option<MdQueue>>>,
    Arc<std::sync::Mutex<Option<OnSubscribe>>>,
);

impl Subscribed {
    /// Releases `m` to the subscription, once the edge has made it.
    fn release(&self, m: xynthex_gateway::feeds::MdMessage) {
        for _ in 0..10_000 {
            if let Some(q) = self.0.lock().unwrap().as_ref() {
                q.try_push(Arc::new(m)).unwrap();
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the edge did not subscribe");
    }
}

impl xynthex_fix::ViewSource for SlowView {
    fn listed(&self, _feed: u32) -> xynthex_fix::Listing {
        self.latch.pass();
        if self.stalled.load(std::sync::atomic::Ordering::SeqCst) {
            self.stalled_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return xynthex_fix::Listing::NoAnswer;
        }
        xynthex_fix::Listing::Released(self.listed.clone())
    }

    fn definitions(&self, _feed: u32) -> xynthex_fix::Definitions {
        self.latch.pass();
        if self.stalled.load(std::sync::atomic::Ordering::SeqCst) {
            return xynthex_fix::Definitions::NoAnswer;
        }
        xynthex_fix::Definitions::Released(
            self.specs
                .iter()
                .map(|s| {
                    let status = self
                        .statuses
                        .0
                        .lock()
                        .unwrap()
                        .get(&s.spec().id)
                        .copied()
                        .unwrap_or(xynthex_core::router::InstrumentStatus::Active);
                    (s.clone(), status)
                })
                .collect(),
        )
    }

    fn subscribe(&self, feed: u32, queue: MdQueue) -> xynthex_fix::Definitions {
        let answer = self.definitions(feed);
        if matches!(answer, xynthex_fix::Definitions::Released(_)) {
            // The armed step runs while the edge awaits this answer, so
            // nothing drains the queue meanwhile.
            if let Some(step) = self.subscribed.1.lock().unwrap().take() {
                step(&queue);
            }
            *self.subscribed.0.lock().unwrap() = Some(queue);
        }
        answer
    }
}

struct Trader {
    c: Client,
    task: tokio::task::JoinHandle<ConnectionEnd>,
    comp: &'static str,
    seq: u64,
    frames: Vec<Msg>,
}

impl Trader {
    async fn logon(h: &Harness, comp: &'static str) -> Self {
        let (account, pw) = if comp == CLIENT_C {
            (EXT2, SECRET2)
        } else {
            (EXT, SECRET)
        };
        let (mut c, task) = connect(h);
        let user = account.0.to_string();
        c.send(&logon(comp, 1, &[(553, &user)], pw, true)).await;
        assert_eq!(c.recv().await.unwrap()[&35], "A");
        Self {
            c,
            task,
            comp,
            seq: 2,
            frames: Vec::new(),
        }
    }

    async fn send(&mut self, msg_type: &str, fields: &[(u32, &str)]) {
        let mut body: Vec<(u32, String)> =
            fields.iter().map(|(t, v)| (*t, (*v).to_owned())).collect();
        if matches!(msg_type, "D" | "F" | "G") {
            body.push((60, "20261112-10:00:00".into()));
        }
        let f = frame(msg_type, self.comp, self.seq, &body);
        self.seq += 1;
        self.c.send(&f).await;
    }

    /// The next application message (heartbeats skipped).
    async fn next(&mut self) -> Msg {
        loop {
            let m = self.c.recv().await.expect("a message");
            if !matches!(m[&35].as_str(), "0" | "1") {
                // fix_8_required_fields: every application message the edge
                // sends validates against the published dictionary, with the
                // validator an IronFix Initiator applies inbound.
                validate(&self.c.last);
                self.frames.push(m.clone());
                return m;
            }
        }
    }

    async fn bye(mut self) -> ConnectionEnd {
        let f = frame("5", self.comp, self.seq, &[]);
        self.c.send(&f).await;
        self.c.closed().await;
        self.task.await.unwrap()
    }
}

/// A `D` on spot (tick 0.01) at `price`.
fn d(
    cl: &str,
    side: &str,
    qty: &str,
    ord_type: &str,
    price: Option<&str>,
    tif: Option<&str>,
) -> Vec<(u32, String)> {
    let mut f = vec![
        (11, cl.to_owned()),
        (48, "0".to_owned()),
        (22, "8".to_owned()),
        (54, side.to_owned()),
        (38, qty.to_owned()),
        (40, ord_type.to_owned()),
    ];
    if let Some(p) = price {
        f.push((44, p.to_owned()));
    }
    if let Some(t) = tif {
        f.push((59, t.to_owned()));
    }
    f
}

fn refs(v: &[(u32, String)]) -> Vec<(u32, &str)> {
    v.iter().map(|(t, s)| (*t, s.as_str())).collect()
}

fn news(tape: &Tape) -> Vec<xynthex_core::orders::OrderCommand> {
    tape.inputs
        .iter()
        .filter_map(|(_, _, i)| match i {
            VenueInput::Order(xynthex_core::exchange::CoreInput::Order(c)) => Some(*c),
            _ => None,
        })
        .collect()
}

/// fix_d_limit, fix_d_market, fix_d_ioc, fix_d_fok: one `New` each, taped;
/// the limit is acknowledged (`8`, `ExecType 0`, with `AccountSeq` and
/// `OwnerSession`); with an empty book the IOC and FOK end cancelled
/// unsolicited (fix_8_unsolicited_cancel: `Text` the reason).
#[test]
fn fix_d_limit_market_ioc_fok() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let replies = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        t.send("D", &refs(&d("1", "1", "2", "2", Some("0.05"), None)))
            .await;
        let ack = t.next().await;
        t.send("D", &refs(&d("2", "1", "1", "2", Some("0.05"), Some("3"))))
            .await;
        let mut ioc = vec![t.next().await];
        while ioc.last().unwrap()[&150] != "4" && ioc.last().unwrap()[&150] != "8" {
            ioc.push(t.next().await);
        }
        t.send("D", &refs(&d("3", "2", "1", "2", Some("100"), Some("4"))))
            .await;
        let mut fok = vec![t.next().await];
        while fok.last().unwrap()[&150] != "4" && fok.last().unwrap()[&150] != "8" {
            fok.push(t.next().await);
        }
        t.send("D", &refs(&d("4", "2", "1", "1", None, None))).await;
        let mkt = t.next().await;
        t.bye().await;
        (ack, ioc, fok, mkt)
    });
    let (ack, ioc, fok, mkt) = replies;
    assert_eq!(
        (ack[&35].as_str(), ack[&150].as_str(), ack[&39].as_str()),
        ("8", "0", "0")
    );
    assert_eq!(
        (ack[&11].as_str(), ack[&44].as_str(), ack[&151].as_str()),
        ("1", "0.05", "2")
    );
    assert!(ack.contains_key(&20002) && ack[&20006] == "1" && ack[&55] == "XYZ-USDC");
    assert_eq!(ack[&60].len(), "19700101-00:00:00.000000000".len());
    // On an empty book the IOC is refused by the book (no liquidity) or
    // cancelled; the unsolicited IocRemainder cancel is in the fill test.
    assert!(matches!(ioc.last().unwrap()[&150].as_str(), "4" | "8"));
    assert!(matches!(fok.last().unwrap()[&150].as_str(), "4" | "8"));
    assert!(matches!(mkt[&150].as_str(), "0" | "4" | "8"), "{mkt:?}");
    let tape = h.finish(1);
    let n = news(&tape);
    assert_eq!(n.len(), 4);
    use xynthex_core::orders::{OrderCommand, OrderKind, Tif};
    let kinds: Vec<OrderKind> = n
        .iter()
        .map(|c| match c {
            OrderCommand::New(o) => o.kind,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            OrderKind::Limit {
                price: xynthex_types::Ticks(5),
                tif: Tif::Gtc
            },
            OrderKind::Limit {
                price: xynthex_types::Ticks(5),
                tif: Tif::Ioc
            },
            OrderKind::Limit {
                price: xynthex_types::Ticks(10_000),
                tif: Tif::Fok
            },
            OrderKind::Market,
        ]
    );
}

/// QA P42: orders written in one burst, the first behind the Logon itself,
/// each get their answer (an `8`: accepted, or `IngressFull` over the
/// session's 256 in flight), and the session goes on. Past 1,024 the engine
/// closed it with no Logout and no answer, with some of the orders live. The
/// view does not answer at first, so the first order holds the ones behind.
#[test]
fn fix_a_burst_is_answered_in_full() {
    const N: u64 = 5_000;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let latch = Arc::clone(&h.latch);
    latch.close();
    let (answers, full, end) = rt().block_on(async {
        let (c, task) = connect(&h);
        let (mut reader, mut writer) = tokio::io::split(c.io);
        let mut burst = logon(CLIENT_A, 1, &[], SECRET, true);
        for n in 1..=N {
            let mut body = d(&n.to_string(), "1", "1", "2", Some("0.05"), None);
            body.push((60, "20261112-10:00:00".into()));
            burst.extend(frame("D", CLIENT_A, n + 1, &body));
        }
        let writing = tokio::spawn(async move {
            writer.write_all(&burst).await.unwrap();
            writer
        });
        tokio::task::spawn_blocking(move || {
            latch.wait_entered(1);
            // Time for a server that does not hold its reads to read past
            // the engine's queue; one that does passes whatever the wait.
            std::thread::sleep(Duration::from_millis(500));
            latch.open();
        });
        let mut answers = std::collections::BTreeSet::new();
        let mut full = 0;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while answers.len() < usize::try_from(N).unwrap() {
            let n = tokio::time::timeout(Duration::from_secs(30), reader.read(&mut chunk))
                .await
                .expect("the server answered")
                .unwrap();
            assert!(n > 0, "closed after {} answers", answers.len());
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = find_end(&buf) {
                let frame: Vec<u8> = buf.drain(..end).collect();
                let text = String::from_utf8(frame).unwrap();
                let field = |tag: &str| {
                    text.split('\x01')
                        .find_map(|f| f.strip_prefix(tag)?.strip_prefix('='))
                };
                if field("35") == Some("8") {
                    let cl: u64 = field("11").unwrap().parse().unwrap();
                    assert!(answers.insert(cl), "{cl} answered twice");
                    full += u64::from(field("58") == Some("IngressFull"));
                }
            }
        }
        let mut writer = writing.await.unwrap();
        writer
            .write_all(&frame("5", CLIENT_A, N + 2, &[]))
            .await
            .unwrap();
        while reader.read(&mut chunk).await.unwrap_or(0) > 0 {}
        (answers, full, task.await.unwrap())
    });
    assert_eq!(answers.first().zip(answers.last()), Some((&1, &N)));
    assert_eq!(end, ConnectionEnd::Closed(CloseReason::Logout));
    let tape = h.finish(1);
    assert_eq!(u64::try_from(news(&tape).len()).unwrap() + full, N);
}

/// Edge rejects (fix_d_iceberg, fix_d_gtd, fix_d_day,
/// fix_d_bad_clordid, fix_d_bad_price, fix_d_bad_qty,
/// fix_d_account_mismatch, fix_d_not_in_feed, fix_d_symbol_id_mismatch):
/// an `8` rejected with the S1 name and no `AccountSeq`, nothing taped;
/// fix_j_unsupported: `H` answered by `j`.
/// QA P27: a session field that FIX requires, missing or wrong, was taken:
/// a `1` with no `TestReqID` got a Heartbeat that names none, and a `D`
/// that says it may be a duplicate was accepted without its first time.
#[test]
fn fix_missing_session_fields_are_rejected() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let order = |cl: &str, extra: &[(u32, &str)]| {
            let mut f: Vec<(u32, String)> =
                extra.iter().map(|(t, v)| (*t, (*v).to_owned())).collect();
            f.extend(d(cl, "1", "1", "2", Some("1"), None));
            f
        };
        let late = "20991231-00:00:00.000";
        let cases = [
            ("1", vec![], "112", "1"),
            ("1", vec![(112, String::new())], "112", "4"),
            ("D", order("11", &[(43, "Y")]), "122", "1"),
            ("D", order("12", &[(43, "Y"), (122, late)]), "122", "10"),
        ];
        for (kind, fields, tag, code) in cases {
            let seq = t.seq.to_string();
            t.send(kind, &refs(&fields)).await;
            let m = t.next().await;
            let got = [35, 45, 371, 372, 373].map(|k| m.get(&k).map_or("", String::as_str));
            assert_eq!(got, ["3", &seq, tag, kind, code], "{m:?}");
        }
        // The session goes on: a request with its id is answered with it, and
        // a duplicate with its first time is an order as any other.
        t.send("1", &[(112, "ping")]).await;
        let beat = t.c.recv().await.expect("a heartbeat");
        assert_eq!((beat[&35].as_str(), beat[&112].as_str()), ("0", "ping"));
        let first = "20200101-00:00:00";
        t.send("D", &refs(&order("13", &[(43, "Y"), (122, first)])))
            .await;
        // No Reject comes before the next answer.
        t.send("1", &[(112, "after")]).await;
        let beat = t.c.recv().await.expect("a heartbeat");
        assert_eq!((beat[&35].as_str(), beat[&112].as_str()), ("0", "after"));
        let _ = t.bye().await;
    });
}

#[test]
fn fix_d_edge_rejects_are_untaped() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let cases: Vec<(Vec<(u32, String)>, &str)> = vec![
        (
            [
                d("11", "1", "1", "2", Some("1"), None),
                vec![(111, "0".into())],
            ]
            .concat(),
            "InvalidDisplayQty",
        ),
        (d("12", "1", "1", "2", Some("1"), Some("6")), "Unsupported"),
        (d("13", "1", "1", "2", Some("1"), Some("0")), "Unsupported"),
        (d("0", "1", "1", "2", Some("1"), None), "InvalidClOrdId"),
        (d("14", "1", "1", "2", Some("1.005"), None), "InvalidPrice"),
        (d("15", "1", "0", "2", Some("1"), None), "InvalidQuantity"),
        (
            [
                d("16", "1", "1", "2", Some("1"), None),
                vec![(1, "4".into())],
            ]
            .concat(),
            "SessionAccountMismatch",
        ),
        (
            [
                d("17", "1", "1", "2", Some("1"), None),
                vec![(55, "XYZ-PERP".into())],
            ]
            .concat(),
            "UnknownInstrument",
        ),
    ];
    let replies = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let mut out = Vec::new();
        for (fields, _) in &cases {
            t.send("D", &refs(fields)).await;
            out.push(t.next().await);
        }
        t.send("H", &[(11, "1"), (48, "0"), (22, "8"), (54, "1")])
            .await;
        out.push(t.next().await);
        t.bye().await;
        out
    });
    for ((_, name), m) in cases.iter().zip(&replies) {
        assert_eq!(
            (m[&35].as_str(), m[&150].as_str(), m[&58].as_str()),
            ("8", "8", *name)
        );
        assert!(
            !m.contains_key(&20002),
            "an edge reject has no AccountSeq: {m:?}"
        );
    }
    let j = replies.last().unwrap();
    assert_eq!((j[&35].as_str(), j[&58].as_str()), ("j", "Unsupported"));
    let tape = h.finish(1);
    assert!(news(&tape).is_empty());
}

/// fix_d_duplicate_clordid: a taped `DuplicateClOrdId` reject, with
/// `AccountSeq` (it is in the store).
#[test]
fn fix_d_duplicate_clordid() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let dup = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        t.send("D", &refs(&d("7", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(t.next().await[&150], "0");
        t.send("D", &refs(&d("7", "1", "1", "2", Some("0.05"), None)))
            .await;
        let dup = t.next().await;
        t.bye().await;
        dup
    });
    assert_eq!(
        (dup[&150].as_str(), dup[&58].as_str(), dup[&103].as_str()),
        ("8", "DuplicateClOrdId", "6")
    );
    assert!(dup.contains_key(&20002));
    assert_eq!(news(&h.finish(1)).len(), 2);
}

/// ADR 0028: a hedged account's order on a derivative names its leg with
/// `PositionEffect (77)`. The core refuses one with none (`Unsupported`)
/// and one on spot that names a leg (`PositionSide`); the named one rests
/// and the session's spot orders, which have no leg, are taken.
#[test]
fn fix_d_of_a_hedged_account_names_its_leg() {
    let h = Harness::with_extras(
        1,
        Extras {
            hedged: true,
            ..Extras::default()
        },
    );
    let (perp, spot, named, on_spot) = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let mut order = d("1", "1", "1", "1", None, None);
        order[1].1 = xynthex_scenarios::rm2::PERP_ID.0.to_string();
        t.send("D", &refs(&order)).await;
        let perp = t.next().await;
        t.send("D", &refs(&d("2", "1", "1", "2", Some("0.05"), None)))
            .await;
        let spot = t.next().await;
        let mut order = d("3", "2", "1", "2", Some("100000"), None);
        order[1].1 = xynthex_scenarios::rm2::PERP_ID.0.to_string();
        order.push((77, "O".to_owned()));
        t.send("D", &refs(&order)).await;
        let named = t.next().await;
        let mut order = d("4", "1", "1", "2", Some("0.05"), None);
        order.push((77, "O".to_owned()));
        t.send("D", &refs(&order)).await;
        let on_spot = t.next().await;
        t.bye().await;
        (perp, spot, named, on_spot)
    });
    assert_eq!(
        (perp[&35].as_str(), perp[&150].as_str(), perp[&58].as_str()),
        ("8", "8", "Unsupported")
    );
    assert_eq!(spot[&150], "0");
    assert!(!perp.contains_key(&77) && !spot.contains_key(&77));
    assert_eq!(
        (named[&150].as_str(), named[&77].as_str()),
        ("0", "O"),
        "{named:?}"
    );
    assert_eq!(
        (on_spot[&58].as_str(), on_spot[&77].as_str()),
        ("PositionSide", "O")
    );
    let taped = news(&h.finish(1));
    let legs: Vec<_> = taped
        .iter()
        .map(|c| match c {
            xynthex_core::orders::OrderCommand::New(n) => n.flags.leg,
            other => panic!("{other:?}"),
        })
        .collect();
    let short = Some(xynthex_core::orders::PositionSide::Short);
    let long = Some(xynthex_core::orders::PositionSide::Long);
    assert_eq!(legs, [None, None, short, long], "all reached the core");
}

/// fix_f_by_origclordid, fix_f_unknown_ref, fix_9_cancel_reject,
/// fix_g_replace, fix_g_change_side, fix_9_replace_reject.
#[test]
fn fix_f_and_g() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let r = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let mut out = BTreeMap::new();
        t.send("D", &refs(&d("20", "1", "5", "2", Some("0.05"), None)))
            .await;
        let ack = t.next().await;
        let order = ack[&37].clone();
        // Replace by OrigClOrdID: price and open quantity.
        t.send(
            "G",
            &[
                (11, "21"),
                (41, "20"),
                (48, "0"),
                (22, "8"),
                (54, "1"),
                (40, "2"),
                (44, "0.06"),
                (38, "3"),
            ],
        )
        .await;
        out.insert("replaced", t.next().await);
        // Strict chaining: the order is now named 21 only (S5).
        t.send(
            "G",
            &[
                (11, "22"),
                (41, "21"),
                (48, "0"),
                (22, "8"),
                (54, "2"),
                (40, "2"),
                (44, "0.06"),
                (38, "3"),
            ],
        )
        .await;
        out.insert("change_side", t.next().await);
        t.send(
            "G",
            &[
                (11, "23"),
                (37, &order),
                (41, "20"),
                (48, "0"),
                (22, "8"),
                (54, "1"),
                (40, "2"),
                (44, "0.06"),
                (38, "0"),
            ],
        )
        .await;
        out.insert("replace_reject", t.next().await);
        t.send(
            "F",
            &[(11, "24"), (41, "99"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        out.insert("unknown_ref", t.next().await);
        t.send(
            "F",
            &[
                (11, "25"),
                (37, "999999"),
                (41, "99"),
                (48, "0"),
                (22, "8"),
                (54, "1"),
            ],
        )
        .await;
        out.insert("cancel_reject", t.next().await);
        t.send(
            "F",
            &[(11, "26"), (41, "21"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        out.insert("cancelled", t.next().await);
        t.bye().await;
        out
    });
    let m = &r["replaced"];
    assert_eq!(
        (
            m[&150].as_str(),
            m[&44].as_str(),
            m[&151].as_str(),
            m[&11].as_str(),
            m[&41].as_str()
        ),
        ("5", "0.06", "3", "21", "20")
    );
    let m = &r["change_side"];
    assert_eq!(
        (m[&35].as_str(), m[&58].as_str(), m[&434].as_str()),
        ("9", "Unsupported", "2")
    );
    let m = &r["replace_reject"];
    assert_eq!(
        (m[&35].as_str(), m[&434].as_str(), m[&58].as_str()),
        ("9", "2", "ZeroQuantity")
    );
    assert!(m.contains_key(&20002));
    let m = &r["unknown_ref"];
    assert_eq!(
        (m[&35].as_str(), m[&58].as_str(), m[&102].as_str()),
        ("9", "UnknownOrderRef", "1")
    );
    assert!(!m.contains_key(&20002));
    let m = &r["cancel_reject"];
    assert_eq!(
        (
            m[&35].as_str(),
            m[&58].as_str(),
            m[&102].as_str(),
            m[&434].as_str()
        ),
        ("9", "UnknownOrder", "1", "1")
    );
    assert_eq!((m[&39].as_str(), m[&37].as_str()), ("8", "NONE"));
    let m = &r["cancelled"];
    assert_eq!(
        (m[&150].as_str(), m[&11].as_str(), m[&41].as_str()),
        ("4", "26", "21")
    );
    let tape = h.finish(1);
    // New, replace, replace (rejected by the core), cancel (unknown order),
    // cancel: five taped commands; the two edge rejects are not.
    assert_eq!(news(&tape).len(), 5);
}

/// fix_f_other_session and 12.7: a cancel by `OrderID` of another
/// session's order of the account. The requester gets `ExecType 4` with
/// its `ClOrdID`; the owner gets the unsolicited cancel, `Text`
/// `Requested`; both carry `OwnerSession` 1.
#[test]
fn fix_f_other_session() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let (owner_sees, requester_sees) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut b = Trader::logon(&h, CLIENT_B).await;
        a.send("D", &refs(&d("30", "1", "1", "2", Some("0.05"), None)))
            .await;
        let order = a.next().await[&37].clone();
        b.send(
            "F",
            &[
                (11, "31"),
                (37, &order),
                (41, "30"),
                (48, "0"),
                (22, "8"),
                (54, "1"),
            ],
        )
        .await;
        let req = b.next().await;
        let own = a.next().await;
        a.bye().await;
        b.bye().await;
        (own, req)
    });
    assert_eq!(
        (requester_sees[&150].as_str(), requester_sees[&11].as_str()),
        ("4", "31")
    );
    assert_eq!(
        (
            owner_sees[&150].as_str(),
            owner_sees[&58].as_str(),
            owner_sees[&11].as_str()
        ),
        ("4", "Requested", "30")
    );
    assert_eq!(
        (owner_sees[&20006].as_str(), requester_sees[&20006].as_str()),
        ("1", "1")
    );
    drop(h.finish(2));
}

/// fix_8_fill_maker_taker: two accounts cross; each gets an `8 F` with
/// `LastPx`, `LastQty`, `LastLiquidityInd` (maker 1, taker 2) and the
/// `TradeId` in `SecondaryExecID`.
#[test]
fn fix_8_fill_maker_taker() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let perp = |cl: &str, side: &str, qty: &str, tif: Option<&str>| {
        let mut f = vec![
            (11, cl.to_owned()),
            (48, "2".to_owned()),
            (22, "8".to_owned()),
            (54, side.to_owned()),
            (38, qty.to_owned()),
            (40, "2".to_owned()),
            (44, "100".to_owned()),
        ];
        if let Some(t) = tif {
            f.push((59, t.to_owned()));
        }
        f
    };
    let (maker, taker, rest) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        c.send("D", &refs(&perp("40", "2", "1", None))).await;
        let m = c.next().await;
        assert_eq!(m[&150], "0", "{m:?}");
        // The taker asks for 2 with IOC: one fills, the rest is cancelled.
        a.send("D", &refs(&perp("41", "1", "2", Some("3")))).await;
        let mut taker = Vec::new();
        loop {
            let m = a.next().await;
            let done = m[&150] == "4" || m[&150] == "8";
            taker.push(m);
            if done {
                break;
            }
        }
        let maker = c.next().await;
        a.bye().await;
        c.bye().await;
        (
            maker,
            taker
                .iter()
                .find(|m| m[&150] == "F")
                .cloned()
                .expect("a fill"),
            taker.last().cloned().unwrap(),
        )
    });
    for (m, ind, status, leaves) in [(&maker, "1", "2", "0"), (&taker, "2", "1", "1")] {
        assert_eq!(
            (
                m[&150].as_str(),
                m[&39].as_str(),
                m[&31].as_str(),
                m[&32].as_str(),
                m[&851].as_str()
            ),
            ("F", status, "100.00", "1", ind),
            "{m:?}"
        );
        assert_eq!((m[&14].as_str(), m[&151].as_str()), ("1", leaves));
        assert_eq!(m[&6], "100.000000");
        assert_eq!(m[&527], maker[&527]);
        assert_eq!(m[&48], "2");
    }
    // fix_8_unsolicited_cancel: the remainder, with the reason's name.
    assert_eq!(
        (rest[&150].as_str(), rest[&58].as_str()),
        ("4", "IocRemainder")
    );
    drop(h.finish(2));
}

/// fix_run_ended (12.3): when the run ends, a session still connected gets
/// a `Logout` with `RunEnded`; a `D` that reaches the edge before it is
/// answered `RunEnded`, untaped.
#[test]
fn fix_run_ended() {
    let mut h = Harness::new(1, Duration::from_secs(10), false);
    let rt = rt();
    let mut t = rt.block_on(Trader::logon(&h, CLIENT_A));
    h.operator.stop().unwrap();
    let tape = h.driver.take().unwrap().join().unwrap();
    let end = rt.block_on(async {
        t.send("D", &refs(&d("50", "1", "1", "2", Some("0.05"), None)))
            .await;
        loop {
            let m = t.next().await;
            assert_eq!(m[&58], "RunEnded");
            if m[&35] == "5" {
                break;
            }
            assert_eq!(m[&150], "8");
        }
        t.bye().await
    });
    assert_eq!(end, ConnectionEnd::Closed(CloseReason::Logout));
    assert!(news(&tape).is_empty());
}

/// fix_run_ended_undispatched (4.3, 12.3): a `D` pushed and not dispatched
/// when the run ends is answered `RunEnded`, then the `Logout` comes; it is
/// not taped. With an allowance of one, the second `D`'s `IngressFull` says
/// that the first is in the queue.
#[test]
fn fix_run_ended_undispatched() {
    let limits = IngressLimits::new(64, 8, 1).unwrap();
    let mut h = Harness::with_limits(1, Duration::from_secs(10), false, limits);
    let rt = rt();
    let mut t = rt.block_on(Trader::logon(&h, CLIENT_A));
    h.gate.set(true);
    let full = rt.block_on(async {
        for cl in ["70", "71"] {
            t.send("D", &refs(&d(cl, "1", "1", "2", Some("0.05"), None)))
                .await;
        }
        t.next().await
    });
    assert_eq!(
        (full[&11].as_str(), full[&58].as_str()),
        ("71", "IngressFull")
    );
    h.operator.stop().unwrap();
    h.gate.set(false);
    let tape = h.driver.take().unwrap().join().unwrap();
    let (left, out) = rt.block_on(async {
        let left = t.next().await;
        let out = t.next().await;
        t.bye().await;
        (left, out)
    });
    assert_eq!(
        (left[&35].as_str(), left[&11].as_str(), left[&58].as_str()),
        ("8", "70", "RunEnded")
    );
    assert_eq!((left[&48].as_str(), left[&54].as_str()), ("0", "1"));
    assert_eq!((out[&35].as_str(), out[&58].as_str()), ("5", "RunEnded"));
    assert!(news(&tape).is_empty());
}

/// The published dictionary, loaded once.
fn published() -> &'static ironfix_dictionary::Dictionary {
    static DICT: std::sync::OnceLock<ironfix_dictionary::Dictionary> = std::sync::OnceLock::new();
    DICT.get_or_init(|| {
        ironfix_dictionary::Dictionary::from_quickfix_xml(xynthex_fix::DICTIONARY_XML)
            .expect("the published dictionary")
    })
}

/// Validates one received frame against the published dictionary.
fn validate(frame: &[u8]) {
    use ironfix_core::InboundValidator;
    let raw = ironfix_tagvalue::Decoder::new(frame)
        .decode()
        .expect("a well formed frame");
    if let Err(e) = published().validate(&raw) {
        panic!("{e:?} in {}", String::from_utf8_lossy(frame));
    }
}

/// fix_sending_time_excluded: the same `D` sent with two different
/// `SendingTime` and `TransactTime` values, in two runs, is taped as the
/// same command: no client time reaches a record (12.9).
#[test]
fn fix_sending_time_excluded() {
    let mut taped = Vec::new();
    for transact in ["20261112-10:00:00", "20300101-23:59:59.999"] {
        let h = Harness::new(1, Duration::from_secs(10), false);
        let mut sent = Vec::new();
        rt().block_on(async {
            let mut t = Trader::logon(&h, CLIENT_A).await;
            let mut f = d("60", "1", "1", "2", Some("0.05"), None);
            f.push((60, transact.to_owned()));
            // `frame` stamps the current wall time as SendingTime; the two
            // runs are apart in time, and TransactTime differs by hand.
            let raw = frame("D", CLIENT_A, t.seq, &f);
            sent = client_times(&raw);
            t.seq += 1;
            t.c.send(&raw).await;
            assert_eq!(t.next().await[&150], "0");
            t.bye().await;
        });
        let tape = h.finish(1);
        assert_eq!(sent.len(), 2, "SendingTime and TransactTime parsed");
        assert_eq!(client_time_leak(&tape.inputs, &sent), None);
        taped.push(news(&tape));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(taped[0], taped[1]);
}

/// The client times of a sent frame: `SendingTime` (52) and
/// `TransactTime` (60), each as its text and as UTC ns since the epoch.
fn client_times(frame: &[u8]) -> Vec<(String, u64)> {
    String::from_utf8_lossy(frame)
        .split('\x01')
        .filter_map(|f| f.split_once('='))
        .filter(|(tag, _)| *tag == "52" || *tag == "60")
        .map(|(_, v)| (v.to_owned(), utc_ns(v)))
        .collect()
}

/// `YYYYMMDD-HH:MM:SS[.sss]` as UTC ns since the epoch.
fn utc_ns(v: &str) -> u64 {
    let n = |r: std::ops::Range<usize>| v[r].parse::<i64>().expect("a FIX UTC timestamp");
    let (y, m, d) = (n(0..4), n(4..6), n(6..8));
    // Days from civil (proleptic Gregorian).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let secs = days * 86_400 + n(9..11) * 3_600 + n(12..14) * 60 + n(15..17);
    let frac = v.get(18..).map_or(0, |f| {
        format!("{f:0<9}")[..9].parse::<i64>().expect("fraction")
    });
    u64::try_from(secs * 1_000_000_000 + frac).expect("after the epoch")
}

/// The first client time found in a taped input, by field (XM6-29). The
/// only time a taped input carries is its order key's `t`, the paced sim
/// time: it must not be a client time. The input itself must not hold a
/// client time's text or its ns. A key's digits are not searched: they are
/// wall derived and can hold any substring by chance.
fn client_time_leak<I: std::fmt::Debug>(
    inputs: &[(u64, OrderKey, I)],
    client: &[(String, u64)],
) -> Option<String> {
    inputs.iter().find_map(|(_, key, input)| {
        let text = format!("{input:?}");
        client
            .iter()
            .find(|(v, ns)| {
                key.t.0 == *ns || text.contains(v.as_str()) || text.contains(&ns.to_string())
            })
            .map(|(v, _)| format!("{v} in {key:?} {text}"))
    })
}

/// XM6-29 regression: a key whose wall derived ns holds `2030` (and
/// `20261112`) is no leak, so the check no longer fails by chance; a key
/// or an input that holds the client time still is.
#[test]
fn fix_sending_time_check_ignores_key_digits() {
    let client = vec![
        (
            "20300101-23:59:59.999".to_owned(),
            utc_ns("20300101-23:59:59.999"),
        ),
        ("20261112-10:00:00".to_owned(), utc_ns("20261112-10:00:00")),
    ];
    assert_eq!(client[0].1, 1_893_542_399_999_000_000);
    let key = |t: u64| OrderKey {
        t: SimTime(t),
        class: 2,
        sub: 0,
        ins: 7,
    };
    let lucky = 1_700_000_203_020_261_112;
    assert!(format!("{:?}", key(lucky)).contains("2030"));
    assert!(format!("{:?}", key(lucky)).contains("20261112"));
    assert_eq!(client_time_leak(&[(1, key(lucky), "New")], &client), None);
    assert!(client_time_leak(&[(1, key(client[0].1), "New")], &client).is_some());
    assert!(client_time_leak(&[(1, key(lucky), "t=20261112-10:00:00")], &client).is_some());
}

/// A pause for the driver: while closed, the driver stops before its next
/// wait, so nothing more is dispatched (items are still admitted).
#[derive(Clone, Default)]
struct Gate(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

/// The count of `SessionClosed` outputs the hub has seen, with a wait on it
/// (no sleep): the registry has freed the slot when the count moves.
#[derive(Clone, Default)]
struct Closed(Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>);

impl Closed {
    fn count(&self) -> u64 {
        *self.0.0.lock().unwrap()
    }
    fn add(&self, n: u64) {
        let (lock, cv) = &*self.0;
        *lock.lock().unwrap() += n;
        cv.notify_all();
    }
    /// Waits until at least `n` closes were seen (a latch; 300 s is a
    /// failure-only bound, so a missing close fails instead of hanging).
    fn wait_for(&self, n: u64) {
        let (lock, cv) = &*self.0;
        let (seen, timeout) = cv
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(300), |seen| {
                *seen < n
            })
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "{} of {n} session closes seen by the hub",
            *seen
        );
    }
}

/// The inline hub, counting the `SessionClosed` outputs after the registry
/// has seen them.
struct Watched {
    hub: InlineHub,
    closed: Closed,
}

impl<O: VenueOutputs + Clone> xynthex_driver::scheduler::HubSink<O> for Watched {
    fn dispatched(
        &mut self,
        trace: Trace,
        seq: u64,
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        xynthex_driver::scheduler::HubSink::<O>::dispatched(&mut self.hub, trace, seq)
    }
    fn committed(
        &mut self,
        seq: u64,
        t: SimTime,
        outputs: &[O],
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        self.hub.committed(seq, t, outputs)?;
        let n = outputs
            .iter()
            .filter(|o| matches!(o.venue_output(), VenueOutput::SessionClosed { .. }))
            .count();
        if n > 0 {
            self.closed.add(n as u64);
        }
        Ok(())
    }
    fn released(
        &mut self,
        feed: u32,
        seq: u64,
        t: SimTime,
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        xynthex_driver::scheduler::HubSink::<O>::released(&mut self.hub, feed, seq, t)
    }
    fn status(
        &mut self,
        status: &xynthex_driver::scheduler::DriverStatus,
    ) -> Result<(), xynthex_driver::scheduler::HubGone> {
        xynthex_driver::scheduler::HubSink::<O>::status(&mut self.hub, status)
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), xynthex_driver::scheduler::HubGone> {
        xynthex_driver::scheduler::HubSink::<O>::sealed(&mut self.hub, results)
    }
}

impl Gate {
    fn set(&self, paused: bool) {
        let (lock, cv) = &*self.0;
        *lock.lock().unwrap() = paused;
        cv.notify_all();
    }
    fn pass(&self) {
        let (lock, cv) = &*self.0;
        let mut paused = lock.lock().unwrap();
        while *paused {
            paused = cv.wait(paused).unwrap();
        }
    }
}

/// A clock mode that stops at the gate before every wait.
struct Gated<M> {
    inner: M,
    gate: Gate,
}

impl<M: xynthex_driver::scheduler::ClockMode> xynthex_driver::scheduler::ClockMode for Gated<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> xynthex_driver::scheduler::Wait {
        self.gate.pass();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: xynthex_driver::scheduler::IngressClock> xynthex_driver::scheduler::IngressClock
    for Gated<M>
{
    fn t_now(&mut self) -> (SimTime, xynthex_driver::scheduler::WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> xynthex_driver::scheduler::Wait {
        self.gate.pass();
        self.inner.wait_ingress()
    }
}

/// fix_ingress_full, deterministic: the session's in-flight allowance is
/// one; with the driver paused, the first `D` is pushed and not dispatched,
/// so the second is refused at the edge with `IngressFull`, untaped. Once
/// the driver runs again, the first is acknowledged.
#[test]
fn fix_ingress_full() {
    let limits = IngressLimits::new(64, 8, 1).unwrap();
    let h = Harness::with_limits(1, Duration::from_secs(10), false, limits);
    let (refused, ack) = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        h.gate.set(true);
        t.send("D", &refs(&d("70", "1", "1", "2", Some("0.05"), None)))
            .await;
        t.send("D", &refs(&d("71", "1", "1", "2", Some("0.05"), None)))
            .await;
        let refused = t.next().await;
        h.gate.set(false);
        let ack = t.next().await;
        t.bye().await;
        (refused, ack)
    });
    assert_eq!(
        (
            refused[&150].as_str(),
            refused[&58].as_str(),
            refused[&11].as_str()
        ),
        ("8", "IngressFull", "71")
    );
    assert!(!refused.contains_key(&20002));
    assert_eq!((ack[&150].as_str(), ack[&11].as_str()), ("0", "70"));
    let tape = h.finish(1);
    assert_eq!(news(&tape).len(), 1);
}

/// fix_logout_after_order (12.3): a `D` and a `Logout` written together,
/// then a second `D`, with `from_app` slowed by a late feed view. The `D`
/// is taped and its `Accepted` is in the account store (recoverable,
/// XM4-11b): IronFix 0.5.2's `wait_closed` follows every queued `from_app`,
/// and the close is pushed after it. The `D` after the Logout is not taped.
/// The `8` itself may not be written before the Logout reply; that ordering
/// test waits on an upstream hold of the reply (plan, XM4-11b).
#[test]
fn fix_logout_after_order() {
    // The view's answer is latched: the first D's from_app is still
    // running when the engine reads the Logout and replies to it.
    let h = Harness::new(1, Duration::from_secs(10), false);
    let latch = Arc::clone(&h.latch);
    let registry = Arc::clone(&h.registry);
    let end = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let mut body = d("40", "1", "1", "2", Some("0.05"), None);
        body.push((60, "20261112-10:00:00".into()));
        let mut bytes = frame("D", t.comp, t.seq, &body);
        bytes.extend(frame("5", t.comp, t.seq + 1, &[]));
        let mut late = d("41", "1", "1", "2", Some("0.05"), None);
        late.push((60, "20261112-10:00:00".into()));
        bytes.extend(frame("D", t.comp, t.seq + 2, &late));
        latch.close();
        t.c.send(&bytes).await;
        // from_app of the first D is in the view; the engine answers the
        // Logout meanwhile; then the view answers.
        let waiting = Arc::clone(&latch);
        tokio::task::spawn_blocking(move || waiting.wait_entered(1))
            .await
            .unwrap();
        loop {
            let m = t.c.recv().await.expect("the Logout reply");
            if m[&35] == "5" {
                break;
            }
        }
        latch.open();
        t.c.closed().await;
        t.task.await.unwrap()
    });
    assert_eq!(end, ConnectionEnd::Closed(CloseReason::Logout));
    let tape = h.finish(1);
    let cl_ords: Vec<u64> = news(&tape)
        .iter()
        .filter_map(|c| match c {
            xynthex_core::orders::OrderCommand::New(n) => Some(n.cl_ord_id.0),
            _ => None,
        })
        .collect();
    assert_eq!(cl_ords, vec![40], "the first D only is taped");
    let proof = Credentials::new([(EXT, SECRET.as_bytes().to_vec())])
        .unwrap()
        .authenticate(EXT, SECRET.as_bytes())
        .unwrap()
        .view_proof();
    let store = registry.store(&proof).expect("the account's store");
    let accepted = store
        .replay(1, 1_000)
        .records
        .iter()
        .filter(|r| {
            matches!(
                r.output,
                VenueOutput::Core(xynthex_core::outputs::CoreOutput::Accepted { .. })
            ) && r.as_of.is_some_and(|a| a.cl_ord_id.0 == 40)
        })
        .count();
    assert_eq!(accepted, 1, "its Accepted is in the store");
}

/// A `D` on the future (instrument 2) at 100.
fn future(cl: &str, side: &str, qty: &str, tif: Option<&str>) -> Vec<(u32, String)> {
    let mut f = vec![
        (11, cl.to_owned()),
        (48, "2".to_owned()),
        (22, "8".to_owned()),
        (54, side.to_owned()),
        (38, qty.to_owned()),
        (40, "2".to_owned()),
        (44, "100".to_owned()),
    ];
    if let Some(t) = tif {
        f.push((59, t.to_owned()));
    }
    f
}

/// The hub stalled past its timeout. A `D` whose
/// instrument the session's catalog lacks is refused `IngressFull`, not
/// `UnknownInstrument`, and is not taped. A record on an instrument the
/// catalog lacks is held, never rendered with a guessed tick, and once the
/// hub answers it is written with the right price and `Symbol (55)`.
#[test]
fn fix_view_stalled_holds_and_retries() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let stalled = Arc::clone(&h.stalled);
    let calls = Arc::clone(&h.stalled_calls);
    let (refused, late) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        // A rests 2 on the future, C takes 1: A is partly filled.
        a.send("D", &refs(&future("50", "1", "2", None))).await;
        assert_eq!(a.next().await[&150], "0");
        c.send("D", &refs(&future("60", "2", "1", Some("3")))).await;
        assert_eq!(a.next().await[&150], "F");
        // B logs on with an empty catalog; the hub stops answering.
        let mut b = Trader::logon(&h, CLIENT_B).await;
        stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        b.send("D", &refs(&d("70", "1", "1", "2", Some("0.05"), None)))
            .await;
        let refused = b.next().await;
        // A leaves: its order is cancelled on disconnect and, its owner
        // closed, the cancel goes to B, which cannot render it yet.
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        a.bye().await;
        // B tried to render the cancel and asked the stalled view: the
        // record is held (no wall time involved). Whatever B wrote before
        // the view answers would be the next message read below.
        let asked = Arc::clone(&calls);
        tokio::task::spawn_blocking(move || {
            for _ in 0..10_000 {
                if asked.load(std::sync::atomic::Ordering::SeqCst) > before {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("B did not ask the view for the cancel's instrument");
        })
        .await
        .unwrap();
        stalled.store(false, std::sync::atomic::Ordering::SeqCst);
        let late = b.next().await;
        b.bye().await;
        c.bye().await;
        (refused, late)
    });
    assert_eq!(
        (refused[&150].as_str(), refused[&58].as_str()),
        ("8", "IngressFull"),
        "{refused:?}"
    );
    assert_eq!(
        (
            late[&150].as_str(),
            late[&55].as_str(),
            late[&6].as_str(),
            late[&14].as_str()
        ),
        ("4", "XYZ-19700101", "100.000000", "1"),
        "{late:?}"
    );
    let cl_ords: Vec<u64> = news(&h.finish(3))
        .iter()
        .filter_map(|c| match c {
            xynthex_core::orders::OrderCommand::New(n) => Some(n.cl_ord_id.0),
            _ => None,
        })
        .collect();
    assert!(!cl_ords.contains(&70), "the refused D is not taped");
}

/// A cancel of another account's live order. The
/// requester gets a `9` with `OrderID NONE`; the other account's session
/// hears nothing of it.
#[test]
fn fix_f_other_account() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (reject, next_c) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        c.send("D", &refs(&future("80", "2", "1", None))).await;
        let order = c.next().await[&37].clone();
        a.send(
            "F",
            &[
                (11, "81"),
                (37, &order),
                (41, "80"),
                (48, "2"),
                (22, "8"),
                (54, "2"),
            ],
        )
        .await;
        let reject = a.next().await;
        // C's next message is the answer to its own next order.
        c.send("D", &refs(&future("82", "2", "1", None))).await;
        let next_c = c.next().await;
        a.bye().await;
        c.bye().await;
        (reject, next_c)
    });
    assert_eq!(
        (
            reject.get(&35).map(String::as_str),
            reject[&37].as_str(),
            reject[&11].as_str()
        ),
        (Some("9"), "NONE", "81"),
        "{reject:?}"
    );
    assert_eq!(
        (next_c[&150].as_str(), next_c[&11].as_str()),
        ("0", "82"),
        "{next_c:?}"
    );
    drop(h.finish(2));
}

/// The hub stalled and more records than the
/// session's live queue holds. The connection task holds only the one
/// record it cannot render; the rest stay in the bounded queue, whose
/// overflow closes the session `SlowConsumer` (8.3, I13).
#[test]
fn fix_view_stalled_overflow_closes_slow() {
    let h = Harness::with_capacity(2, 4);
    let stalled = Arc::clone(&h.stalled);
    rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        for i in 0..10 {
            let cl = (200 + i).to_string();
            a.send("D", &refs(&future(&cl, "1", "1", None))).await;
            assert_eq!(a.next().await[&150], "0");
        }
        let mut b = Trader::logon(&h, CLIENT_B).await;
        stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        // A leaves: its ten orders are cancelled and, the owner closed, the
        // cancels go to B, which cannot render the first.
        a.bye().await;
        b.c.closed().await;
        let _ = b.task.await;
        // I18: the slow close freed B's slot; a new session of the account
        // opens on it (the view answering again).
        stalled.store(false, std::sync::atomic::Ordering::SeqCst);
        let again = Trader::logon(&h, CLIENT_B).await;
        again.bye().await;
    });
    // Exactly one close per session, in order: A's Logout, B's one
    // SlowConsumer, the new session's Logout.
    assert_eq!(
        closes(&h.finish(3)),
        vec![
            CloseReason::Logout,
            CloseReason::SlowConsumer,
            CloseReason::Logout
        ]
    );
}

impl Trader {
    /// Sends `U1` `req` from `from` and reads the answer up to its end
    /// `U2` (heartbeats skipped; every message validated).
    async fn recover(&mut self, req: &str, from: u64) -> Vec<Msg> {
        let from = from.to_string();
        self.send("U1", &[(20003, req), (20004, &from)]).await;
        let mut out = Vec::new();
        loop {
            let m = self.next().await;
            let end = m[&35] == "U2" && m[&20005] == "1";
            out.push(m);
            if end {
                return out;
            }
        }
    }
}

/// fix_u1_replay, fix_u1_as_of (12.8, S7): an order filled in three parts;
/// after its session is gone, another session of the account recovers the
/// store from 1. Each replayed `8` carries `PossResend`, the request's
/// `AccountReportReqID` and the `CumQty`, `AvgPx` and `OrdStatus` of its
/// own fill; the end `U2` says `through` = `latest`.
#[test]
fn fix_u1_replay_as_of() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let answer = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        a.send("D", &refs(&future("90", "1", "3", None))).await;
        assert_eq!(a.next().await[&150], "0");
        for cl in ["91", "92", "93"] {
            c.send("D", &refs(&future(cl, "2", "1", Some("3")))).await;
            assert_eq!(a.next().await[&150], "F");
            assert_eq!(c.next().await[&150], "0");
            assert_eq!(c.next().await[&150], "F");
        }
        a.bye().await;
        let mut b = Trader::logon(&h, CLIENT_B).await;
        let answer = b.recover("r1", 1).await;
        b.bye().await;
        c.bye().await;
        answer
    });
    let fills: Vec<&Msg> = answer
        .iter()
        .filter(|m| m[&35] == "8" && m[&150] == "F")
        .collect();
    assert_eq!(fills.len(), 3, "{answer:?}");
    for (m, (cum, status)) in fills.iter().zip([("1", "1"), ("2", "1"), ("3", "2")]) {
        assert_eq!(
            (
                m[&14].as_str(),
                m[&39].as_str(),
                m[&6].as_str(),
                m[&97].as_str(),
                m[&20003].as_str()
            ),
            (cum, status, "100.000000", "Y", "r1"),
            "{m:?}"
        );
    }
    let acked = answer
        .iter()
        .find(|m| m[&35] == "8" && m[&150] == "0")
        .expect("the replayed acknowledgement");
    assert_eq!(acked[&11], "90");
    let end = answer.last().unwrap();
    assert_eq!(end[&20002], end[&20007], "{end:?}");
    drop(h.finish(3));
}

/// QA P44: a session another logon of its account takes over (WS
/// `openSession` with `takeover`) is logged out with the reason. It stayed
/// connected, had every order refused `IngressFull` and kept its CompID.
#[test]
fn fix_a_taken_over_session_is_logged_out() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let registry = Arc::clone(&h.registry);
    rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&future("50", "1", "2", None))).await;
        assert_eq!(a.next().await[&150], "0");
        let proof = Credentials::new([(EXT, SECRET.as_bytes().to_vec())])
            .unwrap()
            .authenticate(EXT, SECRET.as_bytes())
            .unwrap();
        let pending = registry.logon_takeover(proof, None, || {}).unwrap();
        let out = loop {
            let m = a.c.recv().await.expect("a Logout");
            if !matches!(m[&35].as_str(), "0" | "1") {
                break m;
            }
        };
        assert_eq!(
            (out[&35].as_str(), out[&58].as_str()),
            ("5", "SessionTakenOver")
        );
        a.bye().await;
        let opened = tokio::task::spawn_blocking(move || pending.wait())
            .await
            .unwrap();
        let xynthex_gateway::registry::LogonOutcome::Opened(other) = opened else {
            panic!("the takeover opens")
        };
        // Once the other session ends the CompID logs on again.
        drop(other);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while registry.sessions_of(EXT) > 0 {
            assert!(std::time::Instant::now() < deadline, "the slot is freed");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let again = Trader::logon(&h, CLIENT_A).await;
        again.bye().await;
    });
    assert_eq!(
        closes(&h.finish(3)),
        vec![
            CloseReason::Logout,
            CloseReason::Disconnect,
            CloseReason::Logout
        ]
    );
}

/// fix_u1_unknown_instrument (12.8): the account's store holds the refusal
/// of an order another protocol sent on an instrument that does not exist.
/// The recovery writes it without `Symbol (55)` and goes on to its end, and
/// the session's own reports follow (QA P2: both queues stopped there).
#[test]
fn fix_u1_unknown_instrument() {
    use xynthex_core::orders::{NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, Side, Tif};
    let h = Harness::new(2, Duration::from_secs(10), false);
    let proof = Credentials::new([(EXT, SECRET.as_bytes().to_vec())])
        .unwrap()
        .authenticate(EXT, SECRET.as_bytes())
        .unwrap();
    let missing = xynthex_types::InstrumentId(99_999);
    let xynthex_gateway::registry::LogonOutcome::Opened(other) =
        h.registry.logon(proof, None).unwrap().wait()
    else {
        panic!("the other protocol's session opens")
    };
    other
        .command(
            OrderCommand::New(NewOrder {
                flags: OrderFlags::NONE,
                owner: Owner::Session(other.id()),
                account: EXT,
                cl_ord_id: xynthex_types::ClOrdId(7),
                instrument: missing,
                side: Side::Buy,
                qty: xynthex_types::Lots(1),
                kind: OrderKind::Limit {
                    price: xynthex_types::Ticks(100),
                    tif: Tif::Gtc,
                },
            }),
            xynthex_gateway::registry::RequestRef {
                opaque: b"ws:1".to_vec(),
                instrument: Some(missing),
                side: Some(Side::Buy),
                leg: None,
            },
        )
        .unwrap();
    while other.in_flight() > 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let (answer, ack) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let answer = tokio::time::timeout(Duration::from_secs(30), a.recover("r1", 1))
            .await
            .expect("the recovery ends");
        a.send("D", &refs(&future("90", "1", "1", None))).await;
        let ack = a.next().await;
        a.bye().await;
        (answer, ack)
    });
    let refused = answer
        .iter()
        .find(|m| m[&35] == "8" && m[&150] == "8")
        .expect("the refusal");
    assert_eq!(
        (refused[&48].as_str(), refused[&58].as_str()),
        ("99999", "UnknownInstrument")
    );
    assert!(!refused.contains_key(&55));
    assert_eq!((ack[&150].as_str(), ack[&11].as_str()), ("0", "90"));
    drop(other);
    drop(h.finish(2));
}

/// fix_u1_gap (12.8, S7): a store keeping 2 records. A request from 1 is
/// answered by the gap `U2` naming the oldest kept, then the records kept,
/// then the end `U2`.
#[test]
fn fix_u1_gap() {
    let h = Harness::with_retention(2, 2);
    let answer = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        for cl in ["95", "96", "97"] {
            a.send("D", &refs(&d(cl, "1", "1", "2", Some("0.05"), None)))
                .await;
            assert_eq!(a.next().await[&150], "0");
        }
        let answer = a.recover("r2", 1).await;
        a.bye().await;
        answer
    });
    let gap = &answer[0];
    assert_eq!(
        (
            gap[&35].as_str(),
            gap[&20005].as_str(),
            gap[&20003].as_str()
        ),
        ("U2", "0", "r2"),
        "{answer:?}"
    );
    let oldest: u64 = gap[&20002].parse().unwrap();
    assert!(oldest > 1, "{gap:?}");
    let replayed: Vec<u64> = answer
        .iter()
        .filter(|m| m[&35] == "8")
        .map(|m| m[&20002].parse().unwrap())
        .collect();
    assert!(replayed.iter().all(|s| *s >= oldest), "{replayed:?}");
    assert_eq!(
        replayed.last().copied(),
        Some(answer.last().unwrap()[&20002].parse().unwrap())
    );
    drop(h.finish(1));
}

/// fix_u1_large_store (12.8, S7): more than 1,000 records. The first
/// answer stops at 1,000 with `through` < `latest`; the client asks again
/// from `through + 1` and the second answer ends at `latest`. The session
/// is never closed slow (no `SessionClose`).
#[test]
fn fix_u1_large_store() {
    const ORDERS: u64 = 1_005;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (first, second) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        for i in 0..ORDERS {
            let cl = (1_000 + i).to_string();
            a.send("D", &refs(&d(&cl, "1", "1", "2", Some("0.05"), None)))
                .await;
            let _ = a.next().await;
        }
        let first = a.recover("big", 1).await;
        let through: u64 = first.last().unwrap()[&20002].parse().unwrap();
        let second = a.recover("big2", through + 1).await;
        a.bye().await;
        (first, second)
    });
    let count = |m: &[Msg]| m.iter().filter(|m| m[&35] != "U2").count();
    let end1 = first.last().unwrap();
    let (through1, latest1): (u64, u64) =
        (end1[&20002].parse().unwrap(), end1[&20007].parse().unwrap());
    assert!(through1 < latest1, "{end1:?}");
    assert!(count(&first) <= 1_000);
    let end2 = second.last().unwrap();
    assert_eq!(end2[&20002], end2[&20007], "{end2:?}");
    assert!(count(&first) + count(&second) >= usize::try_from(ORDERS).unwrap());
    assert_eq!(closes(&h.finish(1)), vec![CloseReason::Logout]);
}

/// A `U1` flood. With one answer served (held: its first
/// record's instrument is unknown while the view does not answer) and one
/// pending, every further `U1` is refused by a `j` with `Text
/// SessionLimit:recovery` and dropped; the two accepted requests are then
/// answered to their end `U2`.
#[test]
fn fix_u1_flood() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let stalled = Arc::clone(&h.stalled);
    let (refused, ends) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("300", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(a.next().await[&150], "0");
        let mut b = Trader::logon(&h, CLIENT_B).await;
        stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut bytes = Vec::new();
        for i in 0..5 {
            let req = format!("f{i}");
            bytes.extend(frame(
                "U1",
                b.comp,
                b.seq,
                &[(20003, req), (20004, "1".to_owned())],
            ));
            b.seq += 1;
        }
        b.c.send(&bytes).await;
        let mut refused = Vec::new();
        while refused.len() < 3 {
            let m = b.next().await;
            assert_eq!(m[&35], "j", "{m:?}");
            refused.push(m);
        }
        stalled.store(false, std::sync::atomic::Ordering::SeqCst);
        let mut ends = Vec::new();
        while ends.len() < 2 {
            let m = b.next().await;
            if m[&35] == "U2" && m[&20005] == "1" {
                ends.push(m[&20003].clone());
            }
        }
        b.bye().await;
        a.bye().await;
        (refused, ends)
    });
    for m in &refused {
        assert_eq!(
            (m[&372].as_str(), m[&58].as_str()),
            ("U1", "SessionLimit:recovery")
        );
    }
    assert_eq!(ends, vec!["f0".to_owned(), "f1".to_owned()]);
    drop(h.finish(2));
}

/// fix_x_snapshot (12.5): `x` with `SecurityListRequestType 4` and
/// `SubscriptionRequestType 0` lists every instrument of the released view
/// in one `y`, validated against the published dictionary: per kind the
/// type, the subtype, the maturity, the strike and right, the multiplier,
/// the tick, the lot and the order bounds.
#[test]
fn fix_x_snapshot() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let y = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("x", &[(320, "s1"), (559, "4"), (263, "0")]).await;
        let y = a.next().await;
        a.bye().await;
        y
    });
    let specs = xynthex_scenarios::rm2::listings(&Rm2Config::short(7));
    assert_eq!(
        (y[&35].as_str(), y[&320].as_str(), y[&560].as_str()),
        ("y", "s1", "0")
    );
    assert_eq!(y[&146], specs.len().to_string());
    drop(h.finish(1));
}

/// The entries of the last `y` read, field by field, from the raw frame
/// (a `Msg` keeps one value per tag).
fn entries(frame: &[u8]) -> Vec<BTreeMap<u32, String>> {
    let text = String::from_utf8_lossy(frame).into_owned();
    let mut out: Vec<BTreeMap<u32, String>> = Vec::new();
    for (t, v) in text
        .split('\x01')
        .filter_map(|f| f.split_once('='))
        .map(|(t, v)| (t.parse::<u32>().unwrap(), v.to_owned()))
    {
        if t == 55 {
            out.push(BTreeMap::new());
        }
        if let Some(e) = out.last_mut()
            && t != 10
        {
            e.insert(t, v);
        }
    }
    out
}

/// fix_x_fields (12.5): the kinds of R-M2 rendered as the table says.
#[test]
fn fix_x_fields() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let frame = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("x", &[(320, "s2"), (559, "4")]).await;
        let _ = a.next().await;
        let frame = a.c.last.clone();
        a.bye().await;
        frame
    });
    let all = entries(&frame);
    let specs = xynthex_scenarios::rm2::listings(&Rm2Config::short(7));
    assert_eq!(all.len(), specs.len());
    for ((spec, _), e) in specs.iter().zip(&all) {
        let s = spec.spec();
        assert_eq!(e[&55], s.symbol);
        assert_eq!(e[&48], s.id.0.to_string());
        assert_eq!(e[&969], s.tick.normalize().to_string(), "{e:?}");
        assert_eq!(e[&20014], s.lot.normalize().to_string());
        assert_eq!(
            (e[&561].as_str(), e[&562].clone()),
            ("1", s.min_qty.0.to_string())
        );
        assert_eq!(e[&20016], s.max_qty.0.to_string());
        assert_eq!(e[&15], s.quote.to_string());
        let (ty, sub) = (e[&167].as_str(), e[&762].as_str());
        match s.kind {
            xynthex_types::InstrumentKind::Spot => {
                assert_eq!((ty, sub, e[&231].as_str()), ("FOR", "SPOT", "1"));
                assert!(!e.contains_key(&311) && !e.contains_key(&200));
            }
            xynthex_types::InstrumentKind::Future => {
                assert_eq!((ty, sub), ("FUT", "DATED"));
                assert_eq!(e[&541].len(), 8);
                assert_eq!(e[&200], e[&541][..6]);
                assert_eq!(e[&311], "XYZ");
            }
            xynthex_types::InstrumentKind::Perpetual => {
                assert_eq!((ty, sub), ("FUT", "PERP"));
                assert!(!e.contains_key(&200) && !e.contains_key(&541));
                assert_eq!(e[&311], "XYZ");
            }
            xynthex_types::InstrumentKind::Option { strike, right } => {
                assert_eq!((ty, sub), ("OPT", "EURO"));
                assert_eq!(e[&202], strike.to_string());
                let pc = match right {
                    xynthex_types::OptionRight::Call => "1",
                    xynthex_types::OptionRight::Put => "0",
                };
                assert_eq!(e[&201], pc);
                assert_eq!(e[&541].len(), 8);
            }
        }
        if s.kind != xynthex_types::InstrumentKind::Spot {
            assert_eq!(e[&231], s.contract_size.normalize().to_string());
        }
    }
    drop(h.finish(1));
}

/// fix_x_updates (12.5): with `SubscriptionRequestType 1` the snapshot is
/// followed by a `y` for each released definition and an `f` for each
/// status change (`18` expired, `2` halted, `17` active).
#[test]
fn fix_x_updates() {
    use xynthex_core::router::InstrumentStatus;
    use xynthex_gateway::feeds::MdMessage;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let specs = xynthex_scenarios::rm2::listings(&Rm2Config::short(7));
    let future = specs
        .iter()
        .map(|(s, _)| s)
        .find(|s| s.spec().kind == xynthex_types::InstrumentKind::Future)
        .unwrap()
        .clone();
    let sub = h.subscribed.clone();
    let (snapshot, defined, halted, expired) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("x", &[(320, "u1"), (559, "4"), (263, "1")]).await;
        let snapshot = a.next().await;
        let t = SimTime(0);
        let id = future.spec().id;
        sub.release(MdMessage::Definition {
            def_seq: 1,
            event_t: t,
            spec: future.clone(),
        });
        let defined = a.next().await;
        for (seq, status) in [
            (2, InstrumentStatus::Halted),
            (3, InstrumentStatus::Expired),
        ] {
            sub.release(MdMessage::Status {
                def_seq: seq,
                event_t: t,
                instrument: id,
                status,
            });
        }
        let halted = a.next().await;
        let expired = a.next().await;
        a.bye().await;
        (snapshot, defined, halted, expired)
    });
    assert_eq!(
        (snapshot[&35].as_str(), snapshot[&320].as_str()),
        ("y", "u1")
    );
    assert_eq!(
        (
            defined[&35].as_str(),
            defined[&146].as_str(),
            defined[&55].clone()
        ),
        ("y", "1", future.spec().symbol.clone())
    );
    assert!(defined[&322].parse::<u64>().unwrap() > snapshot[&322].parse::<u64>().unwrap());
    for (m, code) in [(&halted, "2"), (&expired, "18")] {
        assert_eq!(
            (
                m[&35].as_str(),
                m[&326].as_str(),
                m[&324].as_str(),
                m[&48].clone()
            ),
            ("f", code, "u1", future.spec().id.0.to_string())
        );
    }
    drop(h.finish(1));
}

/// fix_x_unsupported (12.5): another `SecurityListRequestType`, or another
/// `SubscriptionRequestType`, is refused with `SecurityRequestResult 1`;
/// with the hub not answering, the request is refused `IngressFull`.
#[test]
fn fix_x_unsupported() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let stalled = Arc::clone(&h.stalled);
    let answers = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut out = Vec::new();
        for (req, ty, sub) in [("b1", "0", "0"), ("b2", "4", "2")] {
            a.send("x", &[(320, req), (559, ty), (263, sub)]).await;
            out.push(a.next().await);
        }
        stalled.store(true, std::sync::atomic::Ordering::SeqCst);
        a.send("x", &[(320, "b3"), (559, "4")]).await;
        out.push(a.next().await);
        a.bye().await;
        out
    });
    for (m, req, text) in [
        (&answers[0], "b1", "Unsupported"),
        (&answers[1], "b2", "Unsupported"),
        (&answers[2], "b3", "IngressFull"),
    ] {
        assert_eq!(
            (
                m[&35].as_str(),
                m[&320].as_str(),
                m[&560].as_str(),
                m[&58].as_str()
            ),
            ("y", req, "1", text)
        );
    }
    drop(h.finish(1));
}

impl Subscribed {
    /// Runs `step` on the queue of the edge's next subscription, inside
    /// the view's answer (before the edge holds the queue).
    fn on_next(&self, step: impl FnOnce(&MdQueue) + Send + 'static) {
        *self.1.lock().unwrap() = Some(Box::new(step));
    }

    /// Overflows `q`, as a hub would for a subscriber that fell behind
    /// (8.3): the queue is dropped. Called inside the view's answer, while
    /// the edge waits for it: overflowing a queue the edge holds would race
    /// its drain (every push wakes it), and under load the drain could keep
    /// up until the session timed out and the edge closed the queue (job
    /// 29829).
    fn overflow(q: &MdQueue) {
        let m = Arc::new(xynthex_gateway::feeds::MdMessage::Status {
            def_seq: 0,
            event_t: SimTime(0),
            instrument: xynthex_types::InstrumentId(u32::MAX),
            status: xynthex_core::router::InstrumentStatus::Active,
        });
        while q.try_push(Arc::clone(&m)).is_ok() {}
        assert_eq!(q.state(), xynthex_gateway::outbound::OutboundState::Dropped);
    }
}

/// XM4-12 (12.5): a definition subscription the hub drops for falling
/// behind is renewed by the edge with a fresh snapshot `y` (same
/// `SecurityReqID`, the next `SecurityResponseID`), and the renewed
/// subscription carries the next status change.
#[test]
fn fix_x_dropped_subscription_is_renewed() {
    use xynthex_core::router::InstrumentStatus;
    use xynthex_gateway::feeds::MdMessage;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let specs = xynthex_scenarios::rm2::listings(&Rm2Config::short(7));
    let first = specs[0].0.spec().id;
    let sub = h.subscribed.clone();
    let (snapshot, renewed, status) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let (tx, dropped) = std::sync::mpsc::channel();
        sub.on_next(move |q| {
            Subscribed::overflow(q);
            tx.send(q.clone()).unwrap();
        });
        a.send("x", &[(320, "r1"), (559, "4"), (263, "1")]).await;
        let snapshot = a.next().await;
        let old = dropped.try_recv().expect("the step ran");
        // The edge finds the subscription dropped and subscribes again.
        let renewed = a.next().await;
        let new = sub.0.lock().unwrap().clone().unwrap();
        assert_eq!(
            old.state(),
            xynthex_gateway::outbound::OutboundState::Dropped
        );
        assert_eq!(new.state(), xynthex_gateway::outbound::OutboundState::Open);
        sub.release(MdMessage::Status {
            def_seq: 1,
            event_t: SimTime(0),
            instrument: first,
            status: InstrumentStatus::Halted,
        });
        let status = a.next().await;
        a.bye().await;
        (snapshot, renewed, status)
    });
    assert_eq!((renewed[&35].as_str(), renewed[&320].as_str()), ("y", "r1"));
    assert_eq!(renewed[&146], snapshot[&146]);
    assert_eq!(
        renewed[&322].parse::<u64>().unwrap(),
        snapshot[&322].parse::<u64>().unwrap() + 1
    );
    assert_eq!(
        (
            status[&35].as_str(),
            status[&326].as_str(),
            status[&48].clone()
        ),
        ("f", "2", first.0.to_string())
    );
    drop(h.finish(1));
}

/// A `U1` the edge cannot read (an empty
/// `AccountReportReqID`) is answered `j Unsupported` and takes no recovery
/// slot: after two of them, a valid `U1` is still answered.
#[test]
fn fix_u1_unreadable_takes_no_slot() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (bad, end) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut bad = Vec::new();
        for _ in 0..2 {
            a.send("U1", &[(20003, ""), (20004, "1")]).await;
            bad.push(a.next().await);
        }
        let answer = a.recover("ok", 1).await;
        a.bye().await;
        (bad, answer.last().cloned().unwrap())
    });
    for m in &bad {
        assert_eq!(
            (m[&35].as_str(), m[&372].as_str(), m[&58].as_str()),
            ("j", "U1", "Unsupported"),
            "{m:?}"
        );
    }
    assert_eq!((end[&35].as_str(), end[&20003].as_str()), ("U2", "ok"));
    drop(h.finish(1));
}

/// The `SecurityTradingStatus` of each entry of a `y` frame, by
/// `SecurityID`.
fn statuses_in(frame: &[u8]) -> BTreeMap<u32, String> {
    entries(frame)
        .into_iter()
        .map(|e| (e[&48].parse().unwrap(), e[&326].clone()))
        .collect()
}

/// Every `y` entry carries the instrument's status. An
/// instrument that expires while the subscription is dropped shows `18`
/// in the renewal's snapshot, and a later snapshot (`263 = 0`) shows it
/// too; the others stay `17`.
#[test]
fn fix_x_status_in_every_snapshot() {
    use xynthex_core::router::InstrumentStatus;
    let h = Harness::new(1, Duration::from_secs(10), false);
    let specs = xynthex_scenarios::rm2::listings(&Rm2Config::short(7));
    let future = specs
        .iter()
        .map(|(s, _)| s.spec().id)
        .find(|id| {
            specs[usize::try_from(id.0).unwrap()].0.spec().kind
                == xynthex_types::InstrumentKind::Future
        })
        .unwrap();
    let sub = h.subscribed.clone();
    let statuses = h.statuses.clone();
    let (first, renewed, late) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        // The future expires while the subscription is dropped: after the
        // first answer is taken, before the renewal's.
        sub.on_next(move |q| {
            Subscribed::overflow(q);
            statuses
                .0
                .lock()
                .unwrap()
                .insert(future, InstrumentStatus::Expired);
        });
        a.send("x", &[(320, "st"), (559, "4"), (263, "1")]).await;
        let _ = a.next().await;
        let first = statuses_in(&a.c.last);
        let _ = a.next().await;
        let renewed = statuses_in(&a.c.last);
        a.send("x", &[(320, "late"), (559, "4"), (263, "0")]).await;
        let _ = a.next().await;
        let late = statuses_in(&a.c.last);
        a.bye().await;
        (first, renewed, late)
    });
    assert!(first.values().all(|s| s == "17"), "{first:?}");
    for view in [&renewed, &late] {
        for (id, s) in view.iter() {
            let want = if *id == future.0 { "18" } else { "17" };
            assert_eq!(s, want, "instrument {id}");
        }
    }
    drop(h.finish(1));
}

/// An `x` flood. With one request served (its answer held
/// by the view's latch) and one pending, every further `x` is refused at once with a `y`
/// (`560 = 1`, `Text SessionLimit:definitions`); the two accepted are
/// answered with the list.
#[test]
fn fix_x_flood() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let latch = Arc::clone(&h.latch);
    let answers = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut bytes = Vec::new();
        for i in 0..5 {
            bytes.extend(frame(
                "x",
                a.comp,
                a.seq,
                &[(320, format!("q{i}")), (559, "4".into()), (263, "0".into())],
            ));
            a.seq += 1;
        }
        // Then a D, whose instrument lookup (an empty catalog) also passes
        // the latch: `from_app` runs in order, so once the D is at the
        // latch every x has been decided, the first held in service.
        let mut body = d("500", "1", "1", "2", Some("0.05"), None);
        body.push((60, "20261112-10:00:00".into()));
        bytes.extend(frame("D", a.comp, a.seq, &body));
        a.seq += 1;
        latch.close();
        a.c.send(&bytes).await;
        let waiting = Arc::clone(&latch);
        tokio::task::spawn_blocking(move || waiting.wait_entered(2))
            .await
            .unwrap();
        latch.open();
        let mut out = Vec::new();
        while out.len() < 5 {
            let m = a.next().await;
            if m[&35] == "y" {
                out.push(m);
            }
        }
        a.bye().await;
        out
    });
    let refused: Vec<&str> = answers
        .iter()
        .filter(|m| m[&560] == "1")
        .map(|m| m[&58].as_str())
        .collect();
    assert_eq!(refused, vec!["SessionLimit:definitions"; 3], "{answers:?}");
    let listed: Vec<&str> = answers
        .iter()
        .filter(|m| m[&560] == "0")
        .map(|m| m[&320].as_str())
        .collect();
    assert_eq!(listed, vec!["q0", "q1"]);
    let mut ids: Vec<u64> = answers.iter().map(|m| m[&322].parse().unwrap()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 5, "every y has its own SecurityResponseID");
    drop(h.finish(1));
}

/// Strict FIX 4.4 chaining (S5): after a replace, the order is named by
/// the replace's `ClOrdID` only. D 400, G 401 (41 = 400); an F by the old
/// name 400 is an edge `UnknownOrderRef`, an F by 401 is the core's cancel
/// with the F's ids.
#[test]
fn fix_f_by_the_replace_clordid() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (replaced, stale, cancelled) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("400", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(a.next().await[&150], "0");
        let mut g = d("401", "1", "2", "2", Some("0.04"), None);
        g.push((41, "400".to_owned()));
        a.send("G", &refs(&g)).await;
        let replaced = a.next().await;
        a.send(
            "F",
            &[(11, "402"), (41, "400"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let stale = a.next().await;
        a.send(
            "F",
            &[(11, "403"), (41, "401"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let cancelled = a.next().await;
        a.bye().await;
        (replaced, stale, cancelled)
    });
    assert_eq!(
        (replaced[&150].as_str(), replaced[&11].as_str()),
        ("5", "401"),
        "{replaced:?}"
    );
    assert_eq!(
        (
            stale[&35].as_str(),
            stale[&434].as_str(),
            stale[&102].as_str()
        ),
        ("9", "1", "1"),
        "{stale:?}"
    );
    assert_eq!(
        (
            cancelled[&35].as_str(),
            cancelled[&150].as_str(),
            cancelled[&11].as_str(),
            cancelled[&41].as_str()
        ),
        ("8", "4", "403", "401"),
        "{cancelled:?}"
    );
    drop(h.finish(1));
}

/// A `G` whose `ClOrdID` is another live order's name is an edge
/// `DuplicateClOrdId`: D 500, D 501, G 501 (41 = 500) is
/// refused, and an F by 501 still cancels the second order.
#[test]
fn fix_g_clordid_of_a_live_order() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (second, refused, cancelled) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("500", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(a.next().await[&150], "0");
        a.send("D", &refs(&d("501", "1", "1", "2", Some("0.03"), None)))
            .await;
        let second = a.next().await;
        let mut g = d("501", "1", "2", "2", Some("0.04"), None);
        g.push((41, "500".to_owned()));
        a.send("G", &refs(&g)).await;
        let refused = a.next().await;
        a.send(
            "F",
            &[(11, "502"), (41, "501"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let cancelled = a.next().await;
        a.bye().await;
        (second, refused, cancelled)
    });
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&434].as_str(),
            refused[&102].as_str()
        ),
        ("9", "2", "6"),
        "{refused:?}"
    );
    assert_eq!(
        (
            cancelled[&35].as_str(),
            cancelled[&150].as_str(),
            cancelled[&37].as_str()
        ),
        ("8", "4", second[&37].as_str()),
        "{cancelled:?}"
    );
    drop(h.finish(1));
}

/// A `D` whose `ClOrdID` is a live order's name from a replace is an
/// untaped edge `DuplicateClOrdId`; a `D` reusing the original name of the
/// replaced, live order still reaches the core and is its taped
/// `DuplicateClOrdId`: D 510, G 511 (41 = 510), D 511,
/// D 510.
#[test]
fn fix_d_clordid_of_a_replace_name() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (edge, core) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("510", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(a.next().await[&150], "0");
        let mut g = d("511", "1", "2", "2", Some("0.04"), None);
        g.push((41, "510".to_owned()));
        a.send("G", &refs(&g)).await;
        assert_eq!(a.next().await[&150], "5");
        a.send("D", &refs(&d("511", "1", "1", "2", Some("0.03"), None)))
            .await;
        let edge = a.next().await;
        a.send("D", &refs(&d("510", "1", "1", "2", Some("0.03"), None)))
            .await;
        let core = a.next().await;
        a.bye().await;
        (edge, core)
    });
    for (m, taped) in [(&edge, false), (&core, true)] {
        assert_eq!(
            (
                m[&35].as_str(),
                m[&39].as_str(),
                m[&58].as_str(),
                m[&103].as_str()
            ),
            ("8", "8", "DuplicateClOrdId", "6"),
            "{m:?}"
        );
        assert_eq!(
            m.contains_key(&20002),
            taped,
            "AccountSeq only if taped: {m:?}"
        );
    }
    assert_eq!(
        news(&h.finish(1)).len(),
        3,
        "D 510, the G and the D 510 again are taped; the D 511 is not"
    );
}

/// A pending `ClOrdID` is reserved: pipelined, G 801
/// (41 = 800) then D 801 before the core answers the G. The D is an
/// untaped edge `DuplicateClOrdId` (`103=6`), and an F by 801 cancels the
/// replaced order.
#[test]
fn fix_pipelined_g_then_d_same_clordid() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (first, x, y, cancelled) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("800", "1", "1", "2", Some("0.05"), None)))
            .await;
        let first = a.next().await;
        let mut g = d("801", "1", "2", "2", Some("0.04"), None);
        g.push((41, "800".to_owned()));
        a.send("G", &refs(&g)).await;
        a.send("D", &refs(&d("801", "1", "1", "2", Some("0.02"), None)))
            .await;
        let x = a.next().await;
        let y = a.next().await;
        a.send(
            "F",
            &[(11, "802"), (41, "801"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let cancelled = a.next().await;
        a.bye().await;
        (first, x, y, cancelled)
    });
    // The edge reject and the core's answer may arrive in either order.
    let (refused, replaced) = if x[&39] == "8" { (x, y) } else { (y, x) };
    assert_eq!(replaced[&150], "5", "{replaced:?}");
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&39].as_str(),
            refused[&103].as_str()
        ),
        ("8", "8", "6"),
        "{refused:?}"
    );
    assert!(!refused.contains_key(&20002), "untaped: {refused:?}");
    assert_eq!(
        (cancelled[&150].as_str(), cancelled[&37].as_str()),
        ("4", first[&37].as_str()),
        "{cancelled:?}"
    );
    let tape = h.finish(1);
    assert_eq!(
        news(&tape).len(),
        3,
        "D 800, the G and the F; not the D 801"
    );
}

/// A pending `ClOrdID` is reserved: pipelined, D 811
/// then G 811 (41 = 810) before the core answers the D. The G is an
/// untaped edge `DuplicateClOrdId` (`102=6`), and an F by 811 cancels the
/// new order.
#[test]
fn fix_pipelined_d_then_g_same_clordid() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (x, y, cancelled) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        a.send("D", &refs(&d("810", "1", "1", "2", Some("0.05"), None)))
            .await;
        assert_eq!(a.next().await[&150], "0");
        a.send("D", &refs(&d("811", "1", "1", "2", Some("0.02"), None)))
            .await;
        let mut g = d("811", "1", "2", "2", Some("0.04"), None);
        g.push((41, "810".to_owned()));
        a.send("G", &refs(&g)).await;
        let x = a.next().await;
        let y = a.next().await;
        a.send(
            "F",
            &[(11, "812"), (41, "811"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let cancelled = a.next().await;
        a.bye().await;
        (x, y, cancelled)
    });
    let (refused, new) = if x[&35] == "9" { (x, y) } else { (y, x) };
    assert_eq!(new[&150], "0", "{new:?}");
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&434].as_str(),
            refused[&102].as_str()
        ),
        ("9", "2", "6"),
        "{refused:?}"
    );
    assert!(!refused.contains_key(&20002), "untaped: {refused:?}");
    assert_eq!(
        (cancelled[&150].as_str(), cancelled[&37].as_str()),
        ("4", new[&37].as_str()),
        "{cancelled:?}"
    );
    let tape = h.finish(1);
    assert_eq!(news(&tape).len(), 3, "the two D and the F; not the G");
}

/// Only the answer to a `D` or a `G` ends a pending `ClOrdID`: pipelined,
/// F 11=901 (cancels order B), G 11=901 (41 = 900, order A), D 11=901. The
/// F's answer does not free the G's pending name, so the D is always an
/// untaped edge `DuplicateClOrdId`, whatever the timing; an F by 901 then
/// cancels order A.
#[test]
fn fix_f_answer_keeps_a_pending_g_name() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (order_a, order_b, answers, cancelled) = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        t.send("D", &refs(&d("900", "1", "1", "2", Some("0.05"), None)))
            .await;
        let order_a = t.next().await[&37].clone();
        t.send("D", &refs(&d("910", "1", "1", "2", Some("0.04"), None)))
            .await;
        let order_b = t.next().await[&37].clone();
        t.send(
            "F",
            &[(11, "901"), (41, "910"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let mut g = d("901", "1", "2", "2", Some("0.03"), None);
        g.push((41, "900".to_owned()));
        t.send("G", &refs(&g)).await;
        t.send("D", &refs(&d("901", "1", "1", "2", Some("0.02"), None)))
            .await;
        let mut answers = Vec::new();
        for _ in 0..3 {
            answers.push(t.next().await);
        }
        t.send(
            "F",
            &[(11, "903"), (41, "901"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        let cancelled = t.next().await;
        t.bye().await;
        (order_a, order_b, answers, cancelled)
    });
    // The edge reject and the core's answers may arrive in any order.
    let by = |exec: &str| {
        answers
            .iter()
            .find(|m| m.get(&150).map(String::as_str) == Some(exec))
            .unwrap_or_else(|| panic!("an 8 with 150={exec}: {answers:?}"))
    };
    let (f, g, refused) = (by("4"), by("5"), by("8"));
    assert_eq!(f[&37], order_b, "{f:?}");
    assert_eq!(g[&37], order_a, "{g:?}");
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&39].as_str(),
            refused[&103].as_str()
        ),
        ("8", "8", "6"),
        "{refused:?}"
    );
    assert!(!refused.contains_key(&20002), "untaped: {refused:?}");
    assert_eq!(
        (cancelled[&150].as_str(), cancelled[&37].as_str()),
        ("4", order_a.as_str()),
        "{cancelled:?}"
    );
    let tape = h.finish(1);
    assert_eq!(
        news(&tape).len(),
        5,
        "the two D, the F, the G and the last F"
    );
}

/// fix_trigger_fires_on_last (12.4, 12.6, XM8-15b): A rests a sell stop
/// limit of 3 on the future, on last at 100, child at 150. C rests an ask
/// of 1 at 100 and A buys it IOC: the trade fires the stop. Every message
/// validates against the published dictionary (`Trader::next`), the `L`
/// included. The fire is the last report of `T<id>` (`38 = 14 + 151`); the
/// child follows under its own `OrderID` with the trigger's `ClOrdID`, and
/// an `F` by that `ClOrdID` cancels it. A second trigger is cancelled by
/// `OrderID` `T<id>`.
#[test]
fn fix_trigger_fires_on_last() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let (placed, fired, child, cancelled, placed2, cancelled2) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        let stop = [
            (11, "70"),
            (48, "2"),
            (22, "8"),
            (54, "2"),
            (38, "3"),
            (40, "4"),
            (44, "150"),
            (99, "100"),
        ];
        a.send("D", &stop).await;
        let placed = a.next().await;
        c.send("D", &refs(&future("71", "2", "1", None))).await;
        assert_eq!(c.next().await[&150], "0");
        a.send("D", &refs(&future("72", "1", "1", Some("3")))).await;
        let mut fired = None;
        let mut child = None;
        while child.is_none() {
            let m = a.next().await;
            match m[&150].as_str() {
                "L" => fired = Some(m),
                "0" if m[&11] == "70" => child = Some(m),
                _ => {}
            }
        }
        a.send(
            "F",
            &[(11, "73"), (41, "70"), (48, "2"), (22, "8"), (54, "2")],
        )
        .await;
        let cancelled = a.next().await;
        let buy_stop = [
            (11, "74"),
            (48, "2"),
            (22, "8"),
            (54, "1"),
            (38, "1"),
            (40, "3"),
            (99, "200"),
            (20019, "2"),
        ];
        a.send("D", &buy_stop).await;
        let placed2 = a.next().await;
        let t = placed2[&37].clone();
        a.send(
            "F",
            &[
                (11, "75"),
                (41, "74"),
                (37, &t),
                (48, "2"),
                (22, "8"),
                (54, "1"),
            ],
        )
        .await;
        let cancelled2 = a.next().await;
        a.bye().await;
        c.bye().await;
        (
            placed,
            fired.expect("the fire"),
            child.unwrap(),
            cancelled,
            placed2,
            cancelled2,
        )
    });
    let f = |m: &Msg, tags: &[u32]| -> Vec<String> {
        tags.iter()
            .map(|t| m.get(t).cloned().unwrap_or_default())
            .collect()
    };
    assert_eq!(
        f(
            &placed,
            &[35, 150, 39, 11, 40, 54, 38, 99, 20019, 20020, 151]
        ),
        ["8", "0", "0", "70", "4", "2", "3", "100.00", "1", "2", "3"],
        "{placed:?}"
    );
    assert!(placed[&37].starts_with('T'), "{placed:?}");
    assert_eq!(
        f(&fired, &[150, 39, 11, 37, 38, 14, 151, 20020]),
        ["L", "0", "70", placed[&37].as_str(), "3", "0", "3", "2"],
        "{fired:?}"
    );
    assert!(!child[&37].starts_with('T'), "{child:?}");
    assert_eq!(
        f(&cancelled, &[35, 150, 11, 41, 37]),
        ["8", "4", "73", "70", child[&37].as_str()],
        "{cancelled:?}"
    );
    assert_eq!(
        f(&placed2, &[150, 40, 54, 20019, 20020]),
        ["0", "3", "1", "2", "1"],
        "{placed2:?}"
    );
    assert_eq!(
        f(&cancelled2, &[35, 150, 39, 11, 41, 37]),
        ["8", "4", "4", "75", "74", placed2[&37].as_str()],
        "{cancelled2:?}"
    );
    drop(h.finish(2));
}

/// fix_trigger_oco_group (issue #23): A places a take profit (`J`, sell
/// at or above 150) and a stop loss (`4`, sell at or below 100, child at
/// 150) in `OcoGroup (20021)` 9 on the future. C rests an ask of 1 at 100
/// and A buys it IOC: the trade fires the stop loss and the take profit is
/// cancelled, reported to A as an `8` `ExecType 4` with `Text Oco`. Every
/// report of both triggers carries the group, and each validates against
/// the published dictionary (`Trader::next`).
#[test]
fn fix_trigger_oco_group() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let (tp, sl, fired, cancelled) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        let leg = |cl: &'static str, ord_type: &'static str, level: &'static str| {
            let mut f = vec![
                (11, cl),
                (48, "2"),
                (22, "8"),
                (54, "2"),
                (38, "1"),
                (40, ord_type),
                (99, level),
                (20021, "9"),
            ];
            if ord_type == "4" {
                f.push((44, "150"));
            }
            f
        };
        a.send("D", &leg("80", "J", "150")).await;
        let tp = a.next().await;
        a.send("D", &leg("81", "4", "100")).await;
        let sl = a.next().await;
        c.send("D", &refs(&future("82", "2", "1", None))).await;
        assert_eq!(c.next().await[&150], "0");
        a.send("D", &refs(&future("83", "1", "1", Some("3")))).await;
        let (mut fired, mut cancelled) = (None, None);
        while fired.is_none() || cancelled.is_none() {
            let m = a.next().await;
            match (m[&150].as_str(), m.get(&37)) {
                ("L", Some(id)) if *id == sl[&37] => fired = Some(m),
                ("4", Some(id)) if *id == tp[&37] => cancelled = Some(m),
                _ => {}
            }
        }
        a.bye().await;
        c.bye().await;
        (tp, sl, fired.unwrap(), cancelled.unwrap())
    });
    let f = |m: &Msg, tags: &[u32]| -> Vec<String> {
        tags.iter()
            .map(|t| m.get(t).cloned().unwrap_or_default())
            .collect()
    };
    assert_eq!(
        f(&tp, &[35, 150, 11, 40, 20020, 20021]),
        ["8", "0", "80", "J", "1", "9"],
        "{tp:?}"
    );
    assert_eq!(
        f(&sl, &[35, 150, 11, 40, 20020, 20021]),
        ["8", "0", "81", "4", "2", "9"],
        "{sl:?}"
    );
    assert_eq!(f(&fired, &[11, 20021]), ["81", "9"], "{fired:?}");
    assert_eq!(
        f(&cancelled, &[35, 150, 39, 11, 58, 20021, 151]),
        ["8", "4", "4", "80", "Oco", "9", "0"],
        "{cancelled:?}"
    );
    drop(h.finish(2));
}

/// fix_trigger_child_refused (12.6, XM8-15b): a buy stop at the future's
/// `max_qty` is placed (the size limits hold), but its market child finds
/// no opposite price once the trade at 100 that fires it has emptied the
/// book: the core refuses the child, a check left to the fire (8.3.5). The
/// child's `8` names the trigger's instrument and side, so it validates
/// against the published dictionary (`Trader::next`).
#[test]
fn fix_trigger_child_refused() {
    let h = Harness::new(2, Duration::from_secs(10), false);
    let (fired, refused) = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let mut c = Trader::logon(&h, CLIENT_C).await;
        let stop = [
            (11, "81"),
            (48, "2"),
            (22, "8"),
            (54, "1"),
            (38, "1000000"),
            (40, "3"),
            (99, "100"),
        ];
        a.send("D", &stop).await;
        assert_eq!(a.next().await[&150], "0");
        c.send("D", &refs(&future("71", "2", "1", None))).await;
        assert_eq!(c.next().await[&150], "0");
        a.send("D", &refs(&future("72", "1", "1", Some("3")))).await;
        let mut fired = None;
        let refused = loop {
            let m = a.next().await;
            match (m[&150].as_str(), m[&11].as_str()) {
                ("L", _) => fired = Some(m),
                ("8", "81") => break m,
                _ => {}
            }
        };
        a.bye().await;
        c.bye().await;
        (fired.expect("the fire"), refused)
    });
    assert_eq!(fired[&38], "1000000", "{fired:?}");
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&39].as_str(),
            refused[&54].as_str(),
            refused[&48].as_str(),
            refused[&58].as_str()
        ),
        ("8", "8", "1", "2", "NoOppositePrice"),
        "{refused:?}"
    );
    drop(h.finish(2));
}

/// fix_trigger_size_refused (12.6, XM8-18): a stop past the future's
/// `max_qty` is refused at placement, `OrdRejReason (103) = 13` and the
/// name `QuantityOutOfRange`, as an order of that size; nothing rests.
#[test]
fn fix_trigger_size_refused() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let refused = rt().block_on(async {
        let mut a = Trader::logon(&h, CLIENT_A).await;
        let stop = [
            (11, "82"),
            (48, "2"),
            (22, "8"),
            (54, "1"),
            (38, "2000000"),
            (40, "3"),
            (99, "100"),
        ];
        a.send("D", &stop).await;
        let m = a.next().await;
        a.bye().await;
        m
    });
    assert_eq!(
        (
            refused[&35].as_str(),
            refused[&150].as_str(),
            refused[&39].as_str(),
            refused[&11].as_str(),
            refused[&103].as_str(),
            refused[&58].as_str()
        ),
        ("8", "8", "8", "82", "13", "QuantityOutOfRange"),
        "{refused:?}"
    );
    drop(h.finish(1));
}

/// The signer of the signed token tests (issues #27, #28).
fn signer() -> xynthex_gateway::SignedTokenSigner {
    xynthex_gateway::SignedTokenSigner::from_bytes(&[7; 32])
}

/// A signed API key token for `account`, valid for an hour.
fn token_for(account: AccountId) -> String {
    let exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3_600;
    signer()
        .sign(&xynthex_gateway::SignedTokenClaims {
            sub: format!("key:{}", account.0),
            account_id: account.0,
            role: xynthex_gateway::AccountRole::Retail,
            kind: xynthex_gateway::TokenKind::ApiKey,
            exp,
            jti: format!("jti-{}", account.0),
            scopes: xynthex_gateway::auth::default_scopes(),
        })
        .unwrap()
}

/// One Logon of `account` from `sender` with `password`: the first
/// answer's `35` and `58`, then the session is logged out (or the
/// refused connection read to its end).
async fn try_logon(
    h: &Harness,
    sender: &str,
    account: AccountId,
    password: &str,
) -> (String, String) {
    let (mut c, task) = connect(h);
    let user = account.0.to_string();
    c.send(&logon(sender, 1, &[(553, &user)], password, true))
        .await;
    let out = c.recv().await.expect("an answer");
    let answer = (out[&35].clone(), out.get(&58).cloned().unwrap_or_default());
    if out[&35] == "A" {
        c.send(&frame("5", sender, 2, &[])).await;
    }
    c.closed().await;
    let _ = task.await;
    answer
}

/// Issue #28 with declared CompIDs: an account that authenticates on a
/// CompID declared for another account is logged out with
/// `NotAuthorized` naming its own CompID; on its own it logs on.
#[test]
fn fix_logon_on_another_accounts_comp_id_names_the_expected_one() {
    let h = Harness::new(1, Duration::from_secs(10), false);
    let (other, own) = rt().block_on(async {
        (
            try_logon(&h, CLIENT_A, EXT2, SECRET2).await,
            try_logon(&h, CLIENT_C, EXT2, SECRET2).await,
        )
    });
    assert_eq!(
        other,
        (
            "5".to_owned(),
            "NotAuthorized:SenderCompID must be CLIENTC".to_owned()
        )
    );
    assert_eq!(own.0, "A");
    let tape = h.finish(1);
    assert_eq!(opens(&tape), 1, "only the logon on its own CompID opened");
}

/// Issue #28 with signed tokens: an account with no declared CompID logs
/// on only as `ACC<account>` (and `ACC<account>-<n>` up to its
/// `max_sessions`); any other SenderCompID, another account's included,
/// is logged out with `NotAuthorized` naming the expected value. A wrong
/// token names nothing.
#[test]
fn fix_signed_logon_needs_the_tokens_comp_id() {
    let verifier = signer().verifier();
    let h = Harness::with_extras(
        1,
        Extras {
            verifier: Some(verifier),
            undeclared_ext2: true,
            ..Extras::default()
        },
    );
    let token = token_for(EXT2);
    let expected = "NotAuthorized:SenderCompID must be ACC2";
    let answers = rt().block_on(async {
        let mut out = Vec::new();
        for sender in ["ANYTHING", "ACC3", "ACC2-2", "ACC20", "ACC2-02", CLIENT_A] {
            out.push((sender, try_logon(&h, sender, EXT2, &token).await));
        }
        out.push((
            "bad token",
            try_logon(&h, "ANYTHING", EXT2, &token_for(EXT)).await,
        ));
        out.push(("ACC2", try_logon(&h, "ACC2", EXT2, &token).await));
        out
    });
    for (sender, answer) in &answers[..6] {
        assert_eq!(answer, &("5".to_owned(), expected.to_owned()), "{sender}");
    }
    assert_eq!(answers[6].1, ("5".to_owned(), "NotAuthorized".to_owned()));
    assert_eq!(answers[7].1.0, "A", "{:?}", answers[7]);
    let tape = h.finish(1);
    assert_eq!(opens(&tape), 1);
}

/// Issue #28: a market maker's further sessions log on as
/// `ACC<account>-2` up to its `max_sessions`, not beyond.
#[test]
fn fix_signed_logon_takes_the_session_suffixes_up_to_max_sessions() {
    let verifier = signer().verifier();
    let h = Harness::with_extras(
        2,
        Extras {
            verifier: Some(verifier),
            ..Extras::default()
        },
    );
    let token = token_for(EXT);
    let (second, third) = rt().block_on(async {
        (
            try_logon(&h, "ACC3-2", EXT, &token).await,
            try_logon(&h, "ACC3-3", EXT, &token).await,
        )
    });
    assert_eq!(second.0, "A", "{second:?}");
    assert_eq!(
        third,
        (
            "5".to_owned(),
            "NotAuthorized:SenderCompID must be ACC3 (or ACC3-2) or CLIENTA or CLIENTB".to_owned()
        )
    );
    let _ = h.finish(1);
}

/// Issue #27: every `D`, `F` and `G` of a session takes an order entry
/// token, valid or not; over the account's limit a `D` is answered `8`
/// rejected and an `F` `9`, both `Text` `RateLimited` (reason 99), and
/// nothing reaches the tape. A second session of the same account shares
/// the bucket.
#[test]
fn fix_order_entry_over_the_limit_is_rate_limited() {
    use xynthex_gateway::{Bucket, ClassLimits, RateLimiter, RateLimits};
    let limiter = RateLimiter::new(RateLimits {
        order_entry: ClassLimits {
            per_key: Bucket::every(Duration::from_secs(3_600), 2),
            per_ip: None,
        },
        ..RateLimits::default()
    });
    let h = Harness::with_extras(
        2,
        Extras {
            limiter,
            ..Extras::default()
        },
    );
    let replies = rt().block_on(async {
        let mut t = Trader::logon(&h, CLIENT_A).await;
        let mut out = Vec::new();
        // Two edge rejects (a ClOrdID of 0) take the two tokens.
        for _ in 0..2 {
            t.send("D", &refs(&d("0", "1", "1", "2", Some("1"), None)))
                .await;
            out.push(t.next().await);
        }
        t.send("D", &refs(&d("5", "1", "1", "2", Some("0.05"), None)))
            .await;
        out.push(t.next().await);
        t.send(
            "F",
            &[(11, "6"), (41, "5"), (48, "0"), (22, "8"), (54, "1")],
        )
        .await;
        out.push(t.next().await);
        // The account's other session shares the empty bucket.
        let mut u = Trader::logon(&h, CLIENT_B).await;
        u.send("D", &refs(&d("7", "1", "1", "2", Some("0.05"), None)))
            .await;
        out.push(u.next().await);
        u.bye().await;
        t.bye().await;
        out
    });
    assert_eq!(replies[0][&58], "InvalidClOrdId");
    assert_eq!(replies[1][&58], "InvalidClOrdId");
    for m in [&replies[2], &replies[4]] {
        assert_eq!(
            (
                m[&35].as_str(),
                m[&150].as_str(),
                m[&103].as_str(),
                m[&58].as_str()
            ),
            ("8", "8", "99", "RateLimited"),
            "{m:?}"
        );
        assert!(!m.contains_key(&20002), "untaped: no AccountSeq");
    }
    let f = &replies[3];
    assert_eq!(
        (
            f[&35].as_str(),
            f[&434].as_str(),
            f[&102].as_str(),
            f[&58].as_str()
        ),
        ("9", "1", "99", "RateLimited"),
        "{f:?}"
    );
    let tape = h.finish(2);
    assert!(
        news(&tape).is_empty(),
        "nothing over the limit reached the tape"
    );
}
