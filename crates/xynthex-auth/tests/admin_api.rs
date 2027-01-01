//! ADR 0033: the access to the admin panel over HTTP.

use std::net::SocketAddr;

use reqwest::{Method, Response, StatusCode, header};
use serde_json::{Value, json};
use xynthex_auth::admin::{AdminPanel, PasswordCost, hash_password};
use xynthex_auth::db::AuthDb;
use xynthex_auth::server::{AppState, AuthServerConfig, PublicEndpoints, guest_limit, router};
use xynthex_gateway::auth::{SignedTokenSigner, now_unix_secs};
use xynthex_gateway::edge_limits::private_blocks;
use xynthex_gateway::rate_limit::RateLimitPolicy;

const SITE: &str = "https://venue.test";
const FIRST: &str = "the first password";
const OWN: &str = "a password of my own";
const COST: PasswordCost = PasswordCost {
    m_kib: 8,
    passes: 1,
};

struct Site {
    base: String,
    http: reqwest::Client,
    db: AuthDb,
}

async fn spawn(panel: bool) -> Site {
    spawn_with(panel, None).await
}

/// The site, with `serve` at this address.
async fn spawn_with(panel: bool, serve_url: Option<String>) -> Site {
    let cfg = AuthServerConfig {
        public_url: format!("{SITE}/"),
        operator_token: serve_url.is_some().then(|| "the operator".to_owned()),
        serve_url,
        google: None,
        guest_enabled: true,
        endpoints: PublicEndpoints::default(),
        rate_limit: RateLimitPolicy::Disabled,
        // No limit of guests: the panel knows the addresses all the same.
        guest_limit: guest_limit(0, private_blocks()),
    };
    let db = AuthDb::open_in_memory().expect("db");
    let mut state =
        AppState::new(db.clone(), SignedTokenSigner::from_bytes(&[7_u8; 32]), cfg).expect("state");
    if panel {
        let first = hash_password(FIRST, COST).expect("hash");
        db.admin_create("ops", &first, "deployment", now_unix_secs())
            .expect("create")
            .expect("made");
        state = state.with_admin(AdminPanel::new(COST, private_blocks()).expect("panel"));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
        let _ = axum::serve(listener, app).await;
    });
    Site {
        base: format!("http://{addr}/auth/admin"),
        http: reqwest::Client::new(),
        db,
    }
}

impl Site {
    /// A request of the panel's own page, from `address`.
    async fn ask(
        &self,
        method: Method,
        path: &str,
        cookie: &str,
        body: Option<Value>,
        address: &str,
    ) -> Response {
        let mut r = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(header::ORIGIN, SITE)
            .header(header::COOKIE, cookie)
            .header("X-Forwarded-For", address);
        if let Some(b) = body {
            r = r.json(&b);
        }
        r.send().await.expect("answer")
    }

