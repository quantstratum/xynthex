//! The admin panel's access (ADR 0033): sign in with a username and a
//! password, the administrators, and the audit log, under `/auth/admin/`.
//!
//! An administrator is not a trading account and Google does not sign one
//! in. The first one comes from a secret of the deployment ([`bootstrap`]);
//! without it the panel is off and its routes answer 404. These routes are
//! the panel's own: the OpenAPI document leaves them out.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::{Path, Request, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;
use uuid::Uuid;
use xynthex_gateway::auth::now_unix_secs;
use xynthex_gateway::edge_limits::{IpNet, RateLimiter};
use xynthex_types::SimTime;

use crate::admin_changes::RosterChange;
use crate::admin_db::{
    ADMIN_IDLE_SECS, ADMIN_SESSION_TTL_SECS, AdminRecord, AdminRefusal, AdminSession, AuditEntry,
    AuditFilter, NewAudit, StoredPassword,
};
use crate::admin_venue;
use crate::db::{AuthDb, DbError};
use crate::server::{AppState, JsonBody, QueryArgs, client_ip, guest_limit, is_https, json_err};

/// The shortest password an administrator may have, in characters.
pub const MIN_PASSWORD_CHARS: usize = 12;
/// The longest.
pub const MAX_PASSWORD_CHARS: usize = 128;

/// Failed sign ins from one address before it waits.
const TRIES_PER_ADDRESS: u32 = 5;
/// Failed sign ins to one username before every address that never signed in
/// waits: many addresses together do not get more tries than this.
const TRIES_PER_USERNAME: u32 = 20;
/// The first wait; each one after it is twice as long.
const FIRST_WAIT_SECS: u64 = 60;
/// The longest wait.
const LONGEST_WAIT_SECS: u64 = 15 * 60;
/// Failures are forgotten after this long without one.
const FORGET_SECS: u64 = 60 * 60;
/// How many addresses and usernames are remembered at once.
const MAX_REMEMBERED: usize = 10_000;

/// Passwords hashed at once: each takes the memory of [`PasswordCost`].
const HASHES_AT_ONCE: usize = 2;
/// How long a request waits for its turn to hash.
const HASH_WAIT: Duration = Duration::from_secs(5);

/// The entries of one page of the audit log, at most.
const MAX_AUDIT_PAGE: u32 = 200;
/// The entries of an export, at most.
const MAX_AUDIT_EXPORT: u32 = 100_000;

/// What a hash of a password costs (Argon2id, one lane).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordCost {
    /// Memory, in KiB.
    pub m_kib: u32,
    /// Passes over the memory.
    pub passes: u32,
}

impl Default for PasswordCost {
    /// 19 MiB and two passes, OWASP's minimum for Argon2id.
    fn default() -> Self {
        Self {
            m_kib: 19 * 1024,
            passes: 2,
        }
    }
}

/// 32 random bytes.
fn random_bytes() -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    // Each version 4 UUID holds 122 random bits of the system.
    for _ in 0..4 {
        h.update(Uuid::new_v4().as_bytes());
    }
    *h.finalize().as_bytes()
}

fn argon2id(password: &str, salt: &[u8; 16], cost: PasswordCost) -> Option<[u8; 32]> {
    let params = argon2::Params::new(cost.m_kib, cost.passes, 1, Some(32)).ok()?;
    let mut out = [0_u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .ok()?;
    Some(out)
}

/// `password` hashed with a new salt; `None` for a cost Argon2 refuses.
#[must_use]
pub fn hash_password(password: &str, cost: PasswordCost) -> Option<StoredPassword> {
    let mut salt = [0_u8; 16];
    salt.copy_from_slice(&random_bytes()[..16]);
    Some(StoredPassword {
        hash: argon2id(password, &salt, cost)?,
        salt,
        m_kib: cost.m_kib,
        passes: cost.passes,
    })
}

fn password_matches(password: &str, stored: &StoredPassword) -> bool {
    let cost = PasswordCost {
        m_kib: stored.m_kib,
        passes: stored.passes,
    };
    // `blake3::Hash` compares in constant time.
    argon2id(password, &stored.salt, cost)
        .is_some_and(|h| blake3::Hash::from(h) == blake3::Hash::from(stored.hash))
}

/// A password nobody chose: 80 random bits, in groups to read aloud.
fn temporary_password() -> String {
    let hex = blake3::Hash::from(random_bytes()).to_hex();
    let groups: Vec<&str> = (0..4).filter_map(|i| hex.get(i * 5..i * 5 + 5)).collect();
    groups.join("-")
}

/// Why `username` cannot be one.
fn username_problem(username: &str) -> Option<&'static str> {
    let ok = (3..=32).contains(&username.len())
        && username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    (!ok).then_some("username: 3 to 32 letters, digits or -")
}

