//! XM4-13b: SBE order entry over FIXP against a live paced R-M2 run with
//! an external account (`docs/design/gateway.md` 13.6; 12.1 S6, S7): the
//! threaded hub, the gateway registry and the edge on the IronFix
//! `FixpAcceptor`, the client IronFix's own `FixpInitiator`.
//!
//! No wall timing: the driver runs on a [`GatedWall`] the test opens a
//! step at a time (each wait releases one step per poll until its message
//! arrives, a bounded count that only turns a hang into a failure), with a
//! run duration the test never reaches; the stop comes after the hub has
//! seen the session's close, not after a fixed sleep. The edge's own wall
//! bounds are raised to failure-only bounds.
//!
//! The run's content is not deterministic: when a client's message is
//! admitted inside a released step depends on the host, so prices, fills
//! beyond the asserted ones and hashes vary. Only the asserted messages and
//! their order are checked; there is no price or hash assertion.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use ironfix_engine::fixp::{FixpApplication, FixpInbound, FixpInitiator};
use ironfix_fixp::{Credentials as FixpCredentials, FixpConfig, FlowType, SessionId};
use ironsbe_core::decoder::SbeDecoder;
use ironsbe_core::header::MessageHeader;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{
    ClockMode, IngressClock, IngressLimits, Paced, PushSignal, Speed, Wait, WallNanos, WallSource,
    Woke,
};
use xynthex_gateway::feeds::{COLLATERAL_HELD, TRADES_KEPT};
use xynthex_gateway::hub::{Hub, inbox, spawn};
use xynthex_gateway::{Credentials, Registry};
use xynthex_sbe::codec;
use xynthex_sbe::fixp::{FixpEdge, FixpEdgeConfig, OrderRunInfo};
use xynthex_scenarios::rm2::{Rm2Config, SPOT_ID, START, run_with_ingress_and_hub};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};

const EXT: AccountId = AccountId(100);
const SECRET: &[u8] = b"sbe-secret-100";

/// One lockstep step of simulated time (at `k` = 1, a wall nanosecond is a
/// simulated one).
const STEP: WallNanos = 1_000_000_000;

/// A run duration the test never reaches: the run ends by the operator's
/// stop.
const NEVER: u64 = 24 * 3_600_000;

/// The wall time one wait may take before it fails: it only turns a hang
/// into a failure.
const BOUND: Duration = Duration::from_secs(300);

/// The poll interval of a wait; each poll releases one step.
const POLL: Duration = Duration::from_millis(10);

/// The most steps one wait may release: [`BOUND`] worth of polls.
#[allow(clippy::cast_possible_truncation)] // 300,000 / 10
const MAX_STEPS: u32 = (BOUND.as_millis() / POLL.as_millis()) as u32;

/// A wall source the test opens: a sleep moves the reading up to the
/// deadline only as far as the test allowed, and otherwise waits for a push
/// or for the test to allow more. The reading depends on the test's steps,
/// never on the host's clock.
#[derive(Clone, Default)]
struct GatedWall(Arc<(Mutex<(WallNanos, WallNanos)>, Condvar)>);

impl GatedWall {
    /// Allows the reading to reach one more step beyond the current limit.
    fn step(&self) {
        let (m, cv) = &*self.0;
        let mut g = m.lock().expect("gate");
        g.1 = g.1.saturating_add(STEP);
        cv.notify_all();
    }

    /// No limit any more (the end of the test, after the stop).
    fn open(&self) {
        let (m, cv) = &*self.0;
        m.lock().expect("gate").1 = WallNanos::MAX;
        cv.notify_all();
    }
}

impl WallSource for GatedWall {
    fn now(&mut self) -> WallNanos {
        self.0.0.lock().expect("gate").0
    }

    fn sleep_until(&mut self, deadline: WallNanos, signal: Option<&PushSignal>) -> Woke {
        let (m, cv) = &*self.0;
        let mut g = m.lock().expect("gate");
        loop {
            if g.0 >= deadline {
                return Woke::Deadline;
            }
            if signal.is_some_and(PushSignal::is_raised) {
                return Woke::Push;
            }
            if g.1 > g.0 {
                g.0 = g.1.min(deadline);
                continue;
            }
            // The push signal has its own condvar: look at it again soon.
            // The interval only delays a wake, it decides nothing.
            g = cv
                .wait_timeout(g, Duration::from_millis(1))
                .expect("gate")
                .0;
        }
    }
}

