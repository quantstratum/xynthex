//! HTTP API for `xynthex-auth`: Google OIDC (PKCE), temporary guest
//! accounts (24h idle expiry + logout deletion), Ed25519 API keys,
//! self-service deposits, and admin bot configuration.

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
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
    AccountRole, KeyScope, SignedTokenClaims, SignedTokenSigner, SignedTokenVerifier, TokenError,
    TokenKind, default_scopes, now_unix_secs,
};
use xynthex_gateway::edge_limits::{Bucket, ClassLimits, IpNet, RateLimiter, RateLimits};
use xynthex_gateway::rate_limit::{AccountRateLimiter, RateLimitPolicy};
use xynthex_types::AccountId;

use crate::db::{
    AdminBotConfig, ApiKeyRecord, AuthDb, GOOGLE_SESSION_TTL_SECS, GUEST_TTL_SECS,
    MAX_DEPOSIT_AMOUNT, UserKind, UserRecord, random_hex_token,
};
use crate::openapi::shapes;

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
/// Prefix of the cookie that ties a Google sign in to the browser that
/// started it. The rest of the name is the start of the state, so two
/// sign ins open at once in one browser do not take each other's cookie.
const OAUTH_COOKIE: &str = "xynthex_oauth_";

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
#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(description = "Where the trading APIs are. Field names are `snake_case` here.")]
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

/// How often an account open `serve` did not answer is repeated, and how
/// many times: a minute, longer than `serve` takes from one run to the next.
const OPEN_RETRY_EVERY: Duration = Duration::from_millis(500);
const OPEN_RETRIES: u32 = 120;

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
    /// New guest accounts per client address ([`guest_limit`]); the default
    /// limits nothing.
    pub guest_limit: RateLimiter,
}

/// How often a client address gets one more guest account back.
const GUEST_EVERY: Duration = Duration::from_secs(60);

/// The limit of new guest accounts per client address: `burst` at once,
/// then one a minute; 0 is no limit. The address is the last
/// `X-Forwarded-For` hop that is not one of `trusted_proxies`; an unknown
/// one is not limited (QA N155).
#[must_use]
pub fn guest_limit(burst: u32, trusted_proxies: Vec<IpNet>) -> RateLimiter {
    RateLimiter::new(RateLimits {
        rest: ClassLimits {
            per_key: None,
            per_ip: Bucket::every(GUEST_EVERY, burst),
        },
        trusted_proxies,
        ..RateLimits::default()
    })
}

/// The client address of a request, as the gateway reads it.
fn client_ip(limiter: &RateLimiter, headers: &HeaderMap, ext: &Extensions) -> Option<IpAddr> {
    let peer = ext.get::<ConnectInfo<SocketAddr>>()?.0.ip();
    let hops: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    let joined = (!hops.is_empty()).then(|| hops.join(","));
    limiter.client_ip(peer, joined.as_deref())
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
    /// The signer's verifier, for the API keys presented as bearer on the
    /// account routes (issue #25). Revocation is the key store's, not its.
    pub verifier: SignedTokenVerifier,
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
            verifier: signer.verifier(),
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
            eprintln!("xynthex-auth: guest account {acc} deleted: idle for 24 hours");
            self.notify_serve_revoke(
                None,
                Some(*acc),
                Some(now),
                Some(now.saturating_add(GUEST_TTL_SECS)),
            )
            .await;
        }
        accounts.len()
    }

    /// Asks `serve` to open the user's account. Between two runs `serve`
    /// restarts and nobody answers: the open is then repeated in the
    /// background until it is answered, for `OPEN_RETRIES` times at most
    /// (QA N86), unless the account is deleted meanwhile.
    async fn notify_serve_open(&self, user: &UserRecord) {
        if self.post_serve_open(user).await {
            return;
        }
        let (state, id) = (self.clone(), user.id.clone());
        tokio::spawn(async move {
            for _ in 0..OPEN_RETRIES {
                tokio::time::sleep(OPEN_RETRY_EVERY).await;
                // A guest signed out meanwhile must not be opened again.
                let Ok(Some(user)) = state.db.get_user(&id) else {
                    return;
                };
                if state.post_serve_open(&user).await {
                    return;
                }
            }
            eprintln!(
                "xynthex-auth: serve did not answer an account open; the next token asks again"
            );
        });
    }

    /// One `admin/account/open`: `false` when it is worth repeating (no
    /// answer, or a 5xx). A 409 (the run is over) is an answer: `serve`
    /// keeps the account for the next run.
    async fn post_serve_open(&self, user: &UserRecord) -> bool {
        let (Some(base), Some(op)) = (&self.cfg.serve_url, &self.cfg.operator_token) else {
            return true;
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
        match self.http.post(url).bearer_auth(op).json(&body).send().await {
            Ok(resp) => !resp.status().is_server_error(),
            Err(_) => false,
        }
    }

    async fn notify_serve_adjust(
        &self,
        account_id: u32,
        cash: i64,
        base: i64,
    ) -> Result<(), (StatusCode, String)> {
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
            .map_err(|e| {
                // The error names the internal address: for the log, never
                // for the caller (QA P7).
                eprintln!("xynthex-auth: account adjust: {e}");
                (StatusCode::BAD_GATEWAY, "serve unreachable".to_owned())
            })?;
        match resp.status().as_u16() {
            200..=299 => Ok(()),
            // The balance would pass the bound the next run keeps (QA P16).
            422 => Err((
                StatusCode::BAD_REQUEST,
                "deposit takes the balance above the limit".to_owned(),
            )),
            _ => Err((
                StatusCode::BAD_GATEWAY,
                format!("serve rejected deposit ({})", resp.status()),
            )),
        }
    }

    /// Tells `serve` of a revocation: its verifier refuses the token (or
    /// the account's tokens), the open sessions of them close (issue #26),
    /// and later runs keep it until `expires_at`, when every token it names
    /// has expired.
    async fn notify_serve_revoke(
        &self,
        jti: Option<&str>,
        account_id: Option<u32>,
        revoked_before: Option<u64>,
        expires_at: Option<u64>,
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
                "expires_at": expires_at,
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
        .route("/auth/openapi.json", get(openapi_json))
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

#[utoipa::path(
    get,
    path = "/auth/health",
    tag = "Meta",
    operation_id = "authHealth",
    summary = "Liveness",
    description = "Answers while the service runs.",
    responses(
        (status = 200, description = "The service runs.", body = shapes::Health),
    ),
)]
async fn health() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

