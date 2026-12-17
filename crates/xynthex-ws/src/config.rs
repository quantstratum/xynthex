//! The WS edge's configuration (`docs/design/gateway.md` 7.2, 13): never
//! recorded; secrets are never logged.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use xynthex_gateway::auth::{AccountRole, SignedTokenVerifier, now_unix_secs};
use xynthex_gateway::edge_limits::RateLimiter;
use xynthex_gateway::rate_limit::RateLimitPolicy;
use xynthex_types::AccountId;

/// What a token may read (7.2: market data needs any valid token).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// An external account's token: its `feed` row (7.1).
    Account {
        /// The account.
        account: AccountId,
        /// Its declared external feed.
        feed: u32,
    },
    /// The operator token: `operator_feed` (7.2).
    Operator {
        /// The operator's feed.
        feed: u32,
    },
}

/// The tokens of the run, compared in constant time, with optional Ed25519
/// signed bearer token verification (ADR 0019).
#[derive(Clone, Default)]
pub struct Tokens {
    tokens: Vec<(Vec<u8>, Role)>,
    signed: Option<(SignedTokenVerifier, u32)>,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never a token, only how many there are.
        if self.signed.is_some() {
            write!(f, "Tokens({}, signed)", self.tokens.len())
        } else {
            write!(f, "Tokens({})", self.tokens.len())
        }
    }
}

impl Tokens {
    /// Tokens and what each reads.
    ///
    /// # Errors
    ///
    /// [`EmptyToken`] when a token is empty: an empty token would match an
    /// empty `token` field, so it is never a credential.
    pub fn new(tokens: impl IntoIterator<Item = (String, Role)>) -> Result<Self, EmptyToken> {
        let tokens: Vec<(Vec<u8>, Role)> = tokens
            .into_iter()
            .map(|(t, r)| (t.into_bytes(), r))
            .collect();
        if tokens.iter().any(|(t, _)| t.is_empty()) {
            return Err(EmptyToken);
        }
        Ok(Self {
            tokens,
            signed: None,
        })
    }

    /// Enables Ed25519 signed bearer token authentication (ADR 0019), assigning
    /// `default_feed` to verified tokens.
    #[must_use]
    pub fn with_signed_verifier(
        mut self,
        verifier: SignedTokenVerifier,
        default_feed: u32,
    ) -> Self {
        self.signed = Some((verifier, default_feed));
        self
    }

    /// The configured Ed25519 signed token verifier, if enabled.
    #[must_use]
    pub fn signed_verifier(&self) -> Option<&SignedTokenVerifier> {
        self.signed.as_ref().map(|(v, _)| v)
    }

    /// The role of `presented`, comparing every static token in constant time
    /// and falling back to Ed25519 signed token verification when configured.
    #[must_use]
    pub fn role(&self, presented: &str) -> Option<Role> {
        self.role_or_refusal(presented).ok()
    }

    /// As [`Self::role`], telling a valid signed key without the `trade`
    /// scope (an `account` only key, issue #25) from any other refusal.
    ///
    /// # Errors
    ///
    /// [`TokenRefusal`].
    pub fn role_or_refusal(&self, presented: &str) -> Result<Role, TokenRefusal> {
        let p = presented.as_bytes();
        let mut found = None;
        for (token, role) in &self.tokens {
            if ct_eq(token, p) {
                found = Some(*role);
            }
        }
        if let Some(role) = found {
            return Ok(role);
        }
        let (verifier, default_feed) = self.signed.as_ref().ok_or(TokenRefusal::Invalid)?;
        let (auth, claims) =
            verifier
                .verify_token(presented, now_unix_secs())
                .map_err(|e| match e {
                    xynthex_gateway::auth::TokenError::Scope => TokenRefusal::MissingScope,
                    _ => TokenRefusal::Invalid,
                })?;
        Ok(match claims.role {
            AccountRole::Admin => Role::Operator {
                feed: *default_feed,
            },
            AccountRole::Retail | AccountRole::MarketMaker => Role::Account {
                account: auth.account(),
                feed: *default_feed,
            },
        })
    }
}

/// Why a presented token has no role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRefusal {
    /// Not a token of this server: unknown, malformed, expired or revoked.
    Invalid,
    /// A valid API key without the `trade` scope (issue #25).
    MissingScope,
}

/// A token was empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("an empty token is not a credential")]
pub struct EmptyToken;

