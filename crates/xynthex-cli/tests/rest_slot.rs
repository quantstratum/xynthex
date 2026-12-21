//! QA 90 (ADR 0022): REST order entry has its own session slot per
//! account, beside the web's (WS) order session, on every path an account
//! reaches a run by, through `serve` itself:
//!
//! - a guest-like account opened during the run through the operator's
//!   `admin/account/open` with the auth service's retail terms
//!   (`max_sessions` 1);
//! - an account kept in `accounts.json` as a release before REST order
//!   entry kept it (`max_sessions` 1, no REST slot), declared from the
//!   run's start;
//! - the guest again in the next run, declared from `accounts.json`;
//! - a static account of the configuration with `max_sessions` 1.
//!
//! For each: a WS order session open and a REST order answered at the same
//! time, then the reverse order (the REST session first, then the WS
//! session); and the WS session opens at once after `DELETE
//! /api/v1/session`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message};
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Speed, SystemWall};
use xynthex_gateway::auth::{
    AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, default_scopes, now_unix_secs,
};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::serve::{
    ACCOUNTS_FILE, CARRY_FILE, Continuity, Control, GatewayConfig, ServeConfig, restore_accounts,
    serve_with,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};

/// The static account of the configuration and its token.
const STATIC: AccountId = AccountId(100);
const STATIC_TOKEN: &str = "static-100-token";
/// The operator's token.
const OPERATOR: &str = "operator-token";
/// A guest opened during the first run through `admin/account/open`.
const GUEST: u32 = 100_000;
/// An account kept by a release before REST order entry: `max_sessions` 1.
const OLD_KEPT: u32 = 100_001;
const CASH: i128 = 10_000_000_000_000;

/// Bounds a wait so a hang fails; nothing is decided by it.
const BOUND: Duration = Duration::from_secs(120);

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("rest-slot-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn light(base: RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s
}

fn signer() -> SignedTokenSigner {
    SignedTokenSigner::from_bytes(&[41_u8; 32])
}

fn config(runs: &Path, name: &str) -> ServeConfig {
    // Long enough for the test: the run ends by the operator's stop.
    let mut scenario = light(RFullConfig::seconds(7, 3_600));
    scenario.external = vec![ExternalAccount {
        account: STATIC,
        cash: CashQ(CASH),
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
            secrets: vec![(STATIC, STATIC_TOKEN.as_bytes().to_vec())],
            tokens: vec![(STATIC, STATIC_TOKEN.to_owned())],
            operator: Some((OPERATOR.to_owned(), 1)),
            signed_auth_public_key: Some(signer().verifier().to_bytes()),
            signed_auth_feed: 1,
            stop_grace: Duration::from_secs(600),
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            ..GatewayConfig::default()
        },
        continuity: Continuity {
            resume: false,
            carry: Some(runs.join(CARRY_FILE)),
            preset: "seconds".to_owned(),
            accounts: Some(runs.join(ACCOUNTS_FILE)),
            ..Continuity::default()
        },
        history: None,
        previous_run: None,
    }
}

/// The token of a signed account: the web's session token or a trade API
/// key, as `xynthex-auth` mints them.
fn token(account: u32, kind: TokenKind) -> String {
    signer()
        .sign(&SignedTokenClaims {
            sub: format!("guest:{account}"),
            account_id: account,
            role: AccountRole::Retail,
            kind,
            exp: now_unix_secs() + 3_600,
            jti: format!("{account}-{kind:?}"),
            scopes: default_scopes(),
        })
        .expect("sign")
}

/// One HTTP/1.1 request: the status and the JSON body.
fn http(addr: SocketAddr, method: &str, path: &str, bearer: &str, body: &Value) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(BOUND)).expect("timeout");
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {bearer}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

