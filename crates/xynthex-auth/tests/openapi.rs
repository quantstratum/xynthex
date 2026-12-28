//! Issue #4: the committed OpenAPI document of the account endpoints,
//! `openapi/xynthex-auth.json` at the workspace root, is what the code
//! generates; it documents every public route of the router and no admin
//! or internal one; every documented route is routed; and the answers of a
//! guest's whole lifecycle conform to it.
//!
//! To regenerate the document after changing an answer or an annotation:
//!
//! ```text
//! XYNTHEX_OPENAPI_WRITE=1 cargo test -p xynthex-auth --test openapi
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use xynthex_auth::db::AuthDb;
use xynthex_auth::server::{AppState, AuthServerConfig, PublicEndpoints, router};
use xynthex_gateway::auth::SignedTokenSigner;
use xynthex_gateway::rate_limit::RateLimitPolicy;

/// The routes the document leaves out on purpose: the admins' bot
/// configuration and the operator's internal read of it.
const NOT_DOCUMENTED: [&str; 2] = ["/auth/admin/config", "/internal/admin-config"];

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../openapi/xynthex-auth.json")
}

fn doc() -> Value {
    serde_json::to_value(xynthex_auth::openapi::document()).expect("json")
}

#[test]
fn the_committed_document_is_the_generated_one() {
    let generated = xynthex_auth::openapi::document_json().expect("the document serializes");
    let path = committed();
    if std::env::var_os("XYNTHEX_OPENAPI_WRITE").is_some() {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("openapi/");
        std::fs::write(&path, &generated).expect("write the document");
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        on_disk == generated,
        "{} is not what the code generates; regenerate it with\n\n    \
         XYNTHEX_OPENAPI_WRITE=1 cargo test -p xynthex-auth --test openapi\n\n\
         and commit the result",
        path.display()
    );
}

/// The `.route("...")` paths of the router, read from its source.
fn routed() -> BTreeSet<String> {
    let src =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/server.rs"))
            .expect("server.rs");
    let mut out = BTreeSet::new();
    let mut rest = src.as_str();
    while let Some(at) = rest.find(".route(") {
        rest = &rest[at + ".route(".len()..];
        let open = rest.find('"').expect("a path literal");
        let tail = &rest[open + 1..];
        let close = tail.find('"').expect("a closed literal");
        out.insert(tail[..close].to_owned());
        rest = &tail[close..];
    }
    out
}

#[test]
fn every_public_route_is_documented_and_no_other() {
    let doc = doc();
    let documented: BTreeSet<String> = doc["paths"]
        .as_object()
        .expect("paths")
        .keys()
        .cloned()
        .collect();
    let routed = routed();
    assert!(routed.len() > 10, "the scan read the router: {routed:?}");
    let public: BTreeSet<String> = routed
        .iter()
        .filter(|p| !NOT_DOCUMENTED.contains(&p.as_str()))
        .cloned()
        .collect();
    assert_eq!(documented, public, "documented paths against the router's");
    for p in NOT_DOCUMENTED {
        assert!(
            routed.contains(p),
            "{p} is still routed (update NOT_DOCUMENTED)"
        );
    }
    assert_eq!(doc["openapi"], "3.1.0");
    assert_eq!(doc["info"]["version"], env!("CARGO_PKG_VERSION"));
}

async fn spawn() -> String {
    let cfg = AuthServerConfig {
        public_url: "http://127.0.0.1".to_owned(),
        serve_url: None,
        operator_token: None,
        google: None,
        guest_enabled: true,
        admin_emails: BTreeSet::new(),
        endpoints: PublicEndpoints {
            api_origin: "https://example.test:8444".to_owned(),
            fix_endpoint: "example.test:9878".to_owned(),
            sbe_oe_endpoint: "example.test:9879".to_owned(),
            sbe_md_endpoint: "example.test:9880".to_owned(),
        },
        rate_limit: RateLimitPolicy::Disabled,
        guest_limit: xynthex_gateway::edge_limits::RateLimiter::default(),
    };
    let state = AppState::new(
        AuthDb::open_in_memory().expect("db"),
        SignedTokenSigner::from_bytes(&[7_u8; 32]),
        cfg,
    )
    .expect("state");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    format!("http://{addr}")
}

/// One request; the status, the `Set-Cookie` pair and the JSON body
/// (`Null` when the body is not JSON).
async fn call(
    client: &reqwest::Client,
    base: &str,
    method: Method,
    path: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Option<String>, String) {
    let mut req = client.request(method, format!("{base}{path}"));
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let resp = req.send().await.expect("send");
    let status = resp.status();
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::to_owned);
    (status, cookie, resp.text().await.expect("body"))
}

#[track_caller]
fn conforms(doc: &Value, path: &str, method: &str, status: StatusCode, body: &str) {
    let value: Value = serde_json::from_str(body).expect("a JSON answer");
    if let Err(e) = xynthex_ws::openapi::check_answer(doc, path, method, status.as_u16(), &value) {
        panic!("{e}\n{value:#}");
    }
}

