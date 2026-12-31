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
    /// It refused, with this status and what it said.
    Refused(StatusCode, Value),
}

/// A change to send.
enum Change {
    Post(Value),
    Put(Value),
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
        let answer = ask(
            &state,
            &format!("/api/v1/run/{what}"),
            Some(Change::Post(body)),
        )
        .await;
        let (result, response) = match answer {
            Ok(_) => ("ok", Json(json!({ "accepted": true })).into_response()),
            Err(NoAnswer::Down | NoAnswer::Refused(StatusCode::CONFLICT, _)) => {
                ("no live run", no_run())
            }
            Err(NoAnswer::Refused(s, _)) => {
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
}

/// `PUT /auth/admin/roster`: keeps the actors of the next runs.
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
        let target = changes(kept["actors"].as_array().map_or(&[], Vec::as_slice), next);
        let before = format!("revision {}", kept["revision"].as_str().unwrap_or("?"));
        let action = if req.actors.is_some() {
            "Change actors"
        } else {
            "Factory actors"
        };
        let write = |after: &str, result: &str| {
            let entry = NewAudit {
                by: &by,
                area: "actors",
                action,
                target: &target,
                before: &before,
                after,
                result,
            };
            state.db.admin_audit(&entry, now_unix_secs())
        };
        if let Err(e) = write("", "requested") {
            return db_failed(&e);
        }
        let body = json!({ "revision": req.revision, "actors": req.actors });
        let answer = ask(&state, ROSTER, Some(Change::Put(body))).await;
        let (after, result, response) = match answer {
            Ok(v) => {
                let after = format!("revision {}", v["revision"].as_str().unwrap_or("?"));
                (after, "ok", Json(v).into_response())
            }
            Err(NoAnswer::Down) => (String::new(), "no live run", no_run()),
            Err(NoAnswer::Refused(s, said)) => {
                let status = if matches!(s, StatusCode::BAD_REQUEST | StatusCode::CONFLICT) {
                    s
                } else {
                    eprintln!("xynthex-auth: admin: roster: serve answered {s}");
                    StatusCode::BAD_GATEWAY
                };
                let why = said["error"].as_str().unwrap_or("the venue refused it");
                let answer = json!({ "error": why, "actor": said["actor"] });
                (
                    String::new(),
                    "refused",
                    (status, Json(answer)).into_response(),
                )
            }
        };
        if let Err(e) = write(&after, result) {
            return db_failed(&e);
        }
        response
    });
    done.await
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "the change failed"))
}

/// What changes from `old` to `new`, for the audit log: up to three names
/// of each sort and how many more.
fn changes(old: &[Value], new: &[Value]) -> String {
    let find = |list: &[Value], id: &Value| list.iter().position(|a| a["id"] == *id);
    let name = |a: &Value| -> String {
        let name = a["name"].as_str().unwrap_or("?");
        name.chars().take(40).collect()
    };
    let mut sorts: [(&str, Vec<String>); 5] = [
        ("added", Vec::new()),
        ("removed", Vec::new()),
        ("activated", Vec::new()),
        ("deactivated", Vec::new()),
        ("configured", Vec::new()),
    ];
    for a in new {
        let sort = match find(old, &a["id"]).map(|n| &old[n]) {
            None => 0,
            Some(b) if b == a => continue,
            Some(b) if b["enabled"] != a["enabled"] => {
                if a["enabled"] == true {
                    2
                } else {
                    3
                }
            }
            Some(_) => 4,
        };
        sorts[sort].1.push(name(a));
    }
    let gone = old.iter().filter(|a| find(new, &a["id"]).is_none());
    sorts[1].1.extend(gone.map(name));
    let said: Vec<String> = sorts
        .iter()
        .filter(|s| !s.1.is_empty())
        .map(|(sort, names)| {
            let more = match names.len() {
                0..=3 => String::new(),
                n => format!(" and {} more", n - 3),
            };
            let first: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
            format!("{sort} {}{more}", first.join(", "))
        })
        .collect();
    if said.is_empty() {
        "no change".to_owned()
    } else {
        said.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn the_audit_log_names_what_changed() {
        let a = |id: &str, on: bool, n: u32| json!({ "id": id, "name": format!("{id}-name"), "enabled": on, "actor": n });
        let old = [a("a", true, 1), a("b", true, 1), a("c", false, 1)];
        let new = [a("a", false, 1), a("c", false, 2), a("d", true, 1)];
        assert_eq!(
            super::changes(&old, &new),
            "added d-name; removed b-name; deactivated a-name; configured c-name"
        );
        assert_eq!(super::changes(&old, &old), "no change");
        let many: Vec<_> = (0..5).map(|n| a(&n.to_string(), true, 1)).collect();
        assert_eq!(
            super::changes(&[], &many),
            "added 0-name, 1-name, 2-name and 2 more"
        );
    }

    #[test]
    fn an_email_keeps_its_first_letter_and_its_domain() {
        assert_eq!(super::masked("ana@example.com"), "a***@example.com");
        assert_eq!(super::masked("odd"), "o***@");
    }
}
