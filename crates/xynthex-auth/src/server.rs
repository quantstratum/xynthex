//! HTTP API for `xynthex-auth`: Google OIDC (PKCE), temporary guest
//! accounts (24h idle expiry + logout deletion), Ed25519 API keys,
//! self-service deposits, and admin bot configuration.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;
use xynthex_gateway::auth::{
    AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, now_unix_secs,
};
use xynthex_gateway::rate_limit::{AccountRateLimiter, RateLimitPolicy};
use xynthex_types::AccountId;

use crate::db::{
    AdminBotConfig, ApiKeyRecord, AuthDb, GOOGLE_SESSION_TTL_SECS, GUEST_TTL_SECS,
    MAX_DEPOSIT_AMOUNT, UserKind, UserRecord, random_hex_token,
};

/// Cookie name carrying the `HttpOnly` opaque web session token.
pub const SESSION_COOKIE: &str = "xynthex_session";

/// Lifetime of short-lived web gateway tokens minted by `POST /auth/gateway-token` (15 min).
pub const GATEWAY_TOKEN_TTL_SECS: u64 = 15 * 60;

/// Default lifetime of personal API keys (90 days).
pub const DEFAULT_API_KEY_TTL_SECS: u64 = 90 * 24 * 60 * 60;

/// Maximum lifetime of personal API keys (365 days).
pub const MAX_API_KEY_TTL_SECS: u64 = 365 * 24 * 60 * 60;

/// OAuth state expiration (10 minutes).
const OAUTH_STATE_TTL_SECS: u64 = 10 * 60;

/// Google OAuth 2.0 client configuration.
#[derive(Clone)]
pub struct GoogleOAuthConfig {
    /// OAuth 2.0 Client ID.
    pub client_id: String,
    /// OAuth 2.0 Client Secret.
    pub client_secret: String,
    /// Redirect URI (`${XYNTHEX_PUBLIC_URL}/auth/google/callback`).
    pub redirect_uri: String,
}

impl std::fmt::Debug for GoogleOAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleOAuthConfig")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// Public protocol endpoints advertised to the web frontend via `GET /auth/config`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublicEndpoints {
    /// Dedicated REST/WS TLS origin (e.g. `https://xynthex.quantstratum.com:8444`),
    /// or empty string for same-origin.
    pub api_origin: String,
    /// Public FIX 4.4 TLS endpoint (`host:port`).
    pub fix_endpoint: String,
    /// Public SBE Order Entry TLS endpoint (`host:port`).
    pub sbe_oe_endpoint: String,
    /// Public SBE Market Data TLS endpoint (`host:port`).
    pub sbe_md_endpoint: String,
}

/// Runtime configuration for the `xynthex-auth` HTTP server.
#[derive(Clone)]
pub struct AuthServerConfig {
    /// Public base URL (e.g. `https://xynthex.quantstratum.com`).
    pub public_url: String,
    /// Internal `serve` base URL (e.g. `http://serve:8080`), if wired.
    pub serve_url: Option<String>,
    /// Operator bearer token used to call `serve`'s `/api/v1/admin/*` routes.
    pub operator_token: Option<String>,
    /// Optional Google OAuth configuration.
    pub google: Option<GoogleOAuthConfig>,
    /// Whether temporary 24h guest accounts are enabled.
    pub guest_enabled: bool,
    /// Lowercased admin email allowlist.
    pub admin_emails: BTreeSet<String>,
    /// Public endpoints displayed in the Account modal.
    pub endpoints: PublicEndpoints,
    /// Pluggable rate-limiter policy (`Disabled` by default).
    pub rate_limit: RateLimitPolicy,
}

impl std::fmt::Debug for AuthServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthServerConfig")
            .field("public_url", &self.public_url)
            .field("serve_url", &self.serve_url)
            .field("google_enabled", &self.google.is_some())
            .field("guest_enabled", &self.guest_enabled)
            .field("admin_emails_count", &self.admin_emails.len())
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

