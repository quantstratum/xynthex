//! Proof of authentication (gateway.md 5.2 step 1, 5.6, 7.2; XM4-09 review
//! F6): a session's logon needs an [`Authenticated`], which only
//! [`Credentials::authenticate`] builds, after a constant-time comparison
//! of the presented secret with the one in the gateway configuration. So
//! "no push before authentication" holds by construction for every edge.
//!
//! The proof carries the account only: never the secret. [`Credentials`]
//! holds the configured secrets for the comparison and never shows them
//! (its `Debug` lists accounts only); nothing here logs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer as _, SigningKey, Verifier as _, VerifyingKey};
use xynthex_types::AccountId;

/// Proof that a client authenticated as `account`. It cannot be built
/// outside this module, nor copied or cloned: one authentication serves one
/// logon, which consumes it.
#[derive(Debug, PartialEq, Eq)]
pub struct Authenticated {
    account: AccountId,
}

impl Authenticated {
    /// The account the client proved.
    #[must_use]
    pub const fn account(&self) -> AccountId {
        self.account
    }

    /// The proof an account view connection presents to the hub (13.8.4):
    /// built only from an authentication, so a
    /// connection reads only the account it proved. Unlike the logon proof
    /// it can be kept, since it opens no session.
    #[must_use]
    pub const fn view_proof(&self) -> AccountProof {
        AccountProof {
            account: self.account,
        }
    }
}

/// Proof that a connection authenticated as `account`, for the account's
/// views and records (13.8.4). Only [`Authenticated::view_proof`] builds
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountProof {
    account: AccountId,
}

impl AccountProof {
    /// The account proved.
    #[must_use]
    pub const fn account(&self) -> AccountId {
        self.account
    }
}

/// The per-account secrets of the gateway configuration, as bytes (an
/// edge maps its own credential, CompIDs and password or a bearer token, to
/// the account's secret). Never recorded (gateway.md 7.2).
pub struct Credentials {
    secrets: BTreeMap<AccountId, Vec<u8>>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("accounts", &self.secrets.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// A configured secret was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the secret of account {0:?} is empty")]
pub struct EmptySecret(pub AccountId);

impl Credentials {
    /// The configured secrets.
    ///
    /// # Errors
    ///
    /// [`EmptySecret`] for an account configured with an empty secret,
    /// which would authenticate an empty password.
    pub fn new(
        secrets: impl IntoIterator<Item = (AccountId, Vec<u8>)>,
    ) -> Result<Self, EmptySecret> {
        let secrets: BTreeMap<AccountId, Vec<u8>> = secrets.into_iter().collect();
        if let Some((account, _)) = secrets.iter().find(|(_, s)| s.is_empty()) {
            return Err(EmptySecret(*account));
        }
        Ok(Self { secrets })
    }

    /// Checks `presented` against `account`'s secret in constant time
    /// (for equal lengths; the length itself is not secret here). `None`
    /// for an unknown account or a wrong secret: the edge refuses the logon
    /// and nothing reaches ingress.
    #[must_use]
    pub fn authenticate(&self, account: AccountId, presented: &[u8]) -> Option<Authenticated> {
        let expected = self.secrets.get(&account)?;
        let mut diff = u8::from(expected.len() != presented.len());
        for (i, e) in expected.iter().enumerate() {
            diff |= e ^ presented.get(i).copied().unwrap_or(0);
        }
        (diff == 0).then_some(Authenticated { account })
    }
}

/// Account role carried in signed tokens (ADR 0019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRole {
    /// Standard retail trading account.
    Retail,
    /// Market maker account.
    MarketMaker,
    /// Operator / admin account.
    Admin,
}

/// Kind of signed token (ADR 0019).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// Interactive browser/session token (Google OIDC or 24h guest).
    Session,
    /// Long-lived API key token for REST, WS, FIX, and SBE.
    ApiKey,
}

