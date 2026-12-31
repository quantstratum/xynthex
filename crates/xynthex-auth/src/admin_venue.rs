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

/// `text` in one line of at most `most` characters.
fn short(text: &str, most: usize) -> String {
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(most).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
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
        let entry = NewAudit {
            by: &by,
            area: "actors",
            action,
            target: &target,
            before: &before,
            after: "",
            result: "requested",
        };
        let request = match state.db.admin_audit(&entry, now_unix_secs()) {
            Ok(id) => id,
            Err(e) => return db_failed(&e),
        };
        let body = json!({ "revision": req.revision, "actors": req.actors });
        let answer = ask(&state, ROSTER, Some(Change::Put(body))).await;
        let (after, result, reason, response) = match answer {
            Ok(v) => {
                let after = format!("revision {}", v["revision"].as_str().unwrap_or("?"));
                (after, "ok", String::new(), Json(v).into_response())
            }
            Err(NoAnswer::Down) => (String::new(), "no live run", String::new(), no_run()),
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
                    reason_of(&said),
                    (status, Json(answer)).into_response(),
                )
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

/// How many names of each sort of change the audit log says, and how many
/// parameters.
const NAMES: usize = 3;
const PARAMETERS: usize = 6;
/// The longest name or value it says, in characters.
const VALUE_CHARS: usize = 40;

/// What changes from `old` to `new`, for the audit log: the names of the
/// actors that come, go or are renamed, and each parameter with its value
/// before and after, up to a few of each and how many more.
fn changes(old: &[Value], new: &[Value]) -> String {
    let find = |list: &[Value], id: &Value| list.iter().position(|a| a["id"] == *id);
    let name = |a: &Value| short(a["name"].as_str().unwrap_or("?"), VALUE_CHARS);
    let mut sorts: [(&str, usize, Vec<String>); 6] = [
        ("added", NAMES, Vec::new()),
        ("removed", NAMES, Vec::new()),
        ("activated", NAMES, Vec::new()),
        ("deactivated", NAMES, Vec::new()),
        ("renamed", NAMES, Vec::new()),
        ("configured", PARAMETERS, Vec::new()),
    ];
    for a in new {
        let Some(b) = find(old, &a["id"]).map(|n| &old[n]) else {
            sorts[0].2.push(name(a));
            continue;
        };
        if b["enabled"] != a["enabled"] {
            let sort = if a["enabled"] == true { 2 } else { 3 };
            sorts[sort].2.push(name(a));
        }
        if b["name"] != a["name"] {
            sorts[4].2.push(format!("{} → {}", name(b), name(a)));
        }
        let mut found = Vec::new();
        differences("", &b["actor"], &a["actor"], &mut found);
        let of = name(a);
        sorts[5].2.extend(found.iter().map(|d| format!("{of} {d}")));
    }
    let gone = old.iter().filter(|a| find(new, &a["id"]).is_none());
    sorts[1].2.extend(gone.map(name));
    let said: Vec<String> = sorts
        .iter()
        .filter(|s| !s.2.is_empty())
        .map(|(sort, most, all)| {
            let more = match all.len().saturating_sub(*most) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let first: Vec<&str> = all.iter().take(*most).map(String::as_str).collect();
            format!("{sort} {}{more}", first.join(", "))
        })
        .collect();
    if said.is_empty() {
        "no change".to_owned()
    } else {
        said.join("; ")
    }
}

/// The parameters in which `new` is not `old`, each as `name old → new`;
/// one inside another as `outer.inner`. Of an actor of another type only
/// the type is said: it shares no parameter.
fn differences(at: &str, old: &Value, new: &Value, found: &mut Vec<String>) {
    if old == new {
        return;
    }
    let (Some(o), Some(n)) = (old.as_object(), new.as_object()) else {
        found.push(format!("{at} {} → {}", value_text(old), value_text(new)));
        return;
    };
    let path = |key: &str| match at {
        "" => short(key, VALUE_CHARS),
        _ => format!("{at}.{}", short(key, VALUE_CHARS)),
    };
    let only_type = at.is_empty() && o.get("type") != n.get("type");
    let added = n.keys().filter(|k| !o.contains_key(*k));
    for key in o.keys().chain(added) {
        if !only_type || key == "type" {
            let of = |m: &serde_json::Map<String, Value>| m.get(key).cloned().unwrap_or_default();
            differences(&path(key), &of(o), &of(n), found);
        }
    }
}

/// A value of a parameter, in words short enough for the log.
fn value_text(v: &Value) -> String {
    let text = match v {
        Value::Null => "none".to_owned(),
        Value::String(s) => s.clone(),
        Value::Array(all) => all.iter().map(value_text).collect::<Vec<_>>().join("+"),
        other => other.to_string(),
    };
    short(&text, VALUE_CHARS)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    fn actor(id: &str, on: bool, actor: &Value) -> Value {
        json!({ "id": id, "name": format!("{id}-name"), "enabled": on, "actor": actor })
    }

    #[test]
    fn the_audit_log_names_what_changed() {
        let a = |id: &str, on: bool, n: u32| actor(id, on, &json!({ "size": n }));
        let old = [a("a", true, 1), a("b", true, 1), a("c", false, 1)];
        let new = [a("a", false, 1), a("c", false, 2), a("d", true, 1)];
        assert_eq!(
            super::changes(&old, &new),
            "added d-name; removed b-name; deactivated a-name; configured c-name size 1 → 2"
        );
        assert_eq!(super::changes(&old, &old), "no change");
        let many: Vec<_> = (0..5).map(|n| a(&n.to_string(), true, 1)).collect();
        assert_eq!(
            super::changes(&[], &many),
            "added 0-name, 1-name, 2-name and 2 more"
        );
    }

    #[test]
    fn the_audit_log_says_each_value_before_and_after() {
        let old = actor(
            "a",
            true,
            &json!({ "type": "maker", "halfSpread": "0.0005", "levels": 10,
                "marketData": { "floorNs": 5, "jitterNs": 1 }, "relations": ["calendar"] }),
        );
        let mut new = actor(
            "a",
            false,
            &json!({ "type": "maker", "halfSpread": "0.0006", "levels": 10,
                "marketData": { "floorNs": 7, "jitterNs": 1 },
                "relations": ["calendar", "perpBasis"], "bandBps": 3 }),
        );
        new["name"] = json!("deep");
        assert_eq!(
            super::changes(std::slice::from_ref(&old), &[new]),
            "deactivated deep; renamed a-name → deep; configured deep halfSpread 0.0005 → 0.0006, \
             deep marketData.floorNs 5 → 7, deep relations calendar → calendar+perpBasis, \
             deep bandBps none → 3"
        );
        // Another type shares no parameter.
        let other = actor("a", true, &json!({ "type": "retail", "spot": 1 }));
        assert_eq!(
            super::changes(&[old], &[other]),
            "configured a-name type maker → retail"
        );
    }

    #[test]
    fn the_audit_log_is_bounded_whatever_is_sent() {
        let long = "x".repeat(10_000);
        let make = |n: u32, v: &str| {
            let all: serde_json::Map<String, Value> =
                (0..50).map(|k| (format!("{long}{k}"), json!(v))).collect();
            json!({ "id": n, "name": long, "enabled": true, "actor": all })
        };
        let old: Vec<_> = (0..50).map(|n| make(n, "a")).collect();
        let new: Vec<_> = (0..50).map(|n| make(n, &long)).collect();
        let said = super::changes(&old, &new);
        assert!(said.ends_with(" and 2494 more"), "{said}");
        assert!(said.chars().count() < 1_000, "{}", said.chars().count());
    }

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
