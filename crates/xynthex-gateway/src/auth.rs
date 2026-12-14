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
use std::sync::{Arc, RwLock};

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
            inner: Arc::new(VerifierInner {
                key,
                revocations: RwLock::new(Revocations::default()),
            }),
        })
    }

    /// Revokes a single token or API key by its `jti` across all clones of
    /// this verifier.
    pub fn revoke_jti(&self, jti: impl Into<String>) {
        let mut rev = self
            .inner
            .revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rev.jtis.insert(jti.into());
    }

    /// Permanently revokes all tokens for `account` across all clones of this
    /// verifier (used when a temporary guest account logs out or expires).
    pub fn revoke_account(&self, account: AccountId) {
        let mut rev = self
            .inner
            .revocations
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rev.accounts.insert(account);
    }

    /// Returns the raw 32-byte Ed25519 verifying key.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        self.inner.key.to_bytes()
    }

    /// Verifies `token` at `now_unix_secs` and returns its [`Authenticated`]
    /// proof together with its decoded [`SignedTokenClaims`].
    ///
    /// # Errors
    ///
    /// Returns [`TokenError`] on malformed encoding, bad signature, invalid
    /// claims JSON, or expiration (`now_unix_secs >= claims.exp`).
    pub fn verify_token(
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
        {
            let rev = self
                .inner
                .revocations
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if rev.jtis.contains(&claims.jti) || rev.accounts.contains(&account) {
                return Err(TokenError::Revoked);
            }
        }
        Ok((Authenticated { account }, claims))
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
            inner: Arc::new(VerifierInner {
                key: self.key.verifying_key(),
                revocations: RwLock::new(Revocations::default()),
            }),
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
}
