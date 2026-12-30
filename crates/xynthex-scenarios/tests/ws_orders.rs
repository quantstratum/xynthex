//! XM4-15: WS order entry and the account view against a live paced R-M2
//! run with an external account (`docs/design/gateway.md` 13.8.4, 12.1 S6
//! and S7): the threaded hub, the gateway registry and the WS server, as
//! `serve` composes them.
//!
//! 1. One order session per connection from the token's proof; an order is
//!    accepted with its `reqRef`; the account view's snapshot and updates.
//! 2. An order followed at once by `closeSession` gets its ack before the
//!    close frame (the drain rule).
//!
//! No wall timing: the driver runs on a [`GatedWall`] the
//! test opens one step at a time (lockstep: each client step is released
//! at a fixed simulated instant, the driver waits on the ingress signal in
//! between), with a run duration the test never reaches and an operator
//! stop at the end.
//!
//! The run's content is not deterministic: when a client's frame is
//! admitted inside a released step depends on the host, so prices, fills
//! beyond the asserted ones and hashes vary. Only the asserted frames and
//! their order are checked; there is no price or hash assertion.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;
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
use xynthex_scenarios::rm2::{Rm2Config, SPOT_ID, START, run_with_ingress_and_hub};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};
use xynthex_ws::wire::Published;
use xynthex_ws::{OrderPort, Role, RunInfo, Tokens, WsConfig, WsServer};

const EXT: AccountId = AccountId(100);
const TOKEN: &str = "ext-100-token";

/// A clock mode that stops the run when the test says so.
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

/// One lockstep step of simulated time (at `k` = 1, a wall nanosecond is a
/// simulated one).
const STEP: WallNanos = 1_000_000_000;

/// A run duration the test never reaches: the run ends by the operator's
/// stop.
const NEVER: u64 = 24 * 3_600_000;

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

/// Sends a frame, then releases the driver one step, so what the frame
/// asks for is dispatched at a simulated instant fixed by the test.
/// A REST GET with the account's token.
fn rest_get(addr: std::net::SocketAddr, path: &str) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn send(ws: &mut Ws, gate: &GatedWall, text: impl Into<String>) {
    ws.send(Message::text(text.into())).await.expect("send");
    gate.step();
}

fn external() -> ExternalAccount {
    ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 2,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }
}

