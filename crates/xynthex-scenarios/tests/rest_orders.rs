//! Issue #24: REST order entry against a live paced R-M2 run with an
//! external account, the threaded hub, the gateway registry and the WS
//! server, as serve composes them (ADR 0022, gateway.md 13.8.5).
//!
//! 1. Orders over REST with the API key only: limit (GTC, IOC, FOK),
//!    market, replace and cancel by order id and by client id, the open
//!    orders, one order, the fills; idempotency by clOrdId.
//! 2. Triggers over REST: stop, stop limit and take profit, on last, mark
//!    and index, reduce only and one cancels other; the list and a cancel.
//! 3. The same reasons as the WebSocket for the same refused requests.
//! 4. A REST session and a WS session of one account coexist: the REST
//!    session takes the account's REST slot, not its interactive one; REST
//!    cannot change the WS session's orders (NotOwner).
//! 5. The REST session's close cancels its orders (cancel on disconnect
//!    on); the next request opens a new session.
//! 6. The routes' rate limit, and the routes off.
//! 7. Post only and reduce only orders and the mass cancel (issues #20,
//!    #21, #22): their venue rejects are 422 with the WebSocket's reasons.
//!
//! The driver runs on a gated wall a ticker thread opens one simulated
//! second at a time, so the run moves while a request waits. The run's
//! content is not deterministic (when a request is admitted depends on
//! the host): only the asserted answers are checked.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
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
use xynthex_gateway::rate_limit::RateLimitPolicy;
use xynthex_gateway::{Credentials, Registry};
use xynthex_scenarios::rm2::{PERP_ID, Rm2Config, SPOT_ID, START, run_with_ingress_and_hub};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};
use xynthex_ws::wire::Published;
use xynthex_ws::{OrderPort, RestOrders, Role, RunInfo, Tokens, WsConfig, WsServer};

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

/// The wall time one wait may take before it fails: it only turns an
/// answer that never comes into a failure.
const WAIT_BOUND: Duration = Duration::from_secs(300);

fn external() -> ExternalAccount {
    ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        // One interactive session and the REST one (REST order entry on).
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

/// The edge's wall-clock bounds raised so they only turn a hang into a
/// failure on a loaded runner.
fn loaded(cfg: WsConfig) -> WsConfig {
    let bound = Duration::from_secs(600);
    WsConfig {
        auth_timeout: bound,
        write_timeout: bound,
        hub_answer_timeout: bound,
        open_wait: bound,
        close_drain: bound,
        heartbeat_timeout: None,
        ..cfg
    }
}

/// A REST answer: the status, the JSON body, the idempotency header.
#[derive(Debug)]
struct Answer {
    code: u16,
    body: Value,
    replayed: bool,
}

/// One HTTP/1.1 request with the account's token.
fn http(addr: SocketAddr, method: &str, path: &str, body: Option<&Value>) -> Answer {
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(WAIT_BOUND)).expect("timeout");
    let text = body.map(Value::to_string).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
    let replayed = head
        .lines()
        .any(|l| l.eq_ignore_ascii_case("idempotency-replayed: true"));
    Answer {
        code,
        body: serde_json::from_str(body).unwrap_or(Value::Null),
        replayed,
    }
}

/// A request from the async part: on a blocking thread, the WS reader
/// keeps reading meanwhile.
async fn rest(addr: SocketAddr, method: &'static str, path: String, body: Option<Value>) -> Answer {
    tokio::task::spawn_blocking(move || http(addr, method, &path, body.as_ref()))
        .await
        .expect("request")
}

/// The order frames of a WS connection, read by a task of their own so the
/// socket never backs up while a REST request waits.
struct Ws {
    tx: futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Message,
    >,
    rx: tokio::sync::mpsc::UnboundedReceiver<Value>,
}

const MARKET_DATA: [&str; 13] = [
    "heartbeat",
    "bookDelta",
    "bookSnapshot",
    "trade",
    "mark",
    "releaseEnd",
    "instrumentDefinition",
    "instrumentStatus",
    "fundingRate",
    "indexValue",
    "definitionsEnd",
    "subscribed",
    "runStatus",
];

impl Ws {
    async fn connect(addr: SocketAddr) -> Self {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        let (tx, mut read) = ws.split();
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(m)) = read.next().await {
                if let Message::Text(t) = m {
                    let v: Value = serde_json::from_str(&t).expect("JSON");
                    let ty = v["type"].as_str().unwrap_or("");
                    if !MARKET_DATA.contains(&ty) && out.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let mut me = Self { tx, rx };
        me.send(format!(
            r#"{{"type":"hello","protocol":1,"token":"{TOKEN}"}}"#
        ))
        .await;
        let welcome = me.until(|v| v["type"] == "welcome").await;
        assert_eq!(welcome["account"], EXT.0);
        me
    }

    async fn send(&mut self, text: String) {
        self.tx.send(Message::text(text)).await.expect("send");
    }

    /// The next order frame for which "want" holds, skipping the others.
    async fn until(&mut self, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let v = tokio::time::timeout(WAIT_BOUND, self.rx.recv())
                .await
                .expect("a frame in time")
                .expect("the connection is open");
            if want(&v) {
                return v;
            }
        }
    }
}

fn new_order(cl: u64, ord_type: &str, price: Option<&str>, tif: Option<&str>, qty: u64) -> Value {
    let mut o = json!({
        "clOrdId": cl.to_string(),
        "instrument": SPOT_ID.0,
        "side": "buy",
        "qty": qty.to_string(),
        "ordType": ord_type,
    });
    if let Some(p) = price {
        o["price"] = json!(p);
    }
    if let Some(t) = tif {
        o["tif"] = json!(t);
    }
    o
}

fn digits(v: &Value) -> u64 {
    v.as_str()
        .unwrap_or_else(|| panic!("a digit string: {v}"))
        .parse()
        .expect("u64")
}

/// The answer is the one the OpenAPI document describes for the path's
/// operation and code.
fn conforms(path: &str, method: &str, a: &Answer) {
    static DOC: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let doc =
        DOC.get_or_init(|| serde_json::to_value(xynthex_ws::openapi::document()).expect("doc"));
    if let Err(e) = xynthex_ws::openapi::check_answer(doc, path, method, a.code, &a.body) {
        panic!("{method} {path}: {e}\n{a:?}");
    }
}