/// Who the log names for what no administrator did: the deployment's secret
/// and command, and a sign in that nobody known tried.
pub(crate) const DEPLOYMENT: &str = "deployment";
const UNKNOWN: &str = "unknown";

/// Why `username` cannot be a new one: the log would not tell its
/// administrator from the system. One made before keeps it.
fn reserved_problem(username: &str) -> Option<&'static str> {
    [DEPLOYMENT, UNKNOWN]
        .iter()
        .any(|name| username.eq_ignore_ascii_case(name))
        .then_some("That username is reserved.")
}

/// Why `password` cannot be the one of `username`.
fn password_problem(password: &str, username: &str) -> Option<&'static str> {
    if !(MIN_PASSWORD_CHARS..=MAX_PASSWORD_CHARS).contains(&password.chars().count()) {
        return Some("password: 12 to 128 characters");
    }
    password
        .eq_ignore_ascii_case(username)
        .then_some("password: not the username")
}

/// The username and the password of the deployment's secret: its first two
/// lines. Its errors never quote it.
fn read_secret(path: &FsPath) -> Result<(String, String), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {}", path.display(), e.kind()))?;
    let mut lines = text.lines();
    let username = lines.next().unwrap_or_default().trim();
    let password = lines.next().unwrap_or_default().trim_end_matches('\r');
    match username_problem(username).or_else(|| password_problem(password, username)) {
        Some(problem) => Err(format!("{}: {problem}", path.display())),
        None => Ok((username.to_owned(), password.to_owned())),
    }
}

/// Whether the panel is on. With an administrator there already it is, and
/// the secret at `path` is not read; without one, the secret makes the
/// first, whose password must be changed at the first sign in.
///
/// # Errors
///
/// Why the panel stays off, in words for the log.
pub fn bootstrap(db: &AuthDb, path: &FsPath, cost: PasswordCost) -> Result<(), String> {
    if db.admin_count().map_err(|e| e.to_string())? > 0 {
        return Ok(());
    }
    let (username, password) = read_secret(path)?;
    if let Some(problem) = reserved_problem(&username) {
        return Err(format!("{}: {problem}", path.display()));
    }
    let stored = hash_password(&password, cost).ok_or("the password could not be hashed")?;
    db.admin_create(&username, &stored, DEPLOYMENT, now_unix_secs())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The way back in when nobody can sign in: the username of the secret at
/// `path` gets its password again, enabled. Returns the username.
///
/// # Errors
///
/// Why nothing was done, in words for the terminal.
pub fn recover(db: &AuthDb, path: &FsPath, cost: PasswordCost) -> Result<String, String> {
    let (username, password) = read_secret(path)?;
    // One there already gets back in; a new one cannot have the name.
    if let Some(problem) = reserved_problem(&username)
        && db
            .admin_known(&username)
            .map_err(|e| e.to_string())?
            .is_none()
    {
        return Err(format!("{}: {problem}", path.display()));
    }
    let stored = hash_password(&password, cost).ok_or("the password could not be hashed")?;
    db.admin_recover(&username, &stored, now_unix_secs())
        .map_err(|e| e.to_string())?;
    Ok(username)
}

/// The failed sign ins of one address or username.
#[derive(Debug, Clone, Copy, Default)]
struct Tries {
    /// Since the last wait. Counted when a try starts, so tries at once
    /// count as many.
    failed: u32,
    waits: u32,
    until: u64,
    last: u64,
}

/// A refused try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wait {
    secs: u64,
    /// The wait starts with this try.
    starts: bool,
}

#[derive(Debug, Default)]
struct SignInLimits {
    tries: HashMap<String, Tries>,
    /// The addresses that signed in, and when: a username's limit does not
    /// hold them, so nobody else's failures lock an administrator out.
    known: HashMap<String, u64>,
}

impl SignInLimits {
    fn admit(&mut self, key: &str, most: u32, now: u64) -> Result<(), Wait> {
        if self.tries.len() >= MAX_REMEMBERED {
            self.tries
                .retain(|_, t| now < t.until || now.saturating_sub(t.last) < FORGET_SECS);
            if self.tries.len() >= MAX_REMEMBERED {
                // Still full of recent failures: the oldest half goes.
                let mut last: Vec<u64> = self.tries.values().map(|t| t.last).collect();
                last.sort_unstable();
                let half = last[last.len() / 2];
                self.tries.retain(|_, t| t.last > half);
            }
        }
        let t = self.tries.entry(key.to_owned()).or_default();
        if now < t.until {
            return Err(Wait {
                secs: t.until - now,
                starts: false,
            });
        }
        if now.saturating_sub(t.last.max(t.until)) >= FORGET_SECS {
            *t = Tries::default();
        }
        t.last = now;
        if t.failed < most {
            t.failed += 1;
            return Ok(());
        }
        let secs = FIRST_WAIT_SECS
            .saturating_mul(1 << t.waits.min(10))
            .min(LONGEST_WAIT_SECS);
        *t = Tries {
            failed: 0,
            waits: t.waits + 1,
            until: now + secs,
            last: now,
        };
        Err(Wait { secs, starts: true })
    }