/// What an API key may do (issue #25). A token without the claim (every
/// key minted before scopes existed, and the web app's session tokens) is
/// `trade` only.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum KeyScope {
    /// The trading APIs: REST, WebSocket, FIX and SBE.
    Trade,
    /// The account routes of `xynthex-auth`: read the account, manage its
    /// keys, deposit, change the role and the cancel on disconnect default.
    Account,
}

impl KeyScope {
    /// The scope's name on the wire.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trade => "trade",
            Self::Account => "account",
        }
    }

    /// The scope of `name`, if it is one.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "trade" => Some(Self::Trade),
            "account" => Some(Self::Account),
            _ => None,
        }
    }
}

/// The scopes of a token minted without the claim: `trade` only.
#[must_use]
pub fn default_scopes() -> Vec<KeyScope> {
    vec![KeyScope::Trade]
}

fn is_trade_only(scopes: &[KeyScope]) -> bool {
    scopes == [KeyScope::Trade]
}

/// Claims embedded in an Ed25519 signed bearer token (ADR 0019).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SignedTokenClaims {
    /// Subject identifier (Google `sub`, `guest:<uuid>`, or API key id).
    pub sub: String,
    /// Ledger account identifier bound to this token.
    pub account_id: u32,
    /// Account role.
    pub role: AccountRole,
    /// Token kind.
    pub kind: TokenKind,
    /// Expiration UNIX timestamp in seconds.
    pub exp: u64,
    /// Unique token identifier for revocation checks.
    pub jti: String,
    /// What the token may do (issue #25), sorted and without repeats. Left
    /// out of the payload when it is `trade` only, so such a token is
    /// byte for byte what it was before scopes existed; a payload without
    /// it reads as `trade` only.
    #[serde(default = "default_scopes", skip_serializing_if = "is_trade_only")]
    pub scopes: Vec<KeyScope>,
}

impl SignedTokenClaims {
    /// The token carries `scope`.
    #[must_use]
    pub fn has_scope(&self, scope: KeyScope) -> bool {
        self.scopes.contains(&scope)
    }
}

/// The reason a session closed by a revocation carries on every protocol
/// (issue #26): the S1 name and its suffix, as `Name:suffix` (FIX
/// `Text (58)` of the Logout, the reason of the SBE `Terminate`, the
/// reason of the WebSocket close frame).
pub const REVOKED_REASON: &str = "NotAuthorized:revoked";

/// The WebSocket close code of a connection closed by a revocation (issue
/// #26), in the private range 4000 to 4999.
pub const REVOKED_CLOSE_CODE: u16 = 4003;

/// The reason a session closed because its API key expired carries, as
/// [`REVOKED_REASON`] does for a revocation (QA P8). On a WebSocket the
/// close code is [`REVOKED_CLOSE_CODE`] too.
pub const EXPIRED_REASON: &str = "NotAuthorized:expired";

/// What a revocation can name of a connection's token (issue #26): its
/// `jti` and its account. Only a verification builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenGrant {
    jti: String,
    account: AccountId,
    /// When the sessions it opened end (Unix seconds): an API key's expiry.
    /// `None` for a web session's gateway token, which lives minutes and
    /// only opens the connection.
    ends: Option<u64>,
}

impl TokenGrant {
    fn of(claims: SignedTokenClaims, account: AccountId) -> Self {
        Self {
            ends: (claims.kind == TokenKind::ApiKey).then_some(claims.exp),
            jti: claims.jti,
            account,
        }
    }

    fn expired(&self, now_unix_secs: u64) -> bool {
        self.ends.is_some_and(|end| now_unix_secs >= end)
    }

    /// The token's id.
    #[must_use]
    pub fn jti(&self) -> &str {
        &self.jti
    }

    /// The token's account.
    #[must_use]
    pub const fn account(&self) -> AccountId {
        self.account
    }
}

type OnRevoke = Arc<dyn Fn() + Send + Sync>;

