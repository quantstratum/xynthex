//! XM4-16's REST run control in xynthex-ws (`docs/design/gateway.md`
//! 13.2): `POST /api/v1/run/speed` and `/stop` with the operator token, a
//! 202 when queued, and every refusal with its S1 name.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use xynthex_driver::scheduler::Speed;
use xynthex_gateway::hub::{HubRequest, RequestRefused};
use xynthex_types::AccountId;
use xynthex_ws::wire::Published;
use xynthex_ws::{
    HubPort, Role, RunControl, RunControlRefused, RunInfo, Tokens, WsConfig, WsServer,
};

/// A hub that refuses everything (the endpoints need no hub).
struct NoHub;

impl HubPort for NoHub {
    fn request(&self, _: HubRequest) -> Result<(), RequestRefused> {
        Err(RequestRefused::Full)
    }
}

#[derive(Default)]
struct Control {
    calls: Mutex<Vec<String>>,
    answer: Mutex<Option<RunControlRefused>>,
}

impl RunControl for Control {
    fn speed(&self, k: Speed) -> Result<(), RunControlRefused> {
        self.calls
            .lock()
            .expect("lock")
            .push(format!("speed {}", k.value()));
        self.answer.lock().expect("lock").map_or(Ok(()), Err)
    }
    fn stop(&self) -> Result<(), RunControlRefused> {
        self.calls.lock().expect("lock").push("stop".to_owned());
        self.answer.lock().expect("lock").map_or(Ok(()), Err)
    }
    fn open_account(
        &self,
        open: xynthex_core::venue::AccountOpen,
    ) -> Result<(), RunControlRefused> {
        self.calls
            .lock()
            .expect("lock")
            .push(format!("open {}", open.account.0));
        self.answer.lock().expect("lock").map_or(Ok(()), Err)
    }
    fn keep_account(&self, account: &xynthex_gateway::registry::ExternalAccount) {
        self.calls
            .lock()
            .expect("lock")
            .push(format!("keep {}", account.account.0));
    }
    fn keep_revocation(&self, jti: Option<&str>, account: Option<AccountId>, until: Option<u64>) {
        self.calls
            .lock()
            .expect("lock")
            .push(format!("revoke {jti:?} {account:?} {until:?}"));
    }
}

fn post(addr: std::net::SocketAddr, path: &str, token: Option<&str>, body: &str) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn get(addr: std::net::SocketAddr, path: &str, token: &str) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn server(control: Option<Arc<dyn RunControl>>) -> WsServer {
    server_with(control, None)
}

fn server_with(
    control: Option<Arc<dyn RunControl>>,
    verifier: Option<xynthex_gateway::auth::SignedTokenVerifier>,
) -> WsServer {
    server_of(control, verifier, None)
}

fn server_of(
    control: Option<Arc<dyn RunControl>>,
    verifier: Option<xynthex_gateway::auth::SignedTokenVerifier>,
    clock: Option<xynthex_ws::RunClock>,
) -> WsServer {
    let tokens = Tokens::new([
        ("op".to_owned(), Role::Operator { feed: 1 }),
        (
            "acct".to_owned(),
            Role::Account {
                account: AccountId(9),
                feed: 1,
            },
        ),
    ])
    .expect("tokens");
    let tokens = match verifier {
        Some(v) => tokens.with_signed_verifier(v, 1),
        None => tokens,
    };
    WsServer::start_with_control(
        WsConfig {
            tokens,
            ..WsConfig::default()
        },
        RunInfo {
            run_id: "r".to_owned(),
            cash_decimals: 6,
            xyz_quantum: Published::new("0.001").expect("decimal"),
            clock,
            economics: None,
            funding: None,
        },
        Arc::new(NoHub),
        None,
        control,
    )
    .expect("server")
}