#[utoipa::path(
    get,
    path = "/auth/config",
    tag = "Meta",
    operation_id = "authConfig",
    summary = "What the web app offers and where the trading APIs are",
    description = "Public: whether Google and guest sign in are enabled, and the public REST, WebSocket, FIX and SBE endpoints.",
    responses(
        (status = 200, description = "The configuration.", body = shapes::PublicConfig),
    ),
)]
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

#[utoipa::path(
    get,
    path = "/auth/google/login",
    tag = "Sign in",
    operation_id = "googleLogin",
    summary = "Start the Google sign in",
    description = "Redirects the browser to Google (OpenID Connect, authorization code with PKCE). Open it in the browser, not from a script.",
    responses(
        (status = 307, description = "Redirect to Google's consent screen.", headers(("Location" = String, description = "The Google authorization URL."), ("Set-Cookie" = String, description = "Ties the sign in to this browser for 10 minutes (HttpOnly, SameSite=Lax, Secure over HTTPS)."))),
        (status = 404, description = "Google sign in is not configured.", body = shapes::AuthError, example = json!({"error": "google login not configured"})),
        (status = 500, description = "The sign in state could not be stored.", body = shapes::AuthError, example = json!({"error": "failed to store oauth state"})),
    ),
)]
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
    let mut resp = Redirect::temporary(&url).into_response();
    let cookie = oauth_cookie(&oauth_state, OAUTH_STATE_TTL_SECS, is_https(&state));
    if let Some(Ok(val)) = cookie.as_deref().map(HeaderValue::from_str) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

/// The code verifier of the sign in `oauth_state` names, taken once, and
/// only for the browser that started it. Without that check a link with
/// someone else's code and state signs its reader in to that other account
/// (QA P43; RFC 6749 10.12, RFC 9700 4.7). Another browser's request leaves
/// the state in place for its owner.
fn take_code_verifier(
    db: &AuthDb,
    headers: &HeaderMap,
    oauth_state: &str,
    now: u64,
) -> Option<String> {
    let name = oauth_cookie_name(oauth_state)?;
    let own = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .any(|(n, v)| n == name && v == oauth_state);
    if !own {
        return None;
    }
    db.consume_oauth_state(oauth_state, now).ok().flatten()
}

/// What Google sends back.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct GoogleCallbackQuery {
    /// The authorization code.
    code: Option<String>,
    /// The sign in state the login sent.
    state: Option<String>,
    /// Set when the user cancelled or Google refused.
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

#[utoipa::path(
    get,
    path = "/auth/google/callback",
    tag = "Sign in",
    operation_id = "googleCallback",
    summary = "Finish the Google sign in",
    description = "Google redirects the browser here. On success the session cookie is set and the browser goes to `/`; when the user cancels, to `/?auth_error=cancelled`.",
    params(GoogleCallbackQuery),
    responses(
        (status = 307, description = "Signed in (to `/`, with the session cookie) or cancelled (to `/?auth_error=cancelled`).", headers(("Location" = String, description = "`/` or `/?auth_error=cancelled`."), ("Set-Cookie" = String, description = "The session cookie, when signed in."))),
        (status = 400, description = "No `code` or `state`, one given more than once, or a `state` that is invalid, expired or from a sign in another browser started.", body = shapes::AuthError, example = json!({"error": "invalid or expired oauth state"})),
        (status = 403, description = "The Google account's email is not verified.", body = shapes::AuthError, example = json!({"error": "google email not verified"})),
        (status = 404, description = "Google sign in is not configured.", body = shapes::AuthError, example = json!({"error": "google login not configured"})),
        (status = 500, description = "The account or the session could not be stored.", body = shapes::AuthError, example = json!({"error": "user creation failed"})),
        (status = 502, description = "Google could not be reached or refused the code.", body = shapes::AuthError, example = json!({"error": "google token exchange failed"})),
    ),
)]
async fn google_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    QueryArgs(q): QueryArgs<GoogleCallbackQuery>,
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
    let Some(code_verifier) = take_code_verifier(&state.db, &headers, &oauth_state, now) else {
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
    // The sign in is over: its cookie goes.
    let used = oauth_cookie(&oauth_state, 0, is_https(&state));
    if let Some(Ok(val)) = used.as_deref().map(HeaderValue::from_str) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}