/// Every report type of an answer.
fn types(a: &Answer) -> Vec<String> {
    a.body["reports"]
        .as_array()
        .map(|r| {
            r.iter()
                .map(|f| f["type"].as_str().unwrap_or("").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The run, its hub and registry, and a server per configuration.
struct Venue {
    gate: GatedWall,
    stop: Arc<AtomicBool>,
    ticking: Arc<AtomicBool>,
    driver: std::thread::JoinHandle<xynthex_scenarios::rm2::Rm2Run>,
    ticker: std::thread::JoinHandle<()>,
    hub: std::thread::JoinHandle<Hub>,
    registry: Arc<Registry>,
    requests: xynthex_gateway::hub::RequestSender<xynthex_scenarios::rm2::Out>,
    credentials: Arc<Credentials>,
}

impl Venue {
    fn start() -> Self {
        let mut cfg = Rm2Config::short(7);
        cfg.duration = SimDuration::from_millis(NEVER).expect("ms");
        cfg.external = vec![external()];
        cfg.external_feeds = vec![feed()];
        let (ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), START, (), cfg.external.clone());
        let registry = registry.with_limits(60_000, 8_192);
        let (sender, requests, notices) = inbox::<xynthex_scenarios::rm2::Out>(64, 64);
        let hub = spawn(
            notices,
            Hub::new(Arc::clone(&registry))
                .with_feeds(
                    &cfg.external_feeds,
                    [(EXT, 1)],
                    TRADES_KEPT,
                    COLLATERAL_HELD,
                )
                .expect("the feed is declared")
                .with_specs(xynthex_scenarios::rm2::specs(&cfg)),
        );
        let credentials =
            Arc::new(Credentials::new([(EXT, TOKEN.as_bytes().to_vec())]).expect("credentials"));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = GatedWall::default();
        let driver = {
            let stop = Arc::clone(&stop);
            let wall = gate.clone();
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
        // The run moves one simulated second every few wall milliseconds.
        let ticking = Arc::new(AtomicBool::new(true));
        let ticker = {
            let gate = gate.clone();
            let ticking = Arc::clone(&ticking);
            std::thread::spawn(move || {
                while ticking.load(Ordering::SeqCst) {
                    gate.step();
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        Self {
            gate,
            stop,
            ticking,
            driver,
            ticker,
            hub,
            registry,
            requests,
            credentials,
        }
    }

    fn server(&self, rest_orders: RestOrders) -> WsServer {
        self.server_with(rest_orders, xynthex_gateway::RateLimiter::default())
    }

    /// As [`Venue::server`], with the edge's `rate_limiter` (issue #27).
    fn server_with(
        &self,
        rest_orders: RestOrders,
        rate_limiter: xynthex_gateway::RateLimiter,
    ) -> WsServer {
        let tokens = Tokens::new([(
            TOKEN.to_owned(),
            Role::Account {
                account: EXT,
                feed: 1,
            },
        )])
        .expect("tokens");
        WsServer::start_with_orders(
            WsConfig {
                tokens,
                feeds: vec![1],
                heartbeat_ms: 200,
                rest_orders,
                rate_limiter,
                ..loaded(WsConfig::default())
            },
            RunInfo {
                run_id: "rest-orders".to_owned(),
                cash_decimals: 6,
                xyz_quantum: Published::new("0.001").expect("decimal"),
                clock: None,
                economics: None,
                funding: None,
            },
            Arc::new(self.requests.clone()),
            Some(OrderPort {
                registry: Arc::clone(&self.registry),
                credentials: Arc::clone(&self.credentials),
            }),
        )
        .expect("server")
    }

    fn end(self) {
        self.stop.store(true, Ordering::SeqCst);
        self.ticking.store(false, Ordering::SeqCst);
        let _ = self.ticker.join();
        self.gate.open();
        let _ = self.driver.join().expect("driver");
        drop(self.requests);
        let _ = self.hub.join();
    }
}

fn on() -> RestOrders {
    RestOrders {
        enabled: true,
        wait: Duration::from_secs(120),
        ..RestOrders::default()
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one live scenario
fn orders_and_triggers_over_rest_beside_a_ws_session() {
    let venue = Venue::start();
    let server = venue.server(on());
    let addr = server.addr();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        // No REST session before the first order.
        let s = rest(addr, "GET", "/api/v1/session".into(), None).await;
        assert_eq!((s.code, s.body["session"].clone()), (200, Value::Null), "{s:?}");

        // A resting GTC limit far below the market.
        let order = new_order(7, "limit", Some("1"), None, 1);
        let a = rest(addr, "POST", "/api/v1/orders".into(), Some(order.clone())).await;
        assert_eq!(a.code, 200, "{a:?}");
        assert_eq!(a.body["outcome"], "accepted");
        assert_eq!(a.body["status"], "new");
        assert_eq!(a.body["clOrdId"], "7");
        assert_eq!(types(&a), ["orderAccepted"]);
        assert!(!a.replayed);
        conforms("/api/v1/orders", "post", &a);
        let x = digits(&a.body["orderId"]);
        let rest_session = a.body["reports"][0]["session"].as_u64().expect("session");

        // The same clOrdId and body: the same answer, marked; another body
        // under it: 409.
        let again = rest(addr, "POST", "/api/v1/orders".into(), Some(order.clone())).await;
        assert_eq!((again.code, &again.body), (200, &a.body));
        assert!(again.replayed);
        let mut other = order.clone();
        other["qty"] = json!("2");
        let clash = rest(addr, "POST", "/api/v1/orders".into(), Some(other)).await;
        assert_eq!((clash.code, clash.body["reason"].as_str()), (409, Some("DuplicateClOrdId")));
        conforms("/api/v1/orders", "post", &clash);

        let s = rest(addr, "GET", "/api/v1/session".into(), None).await;
        assert_eq!(s.body["session"].as_u64(), Some(rest_session), "{s:?}");
        assert_eq!(s.body["cod"], "on");
        conforms("/api/v1/session", "get", &s);
        assert_eq!(venue.registry.rest_sessions_of(EXT), 1);

        // A WS session of the account opens beside it: the REST session
        // took the REST slot, not the interactive one; a second
        // interactive session is over the account's.
        let mut ws = Ws::connect(addr).await;
        ws.send(r#"{"type":"openSession","id":1,"cod":"off"}"#.to_owned()).await;
        let info = ws.until(|v| v["type"] == "sessionInfo" || v["type"] == "error").await;
        assert_eq!(info["type"], "sessionInfo", "{info}");
        let ws_session = info["session"].as_u64().expect("session");
        assert_ne!(ws_session, rest_session);
        let mut second = Ws::connect(addr).await;
        second.send(r#"{"type":"openSession","id":1,"cod":"off"}"#.to_owned()).await;
        let refused = second.until(|v| v["type"] == "error").await;
        assert_eq!(refused["reason"], "SessionLimit");
        drop(second);

        // The same refusals as the WebSocket: the edge's and the venue's.
        ws.send(format!(
            r#"{{"type":"newOrder","reqId":"1","clOrdId":"0","instrument":{},"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}}"#,
            SPOT_ID.0
        ))
        .await;
        let ws_edge = ws.until(|v| v["type"] == "edgeReject").await;
        let edge = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(0, "limit", Some("1"), None, 1))).await;
        assert_eq!(edge.code, 400, "{edge:?}");
        assert_eq!(edge.body["reason"], ws_edge["reason"]);
        assert_eq!(edge.body["reason"], "InvalidClOrdId");
        assert_eq!(edge.body["param"], "clOrdId", "{edge:?}");
        conforms("/api/v1/orders", "post", &edge);
        // QA 39 N15: every 400 of the order routes names its field, with
        // `outcome` and `reason` unchanged; names are taken in any case.
        let ioc = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(4501, "limit", Some("1"), Some("IOC"), 1))).await;
        assert_eq!((ioc.code, ioc.body["reason"].as_str()), (422, Some("BookRefused")), "an IOC that trades nothing: {ioc:?}");
        conforms("/api/v1/orders", "post", &ioc);
        for (order, reason, param, edge_reject) in [
            (new_order(4502, "limit", Some("1"), Some("XYZ"), 1), "Unsupported", "tif", true),
            (new_order(4503, "limit", Some("100000.5"), None, 1), "Unsupported", "price", false),
            (new_order(4504, "limit", Some("1"), None, 0), "InvalidQuantity", "qty", true),
            // QA N24: a market order has no time in force; one given is
            // refused, as a price is, never ignored.
            (new_order(4506, "market", None, Some("ioc"), 1), "Unsupported", "tif", false),
            (new_order(4507, "market", Some("5"), None, 1), "InvalidPrice", "price", true),
            // A limit order needs a price.
            (new_order(4508, "limit", None, None, 1), "InvalidPrice", "price", false),
            (new_order(4509, "limit", Some("0"), None, 1), "InvalidPrice", "price", false),
            (json!({"clOrdId": "4505", "instrument": SPOT_ID.0, "side": "buy", "qty": "1", "ordType": "limit", "expiry": "1"}), "Unsupported", "expiry", false),
        ] {
            let r = rest(addr, "POST", "/api/v1/orders".into(), Some(order)).await;
            assert_eq!(
                (r.code, r.body["outcome"].as_str(), r.body["reason"].as_str(), r.body["param"].as_str()),
                (400, Some("rejected"), Some(reason), Some(param)),
                "{r:?}"
            );
            assert!(r.body["detail"].as_str().is_some_and(|d| !d.is_empty()), "{r:?}");
            assert_eq!(types(&r), if edge_reject { vec!["edgeReject"] } else { Vec::<&str>::new() }, "{r:?}");
            conforms("/api/v1/orders", "post", &r);
        }
        let not_id = rest(addr, "GET", "/api/v1/client-orders/x".into(), None).await;
        assert_eq!(
            (not_id.code, not_id.body["reason"].as_str(), not_id.body["param"].as_str()),
            (400, Some("Unsupported"), Some("clOrdId")),
            "{not_id:?}"
        );
        conforms("/api/v1/client-orders/{clOrdId}", "get", &not_id);
        let not_id = rest(addr, "DELETE", "/api/v1/orders/x".into(), None).await;
        assert_eq!(
            (not_id.code, not_id.body["outcome"].as_str(), not_id.body["param"].as_str()),
            (400, Some("rejected"), Some("orderId")),
            "{not_id:?}"
        );
        conforms("/api/v1/orders/{orderId}", "delete", &not_id);
        let replace = rest(addr, "PUT", "/api/v1/client-orders/4506".into(), Some(json!({"price": "1.5", "qty": "1"}))).await;
        assert_eq!((replace.code, replace.body["param"].as_str()), (400, Some("price")), "{replace:?}");
        conforms("/api/v1/client-orders/{clOrdId}", "put", &replace);
        ws.send(r#"{"type":"newOrder","reqId":"2","clOrdId":"40","instrument":999999,"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}"#.to_owned()).await;
        let ws_venue = ws.until(|v| v["type"] == "orderRejected").await;
        let mut unknown = new_order(40, "limit", Some("1"), None, 1);
        unknown["instrument"] = json!(999_999);
        let venue_reject = rest(addr, "POST", "/api/v1/orders".into(), Some(unknown)).await;
        assert_eq!(venue_reject.code, 422, "{venue_reject:?}");
        assert_eq!(venue_reject.body["outcome"], "rejected");
        assert_eq!(venue_reject.body["reason"], ws_venue["reason"]);
        assert_eq!(types(&venue_reject), ["orderRejected"]);
        conforms("/api/v1/orders", "post", &venue_reject);
        let oversize = |cl: u64| json!({
            "clOrdId": cl.to_string(), "instrument": SPOT_ID.0, "side": "buy", "qty": "2000000",
            "source": "index", "op": "atOrAbove", "level": "1", "ordType": "limit", "price": "1"
        });
        ws.send(format!(
            r#"{{"type":"placeTrigger","reqId":"3","clOrdId":"41","instrument":{},"side":"buy","qty":"2000000","source":"index","op":"atOrAbove","level":"1","ordType":"limit","price":"1","tif":"gtc","reduceOnly":false,"oco":"0"}}"#,
            SPOT_ID.0
        ))
        .await;
        let ws_trigger = ws.until(|v| v["type"] == "triggerRejected").await;
        let t = rest(addr, "POST", "/api/v1/triggers".into(), Some(oversize(41))).await;
        assert_eq!(t.code, 422, "{t:?}");
        // PascalCase in the answer (QA 92) and in its report (QA N28);
        // the WS frame keeps its camelCase name.
        assert_eq!(t.body["reports"][0]["reason"], "QuantityOutOfRange");
        assert_eq!(ws_trigger["reason"], "quantityOutOfRange");
        assert_eq!(t.body["reason"], "QuantityOutOfRange");
        conforms("/api/v1/triggers", "post", &t);

        // REST replaces the REST session's orders only: the WS session's
        // order is NotOwner, as from another WS session.
        ws.send(format!(
            r#"{{"type":"newOrder","reqId":"4","clOrdId":"42","instrument":{},"side":"buy","qty":"1","ordType":"limit","price":"1","tif":"gtc"}}"#,
            SPOT_ID.0
        ))
        .await;
        let theirs = ws.until(|v| v["type"] == "orderAccepted" && v["clOrdId"] == "42").await;
        let theirs = digits(&theirs["orderId"]);
        let not_owner = rest(addr, "PUT", format!("/api/v1/orders/{theirs}"), Some(json!({"price": "2", "qty": "1"}))).await;
        assert_eq!(not_owner.code, 422, "{not_owner:?}");
        assert_eq!(not_owner.body["reason"], "NotOwner");
        // The list shows both sessions' orders.
        let list = rest(addr, "GET", "/api/v1/orders".into(), None).await;
        assert_eq!(list.code, 200, "{list:?}");
        conforms("/api/v1/orders", "get", &list);
        let rows: BTreeSet<(u64, u64)> = list.body["orders"]
            .as_array()
            .expect("orders")
            .iter()
            .map(|o| (digits(&o["orderId"]), o["session"].as_u64().expect("session")))
            .collect();
        assert!(rows.contains(&(x, rest_session)), "{rows:?}");
        assert!(rows.contains(&(theirs, ws_session)), "{rows:?}");

        // Replace by order id, then by client id; read it both ways.
        let r = rest(addr, "PUT", format!("/api/v1/orders/{x}"), Some(json!({"price": "2", "qty": "2"}))).await;
        assert_eq!(r.code, 200, "{r:?}");
        conforms("/api/v1/orders/{orderId}", "put", &r);
        assert!(types(&r).contains(&"orderReplaced".to_owned()), "{r:?}");
        let r = rest(addr, "PUT", "/api/v1/client-orders/7".into(), Some(json!({"price": "3", "qty": "1"}))).await;
        assert_eq!(r.code, 200, "{r:?}");
        assert_eq!(r.body["leaves"], "1");
        let x = digits(&r.body["orderId"]);
        let one = rest(addr, "GET", format!("/api/v1/orders/{x}"), None).await;
        assert_eq!(one.code, 200, "{one:?}");
        conforms("/api/v1/orders/{orderId}", "get", &one);
        assert_eq!((one.body["order"]["price"].as_str(), one.body["order"]["clOrdId"].as_str()), (Some("3"), Some("7")));
        let by_cl = rest(addr, "GET", "/api/v1/client-orders/7".into(), None).await;
        assert_eq!(by_cl.body["order"], one.body["order"]);
        assert_eq!(rest(addr, "GET", "/api/v1/client-orders/99".into(), None).await.body["reason"], "UnknownOrderRef");

        // Cancel by client id; a second cancel is the venue's UnknownOrder;
        // an unknown client id the edge's UnknownOrderRef.
        let c = rest(addr, "DELETE", "/api/v1/client-orders/7".into(), None).await;
        assert_eq!(c.code, 200, "{c:?}");
        assert_eq!(c.body["status"], "cancelled");
        conforms("/api/v1/client-orders/{clOrdId}", "delete", &c);
        let done = &c.body["reports"].as_array().expect("reports").last().expect("a report").clone();
        assert_eq!((done["type"].as_str(), done["cancelReason"].as_str()), (Some("orderDone"), Some("requested")));
        let twice = rest(addr, "DELETE", format!("/api/v1/orders/{x}"), None).await;
        assert_eq!((twice.code, twice.body["reason"].as_str()), (422, Some("UnknownOrder")), "{twice:?}");
        conforms("/api/v1/orders/{orderId}", "delete", &twice);
        let unknown = rest(addr, "DELETE", "/api/v1/client-orders/99".into(), None).await;
        assert_eq!((unknown.code, unknown.body["reason"].as_str()), (400, Some("UnknownOrderRef")));
        assert_eq!(types(&unknown), ["edgeReject"]);
        // A done order is still read from the store: its reports, the
        // refused second cancel included.
        let gone = rest(addr, "GET", format!("/api/v1/orders/{x}"), None).await;
        assert_eq!((gone.code, gone.body["order"].clone()), (200, Value::Null), "{gone:?}");
        let history = types(&gone);
        assert_eq!(history.first().map(String::as_str), Some("orderAccepted"), "{gone:?}");
        assert!(history.ends_with(&["orderDone".to_owned(), "cancelRejected".to_owned()]), "{gone:?}");

        // IOC and FOK far below the market never rest: the venue refuses
        // them (`BookRefused`, no liquidity at their price) or cancels the
        // rest at once.
        let ioc = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(8, "limit", Some("1"), Some("ioc"), 1))).await;
        assert!(matches!(ioc.code, 200 | 422), "{ioc:?}");
        assert!(matches!(ioc.body["status"].as_str(), Some("cancelled" | "rejected")), "{ioc:?}");
        let fok = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(9, "limit", Some("1"), Some("fok"), 1))).await;
        assert!(matches!(fok.code, 200 | 422), "{fok:?}");
        assert!(matches!(fok.body["status"].as_str(), Some("cancelled" | "rejected")), "{fok:?}");

        // A market buy trades against the market makers' asks; its fills
        // are in its answer and in the account's fills.
        let mut filled = None;
        for cl in 10..30 {
            let m = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(cl, "market", None, None, 1))).await;
            if m.code == 200 && types(&m).contains(&"fill".to_owned()) {
                filled = Some(m);
                break;
            }
            assert_eq!(m.body["reason"], "NoOppositePrice", "{m:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let m = filled.expect("a market order filled");
        assert_eq!(m.body["status"], "filled", "{m:?}");
        let market_order = digits(&m.body["orderId"]);
        let fills = rest(addr, "GET", "/api/v1/fills".into(), None).await;
        assert_eq!(fills.code, 200, "{fills:?}");
        conforms("/api/v1/fills", "get", &fills);
        assert!(
            fills.body["fills"]
                .as_array()
                .expect("fills")
                .iter()
                .any(|f| f["type"] == "fill" && digits(&f["orderId"]) == market_order),
            "{fills:?}"
        );
        let page = rest(addr, "GET", "/api/v1/fills?limit=1".into(), None).await;
        assert_eq!(page.body["fills"].as_array().map(Vec::len), Some(1), "{page:?}");
        // QA 35 N5: a bad parameter is named, `reason` unchanged.
        let bad = rest(addr, "GET", "/api/v1/fills?limit=0".into(), None).await;
        assert_eq!(
            (bad.code, bad.body["reason"].as_str(), bad.body["param"].as_str(), bad.body["detail"].as_str()),
            (400, Some("Unsupported"), Some("limit"), Some("1 to 1000")),
            "{bad:?}"
        );
        conforms("/api/v1/fills", "get", &bad);
        // ADR 0024: `adl=true` adds the ADL closes (none here); anything
        // but `true` or `false` is refused.
        let with_adl = rest(addr, "GET", "/api/v1/fills?adl=true".into(), None).await;
        conforms("/api/v1/fills", "get", &with_adl);
        assert_eq!(with_adl.body["fills"], fills.body["fills"], "{with_adl:?}");
        let bad = rest(addr, "GET", "/api/v1/fills?adl=yes".into(), None).await;
        assert_eq!((bad.code, bad.body["param"].as_str()), (400, Some("adl")), "{bad:?}");
        // The account view (ADR 0024): the spot holding, in lots and with
        // its economics once a collateral view after the fill is out.
        // The account view (ADR 0024): totals, liquidation, settlements and
        // a position count; the positions are `GET /api/v1/positions`, from
        // the same released collateral view.
        let mut found = None;
        let mut last = None;
        for _ in 0..100 {
            let a = rest(addr, "GET", "/api/v1/positions?kind=spot".into(), None).await;
            last = Some(a.body.clone());
            assert_eq!(a.code, 200, "{a:?}");
            conforms("/api/v1/positions", "get", &a);
            if a.body["positions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|p| p["instrument"] == SPOT_ID.0))
            {
                found = Some(a);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let p = found.unwrap_or_else(|| panic!("a collateral view with the spot position: {last:?}"));
        let spot = p.body["positions"][0].clone();
        let id = spot["positionId"].as_str().expect("positionId").to_owned();
        assert_eq!(id, SPOT_ID.0.to_string());
        assert!(spot["entryPrice"].as_str().is_some() && spot["basis"].as_str().is_some(), "{spot}");
        assert!(spot.get("greeks").is_none() && p.body.get("greeks").is_none(), "{p:?}");
        let a = rest(addr, "GET", "/api/v1/account".into(), None).await;
        assert_eq!(a.code, 200, "{a:?}");
        conforms("/api/v1/account", "get", &a);
        assert!(a.body["positionCount"].as_u64().is_some_and(|n| n >= 1), "{a:?}");
        assert!(a.body["collateral"]["mm"].as_str().is_some() && a.body.get("positions").is_none(), "{a:?}");
        let one = rest(addr, "GET", format!("/api/v1/positions/{id}?includeGreeks=true"), None).await;
        assert_eq!(one.code, 200, "{one:?}");
        conforms("/api/v1/positions/{positionId}", "get", &one);
        assert_eq!(one.body["position"]["positionId"], id.as_str());
        assert!(one.body["position"].get("greeks").is_none(), "spot has no Greeks");
        let none = rest(addr, "GET", "/api/v1/positions/999999".into(), None).await;
        assert_eq!((none.code, none.body["reason"].as_str()), (404, Some("UnknownPosition")), "{none:?}");
        // QA 35: an id that is not a position id's shape is a bad parameter.
        let abc = rest(addr, "GET", "/api/v1/positions/abc".into(), None).await;
        assert_eq!(
            (abc.code, abc.body["reason"].as_str(), abc.body["param"].as_str()),
            (400, Some("Unsupported"), Some("positionId")),
            "{abc:?}"
        );
        conforms("/api/v1/positions/{positionId}", "get", &abc);
        // `kind` in any case (`/instruments` writes `Spot`); unknown
        // parameters ignored.
        let spot_kind = rest(addr, "GET", "/api/v1/positions?kind=Spot&foo=bar".into(), None).await;
        assert_eq!(spot_kind.code, 200, "{spot_kind:?}");
        assert_eq!(spot_kind.body["positions"][0]["positionId"], id.as_str(), "{spot_kind:?}");
        let listed = rest(
            addr,
            "GET",
            format!("/api/v1/positions?positionId={id}&ids=999999&includeGreeks=true&limit=1"),
            None,
        )
        .await;
        assert_eq!(listed.code, 200, "{listed:?}");
        conforms("/api/v1/positions", "get", &listed);
        assert_eq!(listed.body["positions"][0]["positionId"], id.as_str());
        assert_eq!(listed.body["missing"], json!(["999999"]), "{listed:?}");
        assert!(listed.body["greeks"].is_array(), "includeGreeks adds the totals: {listed:?}");
        // QA 35 N4: the totals are the portfolio's, so the spot holding's
        // delta is in them though it has no Greeks of its own.
        let spot_delta = listed.body["greeks"]
            .as_array()
            .and_then(|g| g.iter().find(|u| u["underlying"] == "XYZ"))
            .and_then(|u| u["delta"].as_str())
            .unwrap_or_else(|| panic!("an XYZ total: {listed:?}"))
            .to_owned();
        assert_ne!(spot_delta, "0", "{listed:?}");
        assert!(!spot_delta.starts_with('-'), "a long spot: {listed:?}");
        for (bad, param) in [
            ("/api/v1/positions?kind=swap", "kind"),
            ("/api/v1/positions?limit=0", "limit"),
            ("/api/v1/positions?includeGreeks=1", "includeGreeks"),
        ] {
            let r = rest(addr, "GET", bad.into(), None).await;
            assert_eq!(
                (r.code, r.body["reason"].as_str(), r.body["param"].as_str()),
                (400, Some("Unsupported"), Some(param)),
                "{bad}: {r:?}"
            );
            assert!(r.body["detail"].as_str().is_some(), "{bad}: {r:?}");
            conforms("/api/v1/positions", "get", &r);
        }

        // Triggers: a stop (market child on the mark), a stop limit (limit
        // child on the last trade), a take profit pair on the index in one
        // one cancels other group, reduce only.
        let trigger = |cl: u64, side: &str, source: &str, op: &str, level: &str, child: Value| {
            let mut t = json!({
                "clOrdId": cl.to_string(), "instrument": SPOT_ID.0, "side": side, "qty": "1",
                "source": source, "op": op, "level": level,
            });
            for (k, v) in child.as_object().expect("child") {
                t[k] = v.clone();
            }
            t
        };
        let placed = [
            trigger(60, "sell", "mark", "atOrBelow", "1", json!({"ordType": "market"})),
            trigger(61, "buy", "last", "atOrAbove", "1000000000", json!({"ordType": "limit", "price": "1", "tif": "gtc"})),
            trigger(62, "sell", "index", "atOrAbove", "1000000000", json!({"ordType": "market", "reduceOnly": true, "oco": "9"})),
            trigger(63, "sell", "index", "atOrBelow", "1", json!({"ordType": "limit", "price": "1", "reduceOnly": true, "oco": "9"})),
        ];
        let mut ids = Vec::new();
        for t in &placed {
            let a = rest(addr, "POST", "/api/v1/triggers".into(), Some(t.clone())).await;
            assert_eq!(a.code, 200, "{t} {a:?}");
            assert_eq!(types(&a), ["triggerAccepted"]);
            conforms("/api/v1/triggers", "post", &a);
            assert_eq!(a.body["clOrdId"], t["clOrdId"]);
            ids.push(a.body["triggerId"].clone());
        }
        let replay = rest(addr, "POST", "/api/v1/triggers".into(), Some(placed[1].clone())).await;
        assert!(replay.replayed && replay.body["triggerId"] == ids[1], "{replay:?}");
        let listed = rest(addr, "GET", "/api/v1/triggers".into(), None).await;
        let rows = listed.body["triggers"].as_array().expect("triggers");
        for (t, id) in placed.iter().zip(&ids) {
            let row = rows.iter().find(|r| &r["triggerId"] == id).unwrap_or_else(|| panic!("{id} in {rows:?}"));
            assert_eq!(row["session"].as_u64(), Some(rest_session));
            assert_eq!((&row["source"], &row["op"], &row["level"]), (&t["source"], &t["op"], &t["level"]));
        }
        let oco: Vec<_> = rows.iter().filter(|r| r["oco"] == "9").collect();
        assert_eq!(oco.len(), 2);
        assert!(oco.iter().all(|r| r["reduceOnly"] == true));
        let c = rest(addr, "DELETE", "/api/v1/triggers/61".into(), None).await;
        assert_eq!(c.code, 200, "{c:?}");
        assert_eq!(c.body["reports"][0]["type"], "triggerCancelled");
        assert_eq!(c.body["reports"][0]["reason"], "requested");
        let twice = rest(addr, "DELETE", "/api/v1/triggers/61".into(), None).await;
        assert_eq!(twice.code, 422, "{twice:?}");
        assert_eq!(twice.body["reason"], "UnknownTrigger");
        // QA N28: the report in `reports` names it as the answer does.
        assert_eq!(twice.body["reports"][0]["type"], "triggerRejected", "{twice:?}");
        assert_eq!(twice.body["reports"][0]["reason"], "UnknownTrigger", "{twice:?}");

        // The REST session closes: its cancel on disconnect cancels its
        // resting order; the WS session's order stays. The next request
        // opens a new REST session, beside the WS one.
        let resting = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(70, "limit", Some("1"), None, 1))).await;
        assert_eq!(resting.code, 200, "{resting:?}");
        let resting = digits(&resting.body["orderId"]);
        let closed = rest(addr, "DELETE", "/api/v1/session".into(), None).await;
        assert_eq!((closed.code, closed.body["closed"].as_bool()), (200, Some(true)), "{closed:?}");
        conforms("/api/v1/session", "delete", &closed);
        let mut cancelled = false;
        for _ in 0..2_000 {
            let o = rest(addr, "GET", format!("/api/v1/orders/{resting}"), None).await;
            if o.body["order"].is_null() {
                let last = o.body["reports"].as_array().and_then(|r| r.last()).cloned().unwrap_or_default();
                assert_eq!(last["cancelReason"], "sessionClose", "{o:?}");
                cancelled = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(cancelled, "the REST session's order was cancelled at its close");
        let list = rest(addr, "GET", "/api/v1/orders".into(), None).await;
        assert!(
            list.body["orders"].as_array().expect("orders").iter().any(|o| digits(&o["orderId"]) == theirs),
            "{list:?}"
        );
        assert_eq!(rest(addr, "DELETE", "/api/v1/session".into(), None).await.code, 404);
        let mut reopened = None;
        for _ in 0..2_000 {
            // The old session's slot is free once the hub saw its close.
            let a = rest(addr, "POST", "/api/v1/orders".into(), Some(new_order(7, "limit", Some("1"), None, 1))).await;
            if a.code == 409 && a.body["reason"] == "SessionLimit" {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            reopened = Some(a);
            break;
        }
        let a = reopened.expect("a new REST session");
        assert_eq!(a.code, 200, "{a:?}");
        let new_session = a.body["reports"][0]["session"].as_u64().expect("session");
        assert!(new_session != rest_session && new_session != ws_session);
        // A cancel by the venue's id reaches the WS session's order (the
        // owner's cancel, gateway.md 5.4): the answer and the WS session
        // both see it done.
        let cross = rest(addr, "DELETE", format!("/api/v1/orders/{theirs}"), None).await;
        assert_eq!((cross.code, cross.body["status"].as_str()), (200, Some("cancelled")), "{cross:?}");
        let done = ws.until(|v| v["type"] == "orderDone" && v["clOrdId"] == "42").await;
        assert_eq!(done["cancelReason"], "requested");
        assert_eq!(done["session"].as_u64(), Some(ws_session));
        // Who asked, which is not the order's own session (QA P15).
        assert_eq!(done["reqSession"].as_u64(), Some(new_session), "{done}");
    });
    drop(rt);
    server.stop();
    venue.end();
}

#[test]
fn the_routes_have_their_rate_limit_and_can_be_off() {
    let venue = Venue::start();
    let limited = venue.server(RestOrders {
        rate_limit: RateLimitPolicy::SlidingWindow {
            max_commands: 2,
            window_ns: 3_600_000_000_000,
            exempt_cancels: true,
        },
        ..on()
    });
    let off = venue.server(RestOrders::default());
    let addr = limited.addr();
    assert_eq!(http(addr, "GET", "/api/v1/orders", None).code, 200);
    assert_eq!(http(addr, "GET", "/api/v1/session", None).code, 200);
    let third = http(addr, "GET", "/api/v1/orders", None);
    assert_eq!(
        (third.code, third.body["reason"].as_str()),
        (429, Some("RateLimited"))
    );
    conforms("/api/v1/orders", "get", &third);
    // A cancel is exempt: it reaches the route (no session: 404).
    let cancel = http(addr, "DELETE", "/api/v1/session", None);
    assert_eq!(
        (cancel.code, cancel.body["reason"].as_str()),
        (404, Some("SessionNotOpen"))
    );
    // The other routes have no limit of theirs.
    assert_eq!(http(addr, "GET", "/api/v1/triggers", None).code, 200);
    let a = http(
        off.addr(),
        "POST",
        "/api/v1/orders",
        Some(&new_order(1, "market", None, None, 1)),
    );
    assert_eq!(
        (a.code, a.body["reason"].as_str()),
        (404, Some("Unsupported"))
    );
    conforms("/api/v1/orders", "post", &a);
    limited.stop();
    off.stop();
    venue.end();
}

/// Issue #27: the REST order routes' writes take the order entry tokens
/// FIX, SBE and WS share; their reads do not. Over the limit a write is a
/// 429 `RateLimited` that never reaches the session.
#[test]
fn the_order_writes_take_the_shared_order_entry_tokens() {
    use xynthex_gateway::{Bucket, ClassLimits, RateLimiter, RateLimits};
    let venue = Venue::start();
    // Two at once, then one an hour: the test never earns a third.
    let limiter = RateLimiter::new(RateLimits {
        order_entry: ClassLimits {
            per_key: Bucket::every(Duration::from_secs(3_600), 2),
            per_ip: None,
        },
        ..RateLimits::default()
    });
    let server = venue.server_with(on(), limiter);
    let addr = server.addr();
    for _ in 0..3 {
        assert_eq!(http(addr, "GET", "/api/v1/orders", None).code, 200);
    }
    for cl in [71, 72] {
        let a = http(addr, "DELETE", &format!("/api/v1/client-orders/{cl}"), None);
        assert_ne!(a.code, 429, "{a:?}");
    }
    let over = http(
        addr,
        "POST",
        "/api/v1/orders",
        Some(&new_order(1, "market", None, None, 1)),
    );
    assert_eq!(
        (over.code, over.body["reason"].as_str()),
        (429, Some("RateLimited"))
    );
    conforms("/api/v1/orders", "post", &over);
    // Setting the position mode is order entry too (ADR 0028); reading it
    // is not.
    let mode = "/api/v1/account/position-mode";
    let over = http(addr, "PUT", mode, Some(&json!({"mode": "hedge"})));
    assert_eq!(
        (over.code, over.body["reason"].as_str()),
        (429, Some("RateLimited"))
    );
    conforms(mode, "put", &over);
    let read = http(addr, "GET", mode, None);
    assert_eq!(
        (read.code, read.body["mode"].as_str()),
        (200, Some("oneWay"))
    );
    assert_eq!(http(addr, "GET", "/api/v1/orders", None).code, 200);
    server.stop();
    venue.end();
}

/// Issues #20, #21, #22 over REST: a post only order that would trade at
/// once and a reduce only order that would increase the position are 422
/// with the venue's reasons (a post only order that does not cross
/// rests); a mass cancel takes the REST session's orders, by side, then
/// its triggers, and answers the counts; a bad filter is 400.
#[test]
#[allow(clippy::too_many_lines)] // one live scenario
fn post_only_reduce_only_and_mass_cancel_over_rest() {
    let venue = Venue::start();
    let server = venue.server(on());
    let addr = server.addr();

    // Post only: resting is fine; one that would trade is rejected,
    // nothing trades.
    let mut rests = new_order(1, "limit", Some("1"), None, 1);
    rests["postOnly"] = json!(true);
    let a = http(addr, "POST", "/api/v1/orders", Some(&rests));
    assert_eq!(
        (a.code, a.body["status"].as_str()),
        (200, Some("new")),
        "{a:?}"
    );
    // A post only market order reaches the asks, so it is rejected once
    // there is one (before, the collar finds no price: NoOppositePrice).
    let mut r = None;
    for cl in 10..200 {
        let mut crosses = new_order(cl, "market", None, None, 1);
        crosses["postOnly"] = json!(true);
        let a = http(addr, "POST", "/api/v1/orders", Some(&crosses));
        if a.body["reason"] == "PostOnlyWouldCross" {
            r = Some(a);
            break;
        }
        assert_eq!(
            (a.code, a.body["reason"].as_str()),
            (422, Some("NoOppositePrice")),
            "{a:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = r.expect("a post only order rejected PostOnlyWouldCross");
    assert_eq!(
        (r.code, r.body["outcome"].as_str()),
        (422, Some("rejected")),
        "{r:?}"
    );
    assert_eq!(types(&r), ["orderRejected"]);
    conforms("/api/v1/orders", "post", &r);

    // ADR 0031: an iceberg order rests and its owner reads what it shows;
    // one that shows nothing is refused by the edge, one that shows less
    // than a hundredth of itself by the venue.
    let mut iceberg = new_order(300, "limit", Some("1"), None, 100);
    iceberg["displayQty"] = json!("1");
    let a = http(addr, "POST", "/api/v1/orders", Some(&iceberg));
    assert_eq!(
        (a.code, a.body["reports"][0]["displayQty"].as_str()),
        (200, Some("1")),
        "{a:?}"
    );
    conforms("/api/v1/orders", "post", &a);
    let open = http(addr, "GET", "/api/v1/orders", None);
    let shows: Vec<_> = open.body["orders"]
        .as_array()
        .expect("orders")
        .iter()
        .filter_map(|o| o["displayQty"].as_str())
        .collect();
    assert_eq!(shows, ["1"], "{open:?}");
    conforms("/api/v1/orders", "get", &open);
    for (cl, qty, display, code) in [(301, 100, "0", 400), (302, 101, "1", 422)] {
        let mut bad = new_order(cl, "limit", Some("1"), None, qty);
        bad["displayQty"] = json!(display);
        let a = http(addr, "POST", "/api/v1/orders", Some(&bad));
        assert_eq!(
            (a.code, a.body["reason"].as_str()),
            (code, Some("InvalidDisplayQty")),
            "{a:?}"
        );
        conforms("/api/v1/orders", "post", &a);
    }

    // Reduce only with no position on the perpetual: any order would
    // increase it.
    let mut reduce = new_order(3, "limit", Some("1"), None, 1);
    reduce["instrument"] = json!(PERP_ID.0);
    reduce["reduceOnly"] = json!(true);
    let r = http(addr, "POST", "/api/v1/orders", Some(&reduce));
    assert_eq!(
        (r.code, r.body["reason"].as_str()),
        (422, Some("ReduceOnlyWouldIncrease")),
        "{r:?}"
    );
    assert_eq!(types(&r), ["orderRejected"]);
    conforms("/api/v1/orders", "post", &r);

    // One more resting buy and a resting trigger.
    let a = http(
        addr,
        "POST",
        "/api/v1/orders",
        Some(&new_order(4, "limit", Some("1"), None, 1)),
    );
    assert_eq!(a.code, 200, "{a:?}");
    let t = http(
        addr,
        "POST",
        "/api/v1/triggers",
        Some(&json!({
            "clOrdId": "5", "instrument": SPOT_ID.0, "side": "buy", "qty": "1",
            "source": "last", "op": "atOrAbove", "level": "1000000000",
            "ordType": "limit", "price": "1"
        })),
    );
    assert_eq!(t.code, 200, "{t:?}");

    // A bad filter: the edge's Unsupported, or the query's.
    let bad = http(addr, "DELETE", "/api/v1/orders?side=up", None);
    assert_eq!(
        (bad.code, bad.body["reason"].as_str()),
        (400, Some("Unsupported")),
        "{bad:?}"
    );
    assert_eq!(types(&bad), ["edgeReject"]);
    assert_eq!(bad.body["param"], "side", "{bad:?}");
    conforms("/api/v1/orders", "delete", &bad);
    // QA P20: a repeated filter cancels nothing.
    let bad = http(addr, "DELETE", "/api/v1/orders?side=buy&side=sell", None);
    assert_eq!(
        (bad.code, bad.body["param"].as_str()),
        (400, Some("side")),
        "{bad:?}"
    );
    conforms("/api/v1/orders", "delete", &bad);
    let bad = http(addr, "DELETE", "/api/v1/orders?expiry=1", None);
    assert_eq!(
        (
            bad.code,
            bad.body["reason"].as_str(),
            bad.body["param"].as_str()
        ),
        (400, Some("Unsupported"), Some("expiry")),
        "{bad:?}"
    );
    conforms("/api/v1/orders", "delete", &bad);

    // An instrument the run does not list (QA N27): 422
    // `UnknownInstrument`, as a new order on it, and nothing cancelled.
    let m = http(addr, "DELETE", "/api/v1/orders?instrument=9999", None);
    assert_eq!(
        (
            m.code,
            m.body["outcome"].as_str(),
            m.body["reason"].as_str()
        ),
        (422, Some("rejected"), Some("UnknownInstrument")),
        "{m:?}"
    );
    assert_eq!(types(&m), ["massCancelRejected"]);
    assert_eq!(m.body["reports"][0]["reason"], "UnknownInstrument", "{m:?}");
    conforms("/api/v1/orders", "delete", &m);

    // The sells: none. The buys: the three orders, not the trigger.
    let m = http(addr, "DELETE", "/api/v1/orders?side=sell", None);
    assert_eq!(
        (
            m.code,
            m.body["orders"].as_u64(),
            m.body["triggersCancelled"].as_u64()
        ),
        (200, Some(0), Some(0)),
        "{m:?}"
    );
    assert_eq!(types(&m), ["massCancelReport"]);
    conforms("/api/v1/orders", "delete", &m);
    let m = http(
        addr,
        "DELETE",
        &format!("/api/v1/orders?instrument={}&side=buy", SPOT_ID.0),
        None,
    );
    assert_eq!(
        (
            m.code,
            m.body["outcome"].as_str(),
            m.body["orders"].as_u64()
        ),
        (200, Some("accepted"), Some(3)),
        "{m:?}"
    );
    assert_eq!(
        types(&m),
        ["orderDone", "orderDone", "orderDone", "massCancelReport"]
    );
    assert!(
        m.body["reports"]
            .as_array()
            .expect("reports")
            .iter()
            .filter(|f| f["type"] == "orderDone")
            .all(|f| f["cancelReason"] == "massCancel"),
        "{m:?}"
    );
    conforms("/api/v1/orders", "delete", &m);
    // With triggers: the trigger.
    let m = http(addr, "DELETE", "/api/v1/orders?triggers=true", None);
    assert_eq!(
        (
            m.code,
            m.body["orders"].as_u64(),
            m.body["triggersCancelled"].as_u64()
        ),
        (200, Some(0), Some(1)),
        "{m:?}"
    );
    let left = http(addr, "GET", "/api/v1/triggers", None);
    assert_eq!(left.code, 200, "{left:?}");
    server.stop();
    venue.end();
}