fn feed() -> ExternalFeedSpec {
    ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The edge's wall-clock bounds (hello, write, hub answer, open wait, S6
/// close drain) raised so they only turn a hang into a failure: a loaded
/// runner can take longer than the defaults, and these tests assert what
/// happens, not when.
fn loaded(cfg: WsConfig) -> WsConfig {
    let bound = Duration::from_secs(600);
    WsConfig {
        auth_timeout: bound,
        write_timeout: bound,
        hub_answer_timeout: bound,
        open_wait: bound,
        close_drain: bound,
        ..cfg
    }
}

/// The next text frame, or `None` at the close. The bound only turns a hang
/// into a failure: a loaded runner can be silent for many seconds.
async fn next(ws: &mut Ws) -> Option<Value> {
    loop {
        match tokio::time::timeout(WAIT_BOUND, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(serde_json::from_str(&t).expect("JSON")),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            _ => return None,
        }
    }
}

/// The edge heartbeat of the scenario: each one a wait sees releases a
/// step.
const HEARTBEAT_MS: u32 = 200;

/// The wall time one wait may take before it fails, as in the other WS
/// tests: it only turns a frame that never comes into a failure.
const WAIT_BOUND: Duration = Duration::from_secs(300);

/// The most simulated steps one wait may release: [`WAIT_BOUND`] worth of
/// heartbeats (1,500 at 200 ms), so a starved runner is not failed early.
#[allow(clippy::cast_possible_truncation)] // 300,000 / 200
const MAX_STEPS: u32 = (WAIT_BOUND.as_millis() / HEARTBEAT_MS as u128) as u32;

/// The next frame: while waiting, each edge heartbeat (sent whether or not
/// simulated time moves) releases one more step, so a frame that needs
/// more simulated time than the step its request released still comes; at
/// most `MAX_STEPS` per wait (review of the WS ordering MR).
async fn next_stepped(ws: &mut Ws, gate: &GatedWall, steps: &mut u32) -> Option<Value> {
    let v = next(ws).await?;
    if v["type"] == "heartbeat" {
        *steps += 1;
        assert!(*steps <= MAX_STEPS, "no frame within {MAX_STEPS} steps");
        gate.step();
    }
    Some(v)
}

/// The next frame of `ty`, skipping market data and heartbeats, with no
/// simulated time released while waiting.
async fn until_held(ws: &mut Ws, ty: &str) -> Value {
    loop {
        let v = next(ws)
            .await
            .unwrap_or_else(|| panic!("closed before {ty}"));
        if v["type"] == ty {
            return v;
        }
    }
}

/// The next frame of `ty`, skipping market data and heartbeats, releasing
/// steps as [`next_stepped`] does.
async fn until(ws: &mut Ws, gate: &GatedWall, ty: &str) -> Value {
    let mut steps = 0;
    loop {
        let v = next_stepped(ws, gate, &mut steps)
            .await
            .unwrap_or_else(|| panic!("closed before {ty}"));
        if v["type"] == ty {
            return v;
        }
    }
}

/// Every order and account frame until `stop` says so, in order.
async fn order_frames(
    ws: &mut Ws,
    gate: &GatedWall,
    mut stop: impl FnMut(&Value) -> bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut steps = 0;
    while let Some(v) = next_stepped(ws, gate, &mut steps).await {
        let ty = v["type"].as_str().unwrap_or("").to_owned();
        if matches!(
            ty.as_str(),
            "heartbeat"
                | "bookDelta"
                | "bookSnapshot"
                | "trade"
                | "mark"
                | "releaseEnd"
                | "instrumentDefinition"
                | "instrumentStatus"
                | "fundingRate"
                | "indexValue"
                | "definitionsEnd"
                | "subscribed"
        ) {
            continue;
        }
        let done = stop(&v);
        out.push(v);
        if done {
            break;
        }
    }
    out
}

#[test]
fn order_session_and_account_view_over_ws() {
    scenario(HEARTBEAT_MS);
}

#[allow(clippy::too_many_lines)] // one live scenario
fn scenario(heartbeat_ms: u32) {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![external()];
    cfg.external_feeds = vec![feed()];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    // A store that keeps the 50,000 records of the recovery below.
    let registry = registry.with_limits(60_000, 8_192);
    let (sender, req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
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
    let tokens = Tokens::new([(
        TOKEN.to_owned(),
        Role::Account {
            account: EXT,
            feed: 1,
        },
    )])
    .expect("tokens");
    let credentials =
        Arc::new(Credentials::new([(EXT, TOKEN.as_bytes().to_vec())]).expect("credentials"));
    let store = registry
        .store(
            &credentials
                .authenticate(EXT, TOKEN.as_bytes())
                .expect("proof")
                .view_proof(),
        )
        .expect("the account's store");
    let server = WsServer::start_with_orders(
        WsConfig {
            tokens,
            feeds: vec![1],
            heartbeat_ms,
            // No wall-clock heartbeat timeout: a loaded runner must not
            // close the session (the timeout has its own clock-free test).
            heartbeat_timeout: None,
            ..loaded(WsConfig::default())
        },
        RunInfo {
            run_id: "ws-orders".to_owned(),
            cash_decimals: 6,
            xyz_quantum: Published::new("0.001").expect("decimal"),
            clock: None,
            economics: None,
            funding: None,
        },
        Arc::new(req_tx),
        Some(OrderPort {
            registry: Arc::clone(&registry),
            credentials,
        }),
    )
    .expect("server");
    let addr = server.addr();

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
    rt.block_on(async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut ws, &gate, format!(
            r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
        )).await;
        let welcome = until(&mut ws, &gate, "welcome").await;
        assert_eq!(welcome["account"], 100);

        // An order before the session is NotLoggedOn at the edge.
        let new_order = |req: u64, cl: u64| {
            format!(
                r#"{{"type":"newOrder","reqId":"{req}","clOrdId":"{cl}","instrument":{},"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}}"#,
                SPOT_ID.0
            )
        };
        send(&mut ws, &gate, new_order(1, 1)).await;
        let reject = until(&mut ws, &gate, "edgeReject").await;
        assert_eq!(reject["reason"], "NotLoggedOn");
        assert_eq!(reject["reqRef"], "1");

        send(&mut ws, &gate, r#"{"type":"openSession","id":1,"cod":"off"}"#).await;
        let info = until(&mut ws, &gate, "sessionInfo").await;
        assert_eq!(info["account"], 100);
        assert_eq!(info["cod"], "off");
        let session = info["session"].as_u64().expect("session");

        // One session per connection.
        send(&mut ws, &gate, r#"{"type":"openSession","id":2,"cod":"on"}"#).await;
        let second = until(&mut ws, &gate, "error").await;
        assert_eq!((second["id"].as_u64(), second["reason"].as_str()), (Some(2), Some("SessionLimit")));

        send(&mut ws, &gate, r#"{"type":"subscribe","id":3,"scope":"account"}"#).await;
        let snap = until(&mut ws, &gate, "accountSnapshot").await;
        assert_eq!(snap["id"], 3);
        assert!(snap["orders"].as_array().is_some_and(Vec::is_empty));
        assert!(snap.get("liquidation").is_some() && snap.get("collateral").is_some());

        send(&mut ws, &gate, new_order(10, 7)).await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "openOrder").await;
        let accepted = frames
            .iter()
            .find(|v| v["type"] == "orderAccepted")
            .expect("accepted");
        assert_eq!(accepted["reqRef"], "10");
        assert_eq!(accepted["clOrdId"], "7");
        assert_eq!(accepted["session"].as_u64(), Some(session));
        let open = frames.last().expect("openOrder");
        assert_eq!((open["clOrdId"].as_str(), open["price"].as_str()), (Some("7"), Some("1")));

        // A trigger far above the market rests at the venue (XM8-15b): the
        // ack carries the row, the account view lists it, a cancel by
        // client id removes it.
        let trigger = format!(
            r#"{{"type":"placeTrigger","reqId":"13","clOrdId":"30","instrument":{},"side":"buy","qty":"1","source":"last","op":"atOrAbove","level":"1000000000","ordType":"limit","price":"1","tif":"gtc","reduceOnly":false,"oco":"0"}}"#,
            SPOT_ID.0
        );
        send(&mut ws, &gate, trigger).await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "openTrigger").await;
        let accepted = frames
            .iter()
            .find(|v| v["type"] == "triggerAccepted")
            .unwrap_or_else(|| panic!("triggerAccepted: {frames:?}"));
        assert_eq!(accepted["reqRef"], "13");
        assert_eq!(accepted["clOrdId"], "30");
        assert_eq!(accepted["session"].as_u64(), Some(session));
        assert_eq!(accepted["level"], "1000000000");
        let open = frames.last().expect("openTrigger");
        assert_eq!((open["status"].as_str(), open["triggerId"].clone()), (Some("open"), accepted["triggerId"].clone()));
        // REST lists it for the account's token.
        let (code, rest) = rest_get(addr, "/api/v1/triggers");
        assert_eq!(code, 200, "{rest}");
        let rows = rest["triggers"].as_array().expect("rows");
        assert_eq!(rows.len(), 1, "{rest}");
        assert_eq!((rows[0]["clOrdId"].as_str(), rows[0]["session"].as_u64()), (Some("30"), Some(session)));
        send(&mut ws, &gate, r#"{"type":"cancelTrigger","reqId":"14","clOrdId":"30"}"#).await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "openTrigger").await;
        let cancelled = frames
            .iter()
            .find(|v| v["type"] == "triggerCancelled")
            .unwrap_or_else(|| panic!("triggerCancelled: {frames:?}"));
        assert_eq!(cancelled["reqRef"], "14");
        assert_eq!(cancelled["reason"], "requested");
        assert_eq!(frames.last().expect("openTrigger")["status"], "cancelled");

        // A trigger past the instrument's `max_qty` is refused at placement
        // with the order's reason (XM8-18, CORE 8.3.5): it would only fail
        // when it fires. Nothing rests.
        let oversize = format!(
            r#"{{"type":"placeTrigger","reqId":"17","clOrdId":"32","instrument":{},"side":"buy","qty":"2000000","source":"index","op":"atOrAbove","level":"1","ordType":"limit","price":"1","tif":"gtc","reduceOnly":false,"oco":"0"}}"#,
            SPOT_ID.0
        );
        send(&mut ws, &gate, oversize).await;
        let frames = order_frames(&mut ws, &gate, |v| v["reqRef"] == "17").await;
        let refused = frames.last().expect("the answer to 17");
        assert_eq!(
            (refused["reqRef"].as_str(), refused["clOrdId"].as_str(), refused["reason"].as_str()),
            (Some("17"), Some("32"), Some("quantityOutOfRange")),
            "{refused}"
        );

        // A trigger on the index at or above 1 fires at the next index
        // step, past the core, through the hub to this session: its limit
        // child rests with the trigger's side and quantity, answers no
        // request, shows as an open order, and cancels by client id.
        let fires = format!(
            r#"{{"type":"placeTrigger","reqId":"15","clOrdId":"31","instrument":{},"side":"buy","qty":"2","source":"index","op":"atOrAbove","level":"1","ordType":"limit","price":"1","tif":"gtc","reduceOnly":false,"oco":"0"}}"#,
            SPOT_ID.0
        );
        send(&mut ws, &gate, fires).await;
        let frames = order_frames(&mut ws, &gate, |v| {
            v["type"] == "openOrder" && v["clOrdId"] == "31"
        })
        .await;
        let fired = frames
            .iter()
            .find(|v| v["type"] == "triggerFired")
            .unwrap_or_else(|| panic!("triggerFired: {frames:?}"));
        assert_eq!(fired["clOrdId"], "31");
        let child = frames
            .iter()
            .find(|v| v["type"] == "orderAccepted" && v["clOrdId"] == "31")
            .unwrap_or_else(|| panic!("the child's orderAccepted: {frames:?}"));
        assert_eq!(child["reqRef"], "0", "a child answers no request: {child}");
        assert!(
            frames.iter().any(|v| v["type"] == "openTrigger" && v["status"] == "fired"),
            "{frames:?}"
        );
        let open = frames.last().expect("openOrder");
        assert_eq!(
            (open["side"].as_str(), open["leaves"].as_str(), open["price"].as_str()),
            (Some("buy"), Some("2"), Some("1")),
            "{open}"
        );
        send(
            &mut ws,
            &gate,
            r#"{"type":"cancelOrder","reqId":"16","by":"clOrdId","orderId":"0","clOrdId":"31"}"#,
        )
        .await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "orderDone").await;
        let done = frames.last().expect("orderDone");
        assert_eq!(
            (done["clOrdId"].as_str(), done["cancelReason"].as_str()),
            (Some("31"), Some("requested")),
            "{frames:?}"
        );
        // It answers the cancel (QA P15).
        assert_eq!(done["reqRef"], "16", "{done}");
        assert_eq!(done["reqSession"], done["session"], "{done}");

        // Position reconciliation: a market buy fills; the positions this
        // connection built from its updates equal a fresh snapshot's.
        let mut positions: std::collections::BTreeMap<u64, i64> = std::collections::BTreeMap::new();
        let market = format!(
            r#"{{"type":"newOrder","reqId":"12","clOrdId":"9","instrument":{},"side":"buy","qty":"1","ordType":"market","price":"0","tif":"gtc"}}"#,
            SPOT_ID.0
        );
        send(&mut ws, &gate, market).await;
        let frames = order_frames(&mut ws, &gate, |v| {
            v["type"] == "orderDone" || v["type"] == "orderRejected"
        })
        .await;
        assert!(frames.iter().any(|v| v["type"] == "fill"), "{frames:?}");
        let mut more = order_frames(&mut ws, &gate, |v| v["type"] == "position").await;
        let mut all = frames;
        all.append(&mut more);
        for v in &all {
            if v["type"] == "position" {
                let lots: i64 = v["lots"].as_str().expect("lots").parse().expect("i64");
                positions.insert(v["instrument"].as_u64().expect("id"), lots);
            }
        }
        positions.retain(|_, l| *l != 0);
        let (mut other, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut other, &gate, format!(
                r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
            )).await;
        let _ = until(&mut other, &gate, "welcome").await;
        send(&mut other, &gate, r#"{"type":"subscribe","id":1,"scope":"account"}"#).await;
        let fresh = until(&mut other, &gate, "accountSnapshot").await;
        let snap: std::collections::BTreeMap<u64, i64> = fresh["positions"]
            .as_array()
            .expect("positions")
            .iter()
            .map(|p| {
                (
                    p["instrument"].as_u64().expect("id"),
                    p["lots"].as_str().expect("lots").parse().expect("i64"),
                )
            })
            .collect();
        assert_eq!(positions, snap, "updates and a fresh snapshot agree");
        assert_eq!(positions.get(&u64::from(SPOT_ID.0)), Some(&1));
        drop(other);

        // A recovery of 50,000 records goes in bounded steps; the session
        // is never closed as a slow consumer.
        let base = store.latest();
        for i in 0..50_000 {
            let _ = store.append_for_test(1_000_000 + i);
        }
        send(&mut ws, &gate, r#"{"type":"reportReplayRequest","reqId":"20","from":"1"}"#).await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "replayComplete").await;
        assert!(
            !frames.iter().any(|v| v["type"] == "sessionClosed"),
            "no close during the recovery"
        );
        let done = frames.last().expect("replayComplete");
        let through: u64 = done["through"].as_str().expect("through").parse().expect("u64");
        assert!(through >= base + 50_000, "{done}");

        // An order, then closeSession at once: the ack comes before the
        // close frame (S6: the close waits for the in-flight command).
        send(&mut ws, &gate, new_order(11, 8)).await;
        send(&mut ws, &gate, r#"{"type":"closeSession"}"#).await;
        let frames = order_frames(&mut ws, &gate, |v| v["type"] == "sessionClosed").await;
        let ack = frames
            .iter()
            .position(|v| v["type"] == "orderAccepted" && v["reqRef"] == "11")
            .expect("the ack of the order sent before the close");
        let closed = frames.len() - 1;
        assert!(ack < closed, "{frames:?}");
        assert_eq!(frames[closed]["closeReason"], "logout");

        // The connection stays for market data after closeSession.
        assert!(until(&mut ws, &gate, "heartbeat").await["feedSeq"].is_string());

        // A closeSession with no session open is answered (QA P45).
        send(&mut ws, &gate, r#"{"type":"closeSession"}"#).await;
        let refused = until(&mut ws, &gate, "edgeReject").await;
        assert_eq!(
            (&refused["refTemplate"], &refused["reason"]),
            (&"closeSession".into(), &"NotLoggedOn".into())
        );

        // A closeSession sent while the open is pending
        // closes the session right after it opens, not ignored.
        let (mut late, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut late, &gate, format!(
            r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
        )).await;
        let _ = until(&mut late, &gate, "welcome").await;
        send(&mut late, &gate, r#"{"type":"openSession","id":1,"cod":"off"}"#).await;
        send(&mut late, &gate, r#"{"type":"closeSession"}"#).await;
        let info = until(&mut late, &gate, "sessionInfo").await;
        let closed = until(&mut late, &gate, "sessionClosed").await;
        assert_eq!(closed["session"], info["session"]);
        assert_eq!(closed["closeReason"], "logout");
    });
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join();
    server.stop();
    assert!(
        run.tape
            .outputs
            .iter()
            .any(|l| l.contains("SessionClosed") && l.contains("Logout"))
    );
}

/// A connection whose queue the hub drops as slow (outbound
/// capacity 1) closes its order session with `SlowConsumer`, not
/// `Disconnect`.
#[test]
fn a_dropped_queue_closes_the_session_as_a_slow_consumer() {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![external()];
    cfg.external_feeds = vec![feed()];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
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
    let tokens = Tokens::new([(
        TOKEN.to_owned(),
        Role::Account {
            account: EXT,
            feed: 1,
        },
    )])
    .expect("tokens");
    let credentials =
        Arc::new(Credentials::new([(EXT, TOKEN.as_bytes().to_vec())]).expect("credentials"));
    let server = WsServer::start_with_orders(
        WsConfig {
            tokens,
            feeds: vec![1],
            outbound_capacity: 1,
            heartbeat_timeout: None,
            ..loaded(WsConfig::default())
        },
        RunInfo {
            run_id: "ws-slow".to_owned(),
            cash_decimals: 6,
            xyz_quantum: Published::new("0.001").expect("decimal"),
            clock: None,
            economics: None,
            funding: None,
        },
        Arc::new(req_tx),
        Some(OrderPort {
            registry: Arc::clone(&registry),
            credentials,
        }),
    )
    .expect("server");
    let addr = server.addr();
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
    rt.block_on(async {
        // The order is explicit (review of the WS ordering MR). One step
        // is released before the connection, so the feed has a release for
        // the hub to answer the subscription of the hello from; no queue
        // exists yet. Then time is held while the session opens (the open
        // is due at the current instant): the queue, which holds one
        // message, sees no traffic before the session is open.
        gate.step();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        ws.send(Message::text(format!(
            r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
        )))
        .await
        .expect("hello");
        ws.send(Message::text(
            r#"{"type":"openSession","id":1,"cod":"off"}"#,
        ))
        .await
        .expect("open");
        let _ = until_held(&mut ws, "sessionInfo").await;
        send(
            &mut ws,
            &gate,
            r#"{"type":"subscribe","id":2,"scope":"all"}"#,
        )
        .await;
        // Ten simulated minutes at once: far more market data than a queue
        // of one can hold, whatever the host's speed.
        for _ in 0..600 {
            gate.step();
        }
        // Read until the server closes the connection.
        let _ = tokio::time::timeout(WAIT_BOUND, async { while next(&mut ws).await.is_some() {} })
            .await;
    });
    // Let the close reach the tape, then stop.
    // Until the hub has seen the SessionClosed (the account's slot is
    // free); the bound only turns a hang into a failure.
    let freed = (0..60_000).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(freed, "the session was closed");
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join();
    server.stop();
    let closes: Vec<&String> = run
        .tape
        .outputs
        .iter()
        .filter(|l| l.contains("SessionClosed"))
        .collect();
    assert!(
        closes.iter().any(|l| l.contains("SlowConsumer")),
        "{closes:?}"
    );
}

/// Issue #27: every order entry frame of a session takes a token from its
/// account's order entry bucket; over the limit it is an `edgeReject`
/// `RateLimited` with its `reqRef` and a text naming the limit, and it
/// never reaches the core.
#[test]
fn ws_order_entry_over_the_limit_is_rate_limited() {
    use xynthex_gateway::{Bucket, ClassLimits, RateLimiter, RateLimits};
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![external()];
    cfg.external_feeds = vec![feed()];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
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
    let tokens = Tokens::new([(
        TOKEN.to_owned(),
        Role::Account {
            account: EXT,
            feed: 1,
        },
    )])
    .expect("tokens");
    let credentials =
        Arc::new(Credentials::new([(EXT, TOKEN.as_bytes().to_vec())]).expect("credentials"));
    // Two at once, then one an hour: the test never earns a third.
    let rate_limiter = RateLimiter::new(RateLimits {
        order_entry: ClassLimits {
            per_key: Bucket::every(Duration::from_secs(3_600), 2),
            per_ip: None,
        },
        ..RateLimits::default()
    });
    let server = WsServer::start_with_orders(
        WsConfig {
            tokens,
            feeds: vec![1],
            heartbeat_ms: HEARTBEAT_MS,
            heartbeat_timeout: None,
            rate_limiter,
            ..loaded(WsConfig::default())
        },
        RunInfo {
            run_id: "ws-limits".to_owned(),
            cash_decimals: 6,
            xyz_quantum: Published::new("0.001").expect("decimal"),
            clock: None,
            economics: None,
            funding: None,
        },
        Arc::new(req_tx),
        Some(OrderPort {
            registry: Arc::clone(&registry),
            credentials,
        }),
    )
    .expect("server");
    let addr = server.addr();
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
    let rejects = rt.block_on(async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut ws, &gate, format!(
            r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
        )).await;
        let _ = until(&mut ws, &gate, "welcome").await;
        send(&mut ws, &gate, r#"{"type":"openSession","id":1,"cod":"off"}"#).await;
        let _ = until(&mut ws, &gate, "sessionInfo").await;
        // Two cancels of unknown orders take the two tokens; the new
        // order after them is over the limit.
        for req in 1..3 {
            ws.send(Message::text(format!(
                r#"{{"type":"cancelOrder","reqId":"{req}","by":"orderId","orderId":"999","clOrdId":"0"}}"#
            )))
            .await
            .expect("send");
        }
        ws.send(Message::text(format!(
            r#"{{"type":"newOrder","reqId":"3","clOrdId":"9","instrument":{},"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}}"#,
            SPOT_ID.0
        )))
        .await
        .expect("send");
        let mut out = Vec::new();
        let mut steps = 0;
        while let Some(v) = next_stepped(&mut ws, &gate, &mut steps).await {
            if v["type"] == "edgeReject" && v["reason"] == "RateLimited" {
                out.push(v);
                break;
            }
        }
        ws.send(Message::text(r#"{"type":"closeSession"}"#)).await.expect("close");
        out
    });
    let freed = (0..60_000).any(|_| {
        if registry.sessions_of(EXT) == 0 {
            return true;
        }
        gate.step();
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(freed, "the session was closed");
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join();
    server.stop();
    let reject = rejects.first().expect("a RateLimited edgeReject");
    assert_eq!(
        (
            reject["refTemplate"].as_str(),
            reject["reqRef"].as_str(),
            reject["clOrdId"].as_str()
        ),
        (Some("newOrder"), Some("3"), Some("9")),
        "{reject}"
    );
    assert!(
        reject["text"]
            .as_str()
            .is_some_and(|t| t.contains("per account") && t.contains("retry after")),
        "{reject}"
    );
    assert!(
        !run.tape.outputs.iter().any(|l| l.contains("Accepted")
            && l.contains("cl_ord_id: ClOrdId(9)")
            && l.contains("Session(")),
        "the order over the limit never reached the core"
    );
}

/// Session takeover over WS (gateway.md 5.2 step 2a, 13.8.4): the account
/// has one session and another tab holds it, with a resting order and
/// cancel on disconnect on. A plain `openSession` is `SessionLimit`;
/// `openSession` with `takeover` on a new connection opens, and the other
/// tab hears `sessionClosed` with `takenOver` and its order cancelled.
#[test]
#[allow(clippy::too_many_lines)] // one live scenario
fn a_takeover_closes_the_other_tabs_session() {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
    cfg.external = vec![ExternalAccount {
        max_sessions: 1,
        ..external()
    }];
    cfg.external_feeds = vec![feed()];
    let (ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
    let (sender, req_tx, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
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
    let tokens = Tokens::new([(
        TOKEN.to_owned(),
        Role::Account {
            account: EXT,
            feed: 1,
        },
    )])
    .expect("tokens");
    let credentials =
        Arc::new(Credentials::new([(EXT, TOKEN.as_bytes().to_vec())]).expect("credentials"));
    let server = WsServer::start_with_orders(
        WsConfig {
            tokens,
            feeds: vec![1],
            heartbeat_ms: HEARTBEAT_MS,
            heartbeat_timeout: None,
            ..loaded(WsConfig::default())
        },
        RunInfo {
            run_id: "ws-takeover".to_owned(),
            cash_decimals: 6,
            xyz_quantum: Published::new("0.001").expect("decimal"),
            clock: None,
            economics: None,
            funding: None,
        },
        Arc::new(req_tx),
        Some(OrderPort {
            registry: Arc::clone(&registry),
            credentials,
        }),
    )
    .expect("server");
    let addr = server.addr();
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
    let hello = format!(r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#);
    rt.block_on(async {
        // The first tab: a session with cancel on disconnect and a resting order.
        let (mut first, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut first, &gate, hello.clone()).await;
        let _ = until(&mut first, &gate, "welcome").await;
        send(&mut first, &gate, r#"{"type":"openSession","id":1,"cod":"on"}"#).await;
        let held = until(&mut first, &gate, "sessionInfo").await;
        let order = format!(
            r#"{{"type":"newOrder","reqId":"1","clOrdId":"1","instrument":{},"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}}"#,
            SPOT_ID.0
        );
        send(&mut first, &gate, order).await;
        let accepted = until(&mut first, &gate, "orderAccepted").await;
        assert_eq!(accepted["reqRef"], "1");

        // The second tab, without the flag: refused as before.
        let (mut second, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut second, &gate, hello.clone()).await;
        let _ = until(&mut second, &gate, "welcome").await;
        send(&mut second, &gate, r#"{"type":"openSession","id":1,"cod":"on"}"#).await;
        let refused = until(&mut second, &gate, "error").await;
        assert_eq!((refused["id"].as_u64(), refused["reason"].as_str()), (Some(1), Some("SessionLimit")));
        drop(second);

        // A new connection takes the session over.
        let (mut third, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        send(&mut third, &gate, hello.clone()).await;
        let _ = until(&mut third, &gate, "welcome").await;
        send(
            &mut third,
            &gate,
            r#"{"type":"openSession","id":1,"cod":"on","takeover":true}"#,
        )
        .await;
        let info = until(&mut third, &gate, "sessionInfo").await;
        assert_ne!(info["session"], held["session"]);

        // The first tab hears why its session ended; its order went with it.
        let frames = order_frames(&mut first, &gate, |v| v["type"] == "sessionClosed").await;
        let closed = frames.last().expect("sessionClosed");
        assert_eq!(closed["session"], held["session"]);
        assert_eq!(closed["closeReason"], "takenOver");
        assert_eq!(closed["cancelled"], 1);
        // The connection stays for market data.
        assert!(until(&mut first, &gate, "heartbeat").await["feedSeq"].is_string());
    });
    stop.store(true, Ordering::SeqCst);
    gate.open();
    let run = driver.join().expect("driver");
    let _ = hub.join();
    server.stop();
    // The core saw a Logout, then the open: no reason of its own.
    let close = run
        .tape
        .inputs
        .iter()
        .position(|l| l.contains("SessionClose") && l.contains("Logout"))
        .expect("the takeover's close is taped as a Logout");
    let reopen = run
        .tape
        .inputs
        .iter()
        .rposition(|l| l.contains("SessionOpen"))
        .expect("the open");
    assert!(close < reopen);
    assert!(
        !run.tape
            .outputs
            .iter()
            .any(|l| l.contains("SessionOpenRejected"))
    );
}
