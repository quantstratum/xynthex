//! The gateway's shared edge state (X-M4 plan section 2, XM4-09;
//! `docs/design/gateway.md` sections 2, 4 to 8): the session registry, the
//! ingress handles it gives the edges, and the fan-out hub that reads the
//! driver's hub queue.
//!
//! An edge crate (`xynthex-fix`, `xynthex-sbe`, `xynthex-ws`) builds on
//! this one; none depends on another, and no core crate, the driver or the
//! agents depend on any of them (edge rule 1, `tests/dependencies.rs`).
//!
//! **No async runtime.** The registry and the hub are plain threads and
//! locks over bounded queues; the hub never blocks on a connection. Each
//! edge brings its own runtime (IronFix needs tokio), so the hub's
//! determinism tests stay synchronous and three different edges plug in
//! without the hub choosing for them.
//!
//! **Nothing here reaches a hash.** The registry only pushes ingress items
//! through the driver's handles (edge rule 2), and the hub reads committed
//! outputs from the hub queue (edge rule 4).

pub mod account_log;
pub mod auth;
pub mod candles;
pub mod diag;
pub mod edge_limits;
pub mod feeds;
pub mod hub;
pub mod outbound;
pub mod positions;
pub mod queues;
pub mod rate_limit;
pub mod registry;
pub mod replica;
pub mod reports;
pub mod s1;

pub use auth::{
    AccountProof, AccountRole, AuthMode, Authenticated, Credentials, EXPIRED_REASON, EmptySecret,
    KeyScope, REVOKED_CLOSE_CODE, REVOKED_REASON, RevocationWatch, SignedTokenClaims,
    SignedTokenSigner, SignedTokenVerifier, TokenError, TokenGrant, TokenKind,
};
pub use edge_limits::{Bucket, ClassLimits, Limited, RateLimiter, RateLimits};
pub use rate_limit::{AccountRateLimiter, RateLimitPolicy};
pub use registry::{
    CloseQueued, ExternalAccount, GatewaySession, LogonKind, LogonOutcome, LogonRefused,
    PendingLogon, Registry, RequestRef,
};
pub use s1::{Reason, S1};