    fn sign_in(&mut self, address: &str, username: &str, now: u64) -> Result<(), Wait> {
        self.admit(&format!("ip {address}"), TRIES_PER_ADDRESS, now)?;
        if self.known.contains_key(address) || username_problem(username).is_some() {
            return Ok(());
        }
        let name = username.to_ascii_lowercase();
        self.admit(&format!("user {name}"), TRIES_PER_USERNAME, now)
    }

    fn signed_in(&mut self, address: &str, username: &str, now: u64) {
        self.tries.remove(&format!("ip {address}"));
        self.tries
            .remove(&format!("user {}", username.to_ascii_lowercase()));
        if self.known.len() >= MAX_REMEMBERED {
            self.known.clear();
        }
        self.known.insert(address.to_owned(), now);
    }
}

/// What the limits know an address by: an IPv6 client by its /64, which is
/// one customer's; one that cannot be known shares a name with the others.
fn address_key(ip: Option<IpAddr>) -> String {
    match ip.map(|ip| ip.to_canonical()) {
        None => "unknown".to_owned(),
        Some(IpAddr::V4(v4)) => v4.to_string(),
        Some(IpAddr::V6(v6)) => {
            let [a, b, c, d, ..] = v6.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    }
}

/// The panel's own state.
pub struct AdminPanel {
    /// Reads the address of a client behind the proxies; it limits nothing
    /// itself. Not the guests' limiter, which reads none when it is off.
    addresses: RateLimiter,
    limits: Mutex<SignInLimits>,
    turns: Semaphore,
    cost: PasswordCost,
    /// What a sign in to a username that is not there is checked against,
    /// so it takes as long as one that is.
    nobody: StoredPassword,
}

impl std::fmt::Debug for AdminPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdminPanel").finish_non_exhaustive()
    }
}

impl AdminPanel {
    /// A panel whose passwords cost `cost`, behind `trusted_proxies`;
    /// `None` for a cost Argon2 refuses.
    #[must_use]
    pub fn new(cost: PasswordCost, trusted_proxies: Vec<IpNet>) -> Option<Self> {
        Some(Self {
            addresses: guest_limit(1, trusted_proxies),
            limits: Mutex::default(),
            turns: Semaphore::new(HASHES_AT_ONCE),
            cost,
            nobody: hash_password(&temporary_password(), cost)?,
        })
    }

    fn limits(&self) -> MutexGuard<'_, SignInLimits> {
        self.limits.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs a hash off the async threads, at most [`HASHES_AT_ONCE`] of
    /// them; the error is the answer when no turn comes.
    async fn hashing<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Box<Response>> {
        let busy = || {
            let mut r = json_err(StatusCode::SERVICE_UNAVAILABLE, "busy: try again");
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(5_u16));
            Box::new(r)
        };
        let Ok(Ok(_turn)) = tokio::time::timeout(HASH_WAIT, self.turns.acquire()).await else {
            return Err(busy());
        };
        tokio::task::spawn_blocking(work).await.map_err(|_| busy())
    }

    async fn hash(&self, password: String) -> Result<StoredPassword, Box<Response>> {
        let cost = self.cost;
        self.hashing(move || hash_password(&password, cost))
            .await?
            .ok_or_else(|| Box::new(store_failed()))
    }

    async fn matches(
        &self,
        password: String,
        stored: StoredPassword,
    ) -> Result<bool, Box<Response>> {
        self.hashing(move || password_matches(&password, &stored))
            .await
    }
}

/// The panel's routes, merged into the service's.
pub(crate) fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/auth/admin/session",
            get(read_session).post(sign_in).delete(sign_out),
        )
        .route("/auth/admin/password", put(change_password))
        .route(
            "/auth/admin/administrators",
            get(list_admins).post(add_admin),
        )
        .route(
            "/auth/admin/administrators/{id}/reset-password",
            post(reset_password),
        )
        .route("/auth/admin/administrators/{id}/disable", post(disable))
        .route("/auth/admin/administrators/{id}/enable", post(enable))
        .route(
            "/auth/admin/administrators/{id}/close-sessions",
            post(close_sessions),
        )
        .route("/auth/admin/state", get(admin_venue::state))
        .route("/auth/admin/accounts/{account}", get(admin_venue::account))
        .route("/auth/admin/run/speed", post(admin_venue::speed))
        .route("/auth/admin/session/active", post(stay_active))
        .route("/auth/admin/run/stop", post(admin_venue::stop))
        .route(
            "/auth/admin/roster",
            get(admin_venue::roster).put(admin_venue::set_roster),
        )
        .route("/auth/admin/roster/close", post(admin_venue::close_actor))
        .route("/auth/admin/audit", get(audit))
        .route("/auth/admin/audit.csv", get(audit_csv))
        .route_layer(axum::middleware::from_fn_with_state(state, guard))
}

