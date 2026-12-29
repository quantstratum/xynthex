//! Issues #25 and #26: the account routes with an API key as bearer.
//!
//! - A key with the `account` scope reads the account, lists, creates and
//!   revokes keys, deposits and changes the role and the cancel on
//!   disconnect default, every change in the audit log with the key.
//! - A `trade` only key (every key minted before scopes) gets 403 on every
//!   account route.
//! - A minted key never has more scope or a later expiry than its parent;
//!   a key revokes itself only when asked.
//! - A revocation reaches `serve` with the key's `jti` and expiry, so the
//!   sessions of the key close and later runs keep refusing it.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use xynthex_auth::db::AuthDb;
use xynthex_auth::server::{AppState, AuthServerConfig, PublicEndpoints, router};
use xynthex_gateway::auth::{KeyScope, SignedTokenSigner, now_unix_secs};
use xynthex_gateway::rate_limit::RateLimitPolicy;

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A stand in for `serve`'s operator routes: answers 200 and keeps what
/// it was sent.
async fn fake_serve() -> (String, Seen) {
    async fn keep(
        State((seen, path)): State<(Seen, &'static str)>,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        seen.lock().expect("seen").push((path.to_owned(), body));
        Json(json!({ "ok": true }))
    }
    let seen: Seen = Arc::default();
    let mut app = axum::Router::new();
    for path in [
        "/api/v1/admin/account/open",
        "/api/v1/admin/account/adjust",
        "/api/v1/admin/revoke",
    ] {
        app = app.route(
            path,
            axum::routing::post(keep).with_state((Arc::clone(&seen), path)),
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen)
}

async fn spawn(serve: &str) -> (String, AuthDb) {
    let cfg = AuthServerConfig {
        public_url: "http://127.0.0.1".to_owned(),
        serve_url: Some(serve.to_owned()),
        operator_token: Some("op-secret".to_owned()),
        google: None,
        guest_enabled: true,
        admin_emails: BTreeSet::new(),
        endpoints: PublicEndpoints::default(),
        rate_limit: RateLimitPolicy::Disabled,
        guest_limit: xynthex_gateway::edge_limits::RateLimiter::default(),
    };
    let db = AuthDb::open_in_memory().expect("db");
    let state =
        AppState::new(db.clone(), SignedTokenSigner::from_bytes(&[7_u8; 32]), cfg).expect("state");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    (format!("http://{addr}"), db)
}

enum Auth<'a> {
    Cookie(&'a str),
    Key(&'a str),
}

async fn call(
    base: &str,
    method: Method,
    path: &str,
    auth: &Auth<'_>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let client = reqwest::Client::new();
    let mut req = client.request(method, format!("{base}{path}"));
    req = match auth {
        Auth::Cookie(c) => req.header(header::COOKIE, *c),
        Auth::Key(k) => req.bearer_auth(k),
    };
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.expect("send");
    let status = resp.status();
    let text = resp.text().await.expect("body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[track_caller]
fn conforms(doc: &Value, path: &str, method: &str, status: StatusCode, body: &Value) {
    if let Err(e) = xynthex_ws::openapi::check_answer(doc, path, method, status.as_u16(), body) {
        panic!("{e}\n{body:#}");
    }
}

/// The claims of a token, decoded (no verification).
fn payload(token: &str) -> Value {
    let (p, _) = token.split_once('.').expect("a signed token");
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).expect("b64")).expect("json")
}

/// QA P16: `serve` refuses a deposit that takes the balance above what the
/// next run keeps; the caller reads why, as its own error.
#[tokio::test]
async fn a_deposit_above_the_balance_limit_is_refused() {
    async fn refuse() -> (StatusCode, Json<Value>) {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "BalanceLimit" })),
        )
    }
    async fn ok() -> Json<Value> {
        Json(json!({ "ok": true }))
    }
    let app = axum::Router::new()
        .route("/api/v1/admin/account/open", axum::routing::post(ok))
        .route("/api/v1/admin/account/adjust", axum::routing::post(refuse));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (base, _db) = spawn(&format!("http://{addr}")).await;
    let guest = reqwest::Client::new()
        .post(format!("{base}/auth/guest"))
        .send()
        .await
        .expect("send");
    let cookie = guest.headers()[header::SET_COOKIE]
        .to_str()
        .expect("text")
        .split(';')
        .next()
        .expect("a pair")
        .to_owned();
    let (status, body) = call(
        &base,
        Method::POST,
        "/auth/deposit",
        &Auth::Cookie(&cookie),
        Some(json!({ "cash": 1_000_000_000_000_000_i64 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "deposit takes the balance above the limit");
}

/// QA N86: `serve` restarts between two runs. A guest who signs up then is
/// opened once `serve` answers again; one who signed out meanwhile is not.
#[tokio::test]
async fn an_account_open_serve_did_not_answer_is_repeated() {
    use std::sync::atomic::{AtomicBool, Ordering};
    type Shared = Arc<(AtomicBool, Mutex<Vec<u64>>)>;
    async fn open(State(s): State<Shared>, Json(body): Json<Value>) -> StatusCode {
        if s.0.load(Ordering::SeqCst) {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        let id = body["account_id"].as_u64().expect("account_id");
        s.1.lock().expect("opened").push(id);
        StatusCode::ACCEPTED
    }
    let shared: Shared = Arc::new((AtomicBool::new(true), Mutex::default()));
    let app = axum::Router::new()
        .route("/api/v1/admin/account/open", axum::routing::post(open))
        .with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let serve = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (base, _) = spawn(&serve).await;
    let gone = guest(&base).await;
    let stays = guest(&base).await;
    let (_, me) = call(&base, Method::GET, "/auth/me", &Auth::Cookie(&stays), None).await;
    let account = me["accountId"].as_u64().expect("accountId");
    let (code, _) = call(
        &base,
        Method::POST,
        "/auth/logout",
        &Auth::Cookie(&gone),
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert!(shared.1.lock().expect("opened").is_empty());
    shared.0.store(false, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while shared.1.lock().expect("opened").is_empty() {
        assert!(std::time::Instant::now() < deadline, "not opened again");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Both waits are over by now: only the guest who stayed was opened, once.
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    assert_eq!(*shared.1.lock().expect("opened"), [account]);
}

async fn guest(base: &str) -> String {
    let resp = reqwest::Client::new()
        .post(format!("{base}/auth/guest"))
        .send()
        .await
        .expect("guest");
    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .expect("cookie")
        .to_owned()
}

#[tokio::test]
async fn an_account_key_manages_its_account_and_a_trade_key_gets_403_everywhere() {
    let (serve, seen) = fake_serve().await;
    let (base, db) = spawn(&serve).await;
    let doc = serde_json::to_value(xynthex_auth::openapi::document()).expect("doc");
    let cookie = guest(&base).await;
    let session = Auth::Cookie(&cookie);

    // The web app mints a key with both scopes and a trade only key (the
    // default, as every key before scopes).
    let (status, created) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &session,
        Some(
            json!({ "label": "manager", "scopes": ["account", "trade", "account"], "ttl_days": 2 }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    conforms(&doc, "/auth/api-keys", "post", status, &created);
    assert_eq!(created["key"]["scopes"], json!(["trade", "account"]));
    let manager = created["token"].as_str().expect("token").to_owned();
    let manager_id = created["key"]["id"].as_str().expect("id").to_owned();
    let manager_exp = created["key"]["expires_at"].as_u64().expect("exp");
    assert_eq!(payload(&manager)["scopes"], json!(["trade", "account"]));

    let (status, trade) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &session,
        Some(json!({ "label": "bot" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(trade["key"]["scopes"], json!(["trade"]));
    let trade_token = trade["token"].as_str().expect("token").to_owned();

    // A label is counted in characters and must show something; a key
    // lives a day or more (QA N118, N119).
    let long = "ñ".repeat(64);
    for (body, want) in [
        (json!({ "label": long, "ttl_days": 1 }), StatusCode::CREATED),
        (
            json!({ "label": format!("{long}a") }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "label": "\u{200b}" }), StatusCode::BAD_REQUEST),
        (json!({ "label": "a\u{200b}" }), StatusCode::CREATED),
        (
            json!({ "label": "x", "ttl_days": 0 }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = call(
            &base,
            Method::POST,
            "/auth/api-keys",
            &session,
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, want, "{body} {answer}");
        conforms(&doc, "/auth/api-keys", "post", status, &answer);
    }
    // Its claims are what a key minted before scopes carries: no `scopes`.
    assert!(payload(&trade_token).get("scopes").is_none());

    // A trade only key: 403 on every account route.
    let trade_key = Auth::Key(&trade_token);
    let routes: [(Method, &str, &str, Option<Value>); 6] = [
        (Method::GET, "/auth/me", "/auth/me", None),
        (
            Method::PATCH,
            "/auth/account",
            "/auth/account",
            Some(json!({ "cancel_on_disconnect": false })),
        ),
        (Method::GET, "/auth/api-keys", "/auth/api-keys", None),
        (
            Method::POST,
            "/auth/api-keys",
            "/auth/api-keys",
            Some(json!({ "label": "x" })),
        ),
        (
            Method::DELETE,
            "/auth/api-keys/{id}",
            &format!("/auth/api-keys/{manager_id}"),
            None,
        ),
        (
            Method::POST,
            "/auth/deposit",
            "/auth/deposit",
            Some(json!({ "cash": 1 })),
        ),
    ];
    for (method, path, url, body) in &routes {
        let name = method.as_str().to_lowercase();
        let (status, answer) = call(&base, method.clone(), url, &trade_key, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name} {url}: {answer}");
        assert_eq!(answer["error"], "api key lacks the account scope");
        conforms(&doc, path, &name, status, &answer);
    }

    // The account key: read, deposit, change the COD default.
    let key = Auth::Key(&manager);
    let (status, me) = call(&base, Method::GET, "/auth/me", &key, None).await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/me", "get", status, &me);
    let account = me["accountId"].as_u64().expect("account");
    let (status, dep) = call(
        &base,
        Method::POST,
        "/auth/deposit",
        &key,
        Some(json!({ "cash": 5_000, "base": 7 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{dep}");
    conforms(&doc, "/auth/deposit", "post", status, &dep);
    assert!(seen.lock().expect("seen").iter().any(|(p, b)| {
        p == "/api/v1/admin/account/adjust"
            && b["account_id"] == account
            && b["cash"] == 5_000
            && b["base"] == 7
    }));
    let (status, updated) = call(
        &base,
        Method::PATCH,
        "/auth/account",
        &key,
        Some(json!({ "role": "market_maker", "cancel_on_disconnect": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/account", "patch", status, &updated);
    assert_eq!(updated["cancelOnDisconnect"], false);
    assert_eq!(updated["role"], "market_maker");

    // A second key, minted by the account key: its scopes and no later
    // expiry than its parent, whatever it asks for.
    let (status, child) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &key,
        Some(json!({ "label": "child", "scopes": ["account"], "ttl_days": 365 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{child}");
    conforms(&doc, "/auth/api-keys", "post", status, &child);
    assert_eq!(child["key"]["scopes"], json!(["account"]));
    assert_eq!(child["key"]["expires_at"].as_u64(), Some(manager_exp));
    // The cap is said (QA 93).
    assert_eq!(child["capped"], true, "{child}");
    let child_token = child["token"].as_str().expect("token").to_owned();
    let child_id = child["key"]["id"].as_str().expect("id").to_owned();
    // The account only child cannot mint a trade key: more scope.
    let (status, refused) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &Auth::Key(&child_token),
        Some(json!({ "label": "grandchild", "scopes": ["trade"] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    conforms(&doc, "/auth/api-keys", "post", status, &refused);
    // An empty scope list is refused, an unknown scope too.
    let (status, _) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &key,
        Some(json!({ "label": "none", "scopes": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &key,
        Some(json!({ "label": "odd", "scopes": ["admin"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // QA 91, 92: a body with an unknown field, a missing one or one that
    // is not JSON is 400 with the JSON error naming it; a field whose
    // answer name is camelCase is accepted under it too.
    for (path, body, named) in [
        (
            "/auth/account",
            json!({ "cancelOnDisconect": true }),
            "cancelOnDisconect",
        ),
        ("/auth/deposit", json!({ "amount": 1000 }), "amount"),
        (
            "/auth/api-keys",
            json!({ "label": "x", "ttl_secs": 60 }),
            "ttl_secs",
        ),
        ("/auth/api-keys", json!({}), "label"),
    ] {
        let method = if path == "/auth/account" {
            Method::PATCH
        } else {
            Method::POST
        };
        let name = method.as_str().to_lowercase();
        let (status, refused) = call(&base, method, path, &key, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {refused}");
        let error = refused["error"].as_str().unwrap_or_default();
        assert!(error.contains(named), "{path}: {refused}");
        conforms(&doc, path, &name, status, &refused);
    }
    let raw = reqwest::Client::new()
        .post(format!("{base}/auth/deposit"))
        .bearer_auth(match &key {
            Auth::Key(k) => *k,
            Auth::Cookie(_) => unreachable!("an account key"),
        })
        .body("cash=5")
        .send()
        .await
        .expect("send");
    assert_eq!(raw.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let refused: Value = raw.json().await.expect("a JSON error");
    assert!(refused["error"].as_str().is_some(), "{refused}");
    // Over the limit of a body: 413, the public proxy's answer too (QA N163).
    let long = Some(json!({ "label": "x".repeat(2 * 1024 * 1024) }));
    let (status, refused) = call(&base, Method::POST, "/auth/api-keys", &key, long).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(refused["error"], "invalid body: at most 2 MB");
    conforms(&doc, "/auth/api-keys", "post", status, &refused);
    let (status, updated) = call(
        &base,
        Method::PATCH,
        "/auth/account",
        &key,
        Some(json!({ "cancelOnDisconnect": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["cancelOnDisconnect"], true);
    let (status, short) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &key,
        // A day, the shortest a key can ask for; the other name's spelling.
        Some(json!({ "label": "short", "ttlDays": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{short}");
    assert!(short["capped"].is_boolean(), "{short}");

    // The list shows every key with its scopes.
    let (status, listed) = call(&base, Method::GET, "/auth/api-keys", &key, None).await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/api-keys", "get", status, &listed);
    let scopes: Vec<(String, Value)> = listed["keys"]
        .as_array()
        .expect("keys")
        .iter()
        .map(|k| {
            (
                k["label"].as_str().unwrap_or("").to_owned(),
                k["scopes"].clone(),
            )
        })
        .collect();
    assert_eq!(scopes.len(), 6, "{scopes:?}");
    assert!(scopes.contains(&("bot".to_owned(), json!(["trade"]))));

    // Revoke the trade key with the account key: `serve` hears its jti and
    // expiry, and the key is refused at once.
    let trade_id = trade["key"]["id"].as_str().expect("id").to_owned();
    let trade_exp = trade["key"]["expires_at"].as_u64().expect("exp");
    let url = format!("/auth/api-keys/{trade_id}");
    let (status, answer) = call(&base, Method::DELETE, &url, &key, None).await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/api-keys/{id}", "delete", status, &answer);
    assert!(seen.lock().expect("seen").iter().any(|(p, b)| {
        p == "/api/v1/admin/revoke" && b["jti"] == trade_id.as_str() && b["expires_at"] == trade_exp
    }));
    let (status, answer) = call(&base, Method::GET, "/auth/me", &trade_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer["error"], "api key revoked");

    // Not itself unless asked.
    let url = format!("/auth/api-keys/{child_id}");
    let child_key = Auth::Key(&child_token);
    let (status, answer) = call(&base, Method::DELETE, &url, &child_key, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    conforms(&doc, "/auth/api-keys/{id}", "delete", status, &answer);
    let (status, _) = call(&base, Method::GET, "/auth/me", &child_key, None).await;
    assert_eq!(status, StatusCode::OK, "still valid after the refusal");
    // A query that is not valid is this service's JSON error (QA P40), and
    // revokes nothing.
    for query in [
        "allow_self=2",
        "allow_self=",
        "allow_self=TRUE",
        "allow_self=true&allow_self=true",
    ] {
        let url = format!("/auth/api-keys/{child_id}?{query}");
        let (status, answer) = call(&base, Method::DELETE, &url, &child_key, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        conforms(&doc, "/auth/api-keys/{id}", "delete", status, &answer);
        let error = answer["error"].as_str().expect("error");
        assert!(error.starts_with("invalid query: "), "{query}: {error}");
        assert!(error.contains("allow_self"), "{query}: {error}");
    }
    let url = "/auth/api-keys/%FF";
    let (status, answer) = call(&base, Method::DELETE, url, &child_key, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(answer["error"], "api key not found");
    let (status, _) = call(&base, Method::GET, "/auth/me", &child_key, None).await;
    assert_eq!(status, StatusCode::OK, "still valid after the refusals");
    let url = format!("/auth/api-keys/{child_id}?allow_self=true");
    let (status, _) = call(&base, Method::DELETE, &url, &child_key, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, answer) = call(&base, Method::GET, "/auth/me", &child_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    conforms(&doc, "/auth/me", "get", status, &answer);

    // Every change is in the account's audit log, with how it was made.
    let events = db
        .audit_events(u32::try_from(account).expect("u32"))
        .expect("audit");
    let via_manager = format!("api_key:{manager_id}");
    let by = |action: &str, via: &str| {
        events.iter().any(|(a, d, _)| {
            a == action && serde_json::from_str::<Value>(d).is_ok_and(|d| d["via"] == via)
        })
    };
    assert!(by("api_key_created", "session"), "{events:?}");
    for action in [
        "deposit",
        "account_updated",
        "api_key_created",
        "api_key_revoked",
    ] {
        assert!(by(action, &via_manager), "{action}: {events:?}");
    }
    assert!(by("api_key_revoked", &format!("api_key:{child_id}")));
}

#[tokio::test]
async fn a_bearer_that_is_not_a_live_account_key_is_401() {
    let (serve, _) = fake_serve().await;
    let (base, _) = spawn(&serve).await;
    let cookie = guest(&base).await;
    let session = Auth::Cookie(&cookie);
    // The web app's own short lived token is not an API key.
    let (_, minted) = call(&base, Method::POST, "/auth/gateway-token", &session, None).await;
    let web = minted["token"].as_str().expect("token").to_owned();
    for (token, why) in [
        (web.as_str(), "not an api key"),
        ("garbage", "invalid api key"),
    ] {
        let (status, answer) = call(&base, Method::GET, "/auth/me", &Auth::Key(token), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{token}");
        assert_eq!(answer["error"], why);
    }
    // A key signed by another issuer.
    let other = SignedTokenSigner::from_bytes(&[9_u8; 32])
        .sign(&xynthex_gateway::auth::SignedTokenClaims {
            sub: "x".into(),
            account_id: 100_000,
            role: xynthex_gateway::auth::AccountRole::Retail,
            kind: xynthex_gateway::auth::TokenKind::ApiKey,
            exp: now_unix_secs() + 60,
            jti: "forged".into(),
            scopes: vec![KeyScope::Trade, KeyScope::Account],
        })
        .expect("sign");
    let (status, _) = call(&base, Method::GET, "/auth/me", &Auth::Key(&other), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A guest's account key dies with the guest.
    let (_, created) = call(
        &base,
        Method::POST,
        "/auth/api-keys",
        &session,
        Some(json!({ "label": "m", "scopes": ["account"] })),
    )
    .await;
    let token = created["token"].as_str().expect("token").to_owned();
    let (status, _) = call(&base, Method::GET, "/auth/me", &Auth::Key(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&base, Method::POST, "/auth/logout", &session, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, answer) = call(&base, Method::GET, "/auth/me", &Auth::Key(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(answer["error"], "api key revoked");
}