/// Shared state for Axum handlers and the background guest reaper.
#[derive(Clone)]
pub struct AppState {
    /// SQLite database handle.
    pub db: AuthDb,
    /// Ed25519 token signer.
    pub signer: Arc<SignedTokenSigner>,
    /// Server configuration.
    pub cfg: Arc<AuthServerConfig>,
    /// Shared HTTP client for Google OIDC and internal `serve` calls.
    pub http: reqwest::Client,
    /// Optional per-account rate limiter (`Disabled` by default).
    pub limiter: Arc<Mutex<AccountRateLimiter>>,
}

impl AppState {
    /// Builds a new [`AppState`] with a default HTTP client.
    ///
    /// # Errors
    ///
    /// Returns a [`reqwest::Error`] if the HTTP client cannot be constructed.
    pub fn new(
        db: AuthDb,
        signer: SignedTokenSigner,
        cfg: AuthServerConfig,
    ) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?;
        let limiter = AccountRateLimiter::new(cfg.rate_limit).unwrap_or_else(|_| {
            AccountRateLimiter::new(RateLimitPolicy::Disabled)
                .expect("disabled rate limit policy is always valid")
        });
        Ok(Self {
            db,
            signer: Arc::new(signer),
            cfg: Arc::new(cfg),
            http,
            limiter: Arc::new(Mutex::new(limiter)),
        })
    }

    fn admit_rate(&self, account_id: u32, now_secs: u64) -> bool {
        self.limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit(
                AccountId(account_id),
                now_secs.saturating_mul(1_000_000_000),
                false,
            )
    }

    /// Runs one pass of the expired-guest reaper, revoking retired accounts on `serve`.
    pub async fn reap_once(&self) -> usize {
        let now = now_unix_secs();
        let Ok(accounts) = self.db.reap_expired_guests(now) else {
            return 0;
        };
        for acc in &accounts {
            self.notify_serve_revoke(None, Some(*acc), Some(now)).await;
        }
        accounts.len()
    }

    async fn notify_serve_open(&self, user: &UserRecord) {
        let (Some(base), Some(op)) = (&self.cfg.serve_url, &self.cfg.operator_token) else {
            return;
        };
        let url = format!("{}/api/v1/admin/account/open", base.trim_end_matches('/'));
        let max_sessions: u32 = match user.role {
            AccountRole::MarketMaker | AccountRole::Admin => 2,
            AccountRole::Retail => 1,
        };
        let body = json!({
            "account_id": user.account_id,
            "cash": user.preferred_cash,
            "base": user.preferred_base,
            "max_sessions": max_sessions,
            "cancel_on_disconnect": user.cancel_on_disconnect,
        });
        let _ = self.http.post(url).bearer_auth(op).json(&body).send().await;
    }

    async fn notify_serve_adjust(
        &self,
        account_id: u32,
        cash: i64,
        base: i64,
    ) -> Result<(), String> {
        let (Some(base_url), Some(op)) = (&self.cfg.serve_url, &self.cfg.operator_token) else {
            return Ok(());
        };
        let url = format!(
            "{}/api/v1/admin/account/adjust",
            base_url.trim_end_matches('/')
        );
        let resp = self
            .http
            .post(url)
            .bearer_auth(op)
            .json(&json!({
                "account_id": account_id,
                "cash": cash,
                "base": base,
            }))
            .send()
            .await
            .map_err(|e| format!("serve unreachable: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("serve rejected deposit ({})", resp.status()))
        }
    }

    async fn notify_serve_revoke(
        &self,
        jti: Option<&str>,
        account_id: Option<u32>,
        revoked_before: Option<u64>,
    ) {
        let (Some(base_url), Some(op)) = (&self.cfg.serve_url, &self.cfg.operator_token) else {
            return;
        };
        let url = format!("{}/api/v1/admin/revoke", base_url.trim_end_matches('/'));
        let _ = self
            .http
            .post(url)
            .bearer_auth(op)
            .json(&json!({
                "jti": jti,
                "account_id": account_id,
                "revoked_before": revoked_before,
            }))
            .send()
            .await;
    }

    async fn notify_serve_stop(&self) {
        let (Some(base_url), Some(op)) = (&self.cfg.serve_url, &self.cfg.operator_token) else {
            return;
        };
        let url = format!("{}/api/v1/run/stop", base_url.trim_end_matches('/'));
        let _ = self.http.post(url).bearer_auth(op).send().await;
    }
}