/// Equal length and content, in time that depends only on the lengths.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = u8::from(a.len() != b.len());
    for (i, x) in a.iter().enumerate() {
        diff |= x ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

/// The persistent history store as the edge uses it (XM9-M1b,
/// `docs/design/history-store.md`): the history feed's REST view writes
/// it, every REST view reads it.
#[derive(Debug, Clone)]
pub struct HistoryConfig {
    /// The feed whose releases are written.
    pub feed: u32,
    /// To the writer.
    pub sender: xynthex_history::HistorySender,
    /// For the REST reads.
    pub reader: std::sync::Arc<xynthex_history::Reader>,
}

/// REST order entry (issue #24; `docs/adr/0022-rest-order-entry.md`,
/// `docs/design/gateway.md` 13.8.5): the `/api/v1/orders`, `/api/v1/fills`,
/// `/api/v1/session` routes and the writes of `/api/v1/triggers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestOrders {
    /// The routes take requests; off, they answer 404 `Unsupported`. On,
    /// the session registry keeps each account's REST slot apart from its
    /// interactive ones, and an account opened by `admin/account/open`
    /// gets one more session for it.
    pub enabled: bool,
    /// How long a request waits for the venue's answer to its command; the
    /// answer is then 202 `pending` and a retry with the same `clOrdId`
    /// waits again.
    pub wait: Duration,
    /// The REST session's cancel on disconnect: `Some(true)` (the
    /// default) cancels its orders and triggers when it closes, `None`
    /// takes the account's own setting.
    pub cod: Option<bool>,
    /// The per account limit of the REST order routes, reads included;
    /// cancels are the `exempt_cancels` kind. Its own limiter, apart from
    /// any limit of the other routes.
    pub rate_limit: RateLimitPolicy,
}

impl Default for RestOrders {
    fn default() -> Self {
        Self {
            enabled: false,
            wait: Duration::from_secs(5),
            cod: Some(true),
            rate_limit: RateLimitPolicy::Disabled,
        }
    }
}

/// The server's settings (13: the gateway configuration entries).
#[derive(Debug, Clone)]
pub struct WsConfig {
    /// Where to listen: loopback by default (plan XM4-16).
    pub listen: SocketAddr,
    /// Connections over it are refused at accept, before any read.
    pub max_connections: usize,
    /// Counted from accept: the HTTP request headers, the upgrade and the
    /// hello must all arrive by then, or the connection is closed (13.8.1).
    /// It also bounds an idle keep-alive REST connection.
    pub auth_timeout: Duration,
    /// The largest WS message or frame a client may send, in bytes (13.8.1);
    /// a larger one closes the connection.
    pub ws_max_message: usize,
    /// A frame not written by then (a client that stopped reading) closes
    /// the connection and frees its slot (8.3).
    pub write_timeout: Duration,
    /// How long the edge waits for the hub's answer to a request; no answer
    /// by then is `IngressFull:hub` (13.9).
    pub hub_answer_timeout: Duration,
    /// How often the edge reads the hub's status for `runStatus` and the
    /// REST run views (13.8.2; XM8-BE1).
    pub status_poll: Duration,
    /// The period of `runStatus` while only the lag, the late count and
    /// the reached time move; a change of `k`, `sealed` or the phase is
    /// sent at the next poll.
    pub status_period: Duration,
    /// How long an order session's open waits for the core's answer
    /// (gateway.md 12.3); then `IngressFull:hub` and the guard closes it.
    pub open_wait: Duration,
    /// A client close (`closeSession`, a clean WS close) waits at most this
    /// long for the session's in-flight commands before its close (S6).
    pub close_drain: Duration,
    /// Heartbeat intervals with nothing heard from the client before an
    /// order session is closed `HeartbeatTimeout` (13.8.4: three). `None`
    /// turns the wall-clock check off (tests that must not depend on wall
    /// timing).
    pub heartbeat_timeout: Option<u32>,
    /// Heartbeat interval announced in the welcome (13.4).
    pub heartbeat_ms: u32,
    /// Messages per connection's outbound queue (8.3).
    pub outbound_capacity: usize,
    /// Levels per snapshot part (13.4).
    pub snapshot_part_levels: usize,
    /// Trades kept per instrument (13.2).
    pub trades_kept: usize,
    /// Seconds of candle history kept per instrument (XM8-24).
    pub candle_history_s: u64,
    /// The persistent history store (XM9-M1b), if any.
    pub history: Option<HistoryConfig>,
    /// Per account carried from the previous run (ADR 0026), that run's
    /// totals: `previousRun` of `GET /api/v1/account`.
    pub previous_run:
        std::sync::Arc<std::collections::BTreeMap<AccountId, crate::wire_orders::PreviousRun>>,
    /// The feeds REST answers for (the mirror per feed).
    pub feeds: Vec<u32>,
    /// The tokens.
    pub tokens: Tokens,
    /// Optional allowed CORS origin (e.g. `https://xynthex.quantstratum.com`)
    /// when REST/WS are hosted on a separate TLS port from the web UI.
    pub cors_origin: Option<String>,
    /// The run's rate limiter (issue #27), shared with the other edges:
    /// REST requests and WS order entry. Disabled by default.
    pub rate_limiter: RateLimiter,
    /// REST order entry (issue #24): off by default.
    pub rest_orders: RestOrders,
}