/// A connection's interest in the revocation of its token (issue #26):
/// while it lives, a revocation naming the token's `jti` or account calls
/// its callback (outside every lock of the verifier). Dropping it ends the
/// interest.
pub struct RevocationWatch {
    inner: Weak<VerifierInner>,
    id: u64,
    grant: TokenGrant,
}

impl std::fmt::Debug for RevocationWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationWatch")
            .field("account", &self.grant.account)
            .finish_non_exhaustive()
    }
}

impl RevocationWatch {
    /// The token watched.
    #[must_use]
    pub const fn grant(&self) -> &TokenGrant {
        &self.grant
    }

    /// The token, or its account, is revoked now.
    #[must_use]
    pub fn is_revoked(&self) -> bool {
        self.inner
            .upgrade()
            .is_some_and(|inner| inner.revoked(&self.grant))
    }

    /// Why the connection must close now: its token was revoked
    /// ([`REVOKED_REASON`]) or its API key expired ([`EXPIRED_REASON`]).
    #[must_use]
    pub fn ended(&self) -> Option<&'static str> {
        if self.is_revoked() {
            return Some(REVOKED_REASON);
        }
        self.grant
            .expired(now_unix_secs())
            .then_some(EXPIRED_REASON)
    }
}

impl Drop for RevocationWatch {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner
                .watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.id);
        }
    }
}

/// Failure when constructing a verifier or verifying/signing a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// The 32-byte Ed25519 verifying key was invalid.
    #[error("invalid Ed25519 verifying key")]
    InvalidKey,
    /// Token format is not `<payload_b64url>.<sig_b64url>`.
    #[error("malformed signed token")]
    Malformed,
    /// Signature bytes could not be decoded or did not verify.
    #[error("invalid token signature")]
    InvalidSignature,
    /// Payload JSON could not be decoded.
    #[error("invalid token payload")]
    InvalidPayload,
    /// Token expiration timestamp has passed (`now_unix_secs >= exp`).
    #[error("token expired")]
    Expired,
    /// Token or its account was explicitly revoked.
    #[error("token revoked")]
    Revoked,
    /// The token lacks the scope the use needs (an `account` only key on
    /// a trading API).
    #[error("token lacks the scope")]
    Scope,
}

/// The token of an `Authorization` header value under the `Bearer` scheme,
/// whose name is case insensitive (RFC 9110 11.1; QA P14).
#[must_use]
pub fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token)
}

/// Current wall-clock UNIX timestamp in seconds (edge authentication only;
/// never read by core or recorded on the tape).
#[must_use]
pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Default)]
struct Revocations {
    jtis: BTreeSet<String>,
    accounts: BTreeSet<AccountId>,
}

struct VerifierInner {
    key: VerifyingKey,
    revocations: RwLock<Revocations>,
    /// The connections watching their token (issue #26), by watch id.
    watchers: Mutex<BTreeMap<u64, (TokenGrant, OnRevoke)>>,
    next_watch: AtomicU64,
}

impl VerifierInner {
    fn new(key: VerifyingKey) -> Self {
        Self {
            key,
            revocations: RwLock::new(Revocations::default()),
            watchers: Mutex::new(BTreeMap::new()),
            next_watch: AtomicU64::new(0),
        }
    }

    fn revoked(&self, grant: &TokenGrant) -> bool {
        let rev = self
            .revocations
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rev.jtis.contains(&grant.jti) || rev.accounts.contains(&grant.account)
    }

    /// Calls the callback of every watch `hit` selects, outside the lock.
    fn notify(&self, hit: impl Fn(&TokenGrant) -> bool) {
        let callbacks: Vec<OnRevoke> = self
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|(grant, _)| hit(grant))
            .map(|(_, f)| Arc::clone(f))
            .collect();
        for f in callbacks {
            f();
        }
    }
}

/// Ed25519 verifying key used by gateway edges to validate signed tokens,
/// paired with a shared in-memory revocation set across cloned edge verifiers.
#[derive(Clone)]
pub struct SignedTokenVerifier {
    inner: Arc<VerifierInner>,
}