    async fn sign_in(&self, username: &str, password: &str) -> Response {
        let body = json!({ "username": username, "password": password });
        self.ask(Method::POST, "/session", "", Some(body), "203.0.113.7")
            .await
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> Response {
        self.ask(method, path, cookie, body, "203.0.113.7").await
    }

    /// Signs `ops` in for the first time and gives them their password.
    async fn ready(&self) -> String {
        let first = cookie(&self.sign_in("ops", FIRST).await);
        let body = json!({ "current": FIRST, "new": OWN });
        let r = self
            .send(Method::PUT, "/password", &first, Some(body))
            .await;
        assert_eq!(r.status(), StatusCode::OK);
        cookie(&r)
    }
}

/// The `name=value` of the cookie an answer sets.
fn cookie(r: &Response) -> String {
    let set = r.headers()[header::SET_COOKIE].to_str().expect("text");
    set.split(';').next().expect("pair").to_owned()
}

async fn body(r: Response) -> Value {
    r.json().await.expect("json")
}

/// Every route of the panel, with a method it takes.
fn routes() -> Vec<(Method, String)> {
    let mut all = vec![
        (Method::GET, "/session".to_owned()),
        (Method::PUT, "/password".to_owned()),
        (Method::GET, "/administrators".to_owned()),
        (Method::POST, "/administrators".to_owned()),
        (Method::GET, "/audit".to_owned()),
        (Method::GET, "/audit.csv".to_owned()),
        (Method::GET, "/state".to_owned()),
        (Method::GET, "/accounts/7".to_owned()),
        (Method::POST, "/run/speed".to_owned()),
        (Method::POST, "/run/stop".to_owned()),
        (Method::POST, "/session/active".to_owned()),
        (Method::GET, "/roster".to_owned()),
        (Method::PUT, "/roster".to_owned()),
        (Method::POST, "/roster/close".to_owned()),
    ];
    for what in ["reset-password", "disable", "enable", "close-sessions"] {
        all.push((Method::POST, format!("/administrators/x/{what}")));
    }
    all
}

/// A body every route that takes one accepts.
fn body_for(path: &str) -> Option<Value> {
    match path {
        "/password" => Some(json!({ "current": FIRST, "new": OWN })),
        "/administrators" => Some(json!({ "username": "night" })),
        "/run/speed" => Some(json!({ "speed": "2" })),
        "/run/stop" => Some(json!({ "runId": "r-1" })),
        "/roster" => Some(json!({ "revision": "0", "actors": null })),
        "/roster/close" => Some(json!({ "revision": "0", "actor": "a" })),
        _ => None,
    }
}

#[tokio::test]
async fn without_an_administrator_every_route_is_not_found() {
    let site = spawn(false).await;
    for (method, path) in routes() {
        let r = site.send(method, &path, "", body_for(&path)).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(
        site.sign_in("ops", FIRST).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn no_route_answers_without_a_session_and_a_guest_is_none() {
    let site = spawn(true).await;
    let guest = site
        .http
        .post(site.base.replace("/admin", "/guest"))
        .send()
        .await
        .expect("guest");
    let guest = cookie(&guest);
    let token = guest.split_once('=').expect("pair").1;
    let forged = format!("__Host-xynthex_admin={token}");
    for (method, path) in routes() {
        for cookie in ["", guest.as_str(), forged.as_str()] {
            let r = site
                .send(method.clone(), &path, cookie, body_for(&path))
                .await;
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{path}");
        }
        // The session comes first: what a route reads is not told to anyone.
        let r = site.send(method, &path, "", Some(json!([1]))).await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn the_first_password_opens_nothing_until_it_is_changed() {
    let site = spawn(true).await;
    let r = site.sign_in("OPS", FIRST).await;
    assert_eq!(r.status(), StatusCode::OK);
    let set = r.headers()[header::SET_COOKIE].to_str().expect("text");
    assert!(set.starts_with("__Host-xynthex_admin="), "{set}");
    assert!(
        set.ends_with("; Path=/; HttpOnly; SameSite=Strict; Max-Age=43200; Secure"),
        "{set}"
    );
    assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
    let first = cookie(&r);
    let me = body(r).await;
    assert_eq!(me["username"], "ops");
    assert_eq!(me["mustChangePassword"], true);

    for (method, path) in routes() {
        if path == "/session" || path == "/password" {
            continue;
        }
        let r = site.send(method, &path, &first, body_for(&path)).await;
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
    }
    for (current, new) in [(FIRST, "short"), (FIRST, FIRST), ("not the first one", OWN)] {
        let b = json!({ "current": current, "new": new });
        let r = site.send(Method::PUT, "/password", &first, Some(b)).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{current} {new}");
    }
    let b = json!({ "current": FIRST, "new": OWN });
    let r = site.send(Method::PUT, "/password", &first, Some(b)).await;
    assert_eq!(r.status(), StatusCode::OK);
    let own = cookie(&r);
    assert_eq!(body(r).await["mustChangePassword"], false);
    // The session of the first password ended with it.
    let old = site.send(Method::GET, "/session", &first, None).await;
    assert_eq!(old.status(), StatusCode::UNAUTHORIZED);
    let list = site.send(Method::GET, "/administrators", &own, None).await;
    assert_eq!(list.status(), StatusCode::OK);
    assert_eq!(
        site.sign_in("ops", FIRST).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_change_must_come_from_the_site_itself() {
    let site = spawn(true).await;
    let own = site.ready().await;
    for origin in [
        None,
        Some("https://evil.test"),
        Some("https://venue.test.evil.test"),
    ] {
        for (method, path) in routes() {
            if method == Method::GET {
                continue;
            }
            let mut r = site
                .http
                .request(method, format!("{}{path}", site.base))
                .header(header::COOKIE, &own)
                .json(&body_for(&path).unwrap_or(Value::Null));
            if let Some(o) = origin {
                r = r.header(header::ORIGIN, o);
            }
            let r = r.send().await.expect("answer");
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path} {origin:?}");
        }
    }
    assert_eq!(site.db.admin_count().expect("count"), 1);
}

#[tokio::test]
async fn a_wrong_sign_in_never_says_what_was_wrong_and_then_waits() {
    let site = spawn(true).await;
    let mut said = Vec::new();
    for (username, password) in [
        ("ops", "wrong password"),
        ("nobody", "wrong password"),
        ("not a username", FIRST),
        ("ops", ""),
        ("ops", "x".repeat(5_000).as_str()),
    ] {
        let r = site.sign_in(username, password).await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{username}");
        said.push(body(r).await["error"].clone());
    }
    said.dedup();
    assert_eq!(said, ["username or password is wrong"]);
    // The right password waits too.
    let r = site.sign_in("ops", FIRST).await;
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.headers()[header::RETRY_AFTER], "60");
    // Another address does not.
    let b = json!({ "username": "ops", "password": FIRST });
    let other = site
        .ask(Method::POST, "/session", "", Some(b), "203.0.113.8")
        .await;
    assert_eq!(other.status(), StatusCode::OK);

    // The log keeps the failures, and no text that was typed and is nobody's.
    let (log, _) = site
        .db
        .admin_audit_page(&xynthex_auth::admin_db::AuditFilter::default(), 50)
        .expect("log");
    let refused: Vec<&str> = log
        .iter()
        .filter(|e| e.result == "refused")
        .map(|e| e.by.as_str())
        .collect();
    assert_eq!(refused, ["ops", "ops", "unknown", "unknown", "ops"]);
    assert_eq!(log.iter().filter(|e| e.result == "limited").count(), 1);
}

#[tokio::test]
async fn an_administrator_adds_resets_and_disables_another() {
    let site = spawn(true).await;
    let own = site.ready().await;
    let post = |path: String, b: Option<Value>| {
        site.send(Method::POST, Box::leak(path.into_boxed_str()), &own, b)
    };

    let r = post(
        "/administrators".into(),
        Some(json!({ "username": "night" })),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let made = body(r).await;
    let id = made["administrator"]["id"].as_str().expect("id").to_owned();
    let first = made["temporaryPassword"].as_str().expect("text").to_owned();
    let again = post(
        "/administrators".into(),
        Some(json!({ "username": "Night" })),
    )
    .await;
    assert_eq!(again.status(), StatusCode::CONFLICT);
    let odd = post("/administrators".into(), Some(json!({ "username": "a b" }))).await;
    assert_eq!(odd.status(), StatusCode::BAD_REQUEST);

    let theirs = site.sign_in("night", &first).await;
    assert_eq!(theirs.status(), StatusCode::OK);
    let theirs = cookie(&theirs);
    let live = || site.send(Method::GET, "/session", &theirs, None);
    assert_eq!(live().await.status(), StatusCode::OK);

    // A reset ends their sessions and their password.
    let r = post(format!("/administrators/{id}/reset-password"), None).await;
    assert_eq!(r.status(), StatusCode::OK);
    let second = body(r).await["temporaryPassword"]
        .as_str()
        .expect("text")
        .to_owned();
    assert_ne!(first, second);
    assert_eq!(live().await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        site.sign_in("night", &first).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let theirs = cookie(&site.sign_in("night", &second).await);

    // Disabled: signed out, and the right password is a wrong one.
    let r = post(format!("/administrators/{id}/disable"), None).await;
    assert_eq!(body(r).await["administrator"]["disabled"], true);
    let gone = site.send(Method::GET, "/session", &theirs, None).await;
    assert_eq!(gone.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        site.sign_in("night", &second).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let r = post(format!("/administrators/{id}/enable"), None).await;
    assert_eq!(body(r).await["administrator"]["disabled"], false);
    assert_eq!(
        site.sign_in("night", &second).await.status(),
        StatusCode::OK
    );
    let r = post(format!("/administrators/{id}/close-sessions"), None).await;
    assert_eq!(body(r).await["administrator"]["sessions"], 0);

    // Nobody does it to themselves, nor to nobody.
    let list = body(site.send(Method::GET, "/administrators", &own, None).await).await;
    let me = list["administrators"][1]["id"].as_str().expect("id");
    assert_eq!(list["administrators"][1]["username"], "ops");
    for what in ["disable", "reset-password"] {
        let r = post(format!("/administrators/{me}/{what}"), None).await;
        assert_eq!(r.status(), StatusCode::CONFLICT, "{what}");
        let r = post(format!("/administrators/none/{what}"), None).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{what}");
    }

    // What was done is in the log, with no password.
    let r = site
        .send(
            Method::GET,
            "/audit?area=administrators&by=ops&limit=2",
            &own,
            None,
        )
        .await;
    let log = body(r).await;
    assert_eq!(log["total"], 6, "{log}");
    assert_eq!(log["entries"][0]["action"], "Close sessions");
    assert_eq!(log["entries"][0]["target"], "night");
    assert_eq!(log["entries"][0]["before"], "1 session");
    let last = log["entries"][1]["id"].as_i64().expect("id");
    let r = site
        .send(
            Method::GET,
            &format!("/audit?area=administrators&by=ops&before={last}"),
            &own,
            None,
        )
        .await;
    assert_eq!(body(r).await["entries"].as_array().expect("rows").len(), 4);
    let r = site.send(Method::GET, "/audit.csv", &own, None).await;
    assert_eq!(r.headers()[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    let text = r.text().await.expect("text");
    assert!(text.starts_with("id,unix_time,utc_time,by,area,"), "{text}");
    for secret in [FIRST, OWN, first.as_str(), second.as_str()] {
        assert!(!text.contains(secret), "the log holds a password");
    }
}

#[tokio::test]
async fn signing_out_ends_the_session() {
    let site = spawn(true).await;
    let own = site.ready().await;
    let r = site.send(Method::DELETE, "/session", &own, None).await;
    assert_eq!(r.status(), StatusCode::OK);
    let set = r.headers()[header::SET_COOKIE].to_str().expect("text");
    assert!(set.contains("Max-Age=0"), "{set}");
    let r = site.send(Method::GET, "/session", &own, None).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

/// The log names the system `unknown` and `deployment`: nobody new gets
/// either, in any case of its letters, and one made before signs in.
#[tokio::test]
async fn a_name_of_the_log_is_reserved_but_for_one_who_has_it() {
    let site = spawn(true).await;
    let own = site.ready().await;
    for name in ["unknown", "deployment", "Unknown", " DEPLOYMENT "] {
        let add = Some(json!({ "username": name }));
        let r = site.send(Method::POST, "/administrators", &own, add).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{name}");
        assert_eq!(body(r).await["error"], "That username is reserved.");
    }
    let near = Some(json!({ "username": "unknown-2" }));
    let r = site.send(Method::POST, "/administrators", &own, near).await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let theirs = hash_password("their password", COST).expect("hash");
    site.db
        .admin_create("unknown", &theirs, "ops", now_unix_secs())
        .expect("create")
        .expect("made");
    let r = site.sign_in("unknown", "their password").await;
    assert_eq!(r.status(), StatusCode::OK);
}

/// A disabled administrator who tries to sign in is in the log by name, and
/// nothing they or anyone see tells them from a username nobody has.
#[tokio::test]
async fn a_disabled_administrator_is_named_in_the_log_only() {
    let site = spawn(true).await;
    let theirs = hash_password("their password", COST).expect("hash");
    let night = site
        .db
        .admin_create("night", &theirs, "ops", now_unix_secs())
        .expect("create")
        .expect("made");
    site.db
        .admin_set_disabled(&night.id, true, "ops", now_unix_secs())
        .expect("disable")
        .expect("done");
    let mut said = Vec::new();
    for (username, password) in [
        ("NIGHT", "their password"),
        ("night", "another one"),
        ("nobody-here", "their password"),
        ("ops", "another one"),
    ] {
        let r = site.sign_in(username, password).await;
        let status = r.status();
        let mut headers: Vec<String> = r.headers().keys().map(ToString::to_string).collect();
        headers.sort();
        said.push((status, headers, r.text().await.expect("text")));
    }
    said.dedup();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].0, StatusCode::UNAUTHORIZED);
    let filter = xynthex_auth::admin_db::AuditFilter {
        area: Some("sign_in".to_owned()),
        ..Default::default()
    };
    let (log, _) = site.db.admin_audit_page(&filter, 50).expect("log");
    let kept: Vec<_> = log
        .iter()
        .map(|e| (e.by.as_str(), e.result.as_str(), e.reason.as_str()))
        .collect();
    assert_eq!(
        kept,
        [
            ("ops", "refused", ""),
            ("unknown", "refused", ""),
            ("night", "refused", "disabled"),
            ("night", "refused", "disabled"),
        ]
    );
    assert!(!format!("{log:?}").contains("nobody-here"));
}

/// While the next run waits for the verification of an earlier one, a
/// change of the run is refused with a reason to read, kept in the log.
#[tokio::test]
async fn a_run_that_waits_for_a_verification_refuses_with_a_reason() {
    use axum::routing::{get, post};
    let held = || async {
        let said = json!({ "reason": "waiting for verification of run 7f3a0142-0000" });
        (StatusCode::SERVICE_UNAVAILABLE, axum::Json(said))
    };
    let app = axum::Router::new()
        .route(
            "/api/v1/status",
            get(|| async {
                axum::Json(json!({ "runId": "r-1", "phase": "starting",
                    "waitingFor": "verification", "waitingOn": "7f3a0142-0000" }))
            }),
        )
        .route("/api/v1/run/speed", post(held))
        .route("/api/v1/run/stop", post(held));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let serve = format!("http://{}/", listener.local_addr().expect("addr"));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let site = spawn_with(true, Some(serve)).await;
    let me = site.ready().await;
    let why = "the next run has not started: it waits for run 7f3a0142 to finish verifying";
    for (path, sent) in [
        ("/run/speed", json!({ "speed": "2" })),
        ("/run/stop", json!({ "runId": "r-1" })),
    ] {
        let r = site.send(Method::POST, path, &me, Some(sent)).await;
        assert_eq!(r.status(), StatusCode::CONFLICT, "{path}");
        assert_eq!(body(r).await["error"], why, "{path}");
    }
    let log = body(site.send(Method::GET, "/audit?area=run", &me, None).await).await;
    assert_eq!(log["total"], 2, "{log}");
    for e in log["entries"].as_array().expect("entries") {
        assert_eq!(
            (&e["result"], &e["reason"]),
            (&json!("refused"), &json!(why))
        );
    }
}

/// A `serve` that answers the operator only, and the changes it was sent.
async fn fake_serve() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    type Sent = std::sync::Arc<std::sync::Mutex<Vec<String>>>;
    async fn change(
        axum::extract::State(sent): axum::extract::State<Sent>,
        uri: axum::http::Uri,
        headers: HeaderMap,
        body: String,
    ) -> (StatusCode, axum::Json<Value>) {
        if headers[header::AUTHORIZATION] != "Bearer the operator" {
            return (StatusCode::UNAUTHORIZED, axum::Json(json!({})));
        }
        let mut sent = sent.lock().expect("lock");
        sent.push(format!("{} {body}", uri.path()));
        // The run ends with the second change.
        let code = if sent.len() > 2 {
            StatusCode::CONFLICT
        } else {
            StatusCode::ACCEPTED
        };
        (code, axum::Json(json!({ "accepted": true })))
    }
    async fn kept() -> axum::Json<Value> {
        let one = json!([{ "id": "a", "name": "first", "enabled": true }]);
        let closing = json!([{ "id": "a", "name": "first", "state": "closing", "left": "1.5" }]);
        axum::Json(json!({
            "revision": "3", "actors": one, "factory": one, "live": { "actors": closing },
            "running": { "actors": [
                { "id": "a", "name": "first", "enabled": true,
                  "actor": { "type": "maker", "limit": 15_000 } },
                { "id": "r", "name": "runs", "enabled": true },
            ] },
        }))
    }
    async fn close(axum::Json(v): axum::Json<Value>) -> (StatusCode, axum::Json<Value>) {
        if v["actor"] == "a" && v["revision"] == "3" {
            return (StatusCode::OK, axum::Json(json!({ "revision": "3" })));
        }
        let said = json!({ "error": "it is not closing", "actor": v["actor"] });
        (StatusCode::BAD_REQUEST, axum::Json(said))
    }
    async fn keep(axum::Json(v): axum::Json<Value>) -> (StatusCode, axum::Json<Value>) {
        if v["revision"] != "3" {
            let said = json!({ "error": "the roster changed since it was read", "actor": null });
            return (StatusCode::CONFLICT, axum::Json(said));
        }
        if v["actors"][0]["enabled"] == "odd" {
            let said = json!({ "error": "enabled", "actor": "a" });
            return (StatusCode::BAD_REQUEST, axum::Json(said));
        }
        // Asked for now, one waits; the other was waiting before.
        if v["now"] == json!(["a"]) {
            let waiting = json!([
                { "id": "a", "name": "first", "reason": "no account left" },
                { "id": "b", "name": "second", "reason": "another book" },
            ]);
            let said = json!({ "revision": "4", "live": { "waiting": waiting } });
            return (StatusCode::OK, axum::Json(said));
        }
        if v["now"] == json!(["a", "nobody"]) {
            let said = json!({ "error": "no such actor", "actor": "nobody" });
            return (StatusCode::BAD_REQUEST, axum::Json(said));
        }
        assert!(v.get("now").is_none() || v["now"] == json!(["a", "r"]));
        (StatusCode::OK, axum::Json(json!({ "revision": "4" })))
    }
    let sent = Sent::default();
    let app = axum::Router::new()
        .route(
            "/api/v1/status",
            get(|| async { axum::Json(json!({ "runId": "r-1", "k": "1", "phase": "live" })) }),
        )
        .route(
            "/api/v1/admin/state",
            get(|h: HeaderMap| async move {
                assert_eq!(h[header::AUTHORIZATION], "Bearer the operator");
                axum::Json(json!({ "runId": "r-1", "actors": [] }))
            }),
        )
        .route(
            "/api/v1/admin/accounts/7",
            get(|| async { axum::Json(json!({ "account": { "id": 7 }, "positions": [] })) }),
        )
        .route("/api/v1/run/speed", post(change))
        .route("/api/v1/run/stop", post(change))
        .route("/api/v1/admin/roster", get(kept).put(keep))
        .route("/api/v1/admin/roster/close", post(close))
        .with_state(sent.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/"), sent)
}

#[tokio::test]
async fn the_panel_shows_the_venue_and_who_its_accounts_belong_to() {
    let (serve, _) = fake_serve().await;
    let site = spawn_with(true, Some(serve)).await;
    let guest = site
        .http
        .post(site.base.replace("/admin", "/guest"))
        .send()
        .await
        .expect("guest");
    assert!(guest.status().is_success());
    let now = now_unix_secs();
    site.db
        .upsert_google_user("sub", "ana@example.com", Some("Ana"), now)
        .expect("user");
    let me = site.ready().await;
    let v = body(site.send(Method::GET, "/state", &me, None).await).await;
    assert_eq!(
        (&v["run"]["k"], &v["venue"]["runId"]),
        (&json!("1"), &json!("r-1"))
    );
    let who: Vec<_> = v["users"]
        .as_array()
        .expect("users")
        .iter()
        .map(|u| (u["kind"].clone(), u["email"].clone()))
        .collect();
    assert_eq!(
        who,
        [
            (json!("temporary"), Value::Null),
            (json!("google"), json!("a***@example.com"))
        ]
    );
    assert!(!v.to_string().contains("the operator"));
    let r = site.send(Method::GET, "/accounts/7", &me, None).await;
    assert_eq!(body(r).await["account"]["id"], 7);
    for none in ["/accounts/8", "/accounts/x"] {
        let r = site.send(Method::GET, none, &me, None).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{none}");
    }
}

#[tokio::test]
async fn without_serve_the_state_is_empty_and_nothing_can_be_changed() {
    let site = spawn(true).await;
    let me = site.ready().await;
    let r = site.send(Method::GET, "/state", &me, None).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(
        body(r).await,
        json!({ "run": null, "venue": null, "users": [] })
    );
    let run = Some(json!({ "runId": "r-1" }));
    let r = site.send(Method::POST, "/run/stop", &me, run).await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let r = site.send(Method::POST, "/session/active", &me, None).await;
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_change_of_the_run_is_one_line_of_the_log() {
    let (serve, sent) = fake_serve().await;
    let site = spawn_with(true, Some(serve)).await;
    let me = site.ready().await;
    let speed = |k: Value| Some(json!({ "speed": k }));
    for bad in [json!("1000"), json!("0"), json!(2)] {
        let r = site
            .send(Method::POST, "/run/speed", &me, speed(bad.clone()))
            .await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{bad}");
    }
    assert!(sent.lock().expect("lock").is_empty());
    let r = site
        .send(Method::POST, "/run/speed", &me, speed(json!("2")))
        .await;
    assert_eq!(r.status(), StatusCode::OK);
    // The run of an old page is not the one under way.
    let old = Some(json!({ "runId": "r-0" }));
    let r = site.send(Method::POST, "/run/stop", &me, old).await;
    assert_eq!(r.status(), StatusCode::CONFLICT);
    assert_eq!(sent.lock().expect("lock").len(), 1);
    for want in [StatusCode::OK, StatusCode::CONFLICT] {
        let run = Some(json!({ "runId": "r-1" }));
        let r = site.send(Method::POST, "/run/stop", &me, run).await;
        assert_eq!(r.status(), want);
    }
    assert_eq!(
        *sent.lock().expect("lock"),
        [
            r#"/api/v1/run/speed {"k":"2"}"#,
            "/api/v1/run/stop {}",
            "/api/v1/run/stop {}"
        ]
    );
    let v = body(site.send(Method::GET, "/audit?area=run", &me, None).await).await;
    let line = |e: &Value| {
        ["action", "target", "before", "after", "result"]
            .map(|k| e[k].as_str().expect("text").to_owned())
    };
    let log: Vec<_> = v["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(line)
        .collect();
    let want = [
        ["Stop run", "r-1", "", "stopped", "no live run"],
        ["Stop run", "r-1", "", "stopped", "ok"],
        ["Change speed", "r-1", "1x", "2x", "ok"],
    ];
    assert_eq!(log, want);
    assert_eq!(v["total"], 3);
}

#[tokio::test]
async fn a_change_of_the_actors_is_recorded_with_what_changed() {
    let (serve, _) = fake_serve().await;
    let site = spawn_with(true, Some(serve)).await;
    let me = site.ready().await;
    let r = site.send(Method::GET, "/roster", &me, None).await;
    assert_eq!(body(r).await["revision"], "3");
    let change = |revision: &str, enabled: Value| {
        let actors = json!([{ "id": "a", "name": "first", "enabled": enabled }]);
        Some(json!({ "revision": revision, "actors": actors }))
    };
    for (sent, status, said) in [
        (
            change("2", json!(false)),
            StatusCode::CONFLICT,
            json!({ "error": "the roster changed since it was read", "actor": null }),
        ),
        (
            change("3", json!("odd")),
            StatusCode::BAD_REQUEST,
            json!({ "error": "enabled", "actor": "a" }),
        ),
        (
            change("3", json!(false)),
            StatusCode::OK,
            json!({ "revision": "4" }),
        ),
    ] {
        let r = site.send(Method::PUT, "/roster", &me, sent).await;
        assert_eq!(r.status(), status);
        assert_eq!(body(r).await, said);
    }
    // Without its actors a body does not go back to those of the build.
    let cut = Some(json!({ "revision": "3" }));
    let r = site.send(Method::PUT, "/roster", &me, cut).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let said = body(r).await["error"].as_str().map(str::to_owned);
    assert!(said.is_some_and(|e| e.contains("actors")));
    let log = body(site.send(Method::GET, "/audit", &me, None).await).await;
    let last = &log["entries"][0];
    assert_eq!(
        (&last["area"], &last["target"], &last["result"]),
        (&json!("actors"), &json!("first"), &json!("ok"))
    );
    let change = json!({ "actor": "first", "type": "", "change": "changed", "enabled": false });
    assert_eq!(last["changes"], json!({ "actors": [change], "cut": 0 }));
    // The CSV has it whole too.
    let r = site.send(Method::GET, "/audit.csv", &me, None).await;
    let text = r.text().await.expect("csv");
    let row = text.lines().nth(1).expect("row");
    assert!(
        row.ends_with(r#""ok","","first","deactivated","","","","""#),
        "{row}"
    );
    assert_eq!(
        (&last["before"], &last["after"]),
        (&json!("revision 3"), &json!("revision 4"))
    );
    // The two refused before it say why.
    let why = |n: usize| (&log["entries"][n]["result"], &log["entries"][n]["reason"]);
    let refused = json!("refused");
    assert_eq!(why(1), (&refused, &json!("a: enabled")));
    assert_eq!(
        why(2),
        (&refused, &json!("the roster changed since it was read"))
    );
}

/// Several removed now, one of them only saved and another only in the run
/// (P65): all of them are in the log, and one that is nowhere is refused.
#[tokio::test]
async fn several_removed_now_are_all_recorded() {
    let (serve, _) = fake_serve().await;
    let site = spawn_with(true, Some(serve)).await;
    let me = site.ready().await;
    for (now, status) in [
        (["a", "nobody"], StatusCode::BAD_REQUEST),
        (["a", "r"], StatusCode::OK),
    ] {
        let sent = json!({ "revision": "3", "actors": [], "now": now });
        let r = site.send(Method::PUT, "/roster", &me, Some(sent)).await;
        assert_eq!(r.status(), status, "{now:?}");
    }
    let log = body(site.send(Method::GET, "/audit", &me, None).await).await;
    let (last, refused) = (&log["entries"][0], &log["entries"][1]);
    assert_eq!(
        (&last["action"], &last["target"], &last["result"]),
        (
            &json!("Change actors now"),
            &json!("2 actors"),
            &json!("ok")
        )
    );
    let gone = last["changes"]["actors"].as_array().expect("a list");
    let gone: Vec<_> = gone.iter().map(|c| (&c["actor"], &c["change"])).collect();
    let removed = json!("removed");
    assert_eq!(
        gone,
        [(&json!("first"), &removed), (&json!("runs"), &removed)]
    );
    assert_eq!(refused["reason"], "nobody: no such actor");
}

/// ADR 0033 section 4: a change for the run under way says so in the log,
/// with what of it waits for the next one, and so does a position closed at
/// once.
#[tokio::test]
async fn a_change_of_the_run_under_way_is_recorded_with_what_waits() {
    let (serve, _) = fake_serve().await;
    let site = spawn_with(true, Some(serve)).await;
    let me = site.ready().await;
    let actors = json!([{ "id": "a", "name": "first", "enabled": false,
        "actor": { "type": "maker", "limit": 48_000 } }]);
    let sent = json!({ "revision": "3", "actors": actors, "now": ["a"] });
    let r = site.send(Method::PUT, "/roster", &me, Some(sent)).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(body(r).await["live"]["waiting"][0]["id"], "a");
    for (actor, status) in [("a", StatusCode::OK), ("b", StatusCode::BAD_REQUEST)] {
        let sent = json!({ "revision": "3", "actor": actor });
        let r = site
            .send(Method::POST, "/roster/close", &me, Some(sent))
            .await;
        assert_eq!(r.status(), status, "{actor}");
    }
    let log = body(
        site.send(Method::GET, "/audit?area=actors", &me, None)
            .await,
    )
    .await;
    let line = |n: usize| {
        ["action", "target", "before", "after", "result", "reason"]
            .map(|k| log["entries"][n][k].as_str().unwrap_or("").to_owned())
    };
    assert_eq!(
        line(0),
        [
            "Close position now",
            "b",
            "",
            "",
            "refused",
            "b: it is not closing"
        ]
    );
    assert_eq!(
        line(1),
        [
            "Close position now",
            "first",
            "1.5 XYZ open",
            "closing at once",
            "ok",
            ""
        ]
    );
    let why = "at the next run: first: no account left";
    let want = [
        "Change actors now",
        "first",
        "revision 3",
        "revision 4",
        "ok",
        why,
    ];
    assert_eq!(line(2), want);
    let change = &log["entries"][2]["changes"]["actors"][0];
    assert_eq!(change["enabled"], false);
    // From what runs, whatever was saved (N266).
    assert_eq!(
        change["fields"],
        json!([{ "key": "limit", "old": "15000", "new": "48000" }])
    );
}