/// Builds the Axum [`Router`] for `xynthex-auth`.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/auth/health", get(health))
        .route("/auth/config", get(public_config))
        .route("/auth/google/login", get(google_login))
        .route("/auth/google/callback", get(google_callback))
        .route("/auth/guest", post(create_guest))
        .route("/auth/logout", post(logout))
        .route("/auth/me", get(me))
        .route("/auth/gateway-token", post(gateway_token))
        .route("/auth/account", patch(update_account))
        .route("/auth/api-keys", get(list_api_keys).post(create_api_key))
        .route("/auth/api-keys/{id}", delete(revoke_api_key))
        .route("/auth/deposit", post(deposit))
        .route(
            "/auth/admin/config",
            get(get_admin_config).put(put_admin_config),
        )
        .route("/internal/admin-config", get(internal_admin_config))
        .with_state(state)
}

async fn health() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

async fn public_config(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!({
        "googleEnabled": state.cfg.google.is_some(),
        "guestEnabled": state.cfg.guest_enabled,
        "apiOrigin": state.cfg.endpoints.api_origin,
        "fixEndpoint": state.cfg.endpoints.fix_endpoint,
        "sbeOeEndpoint": state.cfg.endpoints.sbe_oe_endpoint,
        "sbeMdEndpoint": state.cfg.endpoints.sbe_md_endpoint,
    }))
}

async fn google_login(State(state): State<AppState>) -> Response {
    let Some(google) = &state.cfg.google else {
        return json_err(StatusCode::NOT_FOUND, "google login not configured");
    };
    let oauth_state = random_hex_token();
    let code_verifier = random_hex_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
    let exp = now_unix_secs().saturating_add(OAUTH_STATE_TTL_SECS);
    if state
        .db
        .store_oauth_state(&oauth_state, &code_verifier, exp)
        .is_err()
    {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "failed to store oauth state",
        );
    }
    let url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id={}&redirect_uri={}&scope=openid%20email%20profile&state={}&code_challenge={}&code_challenge_method=S256&prompt=select_account",
        url_encode(&google.client_id),
        url_encode(&google.redirect_uri),
        url_encode(&oauth_state),
        url_encode(&challenge),
    );
    Redirect::temporary(&url).into_response()
}

#[derive(Deserialize)]
struct GoogleCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct GoogleTokenResp {
    access_token: String,
}

#[derive(Deserialize)]
struct GoogleUserInfo {
    sub: String,
    email: String,
    #[serde(default)]
    email_verified: bool,
    #[serde(default)]
    name: Option<String>,
}

