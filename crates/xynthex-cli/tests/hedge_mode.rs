//! ADR 0028, steps 2 and 3: hedge mode over REST, the WebSocket, FIX and
//! SBE, through `serve` itself. An account sets the mode over REST and hears it on each
//! of its WebSocket connections, opens both legs of the perpetual (one over
//! REST, one over WS), is refused what the mode does not allow, rests an
//! order and a trigger on a leg, closes one leg and part of the other, and
//! ends the run. The next run starts in hedge mode with the leg it held;
//! the one after it, with nothing held, is in hedge mode still, and goes
//! back to one way once no order and no trigger is open. In a run of its
//! own an account with both legs open falls below its maintenance margin
//! and is liquidated on the larger one. In another it trades both legs over
//! FIX and SBE, in one way mode and in hedge mode. Every run's files replay to its
//! hashes, the mode changes included.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Speed, SystemWall};
use xynthex_gateway::diag::Protocol;
use xynthex_history::Settings;
use xynthex_scenarios::rfull::{RFullConfig, initial_listing};
use xynthex_scenarios::run_files::{fingerprint_input, replay_any};
use xynthex_scenarios::serve::{
    ACCOUNTS_FILE, CARRY_FILE, Continuity, Control, GatewayConfig, HistoryConfig, ServeConfig,
    continue_from_carry, restore_account_carry, restore_accounts, serve_with,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};

const ACCOUNT: AccountId = AccountId(100);
const TOKEN: &str = "hedge-100-token";
const PERP: &str = "XYZ-PERP";
const SPOT: &str = "XYZ-USDC";
const MODE: &str = "/api/v1/account/position-mode";
const ORDERS: &str = "/api/v1/orders";
const TRIGGERS: &str = "/api/v1/triggers";

/// Bounds a wait so a hang fails; nothing is decided by it.
const BOUND: Duration = Duration::from_secs(180);

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("hedge-mode-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(runs: &Path, name: &str, resume: bool) -> ServeConfig {
    // Long enough for the test: the run ends by the test's stop.
    let mut scenario = RFullConfig::seconds(7, 3_600);
    scenario.options_mms = 1;
    scenario.extra_feeds = 0;
    scenario.latency_agents = 0;
    scenario.noise_traders = 1;
    scenario.arbitrageur = false;
    scenario.strikes.count = 2;
    scenario.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    scenario.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    ServeConfig {
        scenario,
        run_dir: runs.join(name),
        speed: Speed::new(Decimal::ONE).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(ACCOUNT, TOKEN.as_bytes().to_vec())],
            tokens: vec![(ACCOUNT, TOKEN.to_owned())],
            stop_grace: Duration::from_secs(600),
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            ..GatewayConfig::default()
        },
        continuity: Continuity {
            resume,
            carry: Some(runs.join(CARRY_FILE)),
            preset: "seconds".to_owned(),
            accounts: Some(runs.join(ACCOUNTS_FILE)),
            ..Continuity::default()
        },
        history: Some(HistoryConfig {
            settings: Settings::at(runs.join("history.db")),
            feed: 1,
        }),
        previous_run: None,
    }
}

/// The next run's configuration, continued as the CLI does it.
fn continued(runs: &Path, name: &str) -> ServeConfig {
    let mut cfg = config(runs, name, true);
    let (_, warnings) = continue_from_carry(&mut cfg);
    assert!(warnings.is_empty(), "{warnings:?}");
    let _ = restore_accounts(&mut cfg);
    let warnings = restore_account_carry(&mut cfg);
    assert_eq!(cfg.scenario.hedged, vec![ACCOUNT], "{warnings:?}");
    cfg
}

fn id_of(cfg: &ServeConfig, symbol: &str) -> u32 {
    initial_listing(&cfg.scenario)
        .iter()
        .find(|(s, _)| s.spec().symbol == symbol)
        .map(|(s, _)| s.spec().id.0)
        .unwrap_or_else(|| panic!("{symbol} is listed"))
}

/// One HTTP/1.1 request: the status and the JSON body, which conforms to
/// the `OpenAPI` document at `route`.
fn http(addr: SocketAddr, method: &str, route: &str, path: &str, body: &Value) -> (u16, Value) {
    static DOC: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(BOUND)).expect("timeout");
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let body = serde_json::from_str(body).unwrap_or(Value::Null);
    let doc =
        DOC.get_or_init(|| serde_json::to_value(xynthex_ws::openapi::document()).expect("doc"));
    xynthex_ws::openapi::check_answer(doc, route, &method.to_lowercase(), code, &body)
        .unwrap_or_else(|e| panic!("{method} {path}: {e}\n{code} {body}"));
    (code, body)
}

/// A request from the async part: on a blocking thread, the WS readers
/// keep reading meanwhile.
async fn rest(
    addr: SocketAddr,
    method: &'static str,
    route: &'static str,
    path: impl Into<String>,
    body: Value,
) -> (u16, Value) {
    let path = path.into();
    tokio::task::spawn_blocking(move || http(addr, method, route, &path, &body))
        .await
        .expect("request")
}

async fn set_mode(addr: SocketAddr, mode: &str) -> (u16, Value) {
    rest(addr, "PUT", MODE, MODE, json!({ "mode": mode })).await
}

