//! Optional edge rate limiting backed by `risk-rs` sliding windows.
//!
//! Public services default to [`RateLimitPolicy::Disabled`] so clients can run
//! at full throughput until an operator enables a per-account cap.

use std::collections::BTreeMap;

use risk_rs::{BucketedSlidingWindow, RingSlidingWindow, RiskError, TimestampNs};
use xynthex_types::AccountId;

/// Configurable per-account command rate limit policy for gateway edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RateLimitPolicy {
    /// No rate limit is enforced (default).
    #[default]
    Disabled,
    /// Exact circular-ring sliding window (`risk_rs::RingSlidingWindow`).
    SlidingWindow {
        /// Maximum commands allowed per window.
        max_commands: usize,
        /// Window duration in nanoseconds.
        window_ns: u64,
        /// Whether cancel requests bypass the cap.
        exempt_cancels: bool,
    },
    /// Fixed-bucket sliding window (`risk_rs::BucketedSlidingWindow`) for high caps.
    Bucketed {
        /// Maximum commands allowed per window.
        max_commands: u64,
        /// Window duration in nanoseconds.
        window_ns: u64,
        /// Number of buckets subdividing the window.
        num_buckets: usize,
        /// Whether cancel requests bypass the cap.
        exempt_cancels: bool,
    },
}

enum LimiterState {
    Ring(RingSlidingWindow),
    Bucketed(BucketedSlidingWindow),
}

impl LimiterState {
    fn from_policy(policy: RateLimitPolicy) -> Result<Option<Self>, RiskError> {
        match policy {
            RateLimitPolicy::Disabled => Ok(None),
            RateLimitPolicy::SlidingWindow {
                max_commands,
                window_ns,
                exempt_cancels,
            } => RingSlidingWindow::new(max_commands, window_ns, exempt_cancels)
                .map(Self::Ring)
                .map(Some),
            RateLimitPolicy::Bucketed {
                max_commands,
                window_ns,
                num_buckets,
                exempt_cancels,
            } => BucketedSlidingWindow::new(max_commands, window_ns, num_buckets, exempt_cancels)
                .map(Self::Bucketed)
                .map(Some),
        }
    }

    fn check_and_record(&mut self, now_ns: u64, is_cancel: bool) -> bool {
        let ts = TimestampNs(now_ns);
        match self {
            Self::Ring(w) => w.check_and_record(ts, is_cancel),
            Self::Bucketed(w) => w.check_and_record(ts, is_cancel),
        }
    }
}

/// Per-account rate limiter table for edge services (REST, WS, FIX, SBE).
#[derive(Default)]
pub struct AccountRateLimiter {
    policy: RateLimitPolicy,
    accounts: BTreeMap<AccountId, LimiterState>,
}

impl AccountRateLimiter {
    /// Creates a rate limiter enforcing `policy` (validated up front).
    ///
    /// # Errors
    ///
    /// Returns [`RiskError`] if `policy` has invalid zero parameters.
    pub fn new(policy: RateLimitPolicy) -> Result<Self, RiskError> {
        let _ = LimiterState::from_policy(policy)?;
        Ok(Self {
            policy,
            accounts: BTreeMap::new(),
        })
    }

    /// Returns the active [`RateLimitPolicy`].
    #[must_use]
    pub const fn policy(&self) -> RateLimitPolicy {
        self.policy
    }

    /// Checks whether `account` may submit a command at `now_ns`, recording it
    /// if admitted. Always returns `true` when [`RateLimitPolicy::Disabled`].
    pub fn admit(&mut self, account: AccountId, now_ns: u64, is_cancel: bool) -> bool {
        if matches!(self.policy, RateLimitPolicy::Disabled) {
            return true;
        }
        let state = match self.accounts.entry(account) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                match LimiterState::from_policy(self.policy) {
                    Ok(Some(s)) => e.insert(s),
                    Ok(None) => return true,
                    Err(_) => return false,
                }
            }
        };
        state.check_and_record(now_ns, is_cancel)
    }

    /// Removes stored limiter state for `account`.
    pub fn forget(&mut self, account: AccountId) {
        self.accounts.remove(&account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_policy_always_admits() {
        let mut limiter = AccountRateLimiter::new(RateLimitPolicy::Disabled).expect("valid");
        for i in 0..100 {
            assert!(limiter.admit(AccountId(1), i, false));
        }
    }

    #[test]
    fn sliding_window_enforces_cap_expiry_and_cancel_exemption() {
        let mut limiter = AccountRateLimiter::new(RateLimitPolicy::SlidingWindow {
            max_commands: 2,
            window_ns: 1_000,
            exempt_cancels: true,
        })
        .expect("valid");
        let a = AccountId(7);
        assert!(limiter.admit(a, 100, false));
        assert!(limiter.admit(a, 200, false));
        assert!(!limiter.admit(a, 300, false));
        assert!(limiter.admit(a, 300, true));
        assert!(limiter.admit(a, 1_100, false));
    }

    #[test]
    fn bucketed_policy_enforces_cap() {
        let mut limiter = AccountRateLimiter::new(RateLimitPolicy::Bucketed {
            max_commands: 3,
            window_ns: 10_000,
            num_buckets: 10,
            exempt_cancels: false,
        })
        .expect("valid");
        let a = AccountId(9);
        assert!(limiter.admit(a, 1_000, false));
        assert!(limiter.admit(a, 2_000, false));
        assert!(limiter.admit(a, 3_000, false));
        assert!(!limiter.admit(a, 4_000, false));
        assert!(!limiter.admit(a, 4_000, true));
    }

    #[test]
    fn invalid_policy_is_rejected() {
        assert!(
            AccountRateLimiter::new(RateLimitPolicy::SlidingWindow {
                max_commands: 0,
                window_ns: 1_000,
                exempt_cancels: false,
            })
            .is_err()
        );
    }
}