async fn google_callback(
    State(state): State<AppState>,
    Query(q): Query<GoogleCallbackQuery>,
) -> Response {
    let Some(google) = &state.cfg.google else {
        return json_err(StatusCode::NOT_FOUND, "google login not configured");
    };
    if q.error.is_some() {
        return Redirect::temporary("/?auth_error=cancelled").into_response();
    }
    let (Some(code), Some(oauth_state)) = (q.code, q.state) else {
        return json_err(StatusCode::BAD_REQUEST, "missing code or state");
    };
    let now = now_unix_secs();
    let Ok(Some(code_verifier)) = state.db.consume_oauth_state(&oauth_state, now) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid or expired oauth state");
    };

    let token_resp = state
        .http
        .post("https://oauth2.googleapis.com/token")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("client_id", google.client_id.as_str()),
            ("client_secret", google.client_secret.as_str()),
            ("redirect_uri", google.redirect_uri.as_str()),
            ("code_verifier", code_verifier.as_str()),
        ])
        .send()
        .await;
    let Ok(resp) = token_resp else {
        return json_err(StatusCode::BAD_GATEWAY, "google token exchange failed");
    };
    if !resp.status().is_success() {
        return json_err(StatusCode::BAD_GATEWAY, "google rejected auth code");
    }
    let Ok(tok) = resp.json::<GoogleTokenResp>().await else {
        return json_err(StatusCode::BAD_GATEWAY, "invalid google token response");
    };

    let info_resp = state
        .http
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(&tok.access_token)
        .send()
        .await;
    let Ok(info_http) = info_resp else {
        return json_err(StatusCode::BAD_GATEWAY, "google userinfo failed");
    };
    let Ok(info) = info_http.json::<GoogleUserInfo>().await else {
        return json_err(StatusCode::BAD_GATEWAY, "invalid google userinfo");
    };
    if !info.email_verified {
        return json_err(StatusCode::FORBIDDEN, "google email not verified");
    }

    let is_admin = state
        .cfg
        .admin_emails
        .contains(&info.email.to_ascii_lowercase());
    let Ok((user, _)) =
        state
            .db
            .upsert_google_user(&info.sub, &info.email, info.name.as_deref(), is_admin, now)
    else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "user creation failed");
    };
    state.notify_serve_open(&user).await;
    let Ok(session_tok) = state
        .db
        .create_session(&user.id, GOOGLE_SESSION_TTL_SECS, now)
    else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed");
    };
    let cookie = build_session_cookie(&session_tok, GOOGLE_SESSION_TTL_SECS, is_https(&state));
    let mut resp = Redirect::temporary("/").into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn create_guest(State(state): State<AppState>) -> Response {
    if !state.cfg.guest_enabled {
        return json_err(StatusCode::FORBIDDEN, "guest accounts disabled");
    }
    let now = now_unix_secs();
    let Ok(user) = state.db.create_guest(now) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "guest creation failed");
    };
    state.notify_serve_open(&user).await;
    let Ok(session_tok) = state.db.create_session(&user.id, GUEST_TTL_SECS, now) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "session creation failed");
    };
    let cookie = build_session_cookie(&session_tok, GUEST_TTL_SECS, is_https(&state));
    let mut resp = (StatusCode::CREATED, Json(user_view(&user))).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let now = now_unix_secs();
    if let Some(raw) = extract_session_cookie(&headers)
        && let Ok(Some(guest_acc)) = state.db.logout_session(&raw, now)
    {
        state
            .notify_serve_revoke(None, Some(guest_acc), Some(now))
            .await;
    }
    let clear = clear_session_cookie(is_https(&state));
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    Json(user_view(&user)).into_response()
}

async fn gateway_token(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    let now = now_unix_secs();
    if !state.admit_rate(user.account_id, now) {
        return json_err(StatusCode::TOO_MANY_REQUESTS, "rate limited");
    }
    // Ensure the account is admitted in the current run (idempotent).
    state.notify_serve_open(&user).await;
    let exp = now.saturating_add(GATEWAY_TOKEN_TTL_SECS);
    let claims = SignedTokenClaims {
        sub: user.id.clone(),
        account_id: user.account_id,
        role: user.role,
        kind: TokenKind::Session,
        jti: Uuid::new_v4().to_string(),
        exp,
    };
    let Ok(token) = state.signer.sign(&claims) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "token signing failed");
    };
    Json(json!({
        "token": token,
        "accountId": user.account_id,
        "senderCompId": format!("ACC{}", user.account_id),
        "expiresAt": exp,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateAccountBody {
    #[serde(default)]
    role: Option<AccountRole>,
    #[serde(default)]
    cancel_on_disconnect: Option<bool>,
}

async fn update_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<UpdateAccountBody>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    if state
        .db
        .update_account_prefs(&user.id, body.role, body.cancel_on_disconnect)
        .is_err()
    {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "update failed");
    }
    let updated = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    Json(user_view(&updated)).into_response()
}

async fn list_api_keys(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    let Ok(keys) = state.db.list_api_keys(&user.id) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "failed to list api keys");
    };
    Json(json!({ "keys": keys })).into_response()
}