/// The account's position rows, once `want` holds for them: they follow the
/// orders by the next released view.
async fn rows(addr: SocketAddr, want: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    const PATH: &str = "/api/v1/positions";
    let deadline = Instant::now() + BOUND;
    loop {
        let (code, body) = rest(addr, "GET", PATH, PATH, Value::Null).await;
        assert!(code == 200 || code == 503, "{code} {body}");
        if let Some(rows) = body["positions"].as_array().filter(|r| want(r)) {
            return rows.clone();
        }
        assert!(Instant::now() < deadline, "no such positions: {body}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The ids and lots of rows.
fn held(rows: &[Value]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|r| {
            (
                r["positionId"].as_str().expect("id"),
                r["lots"].as_str().expect("lots"),
            )
        })
        .collect()
}

/// A market order that trades in full, sent again while the makers do not
/// quote yet; `cl` is the next client id.
async fn trade(addr: SocketAddr, cl: &mut u64, order: Value) -> Value {
    let deadline = Instant::now() + BOUND;
    loop {
        *cl += 1;
        let mut body = order.clone();
        body["clOrdId"] = json!(cl.to_string());
        body["ordType"] = json!("market");
        let (code, answer) = rest(addr, "POST", ORDERS, ORDERS, body).await;
        if code == 200 {
            assert_eq!(answer["cumQty"], order["qty"], "{answer}");
            return answer;
        }
        assert!(
            code == 422 && answer["reason"] == "NoOppositePrice",
            "{code} {answer}"
        );
        assert!(Instant::now() < deadline, "no fill in time");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The order frames of a WS connection, read by a task of their own.
struct Ws {
    tx: futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        Message,
    >,
    rx: tokio::sync::mpsc::UnboundedReceiver<Value>,
    /// The frames read so far.
    seen: Vec<Value>,
}

impl Ws {
    /// A connection subscribed to the account, and its snapshot.
    async fn connect(addr: SocketAddr) -> (Self, Value) {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        let (tx, mut read) = ws.split();
        let (out, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(m)) = read.next().await {
                if let Message::Text(t) = m {
                    let v: Value = serde_json::from_str(&t).expect("JSON");
                    if out.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        let mut me = Self {
            tx,
            rx,
            seen: Vec::new(),
        };
        me.send(json!({"type": "hello", "protocol": 1, "token": TOKEN}))
            .await;
        me.until(|v| v["type"] == "welcome").await;
        me.send(json!({"type": "subscribe", "id": 7, "scope": "account"}))
            .await;
        let snapshot = me.until(|v| v["type"] == "accountSnapshot").await;
        (me, snapshot)
    }

    async fn send(&mut self, frame: Value) {
        self.tx
            .send(Message::text(frame.to_string()))
            .await
            .expect("send");
    }

    /// The next frame for which `want` holds.
    async fn until(&mut self, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let v = tokio::time::timeout(BOUND, self.rx.recv())
                .await
                .expect("a frame in time")
                .expect("the connection is open");
            self.seen.push(v.clone());
            if want(&v) {
                return v;
            }
        }
    }

    /// The next frame of type `ty`.
    async fn next(&mut self, ty: &str) -> Value {
        self.until(|v| v["type"] == ty).await
    }

    /// How many mode changes it has heard.
    fn modes(&self) -> usize {
        self.seen
            .iter()
            .filter(|v| v["type"] == "positionModeChanged")
            .count()
    }
}

/// One run of `cfg`: `probe` gets the WS address once the run is up and
/// the run is stopped once it returns, with what `probe` returned. The
/// run's files replay to its hashes.
fn run<T, F>(cfg: &ServeConfig, probe: impl FnOnce(SocketAddr) -> F + Send + 'static) -> T
where
    T: Send + 'static,
    F: Future<Output = T>,
{
    operated(cfg, |addr, _| probe(addr))
}

/// The address `of` listens on.
fn at(bound: &[(Protocol, SocketAddr)], of: Protocol) -> SocketAddr {
    bound
        .iter()
        .find(|(p, _)| *p == of)
        .map(|(_, a)| *a)
        .expect("a listener")
}

/// [`run`], whose `probe` gets the operator's controls too.
fn operated<T, F>(
    cfg: &ServeConfig,
    probe: impl FnOnce(SocketAddr, Sender<Control>) -> F + Send + 'static,
) -> T
where
    T: Send + 'static,
    F: Future<Output = T>,
{
    bound_to(cfg, |bound, stop| probe(at(&bound, Protocol::Ws), stop))
}

/// [`operated`], whose `probe` gets every listener's address.
fn bound_to<T, F>(
    cfg: &ServeConfig,
    probe: impl FnOnce(Vec<(Protocol, SocketAddr)>, Sender<Control>) -> F + Send + 'static,
) -> T
where
    T: Send + 'static,
    F: Future<Output = T>,
{
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let stop: Sender<Control> = tx.clone();
    let prober = std::thread::spawn(move || {
        let bound = ready_rx.recv_timeout(BOUND).expect("ready");
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(probe(bound, stop.clone()))
        }));
        stop.send(Control::Stop).expect("stop");
        out
    });
    let served = serve_with(
        cfg,
        SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).expect("ready");
        },
    );
    drop(tx);
    let out = match prober.join().expect("prober") {
        Ok(out) => out,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    served.expect("served");
    replay_any(&cfg.run_dir, &fingerprint_input(), false).expect("the run replays");
    out
}

/// The first run (module docs); returns the long leg's row at its end.
#[allow(clippy::too_many_lines)] // one live scenario
async fn first_run(addr: SocketAddr, perp: u32, spot: u32) -> Value {
    let (long, short) = (format!("{perp}:long"), format!("{perp}:short"));
    let mut cl = 0;

    // One way: an order that names a leg is refused, and nothing shows one.
    let (code, body) = rest(addr, "GET", MODE, MODE, Value::Null).await;
    assert_eq!((code, body), (200, json!({"mode": "oneWay"})));
    let (mut a, snapshot) = Ws::connect(addr).await;
    assert_eq!(snapshot["positionMode"], "oneWay", "{snapshot}");
    a.send(json!({"type": "openSession", "id": 1, "cod": "off"}))
        .await;
    let session = a.next("sessionInfo").await["session"].clone();
    let (mut b, _) = Ws::connect(addr).await;
    let named = json!({
        "clOrdId": "900", "instrument": perp, "side": "buy", "qty": "1",
        "ordType": "limit", "price": "1", "positionSide": "long",
    });
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, named.clone()).await;
    assert_eq!(
        (code, &body["reason"]),
        (422, &json!("PositionSide")),
        "{body}"
    );
    assert_eq!(body["reports"][0]["positionSide"], "long", "{body}");

    // The mode over REST: every connection hears it once.
    let (code, body) = set_mode(addr, "both").await;
    assert_eq!((code, &body["param"]), (400, &json!("mode")), "{body}");
    let (code, body) = set_mode(addr, "HEDGE").await;
    assert_eq!((code, body), (200, json!({"mode": "hedge"})));
    for ws in [&mut a, &mut b] {
        let told = ws.next("positionModeChanged").await;
        assert_eq!(told["mode"], "hedge", "{told}");
        assert_ne!(told["reqSession"], session, "the REST session's: {told}");
    }
    // Setting it again is an answer too.
    a.send(json!({"type": "setPositionMode", "reqId": "5", "mode": "hedge"}))
        .await;
    let told = a.next("positionModeChanged").await;
    assert_eq!(
        (&told["reqRef"], &told["reqSession"], &told["mode"]),
        (&json!("5"), &session, &json!("hedge")),
        "{told}"
    );
    b.next("positionModeChanged").await;
    a.send(json!({"type": "setPositionMode", "reqId": "6", "mode": "both"}))
        .await;
    let refused = a.next("edgeReject").await;
    assert_eq!(
        (
            &refused["refTemplate"],
            &refused["reqRef"],
            &refused["reason"]
        ),
        (
            &json!("setPositionMode"),
            &json!("6"),
            &json!("Unsupported")
        ),
        "{refused}"
    );
    let (_, body) = rest(
        addr,
        "GET",
        "/api/v1/account",
        "/api/v1/account",
        Value::Null,
    )
    .await;
    assert_eq!(body["positionMode"], "hedge", "{body}");

    // Hedge mode: no leg, a leg on the spot book, and a name that is none.
    let mut bare = named.clone();
    bare["clOrdId"] = json!("901");
    bare.as_object_mut().expect("object").remove("positionSide");
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, bare).await;
    assert_eq!(
        (code, &body["reason"]),
        (422, &json!("PositionSide")),
        "{body}"
    );
    assert!(body["reports"][0].get("positionSide").is_none(), "{body}");
    let mut on_spot = named.clone();
    (on_spot["clOrdId"], on_spot["instrument"]) = (json!("902"), json!(spot));
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, on_spot).await;
    assert_eq!(
        (code, &body["reason"]),
        (422, &json!("PositionSide")),
        "{body}"
    );
    let mut none = named.clone();
    (none["clOrdId"], none["positionSide"]) = (json!("903"), json!("both"));
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, none).await;
    assert_eq!(
        (code, &body["reason"], &body["param"], &body["detail"]),
        (
            400,
            &json!("Unsupported"),
            &json!("positionSide"),
            &json!("long or short")
        ),
        "{body}"
    );
    let ws_order = |req: &str, cl: &str, side: &str, qty: &str, leg: Option<&str>| {
        let mut o = json!({
            "type": "newOrder", "reqId": req, "clOrdId": cl, "instrument": perp,
            "side": side, "qty": qty, "ordType": "market", "price": "0", "tif": "gtc",
        });
        if let Some(leg) = leg {
            o["positionSide"] = json!(leg);
        }
        o
    };
    a.send(ws_order("10", "10", "sell", "3", None)).await;
    let r = a.next("orderRejected").await;
    assert_eq!(r["reason"], "PositionSide", "{r}");
    a.send(ws_order("11", "11", "sell", "3", Some("x"))).await;
    let r = a.next("edgeReject").await;
    assert_eq!(r["reason"], "Unsupported", "{r}");

    // Both legs: 5 long over REST, 3 short over WS.
    let fill = trade(
        addr,
        &mut cl,
        json!({"instrument": perp, "side": "buy", "qty": "5", "positionSide": "long"}),
    )
    .await;
    for report in fill["reports"].as_array().expect("reports") {
        assert_eq!(report["positionSide"], "long", "{report}");
    }
    let p = a
        .until(|v| v["type"] == "position" && v["lots"] == "5")
        .await;
    assert_eq!(
        (&p["positionId"], &p["positionSide"]),
        (&json!(long), &json!("long")),
        "{p}"
    );
    a.send(ws_order("12", "12", "sell", "3", Some("short")))
        .await;
    let done = a.next("orderDone").await;
    assert_eq!(
        (&done["positionSide"], &done["cumQty"]),
        (&json!("short"), &json!("3")),
        "{done}"
    );
    let p = b
        .until(|v| v["type"] == "position" && v["lots"] == "-3")
        .await;
    assert_eq!(p["positionId"], json!(short), "{p}");

    // A row a leg, the margin on the side of the net.
    let both = rows(addr, |r| r.len() == 2).await;
    assert_eq!(held(&both), [(long.as_str(), "5"), (short.as_str(), "-3")]);
    assert_eq!(
        (&both[0]["positionSide"], &both[1]["positionSide"]),
        (&json!("long"), &json!("short"))
    );
    assert_ne!(both[0]["im"], "0", "{both:?}");
    assert_eq!(
        (&both[1]["im"], &both[1]["mm"]),
        (&json!("0"), &json!("0")),
        "{both:?}"
    );
    let held_view = b
        .until(|v| {
            v["type"] == "collateral" && v["positions"].as_array().is_some_and(|p| p.len() == 2)
        })
        .await;
    assert_eq!(held_view["positions"][1]["positionId"], json!(short));
    assert_eq!(
        held_view["margins"].as_array().map(Vec::len),
        Some(1),
        "margin is the net position's: {held_view}"
    );
    let (_, page) = rest(
        addr,
        "GET",
        "/api/v1/positions",
        "/api/v1/positions?limit=1",
        Value::Null,
    )
    .await;
    assert_eq!(page["next"], json!(long), "{page}");
    let next = format!("/api/v1/positions?limit=1&cursor={long}");
    let (_, page) = rest(addr, "GET", "/api/v1/positions", next, Value::Null).await;
    assert_eq!(page["positions"][0]["positionId"], json!(short), "{page}");
    assert_eq!(page["next"], Value::Null, "{page}");
    let ids = format!("/api/v1/positions?ids={short},{perp}");
    let (_, page) = rest(addr, "GET", "/api/v1/positions", ids, Value::Null).await;
    assert_eq!(page["positions"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["missing"], json!([perp.to_string()]), "{page}");

    // A resting order and a trigger on a leg.
    let mut resting = named.clone();
    resting["clOrdId"] = json!("910");
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, resting).await;
    assert_eq!(code, 200, "{body}");
    let (_, body) = rest(addr, "GET", ORDERS, ORDERS, Value::Null).await;
    assert_eq!(body["orders"][0]["positionSide"], "long", "{body}");
    let stop = json!({
        "clOrdId": "920", "instrument": perp, "side": "sell", "qty": "1",
        "source": "mark", "op": "atOrBelow", "level": "1", "ordType": "market",
        "reduceOnly": true, "positionSide": "long",
    });
    let (code, body) = rest(addr, "POST", TRIGGERS, TRIGGERS, stop.clone()).await;
    assert_eq!(code, 200, "{body}");
    let (_, body) = rest(addr, "GET", TRIGGERS, TRIGGERS, Value::Null).await;
    assert_eq!(body["triggers"][0]["positionSide"], "long", "{body}");
    let mut bare = stop.clone();
    bare["clOrdId"] = json!("921");
    bare.as_object_mut().expect("object").remove("positionSide");
    let (code, body) = rest(addr, "POST", TRIGGERS, TRIGGERS, bare).await;
    assert_eq!(
        (code, &body["reason"]),
        (422, &json!("PositionSide")),
        "{body}"
    );
    a.send(json!({
        "type": "placeTrigger", "reqId": "13", "clOrdId": "13", "instrument": perp,
        "side": "sell", "qty": "1", "source": "mark", "op": "atOrBelow", "level": "1",
        "ordType": "market", "price": "0", "tif": "", "reduceOnly": true, "oco": "0",
    }))
    .await;
    let r = a.next("triggerRejected").await;
    assert_eq!(r["reason"], "positionSide", "{r}");
    // A new connection's snapshot shows all of it.
    let (_c, snapshot) = Ws::connect(addr).await;
    assert_eq!(snapshot["positionMode"], "hedge", "{snapshot}");
    assert_eq!(snapshot["orders"][0]["positionSide"], "long", "{snapshot}");
    assert_eq!(
        snapshot["triggers"][0]["positionSide"], "long",
        "{snapshot}"
    );
    assert_eq!(
        snapshot["positions"],
        json!([
            {"positionId": long, "instrument": perp, "positionSide": "long", "lots": "5"},
            {"positionId": short, "instrument": perp, "positionSide": "short", "lots": "-3"},
        ])
    );

    // The mode cannot change now: over WS and REST.
    a.send(json!({"type": "setPositionMode", "reqId": "14", "mode": "oneWay"}))
        .await;
    let r = a.next("positionModeRejected").await;
    assert_eq!(
        (&r["reqRef"], &r["reason"]),
        (&json!("14"), &json!("OpenPosition")),
        "{r}"
    );
    let (code, body) = set_mode(addr, "oneWay").await;
    assert_eq!((code, body), (409, json!({"reason": "OpenPosition"})));

    // The mass cancel takes the order and the trigger of the leg.
    let all = format!("{ORDERS}?triggers=true");
    let (code, body) = rest(addr, "DELETE", ORDERS, all, Value::Null).await;
    assert_eq!(
        (code, &body["orders"], &body["triggersCancelled"]),
        (200, &json!(1), &json!(1)),
        "{body}"
    );

    // Reduce only: a close within the leg, never more than it holds.
    let over = json!({
        "clOrdId": "930", "instrument": perp, "side": "sell", "qty": "6",
        "ordType": "market", "reduceOnly": true, "positionSide": "long",
    });
    let (code, body) = rest(addr, "POST", ORDERS, ORDERS, over).await;
    assert_eq!(
        (code, &body["reason"]),
        (422, &json!("ReduceOnlyWouldIncrease")),
        "{body}"
    );
    trade(
        addr,
        &mut cl,
        json!({
            "instrument": perp, "side": "sell", "qty": "1", "reduceOnly": true,
            "positionSide": "long",
        }),
    )
    .await;
    // The short leg closes: its row is cleared.
    trade(
        addr,
        &mut cl,
        json!({"instrument": perp, "side": "buy", "qty": "3", "positionSide": "short"}),
    )
    .await;
    let p = b
        .until(|v| v["type"] == "position" && v["positionSide"] == "short")
        .await;
    assert_eq!((&p["lots"], &p["positionId"]), (&json!("0"), &json!(short)));
    let left = rows(addr, |r| held(r) == [(long.as_str(), "4")]).await;
    let one = format!("/api/v1/positions/{short}");
    let route = "/api/v1/positions/{positionId}";
    let (code, _) = rest(addr, "GET", route, one, Value::Null).await;
    assert_eq!(code, 404);
    let one = format!("/api/v1/positions/{long}");
    let (code, body) = rest(addr, "GET", route, one, Value::Null).await;
    assert_eq!((code, &body["position"]["lots"]), (200, &json!("4")));

    // Each connection heard the two mode changes, once each.
    assert_eq!((a.modes(), b.modes()), (2, 2));
    left[0].clone()
}