struct Stoppable<M> {
    inner: M,
    stop: Arc<AtomicBool>,
    operator: xynthex_driver::scheduler::OperatorHandle<xynthex_driver::session::IngressSession>,
    sent: bool,
}

impl<M> Stoppable<M> {
    fn check(&mut self) {
        if !self.sent && self.stop.load(Ordering::SeqCst) {
            self.sent = self.operator.stop().is_ok();
        }
    }
}

impl<M: ClockMode> ClockMode for Stoppable<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.check();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Stoppable<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.check();
        self.inner.wait_ingress()
    }
}

/// The client: every application message it receives, in order.
#[derive(Default)]
struct Client {
    got: Mutex<Vec<Vec<u8>>>,
}

#[async_trait]
impl FixpApplication for ClientApp {
    async fn on_message(&self, _: SessionId, m: FixpInbound) {
        self.0.got.lock().expect("lock").push(m.payload.to_vec());
    }
}

struct ClientApp(Arc<Client>);

fn creds(account: u32, cod: u8, secret: &[u8]) -> FixpCredentials {
    let mut b = vec![0u8; 256];
    let mut e = codec::CredentialsEncoder::wrap(&mut b, 0).expect("wrap");
    e.set_account(account).set_cod(cod);
    e.try_set_secret(secret).expect("secret");
    let n = e.finish().expect("finish");
    b.truncate(n);
    FixpCredentials::try_new(b).expect("credentials")
}

fn new_order(cl: u64, side: u8, ord_type: u8, price: u64) -> Vec<u8> {
    let mut b = vec![0u8; 256];
    let mut e = codec::NewOrderEncoder::wrap(&mut b, 0).expect("wrap");
    e.set_cl_ord_id(cl)
        .set_instrument(SPOT_ID.0)
        .set_side(side)
        .set_qty(1)
        .set_ord_type(ord_type)
        .set_tif(0);
    e.set_price().set_lo(price).set_hi(0);
    let n = e.finish();
    b.truncate(n);
    b
}

fn template(f: &[u8]) -> u16 {
    MessageHeader::wrap(f, 0).template_id
}

/// Runs `f`, releasing one step per poll while it is pending, at most
/// [`MAX_STEPS`].
async fn stepped<F: std::future::Future>(gate: &GatedWall, f: F) -> F::Output {
    tokio::pin!(f);
    for _ in 0..MAX_STEPS {
        tokio::select! {
            r = &mut f => return r,
            () = tokio::time::sleep(POLL) => gate.step(),
        }
    }
    panic!("not done within {MAX_STEPS} steps");
}