#[derive(Deserialize)]
struct CreateApiKeyBody {
    label: String,
    #[serde(default)]
    role: Option<AccountRole>,
    #[serde(default)]
    ttl_days: Option<u64>,
}

async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<CreateApiKeyBody>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    let now = now_unix_secs();
    if !state.admit_rate(user.account_id, now) {
        return json_err(StatusCode::TOO_MANY_REQUESTS, "rate limited");
    }
    let label = body.label.trim();
    if label.is_empty() || label.len() > 64 {
        return json_err(StatusCode::BAD_REQUEST, "label must be 1..=64 chars");
    }
    let requested_role = match body.role.unwrap_or(user.role) {
        AccountRole::MarketMaker => AccountRole::MarketMaker,
        AccountRole::Retail | AccountRole::Admin => AccountRole::Retail,
    };
    let ttl_secs = body
        .ttl_days
        .map_or(DEFAULT_API_KEY_TTL_SECS, |d| d.saturating_mul(86_400))
        .clamp(3_600, MAX_API_KEY_TTL_SECS);
    // Guests cannot mint keys outliving their guest window.
    let exp = if user.kind == UserKind::Guest {
        user.expires_at
            .unwrap_or_else(|| now.saturating_add(GUEST_TTL_SECS))
            .min(now.saturating_add(ttl_secs))
    } else {
        now.saturating_add(ttl_secs)
    };
    let jti = Uuid::new_v4().to_string();
    let claims = SignedTokenClaims {
        sub: user.id.clone(),
        account_id: user.account_id,
        role: requested_role,
        kind: TokenKind::ApiKey,
        jti: jti.clone(),
        exp,
    };
    let Ok(token) = state.signer.sign(&claims) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "token signing failed");
    };
    let prefix: String = token.chars().take(12).collect();
    let record = ApiKeyRecord {
        id: jti,
        user_id: user.id.clone(),
        label: label.to_owned(),
        prefix,
        suffix: token_suffix(&token),
        role: requested_role,
        expires_at: exp,
        revoked_at: None,
        created_at: now,
    };
    if state.db.insert_api_key(&record).is_err() {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "failed to store api key");
    }
    let _ = state.db.record_audit(
        Some(&user.id),
        Some(user.account_id),
        "api_key_created",
        &format!("{{\"id\":\"{}\"}}", record.id),
        now,
    );
    (
        StatusCode::CREATED,
        Json(json!({
            "key": record,
            "token": token,
            "senderCompId": format!("ACC{}", user.account_id),
            "endpoints": state.cfg.endpoints,
        })),
    )
        .into_response()
}

async fn revoke_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    let now = now_unix_secs();
    let Ok(revoked) = state.db.revoke_api_key(&user.id, &id, now) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "revoke failed");
    };
    if !revoked {
        return json_err(StatusCode::NOT_FOUND, "api key not found");
    }
    state.notify_serve_revoke(Some(&id), None, None).await;
    let _ = state.db.record_audit(
        Some(&user.id),
        Some(user.account_id),
        "api_key_revoked",
        &format!("{{\"id\":\"{id}\"}}"),
        now,
    );
    Json(json!({ "revoked": true })).into_response()
}

#[derive(Deserialize)]
struct DepositBody {
    #[serde(default)]
    cash: i64,
    #[serde(default)]
    base: i64,
}