#[test]
fn hedge_mode_over_rest_and_ws_and_across_runs() {
    let runs = runs_dir("live");
    let first = config(&runs, "n", false);
    let (perp, spot) = (id_of(&first, PERP), id_of(&first, SPOT));
    let long = run(&first, move |addr| first_run(addr, perp, spot));

    // The next run holds the leg, in hedge mode, and closes it.
    let second = continued(&runs, "n1");
    let perp = id_of(&second, PERP);
    let (mode, carried, past) = run(&second, move |addr| async move {
        let (_, mode) = rest(addr, "GET", MODE, MODE, Value::Null).await;
        let carried = rows(addr, |r| !r.is_empty()).await;
        let (_, runs) = rest(addr, "GET", "/api/v1/runs", "/api/v1/runs", Value::Null).await;
        let past = format!(
            "/api/v1/fills?runId={}",
            runs["runs"][1]["runId"].as_str().expect("the first run")
        );
        let (_, past) = rest(addr, "GET", "/api/v1/fills", past, Value::Null).await;
        trade(
            addr,
            &mut 0,
            json!({
                "instrument": perp, "side": "sell", "qty": "4", "reduceOnly": true,
                "positionSide": "long",
            }),
        )
        .await;
        rows(addr, <[Value]>::is_empty).await;
        (mode, carried, past)
    });
    assert_eq!(mode, json!({"mode": "hedge"}));
    assert_eq!(held(&carried), [(format!("{perp}:long").as_str(), "4")]);
    for field in ["lots", "basis", "entryPrice", "positionSide"] {
        assert_eq!(carried[0][field], long[field], "{field}: {carried:?}");
    }
    // The first run's fills keep their legs in the history store.
    let past = past["fills"].as_array().expect("fills");
    let on = |leg: &str| past.iter().filter(|f| f["positionSide"] == leg).count();
    assert!(on("long") >= 2 && on("short") >= 2, "{past:?}");
    assert_eq!(on("long") + on("short"), past.len(), "{past:?}");

    // With nothing held the mode is carried too; an order or a trigger
    // keeps it from changing.
    let third = continued(&runs, "n2");
    assert!(third.scenario.carried_legs.is_empty());
    let perp = id_of(&third, PERP);
    run(&third, move |addr| async move {
        let (_, mode) = rest(addr, "GET", MODE, MODE, Value::Null).await;
        assert_eq!(mode, json!({"mode": "hedge"}));
        let order = json!({
            "clOrdId": "1", "instrument": perp, "side": "buy", "qty": "1",
            "ordType": "limit", "price": "1", "positionSide": "long",
        });
        let (code, body) = rest(addr, "POST", ORDERS, ORDERS, order).await;
        assert_eq!(code, 200, "{body}");
        let (code, body) = set_mode(addr, "oneWay").await;
        assert_eq!((code, body), (409, json!({"reason": "LiveOrder"})));
        let (code, body) = rest(addr, "DELETE", ORDERS, ORDERS, Value::Null).await;
        assert_eq!((code, &body["orders"]), (200, &json!(1)), "{body}");
        let trigger = json!({
            "clOrdId": "2", "instrument": perp, "side": "buy", "qty": "1",
            "source": "mark", "op": "atOrBelow", "level": "1", "ordType": "market",
            "positionSide": "long",
        });
        let (code, body) = rest(addr, "POST", TRIGGERS, TRIGGERS, trigger).await;
        assert_eq!(code, 200, "{body}");
        let (code, body) = set_mode(addr, "oneWay").await;
        assert_eq!((code, body), (409, json!({"reason": "OpenTrigger"})));
        let all = format!("{ORDERS}?triggers=true");
        let (code, body) = rest(addr, "DELETE", ORDERS, all, Value::Null).await;
        assert_eq!(
            (code, &body["triggersCancelled"]),
            (200, &json!(1)),
            "{body}"
        );
        let (code, body) = set_mode(addr, "oneWay").await;
        assert_eq!((code, body), (200, json!({"mode": "oneWay"})));
        let fill = trade(
            addr,
            &mut 2,
            json!({"instrument": perp, "side": "buy", "qty": "1"}),
        )
        .await;
        for report in fill["reports"].as_array().expect("reports") {
            assert!(report.get("positionSide").is_none(), "{report}");
        }
        let one = rows(addr, |r| !r.is_empty()).await;
        assert_eq!(held(&one), [(perp.to_string().as_str(), "1")]);
        assert!(one[0].get("positionSide").is_none(), "{one:?}");
    });
    let _ = std::fs::remove_dir_all(&runs);
}