/// Before every route of the panel: 404 while it is off, and 403 for a
/// change another site's page asks for. `SameSite=Strict` keeps the cookie
/// from other sites; this holds also for the ones of the same site
/// (another subdomain). Then 401 without a session, but for the sign in and
/// out, before anything reads the body.
async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if state.admin.is_none() {
        return json_err(StatusCode::NOT_FOUND, "the admin panel is off");
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let from = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if from != Some(origin_of(&state.cfg.public_url)) {
            return json_err(StatusCode::FORBIDDEN, "not from this site");
        }
    }
    let refused = if req.uri().path() == "/auth/admin/session" {
        None
    } else {
        any_session(&state, req.headers(), false).err()
    };
    let mut resp = match refused {
        Some(r) => *r,
        None => next.run(req).await,
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `scheme://host[:port]` of a URL.
fn origin_of(url: &str) -> &str {
    let host = url.find("://").map_or(0, |i| i + 3);
    let end = url[host..].find('/').map_or(url.len(), |i| host + i);
    &url[..end]
}

fn store_failed() -> Response {
    json_err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the account store failed",
    )
}

/// The answer to a database failure, which goes to the log.
pub(crate) fn db_failed(e: &DbError) -> Response {
    eprintln!("xynthex-auth: admin: {e}");
    store_failed()
}

/// The cookie's name. Over HTTPS the `__Host-` prefix makes the browser
/// take it only from this very host, for every path and secure.
const fn cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Host-xynthex_admin"
    } else {
        "xynthex_admin"
    }
}

fn session_cookie(token: &str, max_age: u64, secure: bool) -> Option<HeaderValue> {
    let name = cookie_name(secure);
    let sec = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{sec}"
    ))
    .ok()
}

fn session_token(headers: &HeaderMap, secure: bool) -> Option<&str> {
    let name = cookie_name(secure);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find_map(|(n, v)| (n == name && !v.is_empty()).then_some(v))
}

fn with_cookie(mut resp: Response, token: &str, max_age: u64, secure: bool) -> Response {
    if let Some(v) = session_cookie(token, max_age, secure) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    resp
}

fn session_view(admin: &AdminRecord, expires_at: u64) -> serde_json::Value {
    json!({
        "id": admin.id,
        "username": admin.username,
        "mustChangePassword": admin.must_change_password,
        "expiresAt": expires_at,
        "idleSecs": ADMIN_IDLE_SECS,
    })
}

/// The panel and the session of a request, whatever its password.
fn any_session(
    state: &AppState,
    headers: &HeaderMap,
    touch: bool,
) -> Result<(Arc<AdminPanel>, AdminSession), Box<Response>> {
    let Some(panel) = state.admin.clone() else {
        return Err(Box::new(json_err(
            StatusCode::NOT_FOUND,
            "the admin panel is off",
        )));
    };
    let ended = || Box::new(json_err(StatusCode::UNAUTHORIZED, "not signed in"));
    let token = session_token(headers, is_https(state)).ok_or_else(ended)?;
    match state.db.admin_session(token, touch, now_unix_secs()) {
        Ok(Some(session)) => Ok((panel, session)),
        Ok(None) => Err(ended()),
        Err(e) => Err(Box::new(db_failed(&e))),
    }
}

/// As [`any_session`], of an administrator who has chosen a password: the
/// rest of the panel is closed until then.
pub(crate) fn require_admin(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Arc<AdminPanel>, AdminRecord), Box<Response>> {
    admin_of(state, headers, true)
}

/// As [`require_admin`], for what an open panel asks by itself: it is no
/// activity, so an unattended panel still signs out.
pub(crate) fn watching_admin(state: &AppState, headers: &HeaderMap) -> Result<(), Box<Response>> {
    admin_of(state, headers, false).map(|_| ())
}