async fn deposit(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DepositBody>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    let now = now_unix_secs();
    if !state.admit_rate(user.account_id, now) {
        return json_err(StatusCode::TOO_MANY_REQUESTS, "rate limited");
    }
    if body.cash < 0 || body.base < 0 || (body.cash == 0 && body.base == 0) {
        return json_err(StatusCode::BAD_REQUEST, "deposit must be positive");
    }
    if body.cash > MAX_DEPOSIT_AMOUNT || body.base > MAX_DEPOSIT_AMOUNT {
        return json_err(StatusCode::BAD_REQUEST, "deposit exceeds limit");
    }
    if let Err(msg) = state
        .notify_serve_adjust(user.account_id, body.cash, body.base)
        .await
    {
        return json_err(StatusCode::BAD_GATEWAY, &msg);
    }
    let _ = state.db.record_audit(
        Some(&user.id),
        Some(user.account_id),
        "deposit",
        &format!("{{\"cash\":{},\"base\":{}}}", body.cash, body.base),
        now,
    );
    Json(json!({
        "accepted": true,
        "accountId": user.account_id,
        "cash": body.cash,
        "base": body.base,
    }))
    .into_response()
}

async fn get_admin_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    if !user.is_admin {
        return json_err(StatusCode::FORBIDDEN, "admin privileges required");
    }
    let Ok(cfg) = state.db.get_admin_config() else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "failed to load config");
    };
    Json(cfg).into_response()
}

#[derive(Deserialize)]
struct PutAdminConfigBody {
    makers: u32,
    takers: u32,
    #[serde(default)]
    apply_now: bool,
}

async fn put_admin_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PutAdminConfigBody>,
) -> Response {
    let user = match require_user(&state, &headers) {
        Ok(u) => u,
        Err(r) => return *r,
    };
    if !user.is_admin {
        return json_err(StatusCode::FORBIDDEN, "admin privileges required");
    }
    if body.makers == 0 || body.takers == 0 {
        return json_err(StatusCode::BAD_REQUEST, "makers and takers must be >= 1");
    }
    let now = now_unix_secs();
    let Ok(saved) = state
        .db
        .set_admin_config(body.makers, body.takers, &user.id, now)
    else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "failed to save config");
    };
    if body.apply_now {
        state.notify_serve_stop().await;
    }
    Json(saved).into_response()
}

async fn internal_admin_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(expected) = state.cfg.operator_token.as_deref() else {
        return json_err(StatusCode::NOT_FOUND, "internal auth not configured");
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    if provided != Some(expected) {
        return json_err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let cfg: AdminBotConfig = state.db.get_admin_config().unwrap_or_default();
    Json(cfg).into_response()
}

fn require_user(state: &AppState, headers: &HeaderMap) -> Result<UserRecord, Box<Response>> {
    let Some(raw) = extract_session_cookie(headers) else {
        return Err(Box::new(json_err(
            StatusCode::UNAUTHORIZED,
            "not signed in",
        )));
    };
    let now = now_unix_secs();
    match state.db.resolve_session(&raw, now) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(Box::new(json_err(
            StatusCode::UNAUTHORIZED,
            "session expired",
        ))),
        Err(_) => Err(Box::new(json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "session error",
        ))),
    }
}

fn user_view(user: &UserRecord) -> serde_json::Value {
    json!({
        "id": user.id,
        "accountId": user.account_id,
        "senderCompId": format!("ACC{}", user.account_id),
        "kind": user.kind,
        "email": user.email,
        "displayName": user.display_name,
        "role": user.role,
        "cancelOnDisconnect": user.cancel_on_disconnect,
        "isAdmin": user.is_admin,
        "expiresAt": user.expires_at,
    })
}

/// The last four characters of a token: the end of its signature, distinct
/// per key, where the start (the encoded claims) is the same for every key
/// of an account. Only these are kept, never the token.
fn token_suffix(token: &str) -> String {
    let skip = token.chars().count().saturating_sub(4);
    token.chars().skip(skip).collect()
}

