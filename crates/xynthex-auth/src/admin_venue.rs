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
use crate::admin_changes::{RosterChange, short};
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
    /// It refused, with this status and what it said.
    Refused(StatusCode, Value),
}

/// A change to send.
enum Change {
    Post(Value),
    Put(Value),
}

/// What `serve` said when it refused, for the audit log: one line, at most
/// this many characters of it.
const REASON_CHARS: usize = 200;

/// Why it refused, in its words: a control of the run says `reason`, the
/// actors `error` and which one.
fn reason_of(said: &Value) -> String {
    let why = said["error"].as_str().or(said["reason"].as_str());
    let why = match (why, said["actor"].as_str()) {
        (Some(w), Some(actor)) => format!("{actor}: {w}"),
        (Some(w), None) => w.to_owned(),
        (None, _) => return String::new(),
    };
    short(&why, REASON_CHARS)
}

/// What to say while the next run waits for the verification of an earlier
/// one; `None` when that is not why `serve` refused.
fn waiting(run: Option<&Value>, status: StatusCode, said: &Value) -> Option<String> {
    let held = status == StatusCode::SERVICE_UNAVAILABLE
        && said["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("waiting for verification"));
    held.then(|| {
        let on = run.and_then(|r| r["waitingOn"].as_str());
        // As the panel names a run: by its first eight characters.
        let of = on.map_or("an earlier run".to_owned(), |id| {
            format!("run {}", id.chars().take(8).collect::<String>())
        });
        format!("the next run has not started: it waits for {of} to finish verifying")
    })
}

/// One request to `serve` with the operator token.
async fn ask(state: &AppState, path: &str, change: Option<Change>) -> Result<Value, NoAnswer> {
    let (Some(base), Some(op)) = (&state.cfg.serve_url, &state.cfg.operator_token) else {
        return Err(NoAnswer::Down);
    };
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let request = match change {
        Some(Change::Post(body)) => state.http.post(url).json(&body),
        Some(Change::Put(body)) => state.http.put(url).json(&body),
        None => state.http.get(url),
    };
    let failed = |e: reqwest::Error| {
        // It names the internal address: for the log only.
        eprintln!("xynthex-auth: admin: {path}: {e}");
        NoAnswer::Down
    };
    let r = request.bearer_auth(op).send().await.map_err(failed)?;
    if !r.status().is_success() {
        let status = r.status();
        return Err(NoAnswer::Refused(
            status,
            r.json().await.unwrap_or_default(),
        ));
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
        Err(NoAnswer::Refused(StatusCode::NOT_FOUND, _)) => {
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
    control(&state, &admin, "Change speed", &after, None, "speed", body).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct StopBody {
    run_id: String,
}

/// `POST /auth/admin/run/stop`: ends the run named, if it is the one under
/// way; the next one starts by itself.
pub(crate) async fn stop(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<StopBody>,
) -> Response {
    match require_admin(&state, &headers) {
        Ok((_, a)) => {
            control(
                &state,
                &a.username,
                "Stop run",
                "stopped",
                Some(req.run_id),
                "stop",
                json!({}),
            )
            .await
        }
        Err(r) => *r,
    }
}

/// One change of the run, in the audit log before it is sent and again with
/// its result: a service that dies in between leaves the first entry. With
/// `only`, another run than that one is left alone. It runs to its end also when the browser goes away.
async fn control(
    state: &AppState,
    by: &str,
    action: &'static str,
    after: &str,
    only: Option<String>,
    what: &'static str,
    body: Value,
) -> Response {
    let (state, by, after) = (state.clone(), by.to_owned(), after.to_owned());
    let done = tokio::spawn(async move {
        let run = ask(&state, "/api/v1/status", None).await.ok();
        let text = |name: &str| run.as_ref().and_then(|r| r[name].as_str()).unwrap_or("");
        if run.is_some() && only.is_some_and(|id| id != text("runId")) {
            return json_err(StatusCode::CONFLICT, "that run has already ended");
        }
        let before = match (what, text("k")) {
            ("speed", k) if !k.is_empty() => format!("{k}x"),
            _ => String::new(),
        };
        let entry = NewAudit {
            by: &by,
            area: "run",
            action,
            target: text("runId"),
            before: &before,
            after: &after,
            result: "requested",
        };
        let request = match state.db.admin_audit(&entry, now_unix_secs()) {
            Ok(id) => id,
            Err(e) => return db_failed(&e),
        };
        let answer = ask(
            &state,
            &format!("/api/v1/run/{what}"),
            Some(Change::Post(body)),
        )
        .await;
        let (result, reason, response) = match answer {
            Ok(_) => (
                "ok",
                String::new(),
                Json(json!({ "accepted": true })).into_response(),
            ),
            Err(NoAnswer::Down | NoAnswer::Refused(StatusCode::CONFLICT, _)) => {
                ("no live run", String::new(), no_run())
            }
            Err(NoAnswer::Refused(s, said)) => {
                if let Some(why) = waiting(run.as_ref(), s, &said) {
                    let answer = json_err(StatusCode::CONFLICT, &why);
                    ("refused", why, answer)
                } else {
                    eprintln!("xynthex-auth: admin: run {what}: serve answered {s}");
                    let answer = json_err(StatusCode::BAD_GATEWAY, "the venue refused it");
                    ("refused", reason_of(&said), answer)
                }
            }
        };
        let answer = NewAudit { result, ..entry };
        if let Err(e) =
            state
                .db
                .admin_audit_answer(&answer, Some(request), &reason, now_unix_secs())
        {
            return db_failed(&e);
        }
        response
    });
    done.await
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "the change failed"))
}

/// `GET /auth/admin/roster`: the actors of the next run, those of the
/// build and which ones this run has.
pub(crate) async fn roster(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = watching_admin(&state, &headers) {
        return *r;
    }
    match ask(&state, ROSTER, None).await {
        Ok(v) => Json(v).into_response(),
        Err(NoAnswer::Refused(StatusCode::NOT_FOUND, _)) => json_err(
            StatusCode::NOT_FOUND,
            "the actors of this run cannot be changed",
        ),
        Err(_) => no_run(),
    }
}

const ROSTER: &str = "/api/v1/admin/roster";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RosterBody {
    revision: String,
    /// `null` goes back to the actors of the build; the key is required, so
    /// a body cut short does not.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    actors: Option<Vec<Value>>,
    /// The ids of those that change in the run under way too.
    #[serde(default)]
    now: Vec<String>,
}

/// Which changes asked for now wait for the next run, and why, for the audit
/// log; empty when none does.
fn left_waiting(kept: &Value, now: &[String]) -> String {
    let all = kept["live"]["waiting"].as_array();
    let asked = all.into_iter().flatten().filter(|w| {
        w["id"]
            .as_str()
            .is_some_and(|id| now.iter().any(|n| n == id))
    });
    let each: Vec<String> = asked
        .map(|w| {
            let text = |k: &str| w[k].as_str().unwrap_or("?");
            format!("{}: {}", text("name"), text("reason"))
        })
        .collect();
    if each.is_empty() {
        return String::new();
    }
    let all = format!("at the next run: {}", each.join("; "));
    short(&all, REASON_CHARS)
}

/// The answer to a refusal of `serve` about the actors.
fn refused_roster(status: StatusCode, said: &Value) -> Response {
    let status = if matches!(status, StatusCode::BAD_REQUEST | StatusCode::CONFLICT) {
        status
    } else {
        eprintln!("xynthex-auth: admin: roster: serve answered {status}");
        StatusCode::BAD_GATEWAY
    };
    let why = said["error"].as_str().unwrap_or("the venue refused it");
    (
        status,
        Json(json!({ "error": why, "actor": said["actor"] })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloseBody {
    revision: String,
    /// The id of the actor.
    actor: String,
}

/// `POST /auth/admin/roster/close`: closes at once the rest of the position
/// of an actor that is being taken out of the run.
pub(crate) async fn close_actor(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<CloseBody>,
) -> Response {
    let by = match require_admin(&state, &headers) {
        Ok((_, a)) => a.username,
        Err(r) => return *r,
    };
    // As in `control`: to its end, also when the browser goes away.
    let done = tokio::spawn(async move {
        let kept = match ask(&state, ROSTER, None).await {
            Ok(v) => v,
            Err(_) => return no_run(),
        };
        let all = kept["live"]["actors"].as_array();
        let actor = all.and_then(|all| all.iter().find(|a| a["id"] == *req.actor));
        let text = |k: &str| actor.and_then(|a| a[k].as_str());
        let target = short(text("name").unwrap_or(&req.actor), REASON_CHARS);
        let before = text("left").map_or(String::new(), |left| format!("{left} XYZ open"));
        let entry = NewAudit {
            by: &by,
            area: "actors",
            action: "Close position now",
            target: &target,
            before: &before,
            after: "",
            result: "requested",
        };
        let request = match state.db.admin_audit(&entry, now_unix_secs()) {
            Ok(id) => id,
            Err(e) => return db_failed(&e),
        };
        let body = json!({ "revision": req.revision, "actor": req.actor });
        let path = format!("{ROSTER}/close");
        let (after, result, reason, response) =
            match ask(&state, &path, Some(Change::Post(body))).await {
                Ok(v) => (
                    "closing at once",
                    "ok",
                    String::new(),
                    Json(v).into_response(),
                ),
                Err(NoAnswer::Down) => ("", "no live run", String::new(), no_run()),
                Err(NoAnswer::Refused(s, said)) => {
                    ("", "refused", reason_of(&said), refused_roster(s, &said))
                }
            };
        let answer = NewAudit {
            after,
            result,
            ..entry
        };
        if let Err(e) =
            state
                .db
                .admin_audit_answer(&answer, Some(request), &reason, now_unix_secs())
        {
            return db_failed(&e);
        }
        response
    });
    done.await
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "the change failed"))
}

/// `PUT /auth/admin/roster`: keeps the actors of the next runs, and changes
/// those `now` names in the one under way.
pub(crate) async fn set_roster(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<RosterBody>,
) -> Response {
    let by = match require_admin(&state, &headers) {
        Ok((_, a)) => a.username,
        Err(r) => return *r,
    };
    // As in `control`: to its end, also when the browser goes away.
    let done = tokio::spawn(async move {
        let kept = match ask(&state, ROSTER, None).await {
            Ok(v) => v,
            Err(_) => return no_run(),
        };
        let next = req
            .actors
            .as_deref()
            .or_else(|| kept["factory"].as_array().map(Vec::as_slice))
            .unwrap_or_default();
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let runs = list(&kept["running"]["actors"]);
        let mut old = list(&kept["actors"]);
        // One that was saved without before and leaves the run now is removed
        // by this change too.
        let only_runs = |a: &&Value| {
            let has = |all: &[Value]| all.iter().any(|b| b["id"] == a["id"]);
            req.now.iter().any(|id| a["id"] == **id) && !has(&old) && !has(next)
        };
        let leave: Vec<Value> = runs.iter().filter(only_runs).cloned().collect();
        old.extend(leave);
        let mut change = RosterChange::between(&old, next);
        if change == RosterChange::default() && !req.now.is_empty() {
            // Saved before, and now for the run under way: what it changes there.
            let of_now = |all: &[Value]| -> Vec<Value> {
                let asked = |a: &&Value| req.now.iter().any(|id| a["id"] == **id);
                all.iter().filter(asked).cloned().collect()
            };
            change = RosterChange::between(&of_now(&runs), &of_now(next));
        }
        let target = change.target();
        let before = format!("revision {}", kept["revision"].as_str().unwrap_or("?"));
        let action = match (&req.actors, req.now.is_empty()) {
            (Some(_), true) => "Change actors",
            (Some(_), false) => "Change actors now",
            (None, true) => "Factory actors",
            (None, false) => "Factory actors now",
        };
        let entry = NewAudit {
            by: &by,
            area: "actors",
            action,
            target: &target,
            before: &before,
            after: "",
            result: "requested",
        };
        let request = match state
            .db
            .admin_audit_actors(&entry, &change, now_unix_secs())
        {
            Ok(id) => id,
            Err(e) => return db_failed(&e),
        };
        let mut body = json!({ "revision": req.revision, "actors": req.actors });
        if !req.now.is_empty() {
            body["now"] = json!(req.now);
        }
        let answer = ask(&state, ROSTER, Some(Change::Put(body))).await;
        let (after, result, reason, response) = match answer {
            Ok(v) => {
                let after = format!("revision {}", v["revision"].as_str().unwrap_or("?"));
                let waits = left_waiting(&v, &req.now);
                (after, "ok", waits, Json(v).into_response())
            }
            Err(NoAnswer::Down) => (String::new(), "no live run", String::new(), no_run()),
            Err(NoAnswer::Refused(s, said)) => {
                let answer = refused_roster(s, &said);
                (String::new(), "refused", reason_of(&said), answer)
            }
        };
        let answer = NewAudit {
            after: &after,
            result,
            ..entry
        };
        if let Err(e) =
            state
                .db
                .admin_audit_answer(&answer, Some(request), &reason, now_unix_secs())
        {
            return db_failed(&e);
        }
        response
    });
    done.await
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "the change failed"))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    #[test]
    fn a_reason_is_kept_in_one_bounded_line() {
        let of = |v: Value| super::reason_of(&v);
        assert_eq!(of(json!({ "reason": "run\nended" })), "run ended");
        assert_eq!(
            of(json!({ "error": "levels: 1 to 128", "actor": "mm-spot-2" })),
            "mm-spot-2: levels: 1 to 128"
        );
        assert_eq!(of(json!({})), "");
        assert_eq!(of(Value::Null), "");
        let long = of(json!({ "error": "é".repeat(1_000) }));
        assert_eq!(long.chars().count(), super::REASON_CHARS);
    }

    #[test]
    fn a_run_that_waits_for_a_verification_says_which() {
        let said = json!({ "reason": "waiting for verification of run 7f3a0142-aaaa" });
        let run = json!({ "waitingFor": "verification", "waitingOn": "7f3a0142-aaaa" });
        let busy = StatusCode::SERVICE_UNAVAILABLE;
        assert_eq!(
            super::waiting(Some(&run), busy, &said).as_deref(),
            Some("the next run has not started: it waits for run 7f3a0142 to finish verifying")
        );
        assert_eq!(
            super::waiting(None, busy, &said).as_deref(),
            Some("the next run has not started: it waits for an earlier run to finish verifying")
        );
        let full = json!({ "reason": "IngressFull:hub" });
        assert_eq!(super::waiting(Some(&run), busy, &full), None);
    }

    #[test]
    fn an_email_keeps_its_first_letter_and_its_domain() {
        assert_eq!(super::masked("ana@example.com"), "a***@example.com");
        assert_eq!(super::masked("odd"), "o***@");
    }
}