impl std::fmt::Debug for SignedTokenVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedTokenVerifier")
            .finish_non_exhaustive()
    }
}

impl SignedTokenVerifier {
    /// Builds a verifier from a raw 32-byte Ed25519 public key.
    ///
    /// # Errors
    ///
    /// Returns [`TokenError::InvalidKey`] if the bytes are not a valid key.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, TokenError> {
        let key = VerifyingKey::from_bytes(bytes).map_err(|_| TokenError::InvalidKey)?;
        Ok(Self {
            inner: Arc::new(VerifierInner::new(key)),
        })
    }

    /// Revokes a single token or API key by its `jti` across all clones of
    /// this verifier, and calls the watches of the connections that hold it
    /// (issue #26).
    pub fn revoke_jti(&self, jti: impl Into<String>) {
        let jti = jti.into();
        self.inner
            .revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .jtis
            .insert(jti.clone());
        self.inner.notify(|g| g.jti == jti);
    }

    /// Permanently revokes all tokens for `account` across all clones of this
    /// verifier (used when a temporary guest account logs out or expires),
    /// and calls the watches of the account's connections (issue #26).
    pub fn revoke_account(&self, account: AccountId) {
        self.inner
            .revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .accounts
            .insert(account);
        self.inner.notify(|g| g.account == account);
    }

    /// Calls the watches of the connections whose API key has expired at
    /// `now_unix_secs` (QA P8).
    pub fn expire(&self, now_unix_secs: u64) {
        self.inner.notify(|g| g.expired(now_unix_secs));
    }

    /// This verifier, with a thread that calls [`Self::expire`] every second
    /// until its last clone is dropped, so an expired key's open sessions
    /// close as a revoked key's do.
    ///
    /// # Errors
    ///
    /// The thread could not be started.
    pub fn closing_expired(self) -> std::io::Result<Self> {
        let inner = Arc::downgrade(&self.inner);
        std::thread::Builder::new()
            .name("key-expiry".to_owned())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let Some(inner) = inner.upgrade() else {
                        return;
                    };
                    Self { inner }.expire(now_unix_secs());
                }
            })?;
        Ok(self)
    }

    /// `grant` is revoked now (its `jti` or its account).
    #[must_use]
    pub fn is_revoked(&self, grant: &TokenGrant) -> bool {
        self.inner.revoked(grant)
    }

    /// Watches `grant` (issue #26): a later revocation of its `jti` or its
    /// account calls `on_revoke`, once per revocation, until the watch is
    /// dropped. A grant already revoked calls it at once, so a revocation
    /// between the logon's verification and the watch is not missed.
    #[must_use]
    pub fn watch(
        &self,
        grant: TokenGrant,
        on_revoke: impl Fn() + Send + Sync + 'static,
    ) -> RevocationWatch {
        let id = self.inner.next_watch.fetch_add(1, Ordering::Relaxed);
        let on_revoke: OnRevoke = Arc::new(on_revoke);
        self.inner
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, (grant.clone(), Arc::clone(&on_revoke)));
        if self.inner.revoked(&grant) {
            on_revoke();
        }
        RevocationWatch {
            inner: Arc::downgrade(&self.inner),
            id,
            grant,
        }
    }

    /// The connections watching a token now (tests and diagnostics).
    #[must_use]
    pub fn watching(&self) -> usize {
        self.inner
            .watchers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns the raw 32-byte Ed25519 verifying key.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        self.inner.key.to_bytes()
    }

    /// Verifies `token` for a trading API at `now_unix_secs` and returns
    /// its [`Authenticated`] proof together with its decoded
    /// [`SignedTokenClaims`]. The token needs the `trade` scope (issue #25).
    ///
    /// # Errors
    ///
    /// Returns [`TokenError`] on malformed encoding, bad signature, invalid
    /// claims JSON, expiration (`now_unix_secs >= claims.exp`), revocation,
    /// or a token without the `trade` scope.
    pub fn verify_token(
        &self,
        token: &str,
        now_unix_secs: u64,
    ) -> Result<(Authenticated, SignedTokenClaims), TokenError> {
        let (auth, claims) = self.verify_any_scope(token, now_unix_secs)?;
        if !claims.has_scope(KeyScope::Trade) {
            return Err(TokenError::Scope);
        }
        Ok((auth, claims))
    }

    /// Verifies `token` at `now_unix_secs` whatever its scopes: the
    /// signature, the claims, the expiry and the revocations. For the
    /// issuer's own routes, which check the scope they need themselves.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_token`], except the scope.
    pub fn verify_any_scope(
        &self,
        token: &str,
        now_unix_secs: u64,
    ) -> Result<(Authenticated, SignedTokenClaims), TokenError> {
        let (payload_b64, sig_b64) = token.split_once('.').ok_or(TokenError::Malformed)?;
        if sig_b64.contains('.') || payload_b64.is_empty() || sig_b64.is_empty() {
            return Err(TokenError::Malformed);
        }
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| TokenError::InvalidSignature)?;
        let sig = Signature::from_slice(&sig_bytes).map_err(|_| TokenError::InvalidSignature)?;
        self.inner
            .key
            .verify(payload_b64.as_bytes(), &sig)
            .map_err(|_| TokenError::InvalidSignature)?;
        let payload = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| TokenError::InvalidPayload)?;
        let claims: SignedTokenClaims =
            serde_json::from_slice(&payload).map_err(|_| TokenError::InvalidPayload)?;
        if now_unix_secs >= claims.exp {
            return Err(TokenError::Expired);
        }
        let account = AccountId(claims.account_id);
        if self.inner.revoked(&TokenGrant::of(claims.clone(), account)) {
            return Err(TokenError::Revoked);
        }
        Ok((Authenticated { account }, claims))
    }

    /// The grant of a trading token valid now (`None` as
    /// [`Self::verify_token`] fails), for a connection to watch.
    #[must_use]
    pub fn grant(&self, token: &str, now_unix_secs: u64) -> Option<TokenGrant> {
        let (auth, claims) = self.verify_token(token, now_unix_secs).ok()?;
        Some(TokenGrant::of(claims, auth.account))
    }

    /// As [`Self::authenticate_for_account`], with the token's grant for
    /// the session to watch (issue #26).
    #[must_use]
    pub fn authenticate_grant(
        &self,
        account: AccountId,
        token: &str,
        now_unix_secs: u64,
    ) -> Option<(Authenticated, TokenGrant)> {
        let (auth, claims) = self.verify_token(token, now_unix_secs).ok()?;
        (auth.account == account)
            .then_some((Authenticated { account }, TokenGrant::of(claims, account)))
    }

    /// Verifies `token` for a specific `account` at `now_unix_secs`.
    #[must_use]
    pub fn authenticate_for_account(
        &self,
        account: AccountId,
        token: &str,
        now_unix_secs: u64,
    ) -> Option<Authenticated> {
        let (auth, _) = self.verify_token(token, now_unix_secs).ok()?;
        (auth.account == account).then_some(auth)
    }
}