/// ADR 0028: a hedged account with a long of 8 and a short of 2 whose
/// equity falls to half its maintenance margin (the operator withdraws the
/// rest) is liquidated over the wire: `liquidationStatus`, fills that name
/// no leg and are the venue's, and `position` updates of the long leg only.
/// The short leg is untouched, on the WebSocket and over REST. A connection
/// with the account view alone is told each `liquidationStatus` too, and the
/// one with a session and the view hears it once (QA P74).
#[test]
fn a_liquidation_of_a_hedged_account_is_told_by_its_larger_leg() {
    let runs = runs_dir("liquidation");
    let mut cfg = config(&runs, "n", false);
    cfg.scenario = cfg.scenario.with_live_liquidation();
    let perp = id_of(&cfg, PERP);
    operated(&cfg, move |addr, operator| async move {
        let (long, short) = (format!("{perp}:long"), format!("{perp}:short"));
        let (code, _) = set_mode(addr, "hedge").await;
        assert_eq!(code, 200);
        let mut cl = 0;
        for (side, qty, leg) in [("buy", "8", "long"), ("sell", "2", "short")] {
            trade(
                addr,
                &mut cl,
                json!({"instrument": perp, "side": side, "qty": qty, "positionSide": leg}),
            )
            .await;
        }
        rows(addr, |r| {
            held(r) == [(long.as_str(), "8"), (short.as_str(), "-2")]
        })
        .await;
        let (mut viewer, _) = Ws::connect(addr).await;
        let (mut ws, _) = Ws::connect(addr).await;
        ws.send(json!({"type": "openSession", "id": 1, "cod": "off"}))
            .await;
        ws.next("sessionInfo").await;
        let view = ws
            .until(|v| {
                v["type"] == "collateral" && v["positions"].as_array().is_some_and(|p| p.len() == 2)
            })
            .await;
        let quanta = |v: &Value| v.as_str().expect("quanta").parse::<i128>().expect("quanta");
        let (equity, mm) = (quanta(&view["equity"]), quanta(&view["mm"]));
        assert!(mm > 0 && equity > mm, "{view}");
        operator
            .send(Control::AccountAdjust(xynthex_core::venue::AccountAdjust {
                account: ACCOUNT,
                cash: mm / 2 - equity,
                base: 0,
            }))
            .expect("the run is up");

        let before = ws.seen.len();
        let ended = tokio::time::timeout(
            BOUND,
            ws.until(|v| v["type"] == "liquidationStatus" && v["state"] == "ended"),
        )
        .await;
        let ended = ended.unwrap_or_else(|_| {
            let told: Vec<&Value> = ws.seen[before..]
                .iter()
                .filter(|v| v["type"] != "runStatus" && v["type"] != "heartbeat")
                .take(12)
                .collect();
            panic!("no end in time after {view}: {told:?}")
        });
        assert_eq!(ended["outcome"], "recovered", "{ended}");
        // Its fills: the venue's, on no leg, all sells of the perpetual.
        let fills: Vec<&Value> = ws.seen[before..]
            .iter()
            .filter(|v| v["type"] == "fill")
            .collect();
        assert!(!fills.is_empty(), "{:?}", &ws.seen[before..]);
        let mut sold = 0;
        for f in fills {
            assert_eq!(
                (&f["instrument"], &f["side"], &f["session"]),
                (&json!(perp), &json!("sell"), &json!(0)),
                "{f}"
            );
            assert!(f.get("positionSide").is_none(), "{f}");
            sold += quanta(&f["qty"]);
        }
        assert!((1..=6).contains(&sold), "within the net position: {sold}");
        let left = (8 - sold).to_string();
        // The view's update may follow the reports.
        let shown = |v: &Value| v["type"] == "position" && v["lots"] == left;
        if !ws.seen[before..].iter().any(shown) {
            ws.until(shown).await;
        }
        let moved: Vec<&Value> = ws.seen[before..]
            .iter()
            .filter(|v| v["type"] == "position")
            .collect();
        assert!(
            moved.iter().all(|p| p["positionId"] == json!(long)),
            "{moved:?}"
        );
        assert_eq!(moved.last().expect("the long")["lots"], left, "{moved:?}");
        // The account view alone hears the same statuses, each once on both.
        tokio::time::timeout(
            BOUND,
            viewer.until(|v| v["type"] == "liquidationStatus" && v["acctSeq"] == ended["acctSeq"]),
        )
        .await
        .expect("the viewer's end in time");
        let statuses = |seen: &[Value]| -> Vec<Value> {
            seen.iter()
                .filter(|v| v["type"] == "liquidationStatus")
                .cloned()
                .collect()
        };
        let told = statuses(&viewer.seen);
        assert!(told.len() >= 2, "a start and an end: {told:?}");
        assert_eq!(statuses(&ws.seen), told);
        assert!(
            viewer.seen.iter().all(|v| v["type"] != "fill"),
            "a fill is a report of a session"
        );

        // The same over REST, with the smaller leg as it was.
        let after = rows(addr, |r| held(r).first() == Some(&(long.as_str(), &left))).await;
        assert_eq!(
            held(&after),
            [(long.as_str(), left.as_str()), (short.as_str(), "-2")]
        );
        assert_eq!(after[1]["realised"], "0", "{after:?}");
        let (_, account) = rest(
            addr,
            "GET",
            "/api/v1/account",
            "/api/v1/account",
            Value::Null,
        )
        .await;
        assert_eq!(
            (
                &account["positionMode"],
                &account["positionCount"],
                &account["liquidation"]["state"]
            ),
            (&json!("hedge"), &json!(2), &json!("ended")),
            "{account}"
        );
    });
    let _ = std::fs::remove_dir_all(&runs);
}