fn admin_of(
    state: &AppState,
    headers: &HeaderMap,
    active: bool,
) -> Result<(Arc<AdminPanel>, AdminRecord), Box<Response>> {
    let (panel, session) = any_session(state, headers, active)?;
    if session.admin.must_change_password {
        return Err(Box::new(json_err(
            StatusCode::FORBIDDEN,
            "choose your own password first",
        )));
    }
    Ok((panel, session.admin))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignInBody {
    username: String,
    password: String,
}

/// Records a sign in that did not work. A username nobody has is not
/// recorded: it may be a password typed in the wrong field.
fn audit_failure(state: &AppState, by: &str, after: &str, result: &str, reason: &str, now: u64) {
    let entry = NewAudit {
        by,
        area: "sign_in",
        action: "Sign in",
        target: "",
        before: "",
        after,
        result,
    };
    if let Err(e) = state.db.admin_audit_answer(&entry, None, reason, now) {
        eprintln!("xynthex-auth: admin: {e}");
    }
}

fn too_many(wait: Wait) -> Response {
    let mut r = json_err(
        StatusCode::TOO_MANY_REQUESTS,
        &format!("too many attempts: try again in {} seconds", wait.secs),
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(wait.secs));
    r
}

async fn sign_in(
    State(state): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
    JsonBody(body): JsonBody<SignInBody>,
) -> Response {
    let Some(panel) = state.admin.clone() else {
        return json_err(StatusCode::NOT_FOUND, "the admin panel is off");
    };
    let now = now_unix_secs();
    let address = address_key(client_ip(&panel.addresses, &headers, &ext));
    let username = body.username.trim();
    let admitted = panel.limits().sign_in(&address, username, now);
    if let Err(wait) = admitted {
        if wait.starts {
            let after = format!("wait of {} s", wait.secs);
            audit_failure(&state, UNKNOWN, &after, "limited", "", now);
        }
        return too_many(wait);
    }
    let found = match state.db.admin_password(username) {
        Ok(f) => f,
        Err(e) => return db_failed(&e),
    };
    let stored = found
        .as_ref()
        .map_or_else(|| panel.nobody.clone(), |(_, p)| p.clone());
    // Longer than any password: refused below, without a long hash.
    let password = if body.password.len() > 4 * MAX_PASSWORD_CHARS {
        String::new()
    } else {
        body.password
    };
    let right = match panel.matches(password, stored).await {
        Ok(right) => right,
        Err(r) => return *r,
    };
    let opened = match &found {
        Some((id, stored)) if right => match state.db.admin_sign_in(id, stored, now) {
            Ok(opened) => opened,
            Err(e) => return db_failed(&e),
        },
        _ => None,
    };
    let Some((token, admin)) = opened else {
        // For the log only, and looked up for every failure alike: the answer
        // and its time say nothing of who exists.
        let known = state.db.admin_known(username).unwrap_or_else(|e| {
            eprintln!("xynthex-auth: admin: {e}");
            None
        });
        let (by, disabled) = known
            .as_ref()
            .map_or((UNKNOWN, false), |(name, off)| (name.as_str(), *off));
        let reason = if disabled { "disabled" } else { "" };
        audit_failure(&state, by, "", "refused", reason, now);
        return json_err(StatusCode::UNAUTHORIZED, "username or password is wrong");
    };
    panel.limits().signed_in(&address, username, now);
    with_cookie(
        Json(session_view(&admin, now + ADMIN_SESSION_TTL_SECS)).into_response(),
        &token,
        ADMIN_SESSION_TTL_SECS,
        is_https(&state),
    )
}

/// Who is signed in. The page asks this on its own, so it is not activity.
async fn read_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match any_session(&state, &headers, false) {
        Ok((_, s)) => Json(session_view(&s.admin, s.expires_at)).into_response(),
        Err(r) => *r,
    }
}

/// `POST /auth/admin/session/active`: somebody uses the open page. What it
/// reads by itself is no activity, so it says so when there is some.
async fn stay_active(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_admin(&state, &headers) {
        Ok(_) => Json(json!({ "active": true })).into_response(),
        Err(r) => *r,
    }
}