/// Waits until the client has a message of `t`; its index. Each poll
/// releases one step, at most [`MAX_STEPS`].
async fn until(c: &Client, gate: &GatedWall, t: u16) -> usize {
    for _ in 0..MAX_STEPS {
        if let Some(i) = c
            .got
            .lock()
            .expect("lock")
            .iter()
            .position(|f| template(f) == t)
        {
            return i;
        }
        gate.step();
        tokio::time::sleep(POLL).await;
    }
    panic!(
        "no template {t}: {:?}",
        c.got
            .lock()
            .expect("lock")
            .iter()
            .map(|f| template(f))
            .collect::<Vec<_>>()
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one live scenario
fn sbe_order_entry_over_fixp() {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, _req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::new(Arc::clone(&registry))
            .with_feeds(
                &cfg.external_feeds,
                [(EXT, 1)],
                TRADES_KEPT,
                COLLATERAL_HELD,
            )
            .expect("the feed is declared"),
    );
    let edge = FixpEdge::start(
        FixpEdgeConfig {
            auth_timeout: BOUND,
            write_timeout: BOUND,
            close_drain: BOUND,
            ..FixpEdgeConfig::default()
        },
        OrderRunInfo {
            cash_decimals: 6,
            xyz_quantum: Decimal::new(1, 3),
        },
        Arc::clone(&registry),
        Arc::new(Credentials::new([(EXT, SECRET.to_vec())]).expect("credentials")),
        Arc::new(|_| None),
    )
    .expect("edge");
    let addr = edge.addr();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = GatedWall::default();
    let driver = {
        let stop = Arc::clone(&stop);
        let wall = gate.clone();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let mut ingress = ingress;
            let paced = Paced::new(wall, Speed::new(Decimal::from(1)).expect("k"), START)
                .with_signal(ingress.signal());
            let mut mode = Stoppable {
                inner: paced,
                stop,
                operator: ingress.handles().operator(),
                sent: false,
            };
            let mut hub = sender;
            run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut hub)
        })
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    // The client's handshake bound only turns a hang into a failure; the
    // establish completes on the open's answer, so steps are released
    // while it waits.
    let client_cfg = FixpConfig::builder()
        .handshake_timeout(BOUND)
        .build()
        .expect("config");
    let connect_flow = |client: Arc<Client>, id: u8, c: FixpCredentials, flow: FlowType| {
        let cfg = client_cfg.clone();
        let gate = gate.clone();
        async move {
            let f = FixpInitiator::new(
                ClientApp(client),
                cfg,
                SessionId::from_bytes([id; 16]),
                flow,
            )
            .with_credentials(c)
            .connect(addr);
            stepped(&gate, f).await
        }
    };
    let connect = |client: Arc<Client>, id: u8, c: FixpCredentials| {
        connect_flow(client, id, c, FlowType::Idempotent)
    };
    rt.block_on(async {
        // A wrong secret and an unknown account: NegotiationReject.
        assert!(
            connect(Arc::default(), 1, creds(100, 0, b"wrong"))
                .await
                .is_err()
        );
        assert!(
            connect(Arc::default(), 2, creds(7, 0, SECRET))
                .await
                .is_err()
        );

        let client = Arc::new(Client::default());
        let conn = connect(Arc::clone(&client), 3, creds(100, 2, SECRET))
            .await
            .expect("established");
        // The first server message is SessionInfo (110), cod Off.
        let i = until(&client, &gate, 110).await;
        let info = client.got.lock().expect("lock")[i].clone();
        let d = codec::SessionInfoDecoder::decode(&info).expect("decode");
        assert_eq!((d.account(), d.cod()), (100, 2));

        // max_sessions 1: a second Establish is refused, untaped.
        assert!(
            connect(Arc::default(), 4, creds(100, 0, SECRET))
                .await
                .is_err()
        );

        // An out of range side: EdgeReject, nothing pushed.
        conn.send(new_order(1, 9, 0, 1)).await.expect("send");
        let i = until(&client, &gate, 118).await;
        let r = client.got.lock().expect("lock")[i].clone();
        let d = codec::EdgeRejectDecoder::decode(&r).expect("decode");
        assert_eq!((d.reason(), d.ref_template()), (25, 101), "Unsupported");

        // A limit order: OrderAccepted with its reqRef, the FIXP seq.
        let seq = conn.send(new_order(7, 0, 0, 1)).await.expect("send");
        let i = until(&client, &gate, 111).await;
        let a = client.got.lock().expect("lock")[i].clone();
        let d = codec::OrderAcceptedDecoder::decode(&a).expect("decode");
        assert_eq!(d.cl_ord_id(), 7);
        assert_eq!(Some(d.req_ref()), seq.map(|s| s.value()));
        assert_eq!(d.session(), d.req_session());

        // A recovery from 1: replayed reports, then ReplayComplete.
        let mut b = vec![0u8; 64];
        let mut e = codec::ReportReplayRequestEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_from(1);
        let n = e.finish();
        b.truncate(n);
        conn.send(b).await.expect("send");
        let _ = until(&client, &gate, 120).await;

        // An order, then Terminate at once: the close is Logout, taken
        // after the order's dispatch (S6).
        conn.send(new_order(8, 0, 0, 1)).await.expect("send");
        let _ = conn.terminate("bye").await;
        conn.wait_closed().await;
    });
    // The stop only after the hub has seen the session's close (its slot
    // is free): a stop drained with a pushed close would cut it off the
    // tape. Each poll releases a step; the bound only turns a hang into a
    // failure.
    let closed = (0..MAX_STEPS).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        gate.step();
        std::thread::sleep(POLL);
        false
    });
    assert!(closed, "the session was closed");

    // On an Unsequenced flow every `reqRef` is 0, so
    // the close must wait on a count of unanswered commands, not on a set
    // of `reqRef`s: several orders in flight, then Terminate at once; on
    // the tape every order is accepted before the session's close, and
    // (below) no report went to the store as undelivered. The client
    // itself stops reading application messages once it terminates, so
    // the tape is where the order shows.
    rt.block_on(async {
        let client = Arc::new(Client::default());
        let conn = connect_flow(
            Arc::clone(&client),
            5,
            creds(100, 2, SECRET),
            FlowType::Unsequenced,
        )
        .await
        .expect("established");
        let _ = until(&client, &gate, 110).await;
        for cl in 20..23 {
            conn.send(new_order(cl, 0, 0, 1)).await.expect("send");
        }
        let _ = conn.terminate("bye").await;
        stepped(&gate, conn.wait_closed()).await;
    });
    let closed = (0..MAX_STEPS).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        gate.step();
        std::thread::sleep(POLL);
        false
    });
    assert!(closed, "the Unsequenced session was closed");
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let hub = hub.join().expect("hub");
    edge.stop();
    // S6: the close waited for the last order's dispatch, so its ack went
    // to the session, not to the store as undelivered.
    assert_eq!(
        hub.reports().undelivered(EXT),
        0,
        "every report reached the session"
    );
    let out = &run.tape.outputs;
    let accepted8 = out
        .iter()
        .position(|l| l.contains("Accepted") && l.contains("cl_ord_id: ClOrdId(8)"))
        .expect("the last order was accepted");
    let closed = out
        .iter()
        .position(|l| l.contains("SessionClosed") && l.contains("Logout"))
        .expect("a Logout close");
    assert!(accepted8 < closed, "the order dispatched before the close");
    // M1: the Unsequenced session's three orders, then its close.
    let logouts: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains("SessionClosed") && l.contains("Logout"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(logouts.len(), 2, "two Logout closes");
    for cl in 20..23 {
        let at = out
            .iter()
            .position(|l| {
                l.contains("Accepted") && l.contains(&format!("cl_ord_id: ClOrdId({cl})"))
            })
            .unwrap_or_else(|| panic!("order {cl} accepted"));
        assert!(
            at < logouts[1],
            "order {cl} dispatched before the Unsequenced close"
        );
    }
    assert!(
        !out.iter()
            .any(|l| l.contains("SessionClosed") && l.contains("Disconnect"))
    );
}