impl Default for WsConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            max_connections: 256,
            auth_timeout: Duration::from_secs(5),
            ws_max_message: 64 * 1024,
            write_timeout: Duration::from_secs(5),
            hub_answer_timeout: Duration::from_secs(10),
            status_poll: Duration::from_millis(250),
            status_period: Duration::from_secs(1),
            open_wait: Duration::from_secs(5),
            close_drain: Duration::from_secs(2),
            heartbeat_timeout: Some(3),
            heartbeat_ms: 1_000,
            outbound_capacity: 8_192,
            snapshot_part_levels: 2_048,
            trades_kept: 1_000,
            candle_history_s: xynthex_gateway::candles::CANDLE_HISTORY_S,
            history: None,
            previous_run: std::sync::Arc::default(),
            feeds: Vec::new(),
            tokens: Tokens::default(),
            cors_origin: None,
            rate_limiter: RateLimiter::default(),
            rest_orders: RestOrders::default(),
        }
    }
}

/// Feed id to the tokens' roles, for REST: which feed a token reads.
#[must_use]
pub fn feed_of(role: Role) -> u32 {
    match role {
        Role::Account { feed, .. } | Role::Operator { feed } => feed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_compare_whole_and_never_print() {
        assert_eq!(
            Tokens::new([(String::new(), Role::Operator { feed: 1 })]).unwrap_err(),
            EmptyToken
        );
        let t = Tokens::new([
            ("alpha".to_owned(), Role::Operator { feed: 1 }),
            (
                "beta".to_owned(),
                Role::Account {
                    account: AccountId(7),
                    feed: 2,
                },
            ),
        ])
        .unwrap();
        assert_eq!(t.role("alpha"), Some(Role::Operator { feed: 1 }));
        assert_eq!(t.role("alph"), None);
        assert_eq!(t.role("alphaa"), None);
        assert!(t.role("beta").is_some());
        assert_eq!(format!("{t:?}"), "Tokens(2)");
    }

    #[test]
    fn signed_tokens_resolve_account_and_operator_roles() {
        use xynthex_gateway::auth::{SignedTokenClaims, SignedTokenSigner, TokenKind};

        let signer = SignedTokenSigner::from_bytes(&[13_u8; 32]);
        let tokens = Tokens::default().with_signed_verifier(signer.verifier(), 3);
        let future = now_unix_secs().saturating_add(3600);

        let mm_tok = signer
            .sign(&SignedTokenClaims {
                sub: "google:mm".into(),
                account_id: 50_001,
                role: AccountRole::MarketMaker,
                kind: TokenKind::ApiKey,
                exp: future,
                jti: "j1".into(),
                scopes: xynthex_gateway::auth::default_scopes(),
            })
            .unwrap();
        assert_eq!(
            tokens.role(&mm_tok),
            Some(Role::Account {
                account: AccountId(50_001),
                feed: 3,
            })
        );

        let admin_tok = signer
            .sign(&SignedTokenClaims {
                sub: "google:admin".into(),
                account_id: 1,
                role: AccountRole::Admin,
                kind: TokenKind::Session,
                exp: future,
                jti: "j2".into(),
                scopes: xynthex_gateway::auth::default_scopes(),
            })
            .unwrap();
        assert_eq!(tokens.role(&admin_tok), Some(Role::Operator { feed: 3 }));

        // Issue #25: a key with the `account` scope only reads nothing here.
        let account_only = signer
            .sign(&SignedTokenClaims {
                sub: "google:mm".into(),
                account_id: 50_001,
                role: AccountRole::MarketMaker,
                kind: TokenKind::ApiKey,
                exp: future,
                jti: "j3".into(),
                scopes: vec![xynthex_gateway::auth::KeyScope::Account],
            })
            .unwrap();
        assert_eq!(tokens.role(&account_only), None);
        assert_eq!(format!("{tokens:?}"), "Tokens(0, signed)");
    }
}