/// QA P35: a liquidation sells the account's XYZ first and tells the
/// account so, order, fills and end, as the venue's; the fills, the
/// positions and their count over REST include it.
#[test]
fn the_spot_sale_of_a_liquidation_is_told() {
    const XYZ: i64 = 100_000;
    let runs = runs_dir("spot-sale");
    let mut cfg = config(&runs, "n", false);
    cfg.scenario = cfg.scenario.with_live_liquidation();
    cfg.scenario.external[0].base = BaseQ(XYZ.into());
    let (perp, spot) = (id_of(&cfg, PERP), id_of(&cfg, SPOT));
    operated(&cfg, move |addr, operator| async move {
        let mut cl = 0;
        trade(
            addr,
            &mut cl,
            json!({"instrument": perp, "side": "buy", "qty": "8"}),
        )
        .await;
        let (mut ws, _) = Ws::connect(addr).await;
        ws.send(json!({"type": "openSession", "id": 1, "cod": "off"}))
            .await;
        ws.next("sessionInfo").await;
        let view = ws
            .until(|v| {
                v["type"] == "collateral" && v["positions"].as_array().is_some_and(|p| p.len() == 1)
            })
            .await;
        let quanta = |v: &Value| v.as_str().expect("quanta").parse::<i128>().expect("quanta");
        let (free, mm) = (quanta(&view["collateral"]), quanta(&view["mm"]));
        assert!(mm > 0 && free > mm, "{view}");
        operator
            .send(Control::AccountAdjust(xynthex_core::venue::AccountAdjust {
                account: ACCOUNT,
                cash: mm / 2 - free,
                base: 0,
            }))
            .expect("the run is up");
        let before = ws.seen.len();
        let ended = tokio::time::timeout(
            BOUND,
            ws.until(|v| v["type"] == "liquidationStatus" && v["state"] == "ended"),
        )
        .await
        .expect("an end in time");
        assert_eq!(ended["outcome"], "recovered", "{ended}");
        let told = |ty: &str| -> Vec<&Value> {
            ws.seen[before..]
                .iter()
                .filter(|v| v["type"] == ty)
                .collect()
        };
        // The sale goes first and is reported whole; the plan's orders on
        // the perpetual, when it is not enough, follow it.
        for ty in ["orderAccepted", "fill", "orderDone"] {
            let all = told(ty);
            let first = all.first().unwrap_or_else(|| panic!("no {ty}"));
            assert_eq!(first["instrument"], spot, "{first}");
            for v in all {
                assert_eq!(
                    (&v["side"], &v["session"]),
                    (&json!("sell"), &json!(0)),
                    "{v}"
                );
            }
        }
        let sold = |id: u32| -> i128 {
            told("fill")
                .iter()
                .filter(|f| f["instrument"] == id)
                .map(|f| quanta(&f["qty"]))
                .sum()
        };
        let (xyz, closed) = (sold(spot), sold(perp));
        assert!((1..=i128::from(XYZ)).contains(&xyz), "{xyz}");
        assert!((0..8).contains(&closed), "{closed}");
        let (spot, perp) = (spot.to_string(), perp.to_string());
        let (short, left) = ((-xyz).to_string(), (8 - closed).to_string());
        rows(addr, |r| {
            held(r)
                == [
                    (spot.as_str(), short.as_str()),
                    (perp.as_str(), left.as_str()),
                ]
        })
        .await;
        let get = |route: &'static str| rest(addr, "GET", route, route, Value::Null);
        let (_, account) = get("/api/v1/account").await;
        assert_eq!(account["positionCount"], 2, "{account}");
        let (_, fills) = get("/api/v1/fills").await;
        let venue: i128 = fills["fills"]
            .as_array()
            .expect("fills")
            .iter()
            .filter(|f| f["session"] == 0)
            .map(|f| quanta(&f["qty"]))
            .sum();
        assert_eq!(venue, xyz + closed, "{fills}");
    });
    let _ = std::fs::remove_dir_all(&runs);
}