/// Waits until the client has `n` messages of `t`; those messages. Each
/// poll releases one step, at most [`MAX_STEPS`].
async fn until_n(c: &Client, gate: &GatedWall, t: u16, n: usize) -> Vec<Vec<u8>> {
    for _ in 0..MAX_STEPS {
        let got: Vec<Vec<u8>> = c
            .got
            .lock()
            .expect("lock")
            .iter()
            .filter(|f| template(f) == t)
            .cloned()
            .collect();
        if got.len() >= n {
            return got;
        }
        gate.step();
        tokio::time::sleep(POLL).await;
    }
    panic!("fewer than {n} of template {t}");
}

/// Issue #27: every order entry message of a session takes a token from
/// its account's bucket, valid or not; over the limit it is an
/// `EdgeReject` with reason 6 `RateLimited` and its template, and nothing
/// reaches the tape. A `ReportReplayRequest` is not order entry: it is
/// still served.
#[test]
fn sbe_order_entry_over_the_limit_is_rate_limited() {
    use xynthex_gateway::{Bucket, ClassLimits, RateLimiter, RateLimits};
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, _req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::new(Arc::clone(&registry))
            .with_feeds(
                &cfg.external_feeds,
                [(EXT, 1)],
                TRADES_KEPT,
                COLLATERAL_HELD,
            )
            .expect("the feed is declared"),
    );
    // Two at once, then one an hour: the test never earns a third.
    let limiter = RateLimiter::new(RateLimits {
        order_entry: ClassLimits {
            per_key: Bucket::every(Duration::from_secs(3_600), 2),
            per_ip: None,
        },
        ..RateLimits::default()
    });
    let edge = FixpEdge::start(
        FixpEdgeConfig {
            auth_timeout: BOUND,
            write_timeout: BOUND,
            close_drain: BOUND,
            rate_limiter: limiter,
            ..FixpEdgeConfig::default()
        },
        OrderRunInfo {
            cash_decimals: 6,
            xyz_quantum: Decimal::new(1, 3),
        },
        Arc::clone(&registry),
        Arc::new(Credentials::new([(EXT, SECRET.to_vec())]).expect("credentials")),
        Arc::new(|_| None),
    )
    .expect("edge");
    let addr = edge.addr();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = GatedWall::default();
    let driver = {
        let stop = Arc::clone(&stop);
        let wall = gate.clone();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let mut ingress = ingress;
            let paced = Paced::new(wall, Speed::new(Decimal::from(1)).expect("k"), START)
                .with_signal(ingress.signal());
            let mut mode = Stoppable {
                inner: paced,
                stop,
                operator: ingress.handles().operator(),
                sent: false,
            };
            let mut hub = sender;
            run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut hub)
        })
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let client_cfg = FixpConfig::builder()
        .handshake_timeout(BOUND)
        .build()
        .expect("config");
    rt.block_on(async {
        let client = Arc::new(Client::default());
        let f = FixpInitiator::new(
            ClientApp(Arc::clone(&client)),
            client_cfg,
            SessionId::from_bytes([9; 16]),
            FlowType::Idempotent,
        )
        .with_credentials(creds(100, 2, SECRET))
        .connect(addr);
        let conn = stepped(&gate, f).await.expect("established");
        let _ = until(&client, &gate, 110).await;
        // Two out of range sides take the two tokens (EdgeReject 25).
        conn.send(new_order(1, 9, 0, 1)).await.expect("send");
        conn.send(new_order(2, 9, 0, 1)).await.expect("send");
        // A valid order over the limit: EdgeReject 6, its template and,
        // as in the others, its clOrdId (QA P37).
        conn.send(new_order(3, 0, 0, 1)).await.expect("send");
        let rejects = until_n(&client, &gate, 118, 3).await;
        let reasons: Vec<(u16, u16, u64)> = rejects
            .iter()
            .map(|r| {
                let d = codec::EdgeRejectDecoder::decode(r).expect("decode");
                (d.reason(), d.ref_template(), d.cl_ord_id())
            })
            .collect();
        assert_eq!(reasons, [(25, 101, 1), (25, 101, 2), (6, 101, 3)]);
        // A recovery is not order entry: ReplayComplete.
        let mut b = vec![0u8; 64];
        let mut e = codec::ReportReplayRequestEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_from(1);
        let n = e.finish();
        b.truncate(n);
        conn.send(b).await.expect("send");
        let _ = until(&client, &gate, 120).await;
        let _ = conn.terminate("bye").await;
        stepped(&gate, conn.wait_closed()).await;
    });
    let closed = (0..MAX_STEPS).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        gate.step();
        std::thread::sleep(POLL);
        false
    });
    assert!(closed, "the session was closed");
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join().expect("hub");
    edge.stop();
    // The agents' orders are on the tape too: none of the session's is.
    assert!(
        !run.tape
            .outputs
            .iter()
            .any(|l| l.contains("Accepted") && l.contains("owner: Session(")),
        "no order of the session reached the core"
    );
}