async fn sign_out(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let secure = is_https(&state);
    if let Some(token) = session_token(&headers, secure)
        && let Err(e) = state.db.admin_sign_out(token, now_unix_secs())
    {
        return db_failed(&e);
    }
    with_cookie(
        Json(json!({ "signedOut": true })).into_response(),
        "",
        0,
        secure,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<PasswordBody>,
) -> Response {
    let (panel, session) = match any_session(&state, &headers, true) {
        Ok(s) => s,
        Err(r) => return *r,
    };
    let admin = session.admin;
    if let Some(problem) = password_problem(&body.new, &admin.username) {
        return json_err(StatusCode::BAD_REQUEST, problem);
    }
    if body.new == body.current {
        return json_err(
            StatusCode::BAD_REQUEST,
            "password: not the one you have now",
        );
    }
    let now = now_unix_secs();
    // An open session left alone is not a way to try passwords.
    let key = format!("change {}", admin.id);
    let admitted = panel.limits().admit(&key, TRIES_PER_ADDRESS, now);
    if let Err(wait) = admitted {
        return too_many(wait);
    }
    let stored = match state.db.admin_password(&admin.username) {
        Ok(Some((_, stored))) => stored,
        Ok(None) => return json_err(StatusCode::UNAUTHORIZED, "not signed in"),
        Err(e) => return db_failed(&e),
    };
    match panel.matches(body.current, stored).await {
        Ok(true) => {}
        Ok(false) => {
            return json_err(StatusCode::BAD_REQUEST, "the current password is wrong");
        }
        Err(r) => return *r,
    }
    let hashed = match panel.hash(body.new).await {
        Ok(h) => h,
        Err(r) => return *r,
    };
    panel.limits().tries.remove(&key);
    match state.db.admin_change_password(&admin, &hashed, now) {
        Ok(token) => {
            let admin = AdminRecord {
                must_change_password: false,
                ..admin
            };
            with_cookie(
                Json(session_view(&admin, now + ADMIN_SESSION_TTL_SECS)).into_response(),
                &token,
                ADMIN_SESSION_TTL_SECS,
                is_https(&state),
            )
        }
        Err(e) => db_failed(&e),
    }
}

async fn list_admins(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_admin(&state, &headers) {
        return *r;
    }
    match state.db.admin_list(now_unix_secs()) {
        Ok(list) => Json(json!({ "administrators": list })).into_response(),
        Err(e) => db_failed(&e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddBody {
    username: String,
}

async fn add_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<AddBody>,
) -> Response {
    let (panel, me) = match require_admin(&state, &headers) {
        Ok(a) => a,
        Err(r) => return *r,
    };
    let username = body.username.trim();
    if let Some(problem) = username_problem(username).or_else(|| reserved_problem(username)) {
        return json_err(StatusCode::BAD_REQUEST, problem);
    }
    let password = temporary_password();
    let hashed = match panel.hash(password.clone()).await {
        Ok(h) => h,
        Err(r) => return *r,
    };
    match state
        .db
        .admin_create(username, &hashed, &me.username, now_unix_secs())
    {
        Ok(Some(made)) => (
            StatusCode::CREATED,
            Json(json!({ "administrator": made, "temporaryPassword": password })),
        )
            .into_response(),
        Ok(None) => json_err(StatusCode::CONFLICT, "that username is taken"),
        Err(e) => db_failed(&e),
    }
}

/// The answer to a change of another administrator.
fn edited(done: Result<Result<AdminRecord, AdminRefusal>, DbError>) -> Response {
    match done {
        Ok(Ok(admin)) => Json(json!({ "administrator": admin })).into_response(),
        Ok(Err(refusal)) => refused(refusal),
        Err(e) => db_failed(&e),
    }
}

fn refused(refusal: AdminRefusal) -> Response {
    match refusal {
        AdminRefusal::Unknown => json_err(StatusCode::NOT_FOUND, "no such administrator"),
        AdminRefusal::LastEnabled => json_err(
            StatusCode::CONFLICT,
            "the last enabled administrator cannot be disabled",
        ),
    }
}

async fn reset_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (panel, me) = match require_admin(&state, &headers) {
        Ok(a) => a,
        Err(r) => return *r,
    };
    if id == me.id {
        return json_err(
            StatusCode::CONFLICT,
            "change your own password instead of resetting it",
        );
    }
    let password = temporary_password();
    let hashed = match panel.hash(password.clone()).await {
        Ok(h) => h,
        Err(r) => return *r,
    };
    match state
        .db
        .admin_reset_password(&id, &hashed, &me.username, now_unix_secs())
    {
        Ok(Ok(admin)) => {
            Json(json!({ "administrator": admin, "temporaryPassword": password })).into_response()
        }
        Ok(Err(refusal)) => refused(refusal),
        Err(e) => db_failed(&e),
    }
}

async fn disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let me = match require_admin(&state, &headers) {
        Ok((_, me)) => me,
        Err(r) => return *r,
    };
    if id == me.id {
        return json_err(StatusCode::CONFLICT, "you cannot disable yourself");
    }
    edited(
        state
            .db
            .admin_set_disabled(&id, true, &me.username, now_unix_secs()),
    )
}

async fn enable(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let me = match require_admin(&state, &headers) {
        Ok((_, me)) => me,
        Err(r) => return *r,
    };
    edited(
        state
            .db
            .admin_set_disabled(&id, false, &me.username, now_unix_secs()),
    )
}

async fn close_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let me = match require_admin(&state, &headers) {
        Ok((_, me)) => me,
        Err(r) => return *r,
    };
    edited(
        state
            .db
            .admin_close_sessions(&id, &me.username, now_unix_secs()),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditQuery {
    area: Option<String>,
    by: Option<String>,
    since: Option<u64>,
    before: Option<i64>,
    limit: Option<u32>,
}

impl AuditQuery {
    fn filter(self) -> AuditFilter {
        AuditFilter {
            area: self.area,
            by: self.by,
            since: self.since,
            before: self.before,
        }
    }
}

async fn audit(
    State(state): State<AppState>,
    headers: HeaderMap,
    QueryArgs(q): QueryArgs<AuditQuery>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers) {
        return *r;
    }
    let limit = q.limit.unwrap_or(50).clamp(1, MAX_AUDIT_PAGE);
    match state.db.admin_audit_page(&q.filter(), limit) {
        Ok((entries, total)) => Json(json!({ "entries": entries, "total": total })).into_response(),
        Err(e) => db_failed(&e),
    }
}

async fn audit_csv(
    State(state): State<AppState>,
    headers: HeaderMap,
    QueryArgs(q): QueryArgs<AuditQuery>,
) -> Response {
    if let Err(r) = require_admin(&state, &headers) {
        return *r;
    }
    match state.db.admin_audit_page(&q.filter(), MAX_AUDIT_EXPORT) {
        Ok((entries, _)) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"xynthex-audit-log.csv\"",
                ),
            ],
            csv(&entries),
        )
            .into_response(),
        Err(e) => db_failed(&e),
    }
}