/// A WS connection welcomed for `token`'s account.
fn ws(addr: SocketAddr, token: &str) -> Socket {
    let (mut ws, _) = tungstenite::connect(format!("ws://{addr}/ws")).expect("ws connect");
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_mut() {
        s.set_read_timeout(Some(Duration::from_millis(200)))
            .expect("timeout");
    }
    ws.send(Message::text(
        json!({ "type": "hello", "protocol": 1, "token": token }).to_string(),
    ))
    .expect("hello");
    let welcome = until(&mut ws, |v| v["type"] == "welcome" || v["type"] == "error");
    assert_eq!(welcome["type"], "welcome", "{welcome}");
    ws
}

/// The next frame for which `want` holds, skipping the others.
fn until(ws: &mut Socket, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + BOUND;
    loop {
        assert!(Instant::now() < deadline, "no frame in time");
        match ws.read() {
            Ok(Message::Text(t)) => {
                let v: Value = serde_json::from_str(&t).expect("JSON");
                if want(&v) {
                    return v;
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => panic!("ws: {e}"),
        }
    }
}

/// Opens the order session on `ws`: its session id, or the refusal.
fn open_session(ws: &mut Socket) -> Result<u64, String> {
    ws.send(Message::text(
        r#"{"type":"openSession","id":1,"cod":"off"}"#,
    ))
    .expect("openSession");
    let v = until(ws, |v| v["type"] == "sessionInfo" || v["type"] == "error");
    if v["type"] == "sessionInfo" {
        Ok(v["session"].as_u64().expect("session"))
    } else {
        Err(v["reason"].as_str().unwrap_or("?").to_owned())
    }
}

/// A resting buy far below the market through REST: the REST session's
/// open is in it.
fn rest_order(addr: SocketAddr, key: &str, cl: u64) -> (u16, Value) {
    let spot = xynthex_scenarios::rm2::SPOT_ID.0;
    http(
        addr,
        "POST",
        "/api/v1/orders",
        key,
        &json!({
            "clOrdId": cl.to_string(), "instrument": spot, "side": "buy",
            "qty": "1", "ordType": "limit", "price": "1",
        }),
    )
}

/// The venue answered the REST order (accepted or its own reject), so the
/// REST session was open: never `SessionLimit`.
fn assert_answered(what: &str, (code, body): &(u16, Value)) {
    assert!(
        matches!(code, 200 | 422),
        "{what}: REST order {code} {body}"
    );
    assert_ne!(body["reason"], "SessionLimit", "{what}");
}

/// The WS order session and the REST session of one account coexist,
/// whichever opens first, and the WS session opens again at once after
/// the REST session's close. `web` is the WS token, `key` the REST one.
fn both_orders(addr: SocketAddr, what: &str, web: &str, key: &str, cl: &mut u64) {
    // The web first, then REST.
    let mut a = ws(addr, web);
    let deadline = Instant::now() + BOUND;
    let session = loop {
        // An account opened just now may not be in the core yet.
        match open_session(&mut a) {
            Ok(s) => break s,
            Err(r) if r == "UnknownAccount" && Instant::now() < deadline => {
                drop(a);
                std::thread::sleep(Duration::from_millis(100));
                a = ws(addr, web);
            }
            Err(r) => panic!("{what}: the web's session: {r}"),
        }
    };
    *cl += 1;
    assert_answered(what, &rest_order(addr, key, *cl));
    let (code, s) = http(addr, "GET", "/api/v1/session", key, &Value::Null);
    assert_eq!(code, 200, "{what}: {s}");
    let rest_session = s["session"].as_u64().expect("a REST session");
    assert_ne!(rest_session, session, "{what}");
    // A second web session is over the account's interactive one.
    let mut b = ws(addr, web);
    assert_eq!(
        open_session(&mut b),
        Err("SessionLimit".to_owned()),
        "{what}: one interactive session"
    );
    drop(b);
    // The web goes; REST keeps its session.
    a.close(None).expect("close");
    drop(a);
    // REST first, then the web: REST still has its session, and a web
    // session opens beside it (the web's close may still be on its way:
    // it does not matter, the slots are apart).
    *cl += 1;
    assert_answered(what, &rest_order(addr, key, *cl));
    let deadline = Instant::now() + BOUND;
    let mut c = loop {
        let mut c = ws(addr, web);
        match open_session(&mut c) {
            Ok(_) => break c,
            // The previous web session's close not yet taped: its slot is
            // the interactive one, never the REST one.
            Err(r) if r == "SessionLimit" && Instant::now() < deadline => {
                drop(c);
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(r) => panic!("{what}: the web's session beside REST: {r}"),
        }
    };
    // The REST session closes; the web keeps its own.
    let (code, closed) = http(addr, "DELETE", "/api/v1/session", key, &Value::Null);
    assert_eq!(
        (code, closed["closed"].as_bool()),
        (200, Some(true)),
        "{what}"
    );
    *cl += 1;
    assert_answered(what, &rest_order(addr, key, *cl));
    c.close(None).expect("close");
    drop(c);
    // The REST session closes again, and a web session opens at once (no
    // drain holds the slot: the REST session had nothing in flight).
    let (code, _) = http(addr, "DELETE", "/api/v1/session", key, &Value::Null);
    assert_eq!(code, 200, "{what}");
    let mut d = ws(addr, web);
    let started = Instant::now();
    let deadline = started + BOUND;
    loop {
        match open_session(&mut d) {
            Ok(_) => break,
            // Only the web's own previous session may still be closing.
            Err(r) if r == "SessionLimit" && Instant::now() < deadline => {
                drop(d);
                std::thread::sleep(Duration::from_millis(50));
                d = ws(addr, web);
            }
            Err(r) => panic!("{what}: the web's session after the REST close: {r}"),
        }
    }
    drop(d);
}

/// One run of `cfg`: `probe` gets the WS address once the run is up and
/// the run is stopped once it returns.
fn run(cfg: &ServeConfig, probe: impl FnOnce(SocketAddr) + Send + 'static) {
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
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe(addr)));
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
    if let Err(panic) = prober.join().expect("prober") {
        std::panic::resume_unwind(panic);
    }
    served.expect("served");
}

#[test]
fn rest_and_the_web_trade_at_once_on_every_account_path() {
    let runs = runs_dir("paths");
    // An account kept by a release before REST order entry: one session,
    // no REST slot, as it is in production's accounts.json.
    std::fs::write(
        runs.join(ACCOUNTS_FILE),
        json!({ "version": 1, "accounts": [{
            "account": OLD_KEPT, "cash": CASH.to_string(), "base": "0",
            "inbound_latency_ns": 0, "max_sessions": 1,
            "cancel_on_disconnect": true, "feed": 1,
        }]})
        .to_string(),
    )
    .unwrap();

    // The first run: as the CLI does, the kept accounts first.
    let mut first = config(&runs, "a");
    let warnings = restore_accounts(&mut first);
    assert!(
        first
            .scenario
            .external
            .iter()
            .any(|e| e.account.0 == OLD_KEPT && e.max_sessions == 1),
        "{warnings:?}"
    );
    run(&first, |addr| {
        let mut cl = 0;
        // The static account: its token for both.
        both_orders(addr, "static", STATIC_TOKEN, STATIC_TOKEN, &mut cl);
        // The kept account of an older release.
        both_orders(
            addr,
            "old kept",
            &token(OLD_KEPT, TokenKind::Session),
            &token(OLD_KEPT, TokenKind::ApiKey),
            &mut cl,
        );
        // The guest, as `xynthex-auth` opens it: retail, one session.
        let (code, body) = http(
            addr,
            "POST",
            "/api/v1/admin/account/open",
            OPERATOR,
            &json!({
                "account_id": GUEST, "cash": CASH, "base": 0,
                "max_sessions": 1, "cancel_on_disconnect": true,
            }),
        );
        assert_eq!((code, &body["accepted"]), (202, &json!(true)), "{body}");
        both_orders(
            addr,
            "guest",
            &token(GUEST, TokenKind::Session),
            &token(GUEST, TokenKind::ApiKey),
            &mut cl,
        );
    });

    // The guest is kept with its interactive sessions (the next run adds
    // the REST slot), the old account as it was.
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(runs.join(ACCOUNTS_FILE)).unwrap()).unwrap();
    let sessions = |id: u32| {
        kept["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["account"] == id)
            .and_then(|a| a["max_sessions"].as_u64())
    };
    assert_eq!(sessions(GUEST), Some(1), "{kept}");
    assert_eq!(sessions(OLD_KEPT), Some(1), "{kept}");

    // The next run declares both from `accounts.json`, with the REST slot.
    let mut second = config(&runs, "b");
    let _ = restore_accounts(&mut second);
    run(&second, |addr| {
        let mut cl = 1_000;
        both_orders(
            addr,
            "guest, next run",
            &token(GUEST, TokenKind::Session),
            &token(GUEST, TokenKind::ApiKey),
            &mut cl,
        );
        both_orders(
            addr,
            "old kept, next run",
            &token(OLD_KEPT, TokenKind::Session),
            &token(OLD_KEPT, TokenKind::ApiKey),
            &mut cl,
        );
    });
    let _ = std::fs::remove_dir_all(&runs);
}

/// Against `serve`, whose run lists its instruments: the REST edge refuses
/// `reduceOnly` on the spot book as a field that does not apply (it reads
/// the kind from its mirror of the listing, as it resolves a `symbol`),
/// keeps the venue's answer elsewhere, and a mass cancel on an instrument
/// the run does not list is 422 `UnknownInstrument` (QA N27).
#[test]
fn rest_refuses_reduce_only_on_spot_and_an_unlisted_mass_cancel() {
    let runs = runs_dir("qa");
    run(&config(&runs, "a"), |addr| {
        let deadline = Instant::now() + BOUND;
        while http(
            addr,
            "GET",
            "/api/v1/instruments",
            STATIC_TOKEN,
            &Value::Null,
        )
        .1["instruments"]
            .as_array()
            .is_none_or(Vec::is_empty)
        {
            assert!(Instant::now() < deadline, "the REST mirror's listing");
            std::thread::sleep(Duration::from_millis(50));
        }
        let spot = xynthex_scenarios::rm2::SPOT_ID.0;
        let (code, body) = http(
            addr,
            "POST",
            "/api/v1/orders",
            STATIC_TOKEN,
            &json!({
                "clOrdId": "1", "instrument": spot, "side": "sell",
                "qty": "1", "ordType": "market", "reduceOnly": true,
            }),
        );
        assert_eq!(
            (code, body["reason"].as_str(), body["param"].as_str()),
            (400, Some("Unsupported"), Some("reduceOnly")),
            "{body}"
        );
        assert!(body["detail"].as_str().is_some(), "{body}");
        assert!(
            body["reports"].as_array().is_none_or(Vec::is_empty),
            "{body}"
        );
        // Off the spot book the venue decides: no position, so any reduce
        // only order would increase it.
        let (code, body) = http(
            addr,
            "POST",
            "/api/v1/orders",
            STATIC_TOKEN,
            &json!({
                "clOrdId": "2", "symbol": "XYZ-PERP", "side": "buy",
                "qty": "1", "ordType": "limit", "price": "1", "reduceOnly": true,
            }),
        );
        assert_eq!(
            (code, body["reason"].as_str()),
            (422, Some("ReduceOnlyWouldIncrease")),
            "{body}"
        );
        let (code, body) = http(
            addr,
            "DELETE",
            "/api/v1/orders?instrument=9999",
            STATIC_TOKEN,
            &Value::Null,
        );
        assert_eq!(
            (code, body["outcome"].as_str(), body["reason"].as_str()),
            (422, Some("rejected"), Some("UnknownInstrument")),
            "{body}"
        );
        assert_eq!(body["reports"][0]["type"], "massCancelRejected", "{body}");
        assert_eq!(body["reports"][0]["reason"], "UnknownInstrument", "{body}");
    });
    let _ = std::fs::remove_dir_all(&runs);
}