#[utoipa::path(
    post,
    path = "/auth/guest",
    tag = "Sign in",
    operation_id = "createGuest",
    summary = "Sign in as a temporary guest",
    description = "Creates a guest account with its own trading account and signs it in. The account is deleted on sign out or after 24 hours without activity.",
    responses(
        (status = 201, description = "The guest account, signed in.", body = shapes::UserView, headers(("Set-Cookie" = String, description = "The session cookie `xynthex_session` (HttpOnly, SameSite=Lax, Secure over HTTPS)."))),
        (status = 403, description = "Guest accounts are disabled.", body = shapes::AuthError, example = json!({"error": "guest accounts disabled"})),
        (status = 429, description = "Too many new guest accounts from the client's address: 30 at once, then one a minute.", body = shapes::AuthError, example = json!({"error": "too many new guest accounts from this address: try again in 60 seconds"})),
        (status = 500, description = "The account or the session could not be stored.", body = shapes::AuthError, example = json!({"error": "guest creation failed"})),
    ),
)]
async fn create_guest(
    State(state): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
) -> Response {
    if !state.cfg.guest_enabled {
        return json_err(StatusCode::FORBIDDEN, "guest accounts disabled");
    }
    let ip = client_ip(&state.cfg.guest_limit, &headers, &ext);
    if let Err(l) = state.cfg.guest_limit.rest(None, ip) {
        let secs = l.retry_after_secs();
        let mut r = json_err(
            StatusCode::TOO_MANY_REQUESTS,
            &format!("too many new guest accounts from this address: try again in {secs} seconds"),
        );
        r.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        return r;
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

#[utoipa::path(
    post,
    path = "/auth/logout",
    tag = "Sign in",
    operation_id = "logout",
    summary = "Sign out",
    description = "Ends the session and clears the cookie. A guest account is deleted and its tokens revoked. Answers 200 with or without a session.",
    responses(
        (status = 200, description = "Signed out.", body = shapes::LoggedOut, headers(("Set-Cookie" = String, description = "Clears `xynthex_session`."))),
        (status = 500, description = "The account store failed: the session stands and the cookie is kept.", body = shapes::AuthError, example = json!({"error": "logout failed"})),
    ),
    security((), ("session" = [])),
)]
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let now = now_unix_secs();
    let ended = match extract_session_cookie(&headers) {
        Some(raw) => state.db.logout_session(&raw, now),
        None => Ok(None),
    };
    // The session stands: the cookie stays, to try again.
    let Ok(guest) = ended else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "logout failed");
    };
    if let Some(guest_acc) = guest {
        eprintln!("xynthex-auth: guest account {guest_acc} deleted: signed out");
        // Every token of a guest expires by its expiry, at most a day on.
        state
            .notify_serve_revoke(
                None,
                Some(guest_acc),
                Some(now),
                Some(now.saturating_add(GUEST_TTL_SECS)),
            )
            .await;
    }
    let clear = clear_session_cookie(is_https(&state));
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

/// A character that shows nothing by itself: a label made of these alone
/// is an empty row in the list of keys (QA N118).
const fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200d}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
    )
}