/// UNIX seconds as `2026-12-31T18:05:09Z`.
fn iso_utc(at: u64) -> String {
    let (y, m, d) = SimTime(at.saturating_mul(1_000_000_000)).utc_date();
    let s = at % 86_400;
    let (hour, min, sec) = (s / 3_600, s / 60 % 60, s % 60);
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// An entry a row; one that changes actors has a row for each change, with
/// the same `id`: a cell holds no list of hundreds.
fn csv(entries: &[AuditEntry]) -> String {
    let mut out = String::from(
        "id,unix_time,utc_time,by,area,action,target,before,after,result,reason,\
         actor,change,parameter,unit,old,new\r\n",
    );
    for e in entries {
        let mut changes = e.changes.as_ref().map_or_else(Vec::new, RosterChange::rows);
        if changes.is_empty() {
            changes.push(Default::default());
        }
        for change in &changes {
            out.push_str(&format!("{},{},{}", e.id, e.at, iso_utc(e.at)));
            let entry = [
                &e.by, &e.area, &e.action, &e.target, &e.before, &e.after, &e.result, &e.reason,
            ];
            for text in entry.into_iter().chain(change) {
                // A spreadsheet runs a cell that starts like a formula.
                let formula = text.starts_with(['=', '+', '-', '@', '\t', '\r']);
                out.push_str(if formula { ",\"'" } else { ",\"" });
                out.push_str(&text.replace('"', "\"\""));
                out.push('"');
            }
            out.push_str("\r\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: PasswordCost = PasswordCost {
        m_kib: 8,
        passes: 1,
    };

    #[test]
    fn a_password_matches_only_itself_and_each_hash_has_its_salt() {
        let a = hash_password("correct horse battery", CHEAP).expect("hash");
        let b = hash_password("correct horse battery", CHEAP).expect("hash");
        assert_ne!(a, b);
        assert!(password_matches("correct horse battery", &a));
        assert!(!password_matches("correct horse batterz", &a));
        let t = temporary_password();
        assert_eq!(password_problem(&t, "ops"), None, "{t}");
        assert_ne!(t, temporary_password());
        // The cost of production is one Argon2 takes.
        assert!(hash_password("correct horse battery", PasswordCost::default()).is_some());
    }

    #[test]
    fn an_address_waits_after_five_failures_and_twice_as_long_after_five_more() {
        let mut l = SignInLimits::default();
        for _ in 0..5 {
            assert_eq!(l.sign_in("a", "ops", 1_000), Ok(()));
        }
        let wait = |secs, starts| Err(Wait { secs, starts });
        assert_eq!(l.sign_in("a", "ops", 1_000), wait(60, true));
        assert_eq!(l.sign_in("a", "ops", 1_010), wait(50, false));
        assert_eq!(l.sign_in("b", "ops", 1_010), Ok(()), "another address");
        for _ in 0..5 {
            assert_eq!(l.sign_in("a", "ops", 1_060), Ok(()));
        }
        assert_eq!(l.sign_in("a", "ops", 1_060), wait(120, true));
        // A sign in forgets the failures.
        l.signed_in("a", "ops", 1_200);
        for _ in 0..5 {
            assert_eq!(l.sign_in("a", "ops", 1_200), Ok(()));
        }
    }

    #[test]
    fn many_addresses_share_the_tries_of_a_username_but_lock_nobody_out() {
        let mut l = SignInLimits::default();
        l.signed_in("office", "ops", 1_000);
        for n in 0..20 {
            assert_eq!(l.sign_in(&format!("bot{n}"), "OPS", 1_000), Ok(()));
        }
        assert!(l.sign_in("bot99", "ops", 1_000).is_err());
        assert_eq!(l.sign_in("office", "ops", 1_000), Ok(()));
        assert_eq!(l.sign_in("bot98", "other", 1_000), Ok(()));
    }

    #[test]
    fn the_limits_remember_a_bounded_number_of_addresses() {
        let mut l = SignInLimits::default();
        for n in 0..(MAX_REMEMBERED as u64 * 3) {
            let _ = l.admit(&n.to_string(), 5, 1_000 + n / 100);
        }
        assert!(l.tries.len() <= MAX_REMEMBERED);
    }

    #[test]
    fn a_secret_is_two_lines_and_its_errors_never_quote_it() {
        let dir = std::env::temp_dir().join(format!("xyn-admin-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("secret");
        let read = |text: &str| {
            std::fs::write(&path, text).expect("write");
            read_secret(&path)
        };
        assert_eq!(
            read("ops\r\nnot a real one\r\n"),
            Ok(("ops".to_owned(), "not a real one".to_owned()))
        );
        for bad in [
            "",
            "ops",
            "ops\nshort-pw",
            "o\nnot a real one",
            "ops x\nnot a real one",
        ] {
            let e = read(bad).expect_err("refused");
            assert!(
                !e.contains("short-pw") && !e.contains("not a real one"),
                "{e}"
            );
        }
        let db = AuthDb::open_in_memory().expect("db");
        assert!(bootstrap(&db, &dir.join("none"), CHEAP).is_err());
        read("ops\nnot a real one").expect("good");
        bootstrap(&db, &path, CHEAP).expect("the first one");
        // Read once: another secret later makes no second administrator.
        read("eve\nanother password").expect("good");
        bootstrap(&db, &path, CHEAP).expect("on");
        bootstrap(&db, &dir.join("none"), CHEAP).expect("on without the secret");
        let names: Vec<String> = db
            .admin_list(now_unix_secs())
            .expect("list")
            .into_iter()
            .map(|a| a.username)
            .collect();
        assert_eq!(names, ["ops"]);
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    /// The log names the system with two words: no new administrator gets
    /// one, from the secret or the command, and one made before gets back in.
    #[test]
    fn a_secret_with_a_name_of_the_log_makes_nobody() {
        let dir = std::env::temp_dir().join(format!("xyn-admin-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("secret");
        let db = AuthDb::open_in_memory().expect("db");
        for name in ["unknown", "Deployment"] {
            std::fs::write(&path, format!("{name}\nnot a real one")).expect("write");
            for refused in [
                bootstrap(&db, &path, CHEAP).expect_err("no panel"),
                recover(&db, &path, CHEAP).expect_err("nobody to recover"),
            ] {
                assert!(
                    refused.ends_with(": That username is reserved."),
                    "{refused}"
                );
                assert!(!refused.contains("not a real one"), "{refused}");
            }
            assert_eq!(db.admin_count().expect("count"), 0);
        }
        let old = hash_password("an old password", CHEAP).expect("hash");
        db.admin_create("deployment", &old, "ops", 1_000)
            .expect("create")
            .expect("made");
        bootstrap(&db, &path, CHEAP).expect("on, with the one there is");
        recover(&db, &path, CHEAP).expect("back in");
        let (_, stored) = db
            .admin_password("deployment")
            .expect("read")
            .expect("there");
        assert!(password_matches("not a real one", &stored));
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    #[test]
    fn an_origin_ends_before_the_path() {
        for url in ["https://x.test", "https://x.test/", "https://x.test/a/b"] {
            assert_eq!(origin_of(url), "https://x.test");
        }
        assert_eq!(origin_of("http://localhost:8080"), "http://localhost:8080");
    }

    #[test]
    fn a_cell_is_quoted_and_never_a_formula() {
        let e = AuditEntry {
            id: 1,
            at: 1_798_693_509,
            by: "ops".to_owned(),
            area: "administrators".to_owned(),
            action: "Add".to_owned(),
            target: "=1+1".to_owned(),
            before: "a \"b\"".to_owned(),
            after: String::new(),
            result: "ok".to_owned(),
            reason: String::new(),
            changes: None,
        };
        let text = csv(&[e]);
        let row = text.lines().nth(1).expect("row");
        assert_eq!(
            row,
            r#"1,1798693509,2026-12-31T05:05:09Z,"ops","administrators","Add","'=1+1","a ""b""","","ok","","","","","","","""#
        );
    }
}