/// A FIX session and its next `ClOrdID`.
struct Fix {
    client: xynthex_fix_client::Client,
    cl: u64,
}

impl Fix {
    /// Sends a `D` of `fields` with the next `ClOrdID`; its first report
    /// for which the order is acknowledged (when it `rests`) or over.
    async fn order(&mut self, rests: bool, fields: &[(u32, &str)]) -> xynthex_fix_client::Msg {
        self.cl += 1;
        let cl = self.cl.to_string();
        let mut body = vec![
            (11, cl.clone()),
            (22, "8".to_owned()),
            (60, "20270104-09:00:00".to_owned()),
        ];
        body.extend(fields.iter().map(|(t, v)| (*t, (*v).to_owned())));
        self.client.send("D", &body).await.expect("send");
        self.answer(&cl, rests).await
    }

    async fn answer(&mut self, cl: &str, rests: bool) -> xynthex_fix_client::Msg {
        let done = |m: &xynthex_fix_client::Msg| {
            m.get(11) == Some(cl)
                && (matches!(m.get(39), Some("2" | "4" | "8")) || (rests && m.get(39) == Some("0")))
        };
        tokio::time::timeout(BOUND, self.client.until("an order's answer", done))
            .await
            .expect("an answer in time")
            .expect("the session is open")
    }

    /// A market order that trades in full, sent again while the makers do
    /// not quote; every report on it carries `effect` in `77`.
    async fn trade(&mut self, perp: &str, side: &str, qty: &str, effect: Option<&str>) {
        let deadline = Instant::now() + BOUND;
        let mut order = vec![(48, perp), (54, side), (38, qty), (40, "1")];
        order.extend(effect.map(|e| (77, e)));
        loop {
            let end = self.order(false, &order).await;
            if end.get(39) == Some("2") {
                assert_eq!(end.get(14), Some(qty), "{end:?}");
                break;
            }
            assert_eq!(end.get(58), Some("NoOppositePrice"), "{end:?}");
            assert!(Instant::now() < deadline, "no fill in time");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let cl = self.cl.to_string();
        let mine = |m: &&xynthex_fix_client::Msg| m.get(11) == Some(&cl);
        let reports: Vec<_> = self.client.received.iter().filter(mine).collect();
        assert!(reports.len() >= 2, "{reports:?}");
        for m in reports {
            assert_eq!(m.get(77), effect, "{m:?}");
        }
    }
}

/// The refusal of a FIX order: `OrdRejReason (103)`, `Text (58)` and
/// `PositionEffect (77)`.
fn refusal(m: &xynthex_fix_client::Msg) -> (&str, &str, Option<&str>) {
    assert_eq!((m.msg_type(), m.get(150)), ("8", Some("8")), "{m:?}");
    (m.get(103).expect("103"), m.get(58).expect("58"), m.get(77))
}

/// An SBE session and its next `clOrdId`.
struct Sbe {
    client: xynthex_sbe_client::Client,
    cl: u64,
}

/// One `NewOrder` of template 101: a GTC limit at `price`, or a market
/// order.
#[derive(Clone, Copy)]
struct SbeOrder {
    instrument: u32,
    side: u8,
    qty: u64,
    price: Option<u64>,
    exec_inst: u8,
    /// The schema version its header states.
    version: u16,
}

impl Sbe {
    /// Sends `o` and waits for its end, or its acknowledgement if it is a
    /// limit; the message that is it.
    async fn order(&mut self, o: SbeOrder) -> xynthex_sbe_client::Msg {
        use xynthex_sbe::codec;
        self.cl += 1;
        let cl = self.cl;
        let mut b = vec![0u8; 128];
        let mut e = codec::NewOrderEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_cl_ord_id(cl)
            .set_instrument(o.instrument)
            .set_side(o.side)
            .set_qty(o.qty)
            .set_ord_type(u8::from(o.price.is_none()))
            .set_tif(0)
            .set_exec_inst(o.exec_inst);
        e.set_price().set_lo(o.price.unwrap_or(0)).set_hi(0);
        let n = e.finish();
        b.truncate(n);
        b[6..8].copy_from_slice(&o.version.to_le_bytes());
        self.client.send(b).await.expect("send");
        self.client
            .until("an order's answer", |m| {
                m.ends(cl)
                    || (o.price.is_some()
                        && m.cl_ord_id() == Some(cl)
                        && m.template() == codec::OrderAcceptedDecoder::TEMPLATE_ID)
            })
            .await
            .expect("an answer")
    }