/// Whether `c` changes the direction of the text around it (the Unicode
/// `Bidi_Control` characters): a label with one reads as another.
fn is_text_direction(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

#[utoipa::path(
    get,
    path = "/auth/me",
    tag = "Account",
    operation_id = "me",
    summary = "The signed in account",
    description = "The user and trading account of the session, or of the API key (`account` scope).",
    responses(
        (status = 200, description = "The account.", body = shapes::UserView),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope.", body = shapes::AuthError, example = json!({"error": "api key lacks the account scope"})),
        (status = 429, description = "Too many requests for the account (every call with an API key counts).", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 500, description = "The account store failed.", body = shapes::AuthError, example = json!({"error": "session error"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let caller = match require_caller(&state, &headers, false) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    Json(user_view(caller.user())).into_response()
}

#[utoipa::path(
    post,
    path = "/auth/gateway-token",
    tag = "Account",
    operation_id = "gatewayToken",
    summary = "Mint the web app's short lived token",
    description = "An Ed25519 signed bearer token valid for 15 minutes, for the web app's REST and WebSocket calls. Scripts and bots use an API key instead. A guest's answer sets the session cookie again with a fresh 24 hour life, as its session's own expiry moves on with each call.",
    responses(
        (status = 200, description = "The token.", body = shapes::GatewayToken, headers(("Set-Cookie" = String, description = "A guest's session cookie `xynthex_session` again, its `Max-Age` 24 hours from now; none for a Google account."))),
        (status = 401, description = "No session cookie, or the session expired.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 429, description = "Too many requests for the account.", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 500, description = "The token could not be signed.", body = shapes::AuthError, example = json!({"error": "token signing failed"})),
    ),
    security(("session" = [])),
)]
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
        scopes: default_scopes(),
    };
    let Ok(token) = state.signer.sign(&claims) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "token signing failed");
    };
    let mut resp = Json(json!({
        "token": token,
        "accountId": user.account_id,
        "senderCompId": format!("ACC{}", user.account_id),
        "expiresAt": exp,
    }))
    .into_response();
    // A guest's session moves on with each call (resolve_session), but its
    // cookie had the 24 hours set when the guest was created: the browser
    // dropped it a day after sign up however active the guest was, and
    // signed it out of an account that still stood. The web app mints a
    // token every few minutes while open, so the cookie is renewed here.
    if user.kind == UserKind::Guest
        && let Some(raw) = extract_session_cookie(&headers)
        && let Ok(val) = HeaderValue::from_str(&build_session_cookie(
            &raw,
            GUEST_TTL_SECS,
            is_https(&state),
        ))
    {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

/// The preferences to change; a field left out is kept, an unknown one is
/// refused (400).
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct UpdateAccountBody {
    /// The trading role.
    #[serde(default)]
    #[schema(value_type = Option<crate::openapi::Role>, nullable = false)]
    role: Option<AccountRole>,
    /// Cancel the account's orders when its session disconnects. Also
    /// accepted as `cancelOnDisconnect`, its name in the answer.
    #[serde(default, alias = "cancelOnDisconnect")]
    #[schema(nullable = false)]
    cancel_on_disconnect: Option<bool>,
}

#[utoipa::path(
    patch,
    path = "/auth/account",
    tag = "Account",
    operation_id = "updateAccount",
    summary = "Change the account's preferences",
    description = "Sets the trading role and the cancel on disconnect preference; a field left out is kept. Recorded in the audit log.",
    request_body = UpdateAccountBody,
    responses(
        (status = 200, description = "The updated account.", body = shapes::UserView),
        (status = 400, description = "The body is not JSON of this shape: an unknown field, a wrong type or not JSON, named in `error`.", body = shapes::AuthError, example = json!({"error": "invalid body: unknown field `cancelOnDisconect`, expected `role` or `cancel_on_disconnect` at line 1 column 20"})),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope.", body = shapes::AuthError, example = json!({"error": "api key lacks the account scope"})),
        (status = 413, description = "A body over 2 MB.", body = shapes::AuthError, example = json!({"error": "invalid body: at most 2 MB"})),
        (status = 415, description = "No `Content-Type: application/json`.", body = shapes::AuthError, example = json!({"error": "invalid body: Expected request with `Content-Type: application/json`"})),
        (status = 429, description = "Too many requests for the account (every call with an API key counts).", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 500, description = "The account store failed.", body = shapes::AuthError, example = json!({"error": "update failed"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn update_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<UpdateAccountBody>,
) -> Response {
    let caller = match require_caller(&state, &headers, false) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let user = caller.user();
    if state
        .db
        .update_account_prefs(&user.id, body.role, body.cancel_on_disconnect)
        .is_err()
    {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "update failed");
    }
    let Ok(Some(updated)) = state.db.get_user(&user.id) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "update failed");
    };
    let _ = state.db.record_audit(
        Some(&updated.id),
        Some(updated.account_id),
        "account_updated",
        &json!({
            "role": updated.role,
            "cancel_on_disconnect": updated.cancel_on_disconnect,
            "via": caller.via(),
        })
        .to_string(),
        now_unix_secs(),
    );
    Json(user_view(&updated)).into_response()
}

#[utoipa::path(
    get,
    path = "/auth/api-keys",
    tag = "API keys",
    operation_id = "listApiKeys",
    summary = "The user's API keys",
    description = "The user's keys not revoked, with their scopes. Never returns a token.",
    responses(
        (status = 200, description = "The keys.", body = shapes::ApiKeyList),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope.", body = shapes::AuthError, example = json!({"error": "api key lacks the account scope"})),
        (status = 429, description = "Too many requests for the account (every call with an API key counts).", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 500, description = "The account store failed.", body = shapes::AuthError, example = json!({"error": "failed to list api keys"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn list_api_keys(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let caller = match require_caller(&state, &headers, false) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let Ok(keys) = state.db.list_api_keys(&caller.user().id) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "failed to list api keys");
    };
    Json(json!({ "keys": keys })).into_response()
}

/// A new API key; an unknown field is refused (400).
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct CreateApiKeyBody {
    /// A label, 1 to 64 characters after trimming, none a control or text direction character.
    #[schema(example = "bot-1")]
    label: String,
    /// The key's role; default the account's. `admin` mints a `retail` key.
    #[serde(default)]
    #[schema(value_type = Option<crate::openapi::Role>, nullable = false)]
    role: Option<AccountRole>,
    /// Lifetime in days, 1 to 365 (0 is refused, more is capped); default 90. A key
    /// minted with an API key never outlives that key, nor a guest's its
    /// guest account: the answer's `capped` says when the key is shorter
    /// than asked. Also accepted as `ttlDays`.
    #[serde(default, alias = "ttlDays")]
    #[schema(nullable = false)]
    ttl_days: Option<u64>,
    /// What the key may do; default `["trade"]`. A key minted with an API
    /// key has no scope that key lacks.
    #[serde(default)]
    #[schema(value_type = Option<Vec<crate::openapi::Scope>>, nullable = false, example = json!(["trade"]))]
    scopes: Option<Vec<KeyScope>>,
}

#[utoipa::path(
    post,
    path = "/auth/api-keys",
    tag = "API keys",
    operation_id = "createApiKey",
    summary = "Create an API key",
    description = "Mints an Ed25519 signed API key: the bearer token of the REST, WebSocket, FIX and SBE APIs (`trade` scope) and of these account routes (`account` scope). The token is in this answer only; store it. A guest's key never outlives the guest account; a key minted with an API key never has a scope or a later expiry than that key. A key shorter than asked (`ttl_days` above 365, past the minting key's expiry or the guest's end) is minted with the shorter life and `capped` `true` in the answer.",
    request_body = CreateApiKeyBody,
    responses(
        (status = 201, description = "The new key and its token.", body = shapes::CreatedApiKey),
        (status = 400, description = "The label is empty, longer than 64 characters or holds a control or text direction character or no visible one, `ttl_days` is 0, or the scopes are empty; or the body is not JSON of this shape (an unknown field or scope, a wrong type, not JSON), named in `error`.", body = shapes::AuthError, example = json!({"error": "label must be 1..=64 chars"})),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope, or asks for a scope it lacks.", body = shapes::AuthError, example = json!({"error": "a key cannot mint a scope it lacks"})),
        (status = 429, description = "Too many requests for the account.", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 413, description = "A body over 2 MB.", body = shapes::AuthError, example = json!({"error": "invalid body: at most 2 MB"})),
        (status = 415, description = "No `Content-Type: application/json`.", body = shapes::AuthError, example = json!({"error": "invalid body: Expected request with `Content-Type: application/json`"})),
        (status = 500, description = "The key could not be signed or stored.", body = shapes::AuthError, example = json!({"error": "failed to store api key"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<CreateApiKeyBody>,
) -> Response {
    let caller = match require_caller(&state, &headers, true) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let user = caller.user();
    let now = now_unix_secs();
    let label = body.label.trim();
    if label.is_empty() || label.chars().count() > 64 {
        return json_err(StatusCode::BAD_REQUEST, "label must be 1..=64 chars");
    }
    if label
        .chars()
        .any(|c| c.is_control() || is_text_direction(c))
    {
        return json_err(
            StatusCode::BAD_REQUEST,
            "label must not hold control or text direction characters",
        );
    }
    if label.chars().all(|c| c.is_whitespace() || is_invisible(c)) {
        return json_err(
            StatusCode::BAD_REQUEST,
            "label must hold a visible character",
        );
    }
    if body.ttl_days == Some(0) {
        return json_err(StatusCode::BAD_REQUEST, "ttl_days must be 1 or more");
    }
    let mut scopes = body.scopes.unwrap_or_else(default_scopes);
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() {
        return json_err(
            StatusCode::BAD_REQUEST,
            "scopes must name trade, account or both",
        );
    }
    // Guardrail (issue #25): a key mints nothing it could not do itself.
    let parent = caller.key();
    if let Some((_, claims)) = parent
        && scopes.iter().any(|s| !claims.has_scope(*s))
    {
        return json_err(StatusCode::FORBIDDEN, "a key cannot mint a scope it lacks");
    }
    let requested_role = match body.role.unwrap_or(user.role) {
        AccountRole::MarketMaker => AccountRole::MarketMaker,
        AccountRole::Retail | AccountRole::Admin => AccountRole::Retail,
    };
    let asked_secs = body
        .ttl_days
        .map_or(DEFAULT_API_KEY_TTL_SECS, |d| d.saturating_mul(86_400));
    let ttl_secs = asked_secs.min(MAX_API_KEY_TTL_SECS);
    let mut exp = now.saturating_add(ttl_secs);
    // Guests cannot mint keys outliving their guest window.
    if user.kind == UserKind::Guest {
        exp = exp.min(
            user.expires_at
                .unwrap_or_else(|| now.saturating_add(GUEST_TTL_SECS)),
        );
    }
    // Nor a key a key outliving it (issue #25).
    if let Some((_, claims)) = parent {
        exp = exp.min(claims.exp);
    }
    // The cap is the policy, said in the answer (QA 93): the key ends
    // before the lifetime asked (or the default).
    let capped = exp < now.saturating_add(asked_secs);
    let jti = Uuid::new_v4().to_string();
    let claims = SignedTokenClaims {
        sub: user.id.clone(),
        account_id: user.account_id,
        role: requested_role,
        kind: TokenKind::ApiKey,
        jti: jti.clone(),
        exp,
        scopes: scopes.clone(),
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
        scopes,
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
        &json!({
            "id": record.id,
            "scopes": record.scopes,
            "expires_at": record.expires_at,
            "via": caller.via(),
        })
        .to_string(),
        now,
    );
    (
        StatusCode::CREATED,
        Json(json!({
            "key": record,
            "token": token,
            "senderCompId": format!("ACC{}", user.account_id),
            "endpoints": state.cfg.endpoints,
            "capped": capped,
        })),
    )
        .into_response()
}

/// The options of a revocation.
#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RevokeQuery {
    /// Revoke the key this request is authenticated with: without it, that
    /// is refused (409), so a script cannot lock itself out by mistake.
    #[serde(default)]
    #[param(nullable = false)]
    allow_self: Option<bool>,
}

#[utoipa::path(
    delete,
    path = "/auth/api-keys/{id}",
    tag = "API keys",
    operation_id = "revokeApiKey",
    summary = "Revoke an API key",
    description = "Revokes one of the user's keys at once on every trading API: the open WebSocket, FIX and SBE sessions authenticated with it close with the reason `NotAuthorized:revoked`, and it stays refused after the venue's run restarts.",
    params(("id" = String, Path, description = "The key's id (`key.id`)."), RevokeQuery),
    responses(
        (status = 200, description = "Revoked.", body = shapes::Revoked),
        (status = 400, description = "`allow_self` is not `true` or `false`, or is given more than once: named in `error`; nothing is revoked.", body = shapes::AuthError, example = json!({"error": "invalid query: allow_self: provided string was not `true` or `false`"})),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope.", body = shapes::AuthError, example = json!({"error": "api key lacks the account scope"})),
        (status = 404, description = "The user has no such key.", body = shapes::AuthError, example = json!({"error": "api key not found"})),
        (status = 409, description = "The request is authenticated with that key and `allow_self=true` is not set.", body = shapes::AuthError, example = json!({"error": "this request is authenticated with that key; pass allow_self=true to revoke it"})),
        (status = 429, description = "Too many requests for the account (every call with an API key counts).", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 500, description = "The account store failed.", body = shapes::AuthError, example = json!({"error": "revoke failed"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn revoke_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    id: Result<Path<String>, axum::extract::rejection::PathRejection>,
    QueryArgs(q): QueryArgs<RevokeQuery>,
) -> Response {
    let caller = match require_caller(&state, &headers, false) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    // An id that is not UTF-8 is no key's.
    let Ok(Path(id)) = id else {
        return json_err(StatusCode::NOT_FOUND, "api key not found");
    };
    let user = caller.user();
    // Guardrail (issue #25): not the calling key unless asked.
    if caller.key().is_some_and(|(k, _)| k.id == id) && q.allow_self != Some(true) {
        return json_err(
            StatusCode::CONFLICT,
            "this request is authenticated with that key; pass allow_self=true to revoke it",
        );
    }
    let now = now_unix_secs();
    let expires_at = match state.db.get_api_key(&id) {
        Ok(Some(k)) if k.user_id == user.id => k.expires_at,
        Ok(_) => return json_err(StatusCode::NOT_FOUND, "api key not found"),
        Err(_) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, "revoke failed"),
    };
    let Ok(revoked) = state.db.revoke_api_key(&user.id, &id, now) else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "revoke failed");
    };
    if !revoked {
        return json_err(StatusCode::NOT_FOUND, "api key not found");
    }
    state
        .notify_serve_revoke(Some(&id), None, None, Some(expires_at))
        .await;
    let _ = state.db.record_audit(
        Some(&user.id),
        Some(user.account_id),
        "api_key_revoked",
        &json!({ "id": id, "via": caller.via() }).to_string(),
        now,
    );
    Json(json!({ "revoked": true })).into_response()
}

/// A deposit; an amount left out is 0, an unknown field is refused (400).
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
struct DepositBody {
    /// Cash, quanta (10^-6 USDC on the public venue).
    #[serde(default)]
    cash: i64,
    /// Base (XYZ), quanta.
    #[serde(default)]
    base: i64,
}

#[utoipa::path(
    post,
    path = "/auth/deposit",
    tag = "Account",
    operation_id = "deposit",
    summary = "Deposit test funds",
    description = "Adds cash and base (XYZ) quanta to the trading account in the current run. Both amounts are non negative, at least one positive, each at most 10^15, and neither may take its balance above 10^15 quanta, the most a run starts an account with. Recorded in the audit log.",
    request_body = DepositBody,
    responses(
        (status = 200, description = "The venue took the deposit.", body = shapes::DepositAccepted),
        (status = 400, description = "An amount is negative or above the limit, both are zero, or a balance would pass the limit; or the body is not JSON of this shape (an unknown field such as `amount`, a wrong type, not JSON), named in `error`.", body = shapes::AuthError, example = json!({"error": "deposit must be positive"})),
        (status = 401, description = "No session cookie and no valid API key: the session expired, or the key is malformed, expired, revoked or not an API key.", body = shapes::AuthError, example = json!({"error": "not signed in"})),
        (status = 403, description = "The API key lacks the `account` scope.", body = shapes::AuthError, example = json!({"error": "api key lacks the account scope"})),
        (status = 429, description = "Too many requests for the account.", body = shapes::AuthError, example = json!({"error": "rate limited"})),
        (status = 413, description = "A body over 2 MB.", body = shapes::AuthError, example = json!({"error": "invalid body: at most 2 MB"})),
        (status = 415, description = "No `Content-Type: application/json`.", body = shapes::AuthError, example = json!({"error": "invalid body: Expected request with `Content-Type: application/json`"})),
        (status = 502, description = "The venue could not be reached or refused the deposit.", body = shapes::AuthError, example = json!({"error": "serve unreachable"})),
    ),
    security(("session" = []), ("apiKey" = ["account"])),
)]
async fn deposit(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<DepositBody>,
) -> Response {
    let caller = match require_caller(&state, &headers, true) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let user = caller.user();
    let now = now_unix_secs();
    if body.cash < 0 || body.base < 0 || (body.cash == 0 && body.base == 0) {
        return json_err(StatusCode::BAD_REQUEST, "deposit must be positive");
    }
    if body.cash > MAX_DEPOSIT_AMOUNT || body.base > MAX_DEPOSIT_AMOUNT {
        return json_err(StatusCode::BAD_REQUEST, "deposit exceeds limit");
    }
    if let Err((status, msg)) = state
        .notify_serve_adjust(user.account_id, body.cash, body.base)
        .await
    {
        return json_err(status, &msg);
    }
    let _ = state.db.record_audit(
        Some(&user.id),
        Some(user.account_id),
        "deposit",
        &json!({ "cash": body.cash, "base": body.base, "via": caller.via() }).to_string(),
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
#[serde(deny_unknown_fields)]
struct PutAdminConfigBody {
    makers: u32,
    takers: u32,
    #[serde(default, alias = "applyNow")]
    apply_now: bool,
}

async fn put_admin_config(
    State(state): State<AppState>,
    headers: HeaderMap,
    JsonBody(body): JsonBody<PutAdminConfigBody>,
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
        .and_then(xynthex_gateway::auth::bearer);
    if provided != Some(expected) {
        return json_err(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let cfg: AdminBotConfig = state.db.get_admin_config().unwrap_or_default();
    Json(cfg).into_response()
}

#[utoipa::path(
    get,
    path = "/auth/openapi.json",
    tag = "Meta",
    operation_id = "authOpenApi",
    summary = "This OpenAPI document",
    description = "The OpenAPI 3.1 description of these endpoints, generated from the code.",
    responses(
        (status = 200, description = "The document.", body = Object),
    ),
)]
async fn openapi_json() -> Response {
    // Generated once: the document is a constant of the build.
    static DOC: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    match DOC.get_or_init(|| crate::openapi::document_json().ok()) {
        Some(text) => ([(header::CONTENT_TYPE, "application/json")], text.clone()).into_response(),
        None => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "openapi document unavailable",
        ),
    }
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

/// Who calls an account route (issue #25): the web app's session, or an
/// API key with the `account` scope.
struct Caller {
    user: UserRecord,
    /// The calling key and its claims; none for a session.
    key: Option<(ApiKeyRecord, SignedTokenClaims)>,
}

impl Caller {
    const fn user(&self) -> &UserRecord {
        &self.user
    }

    /// The calling key and its claims.
    fn key(&self) -> Option<(&ApiKeyRecord, &SignedTokenClaims)> {
        self.key.as_ref().map(|(key, claims)| (key, claims))
    }

    /// How the change was made, for the audit log: `session` or
    /// `api_key:<id>`.
    fn via(&self) -> String {
        self.key().map_or_else(
            || "session".to_owned(),
            |(key, _)| format!("api_key:{}", key.id),
        )
    }
}

/// The bearer token of `Authorization`, if any.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|t| !t.is_empty())
}

/// The caller of an account route (issue #25): with an `Authorization:
/// Bearer` header, an API key that verifies, is in the key store, not
/// revoked, of a user still there, with the `account` scope (403 without
/// it); else the session cookie. Every call with a key is rate limited;
/// a session's only when `session_limited`.
fn require_caller(
    state: &AppState,
    headers: &HeaderMap,
    session_limited: bool,
) -> Result<Caller, Box<Response>> {
    let now = now_unix_secs();
    let Some(token) = bearer(headers) else {
        let user = require_user(state, headers)?;
        if session_limited && !state.admit_rate(user.account_id, now) {
            return Err(Box::new(json_err(
                StatusCode::TOO_MANY_REQUESTS,
                "rate limited",
            )));
        }
        return Ok(Caller { user, key: None });
    };
    let unauthorized = |msg: &str| Box::new(json_err(StatusCode::UNAUTHORIZED, msg));
    let claims = match state.verifier.verify_any_scope(token, now) {
        Ok((_, claims)) => claims,
        Err(TokenError::Expired) => return Err(unauthorized("api key expired")),
        Err(_) => return Err(unauthorized("invalid api key")),
    };
    if claims.kind != TokenKind::ApiKey {
        return Err(unauthorized("not an api key"));
    }
    let key = match state.db.get_api_key(&claims.jti) {
        Ok(Some(key)) => key,
        // Gone with its user (a deleted guest).
        Ok(None) => return Err(unauthorized("api key revoked")),
        Err(_) => {
            return Err(Box::new(json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "session error",
            )));
        }
    };
    if key.revoked_at.is_some() {
        return Err(unauthorized("api key revoked"));
    }
    let user = match state.db.get_user(&key.user_id) {
        Ok(Some(user)) if user.id == claims.sub && user.account_id == claims.account_id => user,
        Ok(_) => return Err(unauthorized("invalid api key")),
        Err(_) => {
            return Err(Box::new(json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "session error",
            )));
        }
    };
    if user.expires_at.is_some_and(|exp| exp <= now) {
        return Err(unauthorized("session expired"));
    }
    if !claims.has_scope(KeyScope::Account) {
        return Err(Box::new(json_err(
            StatusCode::FORBIDDEN,
            "api key lacks the account scope",
        )));
    }
    if !state.admit_rate(user.account_id, now) {
        return Err(Box::new(json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "rate limited",
        )));
    }
    Ok(Caller {
        user,
        key: Some((key, claims)),
    })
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

/// A JSON request body whose refusal is this service's JSON error (QA 91,
/// 92): 400 `{"error": "invalid body: ..."}` naming what is wrong (an
/// unknown field, a missing one, a wrong type, not JSON), and 415 with the
/// same shape without `Content-Type: application/json`; never axum's plain
/// text.
struct JsonBody<T>(T);

impl<T, S> axum::extract::FromRequest<S> for JsonBody<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Response> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Self(v)),
            Err(r) => Err(body_refusal(&r)),
        }
    }
}

