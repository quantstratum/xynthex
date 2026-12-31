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
    let cfg = AuthServerConfig {
        public_url: format!("{SITE}/"),
        serve_url: None,
        operator_token: None,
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
    assert!(text.starts_with("id,unix_time,by,area,"), "{text}");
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