/// Ed25519 signing key used by `xynthex-auth` (and tests) to mint tokens.
pub struct SignedTokenSigner {
    key: SigningKey,
}

impl std::fmt::Debug for SignedTokenSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedTokenSigner").finish_non_exhaustive()
    }
}

impl SignedTokenSigner {
    /// Builds a signer from a 32-byte Ed25519 secret seed.
    #[must_use]
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self {
            key: SigningKey::from_bytes(bytes),
        }
    }

    /// Derives the matching [`SignedTokenVerifier`].
    #[must_use]
    pub fn verifier(&self) -> SignedTokenVerifier {
        SignedTokenVerifier {
            inner: Arc::new(VerifierInner::new(self.key.verifying_key())),
        }
    }

    /// Signs `claims` into a compact `<payload_b64url>.<sig_b64url>` token.
    ///
    /// # Errors
    ///
    /// Returns [`TokenError::InvalidPayload`] if JSON serialization fails.
    pub fn sign(&self, claims: &SignedTokenClaims) -> Result<String, TokenError> {
        let json = serde_json::to_vec(claims).map_err(|_| TokenError::InvalidPayload)?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(json);
        let sig = self.key.sign(payload_b64.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        Ok(format!("{payload_b64}.{sig_b64}"))
    }
}

/// Gateway authentication mode: static per-account secrets or Ed25519 signed
/// bearer tokens (with optional static fallback for bots/service accounts).
#[derive(Debug)]
pub enum AuthMode {
    /// Static per-account secret comparison only.
    Static(Credentials),
    /// Ed25519 signed tokens, optionally falling back to static credentials.
    Signed {
        /// Public key verifier for signed bearer tokens.
        verifier: SignedTokenVerifier,
        /// Optional static secret fallback (e.g. for local bots/tests).
        fallback: Option<Credentials>,
    },
}

