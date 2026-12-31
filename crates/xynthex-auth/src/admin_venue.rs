//! The panel's view of the venue and its run control (ADR 0033): what
//! `serve` shows the operator, asked with the operator token this service
//! holds, so the browser never has it.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use xynthex_gateway::auth::now_unix_secs;

use crate::admin::{db_failed, require_admin, watching_admin};
use crate::admin_db::NewAudit;
use crate::db::UserKind;
use crate::server::{AppState, JsonBody, json_err};

/// The speeds an administrator chooses from: far from any at which the
/// venue falls behind.
const SPEEDS: [&str; 4] = ["0.5", "1", "2", "4"];

/// Why `serve` gave no answer to use.
enum NoAnswer {
    /// Nobody listens: `serve` restarts between two runs, or no address of
    /// it is configured.
    Down,
    /// It refused, with this status.
    Refused(StatusCode),
}

/// One request to `serve` with the operator token.
async fn ask(state: &AppState, path: &str, post: Option<Value>) -> Result<Value, NoAnswer> {
    let (Some(base), Some(op)) = (&state.cfg.serve_url, &state.cfg.operator_token) else {
        return Err(NoAnswer::Down);
    };
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let request = match post {
        Some(body) => state.http.post(url).json(&body),
        None => state.http.get(url),
    };
    let failed = |e: reqwest::Error| {
        // It names the internal address: for the log only.
        eprintln!("xynthex-auth: admin: {path}: {e}");
        NoAnswer::Down
    };
    let r = request.bearer_auth(op).send().await.map_err(failed)?;
    if !r.status().is_success() {
        return Err(NoAnswer::Refused(r.status()));
    }
    r.json().await.map_err(failed)
}

/// An address with its first letter only: enough to tell accounts apart.
fn masked(email: &str) -> String {
    let (name, domain) = email.split_once('@').unwrap_or((email, ""));
    let first: String = name.chars().take(1).collect();
    format!("{first}***@{domain}")
}

/// `GET /auth/admin/state`: the run and the venue as `serve` shows them,
/// each `null` while it does not answer, and who the accounts belong to.
/// The panel asks every few seconds, so it does not keep the session alive.
pub(crate) async fn state(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = watching_admin(&state, &headers) {
        return *r;
    }
    let users = match state.db.list_users() {
        Ok(u) => u,
        Err(e) => return db_failed(&e),
    };
    let (run, venue) = tokio::join!(
        ask(&state, "/api/v1/status", None),
        ask(&state, "/api/v1/admin/state", None)
    );
    let users: Vec<Value> = users
        .iter()
        .map(|u| {
            json!({
                "account": u.account_id,
                "kind": match u.kind {
                    UserKind::Google => "google",
                    UserKind::Guest => "temporary",
                },
                "email": u.email.as_deref().map(masked),
                "createdAt": u.created_at,
                "lastSeenAt": u.last_seen_at,
            })
        })
        .collect();
    Json(json!({ "run": run.ok(), "venue": venue.ok(), "users": users })).into_response()
}

/// `GET /auth/admin/accounts/{account}`: one account and its positions.
pub(crate) async fn account(
    State(state): State<AppState>,
    Path(account): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = watching_admin(&state, &headers) {
        return *r;
    }
    let Ok(id) = account.parse::<u32>() else {
        return json_err(StatusCode::NOT_FOUND, "no such account in this run");
    };
    match ask(&state, &format!("/api/v1/admin/accounts/{id}"), None).await {
        Ok(v) => Json(v).into_response(),
        Err(NoAnswer::Refused(StatusCode::NOT_FOUND)) => {
            json_err(StatusCode::NOT_FOUND, "no such account in this run")
        }
        Err(_) => no_run(),
    }
}

fn no_run() -> Response {
    json_err(
        StatusCode::CONFLICT,
        "no run is live: the next one starts in a moment",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpeedBody {
    speed: String,
}

/// `POST /auth/admin/run/speed`: the speed of the run under way.
pub(crate) async fn speed(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<SpeedBody>,
) -> Response {
    let admin = match require_admin(&state, &headers) {
        Ok((_, a)) => a.username,
        Err(r) => return *r,
    };
    if !SPEEDS.contains(&req.speed.as_str()) {
        return json_err(StatusCode::BAD_REQUEST, "speed: 0.5, 1, 2 or 4");
    }
    let body = json!({ "k": req.speed });
    let after = format!("{}x", req.speed);
    control(&state, &admin, "Change speed", &after, "speed", body).await
}

/// `POST /auth/admin/run/stop`: ends the run under way; the next one
/// starts by itself.
pub(crate) async fn stop(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_admin(&state, &headers) {
        Ok((_, a)) => {
            control(
                &state,
                &a.username,
                "Stop run",
                "stopped",
                "stop",
                json!({}),
            )
            .await
        }
        Err(r) => *r,
    }
}

/// One change of the run, in the audit log before it is sent and again with
/// its result: a service that dies in between leaves the first entry. It
/// runs to its end also when the browser goes away.
async fn control(
    state: &AppState,
    by: &str,
    action: &'static str,
    after: &str,
    what: &'static str,
    body: Value,
) -> Response {
    let (state, by, after) = (state.clone(), by.to_owned(), after.to_owned());
    let done = tokio::spawn(async move {
        let run = ask(&state, "/api/v1/status", None).await.ok();
        let text = |name: &str| run.as_ref().and_then(|r| r[name].as_str()).unwrap_or("");
        let before = match (what, text("k")) {
            ("speed", k) if !k.is_empty() => format!("{k}x"),
            _ => String::new(),
        };
        let write = |result: &str| {
            let entry = NewAudit {
                by: &by,
                area: "run",
                action,
                target: text("runId"),
                before: &before,
                after: &after,
                result,
            };
            state.db.admin_audit(&entry, now_unix_secs())
        };
        if let Err(e) = write("requested") {
            return db_failed(&e);
        }
        let answer = ask(&state, &format!("/api/v1/run/{what}"), Some(body)).await;
        let (result, response) = match answer {
            Ok(_) => ("ok", Json(json!({ "accepted": true })).into_response()),
            Err(NoAnswer::Down | NoAnswer::Refused(StatusCode::CONFLICT)) => {
                ("no live run", no_run())
            }
            Err(NoAnswer::Refused(s)) => {
                eprintln!("xynthex-auth: admin: run {what}: serve answered {s}");
                let said = json_err(StatusCode::BAD_GATEWAY, "the venue refused it");
                ("refused", said)
            }
        };
        if let Err(e) = write(result) {
            return db_failed(&e);
        }
        response
    });
    done.await
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "the change failed"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_email_keeps_its_first_letter_and_its_domain() {
        assert_eq!(super::masked("ana@example.com"), "a***@example.com");
        assert_eq!(super::masked("odd"), "o***@");
    }
}