#[tokio::test]
async fn every_documented_route_is_routed_and_answers_as_documented() {
    let base = spawn().await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let doc = doc();

    // The served document is the generated one.
    let (status, _, served) = call(
        &client,
        &base,
        Method::GET,
        "/auth/openapi.json",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(serde_json::from_str::<Value>(&served).expect("json"), doc);

    // Every documented operation is routed: an unrouted path is an empty
    // 404, a wrong method a 405. Without a session, a session path answers
    // its documented 401 (a body path refuses the missing body first).
    let mut methods = BTreeMap::new();
    for (path, item) in doc["paths"].as_object().expect("paths") {
        for (method, op) in item.as_object().expect("item") {
            methods.insert((path.clone(), method.clone()), op.clone());
        }
    }
    for ((path, method), op) in &methods {
        let url = path.replace("{id}", "no-such-key");
        let m = Method::from_bytes(method.to_uppercase().as_bytes()).expect("method");
        let (status, _, body) = call(&client, &base, m, &url, None, None).await;
        assert!(
            status != StatusCode::METHOD_NOT_ALLOWED
                && !(status == StatusCode::NOT_FOUND && body.is_empty()),
            "{method} {path} is documented but not routed ({status})"
        );
        let documented = op["responses"]
            .get(status.as_str())
            .is_some_and(Value::is_object);
        assert!(documented, "{method} {path}: {status} is not documented");
        if status == StatusCode::UNAUTHORIZED {
            conforms(&doc, path, method, status, &body);
        }
    }

    // A guest's lifecycle.
    for path in ["/auth/health", "/auth/config"] {
        let (status, _, body) = call(&client, &base, Method::GET, path, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        conforms(&doc, path, "get", status, &body);
    }
    let (status, cookie, body) =
        call(&client, &base, Method::POST, "/auth/guest", None, None).await;
    assert_eq!(status, StatusCode::CREATED);
    conforms(&doc, "/auth/guest", "post", status, &body);
    let cookie = cookie.expect("the session cookie");
    let c = Some(cookie.as_str());
    let steps: [(Method, &str, &str, Option<Value>, StatusCode); 9] = [
        (Method::GET, "/auth/me", "/auth/me", None, StatusCode::OK),
        (
            Method::PATCH,
            "/auth/account",
            "/auth/account",
            Some(json!({ "role": "market_maker", "cancel_on_disconnect": false })),
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/auth/gateway-token",
            "/auth/gateway-token",
            None,
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/auth/api-keys",
            "/auth/api-keys",
            Some(json!({ "label": "bot-1", "ttl_days": 2 })),
            StatusCode::CREATED,
        ),
        (
            Method::POST,
            "/auth/api-keys",
            "/auth/api-keys",
            Some(json!({ "label": "" })),
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::GET,
            "/auth/api-keys",
            "/auth/api-keys",
            None,
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/auth/deposit",
            "/auth/deposit",
            Some(json!({ "cash": 5, "base": 0 })),
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/auth/deposit",
            "/auth/deposit",
            Some(json!({ "cash": -1 })),
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::DELETE,
            "/auth/api-keys/{id}",
            "/auth/api-keys/no-such-key",
            None,
            StatusCode::NOT_FOUND,
        ),
    ];
    let mut key_id = None;
    for (method, path, url, body, want) in steps {
        let name = method.as_str().to_lowercase();
        let (status, _, answer) = call(&client, &base, method, url, c, body).await;
        assert_eq!(status, want, "{name} {url}: {answer}");
        conforms(&doc, path, &name, status, &answer);
        if status == StatusCode::CREATED {
            let v: Value = serde_json::from_str(&answer).expect("json");
            key_id = v["key"]["id"].as_str().map(str::to_owned);
        }
    }
    let key_id = key_id.expect("a key was created");
    let url = format!("/auth/api-keys/{key_id}");
    let (status, _, answer) = call(&client, &base, Method::DELETE, &url, c, None).await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/api-keys/{id}", "delete", status, &answer);
    // A revoked key stays listed, with its revocation time.
    let (_, _, listed) = call(&client, &base, Method::GET, "/auth/api-keys", c, None).await;
    conforms(&doc, "/auth/api-keys", "get", StatusCode::OK, &listed);
    let (status, _, answer) = call(&client, &base, Method::POST, "/auth/logout", c, None).await;
    assert_eq!(status, StatusCode::OK);
    conforms(&doc, "/auth/logout", "post", status, &answer);
    let (status, _, answer) = call(&client, &base, Method::GET, "/auth/me", c, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    conforms(&doc, "/auth/me", "get", status, &answer);
    // Google sign in is not configured here: its documented 404.
    for path in ["/auth/google/login", "/auth/google/callback"] {
        let (status, _, answer) = call(&client, &base, Method::GET, path, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        conforms(&doc, path, "get", status, &answer);
    }
}

/// Every `$ref` of the document names a schema it holds.
#[test]
fn every_reference_resolves() {
    fn walk(v: &serde_json::Value, doc: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(r) = m.get("$ref").and_then(serde_json::Value::as_str) {
                    let name = r.strip_prefix("#/components/schemas/").unwrap_or(r);
                    if doc["components"]["schemas"].get(name).is_none() {
                        out.push(r.to_owned());
                    }
                }
                for x in m.values() {
                    walk(x, doc, out);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, doc, out)),
            _ => {}
        }
    }
    let doc = doc();
    let mut dangling = Vec::new();
    walk(&doc, &doc, &mut dangling);
    assert!(dangling.is_empty(), "dangling references: {dangling:?}");
}