/// A body refusal as the JSON error: the deserializer's own words, after
/// axum's generic prefix.
fn body_refusal(r: &axum::extract::rejection::JsonRejection) -> Response {
    use axum::extract::rejection::JsonRejection;
    let status = match r {
        JsonRejection::MissingJsonContentType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        // Over axum's default limit; the public proxy answers the same.
        JsonRejection::BytesRejection(b) if b.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return json_err(b.status(), "invalid body: at most 2 MB");
        }
        _ => StatusCode::BAD_REQUEST,
    };
    let text = r.body_text();
    let detail = [
        "Failed to deserialize the JSON body into the target type: ",
        "Failed to parse the request body as JSON: ",
    ]
    .iter()
    .find_map(|p| text.strip_prefix(p))
    .unwrap_or(&text);
    json_err(status, &format!("invalid body: {detail}"))
}

/// The query of a route, refused as [`JsonBody`] refuses a body (QA P40):
/// 400 `{"error": "invalid query: ..."}` naming the parameter; never axum's
/// plain text.
struct QueryArgs<T>(T);

impl<T, S> axum::extract::FromRequestParts<S> for QueryArgs<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Response> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(v)) => Ok(Self(v)),
            Err(r) => {
                let text = r.body_text();
                let detail = text
                    .strip_prefix("Failed to deserialize query string: ")
                    .unwrap_or(&text);
                Err(json_err(
                    StatusCode::BAD_REQUEST,
                    &format!("invalid query: {detail}"),
                ))
            }
        }
    }
}