/// A client that also keeps the reasons of the server's Terminates.
#[derive(Default)]
struct Watching {
    got: Mutex<Vec<Vec<u8>>>,
    terminated: Mutex<Vec<String>>,
}

struct WatchingApp(Arc<Watching>);

#[async_trait]
impl FixpApplication for WatchingApp {
    async fn on_message(&self, _: SessionId, m: FixpInbound) {
        self.0.got.lock().expect("lock").push(m.payload.to_vec());
    }
    async fn on_event(&self, _: Option<SessionId>, event: &ironfix_fixp::Event) {
        if let ironfix_fixp::Event::Terminated { reason, .. } = event {
            self.0.terminated.lock().expect("lock").push(reason.clone());
        }
    }
}

/// A live run with the account's two sessions allowed, for the server's own
/// Terminates.
struct Live {
    registry: Arc<Registry>,
    gate: GatedWall,
    addr: std::net::SocketAddr,
}

impl Live {
    async fn connect(
        &self,
        client: Arc<Watching>,
        id: u8,
        c: FixpCredentials,
    ) -> Result<ironfix_engine::fixp::FixpConnection, ironfix_engine::fixp::FixpEngineError> {
        let cfg = FixpConfig::builder()
            .handshake_timeout(BOUND)
            .build()
            .expect("config");
        let f = FixpInitiator::new(
            WatchingApp(client),
            cfg,
            SessionId::from_bytes([id; 16]),
            FlowType::Idempotent,
        )
        .with_credentials(c)
        .connect(self.addr);
        stepped(&self.gate, f).await
    }