fn json_err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn is_https(state: &AppState) -> bool {
    state.cfg.public_url.starts_with("https://")
}

fn build_session_cookie(token: &str, max_age: u64, secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{sec}")
}

fn clear_session_cookie(secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{sec}")
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix(&format!("{SESSION_COOKIE}="))
            && !val.is_empty()
        {
            return Some(val.to_owned());
        }
    }
    None
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn spawn_test_server() -> (String, SignedTokenSigner) {
        let db = AuthDb::open_in_memory().expect("db");
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let cfg = AuthServerConfig {
            public_url: "http://127.0.0.1".to_owned(),
            serve_url: None,
            operator_token: Some("op-secret".to_owned()),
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
        };
        let state =
            AppState::new(db, SignedTokenSigner::from_bytes(&[7_u8; 32]), cfg).expect("state");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });
        (format!("http://{addr}"), signer)
    }

    #[tokio::test]
    async fn guest_lifecycle_api_key_and_logout_cleanup() {
        let (base, signer) = spawn_test_server().await;
        let client = reqwest::Client::new();

        // Create temporary guest account.
        let resp = client
            .post(format!("{base}/auth/guest"))
            .send()
            .await
            .expect("guest");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .expect("cookie")
            .to_str()
            .expect("str")
            .split(';')
            .next()
            .expect("pair")
            .to_owned();
        let user: serde_json::Value = resp.json().await.expect("json");
        let acc_id = user["accountId"].as_u64().expect("acc");
        assert_eq!(acc_id, 100_000);

        // Mint gateway token and verify signature with verifier.
        let tok_resp: serde_json::Value = client
            .post(format!("{base}/auth/gateway-token"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .expect("gw tok")
            .json()
            .await
            .expect("json");
        let gw_tok = tok_resp["token"].as_str().expect("token");
        let (auth, claims) = signer
            .verifier()
            .verify_token(gw_tok, now_unix_secs())
            .expect("valid signed token");
        assert_eq!(u64::from(auth.account().0), acc_id);
        assert_eq!(claims.kind, TokenKind::Session);

        // Create an API key for MarketMaker profile.
        let key_resp: serde_json::Value = client
            .post(format!("{base}/auth/api-keys"))
            .header(header::COOKIE, &cookie)
            .json(&json!({ "label": "bot-1", "role": "market_maker" }))
            .send()
            .await
            .expect("key")
            .json()
            .await
            .expect("json");
        let api_tok = key_resp["token"].as_str().expect("api tok");
        let (_, api_claims) = signer
            .verifier()
            .verify_token(api_tok, now_unix_secs())
            .expect("valid api key");
        assert_eq!(api_claims.role, AccountRole::MarketMaker);
        assert_eq!(api_claims.kind, TokenKind::ApiKey);

        // The list tells keys apart by their created time and the token's
        // last four characters, and never returns the token itself.
        let listed = client
            .get(format!("{base}/auth/api-keys"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .expect("list")
            .text()
            .await
            .expect("body");
        assert!(!listed.contains(api_tok), "the list leaks the token");
        let listed: serde_json::Value = serde_json::from_str(&listed).expect("json");
        let key = &listed["keys"][0];
        assert_eq!(key["label"], "bot-1");
        assert_eq!(key["suffix"], api_tok[api_tok.len() - 4..]);
        assert!(key["created_at"].as_u64().expect("created") > 0);
        assert_eq!(key, &key_resp["key"]);

        // Logout deletes guest account immediately.
        let lo = client
            .post(format!("{base}/auth/logout"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .expect("logout");
        assert_eq!(lo.status(), StatusCode::OK);

        let me_after = client
            .get(format!("{base}/auth/me"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .expect("me");
        assert_eq!(me_after.status(), StatusCode::UNAUTHORIZED);
    }
}