fn is_https(state: &AppState) -> bool {
    state.cfg.public_url.starts_with("https://")
}

/// The name of the cookie of a sign in; `None` for a state too short to be
/// one of ours.
fn oauth_cookie_name(oauth_state: &str) -> Option<String> {
    Some(format!("{OAUTH_COOKIE}{}", oauth_state.get(..16)?))
}

/// The cookie that ties a sign in to its browser; a `max_age` of 0 clears it.
fn oauth_cookie(oauth_state: &str, max_age: u64, secure: bool) -> Option<String> {
    let name = oauth_cookie_name(oauth_state)?;
    let sec = if secure { "; Secure" } else { "" };
    Some(format!(
        "{name}={oauth_state}; Path=/auth/google; HttpOnly; SameSite=Lax; Max-Age={max_age}{sec}"
    ))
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
        let (base, signer, _) = spawn_with(None).await;
        (base, signer)
    }

    async fn spawn_with(
        google: Option<GoogleOAuthConfig>,
    ) -> (String, SignedTokenSigner, AppState) {
        let db = AuthDb::open_in_memory().expect("db");
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let cfg = AuthServerConfig {
            public_url: "http://127.0.0.1".to_owned(),
            serve_url: None,
            operator_token: Some("op-secret".to_owned()),
            google,
            guest_enabled: true,
            admin_emails: BTreeSet::new(),
            endpoints: PublicEndpoints {
                api_origin: "https://example.test:8444".to_owned(),
                fix_endpoint: "example.test:9878".to_owned(),
                sbe_oe_endpoint: "example.test:9879".to_owned(),
                sbe_md_endpoint: "example.test:9880".to_owned(),
            },
            rate_limit: RateLimitPolicy::Disabled,
            guest_limit: guest_limit(3, xynthex_gateway::edge_limits::private_blocks()),
        };
        let state =
            AppState::new(db, SignedTokenSigner::from_bytes(&[7_u8; 32]), cfg).expect("state");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let served = state.clone();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router(served).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        (format!("http://{addr}"), signer, state)
    }

    /// QA P43: the callback took any stored state, so a link with someone
    /// else's code and state signed its reader in to that other account.
    #[tokio::test]
    async fn a_google_sign_in_ends_in_the_browser_that_started_it() {
        let (base, _, state) = spawn_with(Some(GoogleOAuthConfig {
            client_id: "client".to_owned(),
            client_secret: "not-a-secret".to_owned(),
            redirect_uri: "http://127.0.0.1/auth/google/callback".to_owned(),
        }))
        .await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client");
        let mut started = Vec::new();
        for _ in 0..2 {
            let resp = client
                .get(format!("{base}/auth/google/login"))
                .send()
                .await
                .expect("login");
            assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
            let to = resp.headers()[header::LOCATION].to_str().expect("str");
            let (_, rest) = to.split_once("&state=").expect("state");
            let oauth_state = rest.split('&').next().expect("state").to_owned();
            let set = resp.headers()[header::SET_COOKIE].to_str().expect("str");
            assert!(
                set.ends_with("; Path=/auth/google; HttpOnly; SameSite=Lax; Max-Age=600"),
                "{set}"
            );
            started.push((oauth_state, set.split(';').next().expect("pair").to_owned()));
        }
        let (theirs, own) = (&started[0], &started[1]);
        // No cookie, the cookie of another sign in, and its value under the
        // name of this one: refused before Google is asked.
        let renamed = format!("{}={}", oauth_cookie_name(&theirs.0).expect("name"), own.0);
        for cookie in [None, Some(&own.1), Some(&renamed)] {
            let mut r = client.get(format!(
                "{base}/auth/google/callback?code=c&state={}",
                theirs.0
            ));
            if let Some(c) = cookie {
                r = r.header(header::COOKIE, c);
            }
            let resp = r.send().await.expect("callback");
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            let body: serde_json::Value = resp.json().await.expect("json");
            assert_eq!(body["error"], "invalid or expired oauth state");
        }
        // The browser that started it, with both sign ins open: taken once,
        // the refusals above having left it in place.
        let mut headers = HeaderMap::new();
        let both = format!("{}; {}", own.1, theirs.1);
        headers.insert(header::COOKIE, both.parse().expect("cookie"));
        let now = now_unix_secs();
        for (oauth_state, _) in &started {
            assert!(take_code_verifier(&state.db, &headers, oauth_state, now).is_some());
            assert!(take_code_verifier(&state.db, &headers, oauth_state, now).is_none());
        }
        // Not a state of ours: no panic on a short or non ASCII one.
        for odd in ["", "short", "ñññññññññññññññññ"] {
            assert!(take_code_verifier(&state.db, &headers, odd, now).is_none());
        }
    }

    /// QA N155: one address created 1,629 guests in twenty minutes.
    #[tokio::test]
    async fn new_guests_are_limited_per_client_address() {
        let (base, _) = spawn_test_server().await;
        let client = reqwest::Client::new();
        let ask = |forwarded: Option<&'static str>| {
            let mut r = client.post(format!("{base}/auth/guest"));
            if let Some(f) = forwarded {
                r = r.header("X-Forwarded-For", f);
            }
            async move { r.send().await.expect("answer") }
        };
        // The proxy appends the address it saw: a claimed one does not count.
        for claimed in [
            "203.0.113.7, 10.0.0.2",
            "1.1.1.1, 203.0.113.7",
            "203.0.113.7",
        ] {
            assert_eq!(ask(Some(claimed)).await.status(), StatusCode::CREATED);
        }
        let over = ask(Some("2.2.2.2, 203.0.113.7")).await;
        assert_eq!(over.status(), StatusCode::TOO_MANY_REQUESTS);
        let wait: u64 = over.headers()[header::RETRY_AFTER]
            .to_str()
            .expect("str")
            .parse()
            .expect("seconds");
        assert!((1..=60).contains(&wait), "{wait}");
        let body: serde_json::Value = over.json().await.expect("json");
        assert!(
            body["error"]
                .as_str()
                .expect("error")
                .contains("from this address"),
            "{body}"
        );
        // Another address, and one that cannot be known, are not refused.
        assert_eq!(ask(Some("203.0.113.8")).await.status(), StatusCode::CREATED);
        for _ in 0..4 {
            assert_eq!(ask(None).await.status(), StatusCode::CREATED);
        }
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

        // A control or text direction character in the label is refused.
        for label in ["bot\u{0}1", "bot\u{202e}1", "bot\u{2066}1"] {
            let refused = client
                .post(format!("{base}/auth/api-keys"))
                .header(header::COOKIE, &cookie)
                .json(&json!({ "label": label }))
                .send()
                .await
                .expect("answer");
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        }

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

    /// A guest's gateway token renews its session cookie for another 24
    /// hours (the session itself moves on with each call); a Google
    /// account's cookie, whose session does not move, is left alone.
    #[tokio::test]
    async fn a_guest_gateway_token_renews_the_session_cookie() {
        let (base, _) = spawn_test_server().await;
        let client = reqwest::Client::new();
        let resp = client
            .post(format!("{base}/auth/guest"))
            .send()
            .await
            .expect("guest");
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
        let minted = client
            .post(format!("{base}/auth/gateway-token"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .expect("gw tok");
        assert_eq!(minted.status(), StatusCode::OK);
        let renewed = minted
            .headers()
            .get(header::SET_COOKIE)
            .expect("the guest's cookie is set again")
            .to_str()
            .expect("str");
        assert!(renewed.starts_with(&format!("{cookie};")), "{renewed}");
        assert!(
            renewed.contains(&format!("Max-Age={GUEST_TTL_SECS}")),
            "{renewed}"
        );
        assert!(renewed.contains("HttpOnly"), "{renewed}");
        // No session: 401, and no cookie set.
        let none = client
            .post(format!("{base}/auth/gateway-token"))
            .send()
            .await
            .expect("gw tok");
        assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
        assert!(none.headers().get(header::SET_COOKIE).is_none());
    }
}
