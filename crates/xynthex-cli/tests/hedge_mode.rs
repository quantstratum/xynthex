//! ADR 0028, step 2: hedge mode over REST and the WebSocket, through
//! `serve` itself. An account sets the mode over REST and hears it on each
//! of its WebSocket connections, opens both legs of the perpetual (one over
//! REST, one over WS), is refused what the mode does not allow, rests an
//! order and a trigger on a leg, closes one leg and part of the other, and
//! ends the run. The next run starts in hedge mode with the leg it held;
//! the one after it, with nothing held, is in hedge mode still, and goes
//! back to one way once no order and no trigger is open. In a run of its
//! own an account with both legs open falls below its maintenance margin
//! and is liquidated on the larger one. Every run's files replay to its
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

/// [`run`], whose `probe` gets the operator's controls too.
fn operated<T, F>(
    cfg: &ServeConfig,
    probe: impl FnOnce(SocketAddr, Sender<Control>) -> F + Send + 'static,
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
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Ws)
            .map(|(_, a)| *a)
            .expect("ws");
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(probe(addr, stop.clone()))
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
/// The short leg is untouched, on the WebSocket and over REST.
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