#[test]
fn the_operator_controls_the_run_and_every_refusal_has_its_reason() {
    let control = Arc::new(Control::default());
    let s = server(Some(Arc::clone(&control) as Arc<dyn RunControl>));
    let addr = s.addr();
    let reason = |v: &Value| v["reason"].as_str().map(str::to_owned);

    let (code, v) = post(addr, "/api/v1/run/speed", Some("op"), r#"{"k":"2.5"}"#);
    assert_eq!((code, v["accepted"].as_bool()), (202, Some(true)));
    assert_eq!(post(addr, "/api/v1/run/stop", Some("op"), "").0, 202);
    assert_eq!(*control.calls.lock().expect("lock"), ["speed 2.5", "stop"]);

    assert_eq!(post(addr, "/api/v1/run/stop", None, "").0, 401);
    let (code, v) = post(addr, "/api/v1/run/stop", Some("acct"), "");
    assert_eq!((code, reason(&v)), (403, Some("NotAuthorized".to_owned())));
    for bad in [
        r#"{"k":"0"}"#,
        r#"{"k":"2000000"}"#,
        r#"{"k":"1.0000001"}"#,
        r#"{"k":2.5}"#,
        "nope",
        "{}",
    ] {
        let (code, v) = post(addr, "/api/v1/run/speed", Some("op"), bad);
        assert_eq!(
            (code, reason(&v)),
            (400, Some("Unsupported".to_owned())),
            "{bad}"
        );
    }
    assert_eq!(
        control.calls.lock().expect("lock").len(),
        2,
        "a refused k never reaches ingress"
    );

    *control.answer.lock().expect("lock") = Some(RunControlRefused::RunEnded);
    let (code, v) = post(addr, "/api/v1/run/stop", Some("op"), "");
    assert_eq!((code, reason(&v)), (409, Some("RunEnded".to_owned())));
    *control.answer.lock().expect("lock") = Some(RunControlRefused::IngressFull);
    let (code, v) = post(addr, "/api/v1/run/speed", Some("op"), r#"{"k":"1"}"#);
    assert_eq!((code, reason(&v)), (503, Some("IngressFull".to_owned())));
    s.stop();

    // No control: 404.
    let s = server(None);
    assert_eq!(post(s.addr(), "/api/v1/run/stop", Some("op"), "").0, 404);
    s.stop();
}

/// QA N86: an account opened when the run is over is refused (409) and
/// kept all the same, so the next run declares it; one that could not be
/// queued is not kept (the caller asks again).
#[test]
fn an_account_opened_as_the_run_ends_is_kept_for_the_next() {
    let control = Arc::new(Control::default());
    let s = server(Some(Arc::clone(&control) as Arc<dyn RunControl>));
    let open = |account: u32| {
        let body = format!(r#"{{"account_id":{account},"cash":5,"base":0,"max_sessions":1}}"#);
        post(s.addr(), "/api/v1/admin/account/open", Some("op"), &body).0
    };
    assert_eq!(open(1), 202);
    *control.answer.lock().expect("lock") = Some(RunControlRefused::RunEnded);
    assert_eq!(open(2), 409);
    *control.answer.lock().expect("lock") = Some(RunControlRefused::IngressFull);
    assert_eq!(open(3), 503);
    assert_eq!(
        *control.calls.lock().expect("lock"),
        ["open 1", "keep 1", "open 2", "keep 2", "open 3"]
    );
    s.stop();
}

/// Issue #26: `admin/revoke` (the operator's, as `xynthex-auth` sends it)
/// revokes on the run's verifier at once and hands the revocation, with
/// its expiry, to the run control, which keeps it for the next runs.
#[test]
fn a_revocation_is_applied_and_kept_for_the_next_runs() {
    use xynthex_gateway::auth::{
        AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, default_scopes, now_unix_secs,
    };
    let signer = SignedTokenSigner::from_bytes(&[23_u8; 32]);
    let verifier = signer.verifier();
    let token = signer
        .sign(&SignedTokenClaims {
            sub: "u".into(),
            account_id: 100_000,
            role: AccountRole::Retail,
            kind: TokenKind::ApiKey,
            exp: now_unix_secs() + 3_600,
            jti: "key-1".into(),
            scopes: default_scopes(),
        })
        .expect("sign");
    let control = Arc::new(Control::default());
    let s = server_with(
        Some(Arc::clone(&control) as Arc<dyn RunControl>),
        Some(verifier.clone()),
    );
    let addr = s.addr();
    assert!(verifier.verify_token(&token, now_unix_secs()).is_ok());
    let (code, _) = post(
        addr,
        "/api/v1/admin/revoke",
        Some("acct"),
        r#"{"jti":"key-1","expires_at":4000000000}"#,
    );
    assert_eq!(code, 403, "the operator's route");
    let (code, v) = post(
        addr,
        "/api/v1/admin/revoke",
        Some("op"),
        r#"{"jti":"key-1","expires_at":4000000000}"#,
    );
    assert_eq!((code, v["revoked"].as_bool()), (200, Some(true)));
    assert!(verifier.verify_token(&token, now_unix_secs()).is_err());
    assert_eq!(
        *control.calls.lock().expect("lock"),
        [r#"revoke Some("key-1") None Some(4000000000)"#]
    );
    s.stop();
}

/// QA 92: a valid API key with only the `account` scope is 403
/// `MissingScope` on `/api/v1` (order entry and market data alike), apart
/// from 401 `NotAuthorized` for a bearer that is no key; a `trade` key
/// passes authentication (here REST order entry is off: 404).
#[test]
fn an_account_only_key_is_403_missing_scope() {
    use xynthex_gateway::auth::{
        AccountRole, KeyScope, SignedTokenClaims, SignedTokenSigner, TokenKind, now_unix_secs,
    };
    let signer = SignedTokenSigner::from_bytes(&[29_u8; 32]);
    let key = |jti: &str, scopes: Vec<KeyScope>| {
        signer
            .sign(&SignedTokenClaims {
                sub: "u".into(),
                account_id: 100_000,
                role: AccountRole::Retail,
                kind: TokenKind::ApiKey,
                exp: now_unix_secs() + 3_600,
                jti: jti.into(),
                scopes,
            })
            .expect("sign")
    };
    let account_only = key("a", vec![KeyScope::Account]);
    let trade = key("t", vec![KeyScope::Trade, KeyScope::Account]);
    let s = server_with(None, Some(signer.verifier()));
    let addr = s.addr();
    let order =
        r#"{"clOrdId":"1","instrument":0,"side":"buy","qty":"1","ordType":"limit","price":"1"}"#;
    let (code, v) = post(addr, "/api/v1/orders", Some(&account_only), order);
    assert_eq!((code, v["reason"].as_str()), (403, Some("MissingScope")));
    let (code, v) = post(
        addr,
        "/api/v1/run/speed",
        Some(&account_only),
        r#"{"k":"2"}"#,
    );
    assert_eq!((code, v["reason"].as_str()), (403, Some("MissingScope")));
    let (code, v) = post(addr, "/api/v1/orders", Some("not-a-key"), order);
    assert_eq!((code, v["reason"].as_str()), (401, Some("NotAuthorized")));
    // The account view and positions (ADR 0024) need the `trade` scope too.
    for path in [
        "/api/v1/account",
        "/api/v1/positions",
        "/api/v1/positions/0",
    ] {
        let (code, v) = get(addr, path, &account_only);
        assert_eq!(
            (code, v["reason"].as_str()),
            (403, Some("MissingScope")),
            "{path}"
        );
        let (code, v) = get(addr, path, "not-a-key");
        assert_eq!(
            (code, v["reason"].as_str()),
            (401, Some("NotAuthorized")),
            "{path}"
        );
    }
    let (code, v) = post(addr, "/api/v1/orders", Some(&trade), order);
    assert_eq!((code, v["reason"].as_str()), (404, Some("Unsupported")));
    s.stop();
}

/// ADR 0033: the state of the venue is the operator's alone, with and
/// without a run that writes it.
#[test]
fn only_the_operator_reads_the_state_of_the_venue() {
    use xynthex_types::{Decimal, SimTime};
    use xynthex_ws::venue_state::{
        AccountLine, LiquidationLine, PositionLine, VenueNow, VenueState,
    };
    use xynthex_ws::wire::Digits;
    let state = Arc::new(xynthex_ws::RunState::new());
    let s = server_of(
        None,
        None,
        Some(xynthex_ws::RunClock {
            start_t: SimTime(0),
            end_t: SimTime(9),
            k: Published::new("1").expect("decimal"),
            state: Arc::clone(&state),
        }),
    );
    let addr = s.addr();
    let (one, two) = ("/api/v1/admin/state", "/api/v1/admin/accounts/7");
    for path in [one, two] {
        assert_eq!(get(addr, path, "nobody").0, 401, "{path}");
        assert_eq!(get(addr, path, "acct").0, 403, "{path}");
        assert_eq!(get(addr, path, "op").0, 404, "{path}");
    }
    let venue = Arc::new(VenueState::new(Vec::new()));
    state.set_venue(Arc::clone(&venue));
    let (code, v) = get(addr, one, "op");
    assert_eq!(
        (code, v),
        (200, serde_json::json!({ "runId": "r", "actors": [] }))
    );
    let p = |text: &str| Published::new(text).expect("decimal");
    venue.set(VenueNow {
        t: SimTime(5),
        index: Decimal::ONE,
        liquidations: 0,
        books: Vec::new(),
        accounts: vec![AccountLine {
            id: 7,
            cash: p("1.000000"),
            base: p("0"),
            equity: p("1.000000"),
            change: p("0.000000"),
            trading: p("0.000000"),
            state: "healthy",
            open_orders: Digits(2),
            orders: Digits(3),
            rejected: Digits(0),
            requotes: Digits(5),
            trades: Digits(1),
            volume: p("0"),
            liquidated: Some(LiquidationLine {
                count: 2,
                at: 1_798_000_000,
                outcome: Some("recovered"),
            }),
            sessions: 1,
            hedge: true,
            positions: 1,
            net: p("-1"),
            hedges: None,
            quote: None,
            edge: None,
            lines: vec![PositionLine {
                symbol: "XYZ-PERP".to_owned(),
                side: Some("short"),
                quantity: p("-1"),
                entry_price: Some(p("1001.5")),
                upnl: None,
            }],
        }],
    });
    let (_, v) = get(addr, one, "op");
    assert_eq!(
        (v["t"].as_str(), v["index"].as_str()),
        (Some("5"), Some("1"))
    );
    assert_eq!(v["accounts"][0]["openOrders"], "2");
    assert_eq!(v["accounts"][0]["requotes"], "5");
    assert_eq!(v["accounts"][0]["trades"], "1");
    assert_eq!(v["accounts"][0].get("quote"), None);
    assert_eq!(v["accounts"][0]["hedge"], true);
    assert_eq!(
        v["accounts"][0]["liquidated"],
        serde_json::json!({ "count": 2, "at": 1_798_000_000, "outcome": "recovered" })
    );
    assert_eq!(v["accounts"][0].get("lines"), None, "the list stays short");
    let (code, v) = get(addr, two, "op");
    assert_eq!(
        (code, &v["positions"]),
        (
            200,
            &serde_json::json!([{ "symbol": "XYZ-PERP", "side": "short", "quantity": "-1",
                "entryPrice": "1001.5", "upnl": null }])
        )
    );
    assert_eq!(get(addr, "/api/v1/admin/accounts/8", "op").0, 404);
    s.stop();
}