    /// As [`Fix::trade`]: every report on it carries `leg` in
    /// `positionSide`.
    async fn trade(&mut self, o: SbeOrder, leg: u8) {
        use ironsbe_core::decoder::SbeDecoder;
        use xynthex_sbe::codec;
        let deadline = Instant::now() + BOUND;
        loop {
            let end = self.order(o).await;
            if end.template() == codec::FillDecoder::TEMPLATE_ID {
                break;
            }
            let (reason, _) = sbe_refusal(&end);
            assert_eq!(
                reason,
                xynthex_gateway::S1::NoOppositePrice.number(),
                "{end:?}"
            );
            assert!(Instant::now() < deadline, "no fill in time");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let mut filled = 0;
        for m in &self.client.received {
            if m.cl_ord_id() != Some(self.cl) {
                continue;
            }
            let told = match m.template() {
                codec::OrderAcceptedDecoder::TEMPLATE_ID => {
                    codec::OrderAcceptedDecoder::decode(&m.0)
                        .expect("decode")
                        .position_side()
                }
                codec::FillDecoder::TEMPLATE_ID => {
                    let d = codec::FillDecoder::decode(&m.0).expect("decode");
                    filled += d.qty();
                    d.position_side()
                }
                codec::OrderDoneDecoder::TEMPLATE_ID => codec::OrderDoneDecoder::decode(&m.0)
                    .expect("decode")
                    .position_side(),
                other => panic!("template {other}"),
            };
            assert_eq!(told, Some(leg), "{m:?}");
        }
        assert_eq!(filled, o.qty);
    }
}

/// The reason and the `positionSide` of an `OrderRejected`.
fn sbe_refusal(m: &xynthex_sbe_client::Msg) -> (u16, Option<u8>) {
    use ironsbe_core::decoder::SbeDecoder;
    use xynthex_sbe::codec;
    assert_eq!(
        m.template(),
        codec::OrderRejectedDecoder::TEMPLATE_ID,
        "{m:?}"
    );
    let d = codec::OrderRejectedDecoder::decode(&m.0).expect("decode");
    (d.reason(), d.position_side())
}

/// ADR 0028, step 3: the legs over a real FIX session and a real SBE one.
/// In one way mode an order without a leg trades as it always did and one
/// that names a leg is refused; in hedge mode FIX opens the long leg and
/// SBE the short one, each reduces its own, a close larger than the leg and
/// an order of no leg are refused, and a client of schema version 4 still
/// trades spot. The run's tape replays.
#[test]
#[allow(clippy::too_many_lines)] // one live scenario
fn hedge_mode_over_fix_and_sbe() {
    use ironsbe_core::decoder::SbeDecoder;
    use xynthex_gateway::S1;
    use xynthex_sbe::codec;
    const LONG: u8 = 4;
    const SHORT: u8 = 8;
    let runs = runs_dir("fix-sbe");
    let mut cfg = config(&runs, "n", false);
    cfg.scenario.external[0].max_sessions = 4;
    cfg.gateway.comp_ids = (1..=4).map(|i| (format!("HEDGE{i}"), ACCOUNT)).collect();
    for p in [Protocol::Fix, Protocol::Sbe] {
        cfg.gateway
            .listeners
            .push((p, "127.0.0.1:0".parse().unwrap()));
    }
    let (perp, spot) = (id_of(&cfg, PERP), id_of(&cfg, SPOT));
    bound_to(&cfg, move |bound, _| async move {
        let web = at(&bound, Protocol::Ws);
        let (long, short) = (format!("{perp}:long"), format!("{perp}:short"));
        let (perp_id, spot_id) = (perp.to_string(), spot.to_string());
        let mut fix = Fix {
            client: xynthex_fix_client::Client::connect(
                &xynthex_fix_client::ClientConfig {
                    comp_id: "HEDGE1".into(),
                    target: "XYNTHEX".into(),
                    account: ACCOUNT.get(),
                    password: TOKEN.into(),
                },
                at(&bound, Protocol::Fix),
            )
            .await
            .expect("a FIX session"),
            cl: 0,
        };
        let mut sbe = Sbe {
            client: xynthex_sbe_client::Client::connect(
                &xynthex_sbe_client::ClientConfig {
                    account: ACCOUNT.get(),
                    cod: xynthex_sbe_client::COD_OFF,
                    secret: TOKEN.as_bytes().to_vec(),
                    session: [7; 16],
                },
                at(&bound, Protocol::Sbe),
            )
            .await
            .expect("an SBE session"),
            cl: 1_000,
        };
        let (sbe_session, _) = sbe.client.received[0].session_info().expect("SessionInfo");
        let market = SbeOrder {
            instrument: perp,
            side: xynthex_sbe_client::BUY,
            qty: 1,
            price: None,
            exec_inst: 0,
            version: 5,
        };
        let sell = SbeOrder {
            side: xynthex_sbe_client::SELL,
            ..market
        };
        let bare = [(48, perp_id.as_str()), (54, "1"), (38, "1"), (40, "1")];
        let with = |effect: &'static str| [&bare[..], &[(77, effect)]].concat();

        // One way: no leg anywhere, and an order that names one is refused.
        fix.trade(&perp_id, "1", "1", None).await;
        let r = fix.order(false, &with("O")).await;
        assert_eq!(refusal(&r), ("99", "PositionSide", Some("O")));
        let r = sbe
            .order(SbeOrder {
                exec_inst: SHORT,
                ..sell
            })
            .await;
        assert_eq!(sbe_refusal(&r), (S1::PositionSide.number(), Some(2)));
        // A client of version 4 closes the position.
        sbe.trade(SbeOrder { version: 4, ..sell }, 0).await;
        rows(web, <[Value]>::is_empty).await;

        // Hedge mode, set over REST: an order of no leg reads what it did
        // before FIX and SBE could name one, from any version.
        let (code, body) = set_mode(web, "hedge").await;
        assert_eq!((code, body), (200, json!({"mode": "hedge"})));
        let r = fix.order(false, &bare).await;
        assert_eq!(refusal(&r), ("11", "Unsupported", None));
        for version in [4, 5] {
            let r = sbe.order(SbeOrder { version, ..market }).await;
            assert_eq!(sbe_refusal(&r), (S1::Unsupported.number(), Some(0)));
        }
        // To version 4 the leg's bits are unknown, at the edge.
        let r = sbe
            .order(SbeOrder {
                version: 4,
                exec_inst: LONG,
                ..market
            })
            .await;
        let d = codec::EdgeRejectDecoder::decode(&r.0).expect("an EdgeReject");
        assert_eq!(d.reason(), S1::Unsupported.number());
        // Its spot orders rest, and the end of one names its cancel.
        let r = sbe
            .order(SbeOrder {
                instrument: spot,
                price: Some(1),
                version: 4,
                ..market
            })
            .await;
        let d = codec::OrderAcceptedDecoder::decode(&r.0).expect("an OrderAccepted");
        assert_eq!(d.position_side(), Some(0));
        let (order, cl) = (d.order_id(), sbe.cl);
        let mut b = vec![0u8; 64];
        let mut e = codec::CancelOrderEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_by(0).set_order_id(order).set_cl_ord_id(5_000);
        let n = e.finish();
        b.truncate(n);
        let asked = sbe.client.send(b).await.expect("send");
        assert!(asked.is_some());
        let done = sbe
            .client
            .until("the cancel", |m| m.ends(cl))
            .await
            .expect("an answer");
        let d = codec::OrderDoneDecoder::decode(&done.0).expect("an OrderDone");
        assert_eq!((d.req_ref(), d.req_session()), (asked, Some(sbe_session)));
        let on_spot = [
            (48, spot_id.as_str()),
            (54, "1"),
            (38, "1"),
            (40, "1"),
            (77, "O"),
        ];
        let r = fix.order(false, &on_spot).await;
        assert_eq!(refusal(&r), ("99", "PositionSide", Some("O")));

        // Both legs, then a part of each.
        fix.trade(&perp_id, "1", "5", Some("O")).await;
        let open_short = SbeOrder {
            qty: 3,
            exec_inst: SHORT,
            ..sell
        };
        sbe.trade(open_short, 2).await;
        rows(web, |r| {
            held(r) == [(long.as_str(), "5"), (short.as_str(), "-3")]
        })
        .await;
        fix.trade(&perp_id, "2", "2", Some("C")).await;
        let close_short = SbeOrder {
            exec_inst: SHORT,
            ..market
        };
        sbe.trade(close_short, 2).await;
        // A close is never larger than its leg.
        let over = [
            (48, perp_id.as_str()),
            (54, "2"),
            (38, "4"),
            (40, "1"),
            (77, "C"),
        ];
        let r = fix.order(false, &over).await;
        let (_, text, effect) = refusal(&r);
        assert_eq!((text, effect), ("ReduceOnlyWouldIncrease", Some("C")));
        let r = sbe
            .order(SbeOrder {
                qty: 3,
                ..close_short
            })
            .await;
        assert_eq!(
            sbe_refusal(&r),
            (S1::ReduceOnlyWouldIncrease.number(), Some(2))
        );

        // A resting order on the long leg: a replace keeps the leg.
        let tick = |ticks: &'static str| (44, ticks);
        let rest = [
            (48, perp_id.as_str()),
            (54, "1"),
            (38, "1"),
            (40, "2"),
            tick("1"),
            (77, "O"),
        ];
        let r = fix.order(true, &rest).await;
        assert_eq!((r.get(39), r.get(77)), (Some("0"), Some("O")), "{r:?}");
        let resting = fix.cl.to_string();
        for (cl, effect, want) in [("800", "C", None), ("801", "O", Some("O"))] {
            let g = [
                (11, cl),
                (41, &resting),
                (48, &perp_id),
                (22, "8"),
                (54, "1"),
                (40, "2"),
                (44, "1"),
                (38, "2"),
                (60, "20270104-09:00:00"),
                (77, effect),
            ]
            .map(|(t, v)| (t, v.to_owned()));
            fix.client.send("G", &g).await.expect("send");
            let m = tokio::time::timeout(
                BOUND,
                fix.client.until("the replace", |m| m.get(11) == Some(cl)),
            )
            .await
            .expect("in time")
            .expect("the session is open");
            if want.is_some() {
                assert_eq!((m.get(150), m.get(77)), (Some("5"), want), "{m:?}");
            } else {
                assert_eq!((m.msg_type(), m.get(58)), ("9", Some("Unsupported")));
            }
        }

        // A trigger on each leg, one from each protocol.
        let stop = [
            (48, perp_id.as_str()),
            (54, "2"),
            (38, "1"),
            (40, "3"),
            (99, "1"),
            (77, "C"),
        ];
        let r = fix.order(true, &stop).await;
        assert_eq!((r.get(39), r.get(77)), (Some("0"), Some("C")), "{r:?}");
        let mut b = vec![0u8; 128];
        let mut e = codec::PlaceTriggerEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_cl_ord_id(6_000)
            .set_instrument(perp)
            .set_side(xynthex_sbe_client::BUY)
            .set_qty(1)
            .set_source(1)
            .set_op(1)
            .set_ord_type(1)
            .set_position_side(2);
        e.set_level().set_lo(1).set_hi(0);
        let n = e.finish();
        b.truncate(n);
        sbe.client.send(b).await.expect("send");
        let r = sbe
            .client
            .until("the trigger", |m| {
                codec::TriggerAcceptedDecoder::decode(&m.0).is_ok_and(|d| d.cl_ord_id() == 6_000)
            })
            .await
            .expect("an answer");
        let d = codec::TriggerAcceptedDecoder::decode(&r.0).expect("decode");
        assert_eq!(d.position_side(), Some(2));
        let (_ws, body) = Ws::connect(web).await;
        let legs = |list: &str| {
            let mut legs: Vec<_> = body[list]
                .as_array()
                .expect("a list")
                .iter()
                .map(|o| o["positionSide"].as_str().expect("a leg").to_owned())
                .collect();
            legs.sort();
            legs
        };
        assert_eq!(legs("orders"), ["long"], "{body}");
        assert_eq!(legs("triggers"), ["long", "short"], "{body}");
        rows(web, |r| {
            held(r) == [(long.as_str(), "3"), (short.as_str(), "-2")]
        })
        .await;
        fix.client.logout().await;
        sbe.client.terminate().await;
    });
    let _ = std::fs::remove_dir_all(&runs);
}