    /// Until the client heard a message of template `t`.
    async fn heard(&self, c: &Watching, t: u16) {
        for _ in 0..MAX_STEPS {
            if c.got.lock().expect("lock").iter().any(|f| template(f) == t) {
                return;
            }
            self.gate.step();
            tokio::time::sleep(POLL).await;
        }
        panic!("no template {t}");
    }

    /// The reason of the server's Terminate.
    async fn terminated(&self, c: &Watching) -> String {
        for _ in 0..MAX_STEPS {
            if let Some(r) = c.terminated.lock().expect("lock").first() {
                return r.clone();
            }
            self.gate.step();
            tokio::time::sleep(POLL).await;
        }
        panic!("not terminated");
    }
}

/// Runs `body` against a live run, waits for its sessions to close, stops
/// it and gives the tape's outputs.
#[allow(clippy::too_many_lines)] // the whole server
fn with_live<F: std::future::Future<Output = ()>>(
    verifier: xynthex_gateway::auth::SignedTokenVerifier,
    body: impl FnOnce(Arc<Live>) -> F,
) -> Vec<String> {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 2,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, _req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::new(Arc::clone(&registry))
            .with_feeds(
                &cfg.external_feeds,
                [(EXT, 1)],
                TRADES_KEPT,
                COLLATERAL_HELD,
            )
            .expect("the feed is declared"),
    );
    let edge = FixpEdge::start_with_verifier(
        FixpEdgeConfig {
            auth_timeout: BOUND,
            write_timeout: BOUND,
            close_drain: BOUND,
            ..FixpEdgeConfig::default()
        },
        OrderRunInfo {
            cash_decimals: 6,
            xyz_quantum: Decimal::new(1, 3),
        },
        Arc::clone(&registry),
        Arc::new(Credentials::new([(EXT, SECRET.to_vec())]).expect("credentials")),
        Some(verifier),
        Arc::new(|_| None),
    )
    .expect("edge");
    let addr = edge.addr();
    let stop = Arc::new(AtomicBool::new(false));
    let gate = GatedWall::default();
    let driver = {
        let stop = Arc::clone(&stop);
        let wall = gate.clone();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let mut ingress = ingress;
            let paced = Paced::new(wall, Speed::new(Decimal::from(1)).expect("k"), START)
                .with_signal(ingress.signal());
            let mut mode = Stoppable {
                inner: paced,
                stop,
                operator: ingress.handles().operator(),
                sent: false,
            };
            let mut hub = sender;
            run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut hub)
        })
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let live = Arc::new(Live {
        registry: Arc::clone(&registry),
        gate: gate.clone(),
        addr,
    });
    rt.block_on(body(live));
    let closed = (0..MAX_STEPS).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        gate.step();
        std::thread::sleep(POLL);
        false
    });
    assert!(closed, "both sessions were closed");
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join().expect("hub");
    edge.stop();
    run.tape.outputs.iter().map(ToString::to_string).collect()
}