impl AuthMode {
    /// Authenticates `presented` for `account` at `now_unix_secs`.
    #[must_use]
    pub fn authenticate(
        &self,
        account: AccountId,
        presented: &[u8],
        now_unix_secs: u64,
    ) -> Option<Authenticated> {
        match self {
            Self::Static(creds) => creds.authenticate(account, presented),
            Self::Signed { verifier, fallback } => {
                if let Ok(token) = std::str::from_utf8(presented)
                    && let Some(auth) =
                        verifier.authenticate_for_account(account, token, now_unix_secs)
                {
                    return Some(auth);
                }
                fallback
                    .as_ref()
                    .and_then(|creds| creds.authenticate(account, presented))
            }
        }
    }

    /// Authenticates a bearer token directly without a pre-supplied account id.
    #[must_use]
    pub fn authenticate_bearer(
        &self,
        token: &str,
        now_unix_secs: u64,
    ) -> Option<(Authenticated, SignedTokenClaims)> {
        match self {
            Self::Static(_) => None,
            Self::Signed { verifier, .. } => verifier.verify_token(token, now_unix_secs).ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bearer_scheme_is_read_in_any_case() {
        for v in ["Bearer k", "bearer k", "BEARER k"] {
            assert_eq!(bearer(v), Some("k"), "{v}");
        }
        for v in ["Basic k", "Bearerk", "k", ""] {
            assert_eq!(bearer(v), None, "{v}");
        }
    }

    #[test]
    fn only_the_right_secret_proves_the_account() {
        let c = Credentials::new([(AccountId(1), b"s3cret".to_vec())]).unwrap();
        assert_eq!(
            c.authenticate(AccountId(1), b"s3cret").map(|a| a.account()),
            Some(AccountId(1))
        );
        assert!(c.authenticate(AccountId(1), b"s3cres").is_none());
        assert!(c.authenticate(AccountId(1), b"s3cret!").is_none());
        assert!(c.authenticate(AccountId(1), b"").is_none());
        assert!(c.authenticate(AccountId(2), b"s3cret").is_none());
        assert!(!format!("{c:?}").contains("s3cret"));
    }

    #[test]
    fn an_empty_secret_is_refused() {
        assert_eq!(
            Credentials::new([(AccountId(1), b"x".to_vec()), (AccountId(2), Vec::new())]).err(),
            Some(EmptySecret(AccountId(2)))
        );
    }

    #[test]
    fn signed_token_round_trips_and_enforces_expiry_and_tampering() {
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let verifier = signer.verifier();
        let claims = SignedTokenClaims {
            sub: "google:12345".into(),
            account_id: 42_001,
            role: AccountRole::MarketMaker,
            kind: TokenKind::ApiKey,
            exp: 2_000,
            jti: "tok-1".into(),
            scopes: default_scopes(),
        };
        let token = signer.sign(&claims).unwrap();

        let (auth, decoded) = verifier.verify_token(&token, 1_999).unwrap();
        assert_eq!(auth.account(), AccountId(42_001));
        assert_eq!(decoded, claims);

        assert_eq!(
            verifier.verify_token(&token, 2_000).unwrap_err(),
            TokenError::Expired
        );

        let wrong_verifier = SignedTokenSigner::from_bytes(&[9_u8; 32]).verifier();
        assert_eq!(
            wrong_verifier.verify_token(&token, 1_000).unwrap_err(),
            TokenError::InvalidSignature
        );

        let mut tampered = token.clone();
        tampered.replace_range(0..1, if tampered.starts_with('A') { "B" } else { "A" });
        assert_eq!(
            verifier.verify_token(&tampered, 1_000).unwrap_err(),
            TokenError::InvalidSignature
        );

        let mode = AuthMode::Signed {
            verifier,
            fallback: Some(Credentials::new([(AccountId(1), b"bot-secret".to_vec())]).unwrap()),
        };
        assert_eq!(
            mode.authenticate(AccountId(42_001), token.as_bytes(), 1_500)
                .map(|a| a.account()),
            Some(AccountId(42_001))
        );
        assert!(
            mode.authenticate(AccountId(99), token.as_bytes(), 1_500)
                .is_none()
        );
        assert_eq!(
            mode.authenticate(AccountId(1), b"bot-secret", 1_500)
                .map(|a| a.account()),
            Some(AccountId(1))
        );
        assert_eq!(
            mode.authenticate_bearer(&token, 1_500)
                .map(|(a, c)| (a.account(), c.role)),
            Some((AccountId(42_001), AccountRole::MarketMaker))
        );
    }
    fn claims(jti: &str, account: u32, scopes: Vec<KeyScope>) -> SignedTokenClaims {
        SignedTokenClaims {
            sub: "user-1".into(),
            account_id: account,
            role: AccountRole::Retail,
            kind: TokenKind::ApiKey,
            exp: 10_000,
            jti: jti.into(),
            scopes,
        }
    }

    #[test]
    fn a_token_without_scopes_is_trade_only_and_a_trade_only_token_keeps_its_old_bytes() {
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let verifier = signer.verifier();
        // A key minted before scopes existed: its payload has no `scopes`.
        let old_payload = r#"{"sub":"u","account_id":7,"role":"retail","kind":"api_key","exp":10000,"jti":"old"}"#;
        let payload_b64 = URL_SAFE_NO_PAD.encode(old_payload);
        let sig = signer.key.sign(payload_b64.as_bytes());
        let old = format!("{payload_b64}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()));
        let (_, decoded) = verifier
            .verify_token(&old, 1)
            .expect("an old key still verifies");
        assert_eq!(decoded.scopes, vec![KeyScope::Trade]);
        assert!(decoded.has_scope(KeyScope::Trade) && !decoded.has_scope(KeyScope::Account));
        // A trade only key minted now is the same payload as before scopes.
        let now = signer
            .sign(&SignedTokenClaims {
                sub: "u".into(),
                account_id: 7,
                role: AccountRole::Retail,
                kind: TokenKind::ApiKey,
                exp: 10_000,
                jti: "old".into(),
                scopes: default_scopes(),
            })
            .unwrap();
        assert_eq!(now, old);
    }

    #[test]
    fn the_trading_apis_need_the_trade_scope() {
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let verifier = signer.verifier();
        let account_only = signer
            .sign(&claims("a", 7, vec![KeyScope::Account]))
            .unwrap();
        assert_eq!(
            verifier.verify_token(&account_only, 1).unwrap_err(),
            TokenError::Scope
        );
        assert!(
            verifier
                .authenticate_for_account(AccountId(7), &account_only, 1)
                .is_none()
        );
        let (_, c) = verifier.verify_any_scope(&account_only, 1).unwrap();
        assert_eq!(c.scopes, vec![KeyScope::Account]);
        let both = signer
            .sign(&claims("b", 7, vec![KeyScope::Trade, KeyScope::Account]))
            .unwrap();
        assert!(verifier.verify_token(&both, 1).is_ok());
    }

    #[test]
    fn a_revocation_calls_the_watches_of_its_token_or_account_only() {
        use std::sync::atomic::AtomicUsize;
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let verifier = signer.verifier();
        let edge = verifier.clone();
        let t1 = signer.sign(&claims("k1", 7, default_scopes())).unwrap();
        let t2 = signer.sign(&claims("k2", 7, default_scopes())).unwrap();
        let t3 = signer.sign(&claims("k3", 8, default_scopes())).unwrap();
        let (_, g1) = edge.authenticate_grant(AccountId(7), &t1, 1).unwrap();
        assert!(edge.authenticate_grant(AccountId(8), &t1, 1).is_none());
        let g2 = edge.grant(&t2, 1).unwrap();
        let g3 = edge.grant(&t3, 1).unwrap();
        assert_eq!((g1.jti(), g1.account()), ("k1", AccountId(7)));
        let hits: Vec<Arc<AtomicUsize>> = (0..3).map(|_| Arc::new(AtomicUsize::new(0))).collect();
        let watch = |g: TokenGrant, n: &Arc<AtomicUsize>| {
            let n = Arc::clone(n);
            edge.watch(g, move || {
                n.fetch_add(1, Ordering::SeqCst);
            })
        };
        let w1 = watch(g1, &hits[0]);
        let w2 = watch(g2, &hits[1]);
        let w3 = watch(g3, &hits[2]);
        assert_eq!(verifier.watching(), 3);
        let count = |i: usize| hits[i].load(Ordering::SeqCst);

        // The key: its own connections only, on every clone.
        verifier.revoke_jti("k1");
        assert_eq!((count(0), count(1), count(2)), (1, 0, 0));
        assert!(w1.is_revoked() && !w2.is_revoked() && !w3.is_revoked());
        assert_eq!(edge.verify_token(&t1, 1).unwrap_err(), TokenError::Revoked);

        // The account (a deleted guest): every connection of it.
        verifier.revoke_account(AccountId(7));
        assert_eq!((count(0), count(1), count(2)), (2, 1, 0));
        assert!(w2.is_revoked() && !w3.is_revoked());

        // A dropped watch is called no more; a watch of a grant revoked
        // already is called at once.
        drop(w3);
        assert_eq!(verifier.watching(), 2);
        verifier.revoke_jti("k3");
        assert_eq!(count(2), 0);
        let late = Arc::new(AtomicUsize::new(0));
        let l = Arc::clone(&late);
        let w = edge.watch(w1.grant().clone(), move || {
            l.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(late.load(Ordering::SeqCst), 1);
        assert!(w.is_revoked());
    }

    /// QA P8: an API key's connections are called at its expiry; a web
    /// session's token, which lives minutes, only opens the connection.
    #[test]
    fn an_expired_key_calls_its_watches_and_a_gateway_token_does_not() {
        use std::sync::atomic::AtomicUsize;
        let signer = SignedTokenSigner::from_bytes(&[7_u8; 32]);
        let verifier = signer.verifier();
        let key = claims("key", 7, default_scopes());
        let web = SignedTokenClaims {
            kind: TokenKind::Session,
            jti: "web".into(),
            ..key.clone()
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let watch = |c: &SignedTokenClaims| {
            let grant = verifier.grant(&signer.sign(c).unwrap(), 1).unwrap();
            let calls = Arc::clone(&calls);
            verifier.watch(grant, move || {
                calls.fetch_add(1, Ordering::SeqCst);
            })
        };
        let (key_watch, web_watch) = (watch(&key), watch(&web));
        verifier.expire(key.exp - 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        verifier.expire(key.exp);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // Both expired long ago by the clock.
        assert_eq!(key_watch.ended(), Some(EXPIRED_REASON));
        assert_eq!(web_watch.ended(), None);
        verifier.revoke_jti("web");
        assert_eq!(web_watch.ended(), Some(REVOKED_REASON));
    }
}