/// Issue #26: revoking an API key terminates its open SBE order entry
/// session at once with the reason `NotAuthorized:revoked` and closes it
/// `Operator` on the tape; another key's session of the account stays
/// until the account is revoked (a deleted guest); the revoked key cannot
/// establish again.
#[test]
fn sbe_revoked_key_terminates_its_session() {
    use xynthex_gateway::auth::{
        AccountRole, REVOKED_REASON, SignedTokenClaims, SignedTokenSigner, TokenKind,
        default_scopes, now_unix_secs,
    };
    let signer = SignedTokenSigner::from_bytes(&[17_u8; 32]);
    let verifier = signer.verifier();
    let key = |jti: &str| {
        signer
            .sign(&SignedTokenClaims {
                sub: "u".into(),
                account_id: EXT.0,
                role: AccountRole::MarketMaker,
                kind: TokenKind::ApiKey,
                exp: now_unix_secs() + 3_600,
                jti: jti.into(),
                scopes: default_scopes(),
            })
            .expect("sign")
            .into_bytes()
    };
    let revoker = verifier.clone();
    let outputs = with_live(verifier, |live| async move {
        let a = Arc::new(Watching::default());
        let conn_a = live
            .connect(Arc::clone(&a), 1, creds(EXT.0, 2, &key("key-a")))
            .await
            .expect("A established");
        live.heard(&a, 110).await;
        let b = Arc::new(Watching::default());
        let conn_b = live
            .connect(Arc::clone(&b), 2, creds(EXT.0, 2, &key("key-b")))
            .await
            .expect("B established");
        live.heard(&b, 110).await;
        assert_eq!(live.registry.sessions_of(EXT), 2);

        revoker.revoke_jti("key-a");
        assert_eq!(live.terminated(&a).await, REVOKED_REASON);
        stepped(&live.gate, conn_a.wait_closed()).await;
        assert!(!conn_b.is_closed(), "another key's session stays");
        // The revoked key cannot establish again.
        assert!(
            live.connect(Arc::default(), 3, creds(EXT.0, 2, &key("key-a")))
                .await
                .is_err()
        );

        revoker.revoke_account(EXT);
        assert_eq!(live.terminated(&b).await, REVOKED_REASON);
        stepped(&live.gate, conn_b.wait_closed()).await;
    });
    let operator_closes = outputs
        .iter()
        .filter(|l| l.contains("SessionClosed") && l.contains("Operator"))
        .count();
    assert_eq!(operator_closes, 2, "both closed Operator");
}

/// QA P50: a stop resets a connection that has sent nothing yet (as
/// `a_stop_resets_a_connection_not_used_yet` of `sbe_md.rs`).
#[test]
fn sbe_a_stop_resets_a_connection_not_used_yet() {
    use std::io::Read;
    let verifier = xynthex_gateway::auth::SignedTokenSigner::from_bytes(&[17_u8; 32]).verifier();
    let held = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&held);
    with_live(verifier, |live| async move {
        let c = std::net::TcpStream::connect(live.addr).expect("connect");
        *slot.lock().expect("lock") = Some(c);
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let mut c = held.lock().expect("lock").take().expect("connected");
    let e = c.read(&mut [0; 8]).expect_err("a reset, not an end");
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset);
}

/// QA P47: a session another logon of its account takes over (WS
/// `openSession` with `takeover`) hears its `SessionClosed` and is
/// terminated with the reason. It stayed connected, and nothing told the
/// close from its own logout.
#[test]
fn sbe_a_taken_over_session_is_terminated() {
    let verifier = xynthex_gateway::auth::SignedTokenSigner::from_bytes(&[17_u8; 32]).verifier();
    let outputs = with_live(verifier, |live| async move {
        let a = Arc::new(Watching::default());
        let conn_a = live
            .connect(Arc::clone(&a), 1, creds(EXT.0, 2, SECRET))
            .await
            .expect("A established");
        live.heard(&a, 110).await;
        let b = Arc::new(Watching::default());
        let conn_b = live
            .connect(Arc::clone(&b), 2, creds(EXT.0, 2, SECRET))
            .await
            .expect("B established");
        live.heard(&b, 110).await;

        let proof = Credentials::new([(EXT, SECRET.to_vec())])
            .expect("credentials")
            .authenticate(EXT, SECRET)
            .expect("proof");
        let pending = live
            .registry
            .logon_takeover(proof, None, || {})
            .expect("a takeover");
        assert_eq!(live.terminated(&a).await, "SessionTakenOver");
        stepped(&live.gate, conn_a.wait_closed()).await;
        assert!(
            a.got
                .lock()
                .expect("lock")
                .iter()
                .any(|f| template(f) == 121),
            "its SessionClosed came first"
        );
        assert!(!conn_b.is_closed(), "the other session stays");
        let opened = stepped(
            &live.gate,
            tokio::task::spawn_blocking(move || pending.wait()),
        )
        .await
        .expect("join");
        assert!(matches!(
            opened,
            xynthex_gateway::registry::LogonOutcome::Opened(_)
        ));
        drop(opened);
        conn_b.terminate("done").await.expect("terminate");
    });
    let logouts = outputs
        .iter()
        .filter(|l| l.contains("SessionClosed") && l.contains("Logout"))
        .count();
    assert_eq!(logouts, 2, "the taken over session and B's own");
}
