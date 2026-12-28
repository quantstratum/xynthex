//! External sessions in the core (XM4-07a; CORE 2.2, 7.1, 7.3;
//! `docs/design/gateway.md` section 5).
//!
//! A session is opened by a class 0 [`SessionOpen`] input and closed by a
//! class 3 [`SessionClose`] input. The core keeps the session table: the
//! declared external accounts with their session limit, and every session
//! of the run with its account, its cancel on disconnect flag and whether
//! it is still open. [`SessionId`]s are dense from 1 among the accepted
//! opens, in `seq` order; a refused open assigns none.
//!
//! The records carry only the client fields (gateway.md 5.3): no wall
//! time, no transport timestamp, no admission time and no latency. Those
//! ride in the driver's ingress payloads and never reach a record.

use std::collections::BTreeMap;
use xynthex_types::{AccountId, BaseQ, CashQ, FeedId, SessionId};

/// A declared external account (gateway.md 7.1; XM4-07b): its endowment
/// at `t_0` and its session terms. It is recorded in the manifest's
/// initial config. Credentials are never here (gateway.md 7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExternalAccount {
    /// The account; distinct from every agent account.
    pub account: AccountId,
    /// USDC endowment, in cash quanta.
    pub cash: CashQ,
    /// XYZ endowment, in base quanta.
    pub base: BaseQ,
    /// The fixed inbound latency of its sessions' class 3 items, in ns.
    pub inbound_latency_ns: u64,
    /// How many of its sessions may be open at once.
    pub max_sessions: u32,
    /// The cancel on disconnect default.
    pub cancel_on_disconnect: bool,
    /// The declared external feed of its sessions (gateway.md 12.5).
    pub feed: FeedId,
}

/// The largest endowment of an external account, in quanta: the scale of
/// the agents' endowments, so no ledger sum overflows.
pub const MAX_EXTERNAL_ENDOWMENT: i128 = 1_000_000_000_000_000;

/// The most external accounts a run may declare: each
/// gets a collateral view at every 2.8, so the bound keeps a crafted
/// manifest from making a replay arbitrarily slow. A public venue that is
/// asked for more declares the ones with something to lose first (QA N155).
pub const MAX_EXTERNAL_ACCOUNTS: usize = 4_096;

/// An account id no run may declare as external: the release-build mapping
/// of a session item no handle can push opens it (`xynthex-driver`
/// `session::core_input`), so it must be refused as `UnknownAccount`
/// whatever the configuration.
pub const RESERVED_ACCOUNT: AccountId = AccountId(u32::MAX);

/// The largest inbound latency an external account may declare: 60 s.
pub const MAX_INBOUND_LATENCY_NS: u64 = 60_000_000_000;

/// Checks a list of declared external accounts against the run's other
/// accounts: at most [`MAX_EXTERNAL_ACCOUNTS`], strictly ascending ids, none of `others`, endowments in
/// `[0, MAX_EXTERNAL_ENDOWMENT]`, latency at most
/// [`MAX_INBOUND_LATENCY_NS`], `max_sessions >= 1`.
///
/// # Errors
///
/// The name of the first field out of range.
pub fn validate_external(
    external: &[ExternalAccount],
    others: &[AccountId],
) -> Result<(), &'static str> {
    if external.len() > MAX_EXTERNAL_ACCOUNTS {
        return Err("external.count");
    }
    if !external.windows(2).all(|w| w[0].account < w[1].account) {
        return Err("external.order");
    }
    for e in external {
        if e.account == RESERVED_ACCOUNT {
            return Err("external.reserved");
        }
        if others.contains(&e.account) {
            return Err("external.account");
        }
        if !(0..=MAX_EXTERNAL_ENDOWMENT).contains(&e.cash.0)
            || !(0..=MAX_EXTERNAL_ENDOWMENT).contains(&e.base.0)
        {
            return Err("external.endowment");
        }
        if e.inbound_latency_ns > MAX_INBOUND_LATENCY_NS {
            return Err("external.inbound_latency_ns");
        }
        if e.max_sessions == 0 {
            return Err("external.max_sessions");
        }
    }
    Ok(())
}

/// Checks that each external account's feed is one of the run's declared
/// external feeds, `declared` (gateway.md 5.5.1, 7.1; XM4-09c), before any
/// constructor sees it.
///
/// # Errors
///
/// `external.feed` for an account whose feed is not declared.
pub fn validate_external_feeds(
    external: &[ExternalAccount],
    declared: &[u32],
) -> Result<(), &'static str> {
    if external.iter().all(|e| declared.contains(&e.feed.0)) {
        Ok(())
    } else {
        Err("external.feed")
    }
}

/// Opens a session for an external account (class 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionOpen {
    /// The declared external account the session trades for.
    pub account: AccountId,
    /// Cancel the session's resting orders when it closes.
    pub cancel_on_disconnect: bool,
}

/// Why a session closed: a fact the edge observed (gateway.md 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloseReason {
    /// A logout or terminate from either side.
    Logout,
    /// The transport ended, or any reason without a row of its own.
    Disconnect,
    /// The heartbeat or keepalive lapsed.
    HeartbeatTimeout,
    /// The connection's outbound queue overflowed (gateway.md 8.3).
    SlowConsumer,
    /// The operator closed it.
    Operator,
}

/// Closes a session (class 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionClose {
    /// The session.
    pub session: SessionId,
    /// Why.
    pub reason: CloseReason,
}

/// Why an open was refused (gateway.md 12.1 S1, numbers 29, 30 and 20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenReject {
    /// No such account in the run.
    UnknownAccount,
    /// The account is not a declared external account (an agent's or a
    /// system account).
    NotExternal,
    /// The account already has its `max_sessions` open sessions.
    SessionLimit,
}

/// One session of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    account: AccountId,
    cancel_on_disconnect: bool,
    open: bool,
}

/// The core's session table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sessions {
    /// Declared external accounts and their session limit.
    external: BTreeMap<AccountId, u32>,
    /// Every session of the run; `SessionId(n)` is at index `n - 1`.
    entries: Vec<Entry>,
    /// Open sessions per account.
    open: BTreeMap<AccountId, u32>,
}

/// The outcome of an open.
pub type OpenOutcome = Result<SessionId, OpenReject>;

crate::checkpoint::codec::ck_struct!(Entry {
    account,
    cancel_on_disconnect,
    open
});
crate::checkpoint::codec::ck_struct!(Sessions {
    external,
    entries,
    open
});

impl Sessions {
    /// A table with the declared external accounts and their limits.
    #[must_use]
    pub fn new(external: impl IntoIterator<Item = (AccountId, u32)>) -> Self {
        Self {
            external: external.into_iter().collect(),
            entries: Vec::new(),
            open: BTreeMap::new(),
        }
    }

    /// The declared external accounts and their session limits.
    #[must_use]
    pub const fn external_accounts(&self) -> &BTreeMap<AccountId, u32> {
        &self.external
    }

    /// Whether the table is consistent (a restored table is checked):
    /// every session is of an external account, and the open counts are
    /// those of the open entries.
    pub(crate) fn is_consistent(&self) -> bool {
        let mut counts: BTreeMap<AccountId, u32> = BTreeMap::new();
        for e in &self.entries {
            if !self.external.contains_key(&e.account) {
                return false;
            }
            if e.open {
                let c = counts.entry(e.account).or_default();
                *c = c.saturating_add(1);
            }
        }
        let open: BTreeMap<AccountId, u32> = self
            .open
            .iter()
            .filter(|(_, n)| **n != 0)
            .map(|(a, n)| (*a, *n))
            .collect();
        open == counts
    }

    /// True if `account` is a declared external account.
    #[must_use]
    pub fn is_external(&self, account: AccountId) -> bool {
        self.external.contains_key(&account)
    }

    /// Registers a dynamically opened external account and its session cap.
    pub fn add_external(&mut self, account: AccountId, max_sessions: u32) {
        self.external.insert(account, max_sessions);
    }

    /// Applies an open. `known` tells whether the account is one of the
    /// venue's accounts: an unknown account is `UnknownAccount`, a known one
    /// that is not declared external is `NotExternal`.
    ///
    /// # Errors
    ///
    /// The [`OpenReject`] of a refused open; it assigns no id.
    pub fn open(&mut self, input: SessionOpen, known: bool) -> OpenOutcome {
        let Some(&limit) = self.external.get(&input.account) else {
            return Err(if known {
                OpenReject::NotExternal
            } else {
                OpenReject::UnknownAccount
            });
        };
        let open = self.open.get(&input.account).copied().unwrap_or(0);
        if open >= limit {
            return Err(OpenReject::SessionLimit);
        }
        let next = u32::try_from(self.entries.len())
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(OpenReject::SessionLimit)?;
        self.entries.push(Entry {
            account: input.account,
            cancel_on_disconnect: input.cancel_on_disconnect,
            open: true,
        });
        self.open.insert(input.account, open.saturating_add(1));
        Ok(SessionId(next))
    }

    /// Closes `session` if it is open, and returns its account and its
    /// cancel on disconnect flag; `None` if it is unknown or closed.
    pub fn close(&mut self, session: SessionId) -> Option<(AccountId, bool)> {
        let index = usize::try_from(session.0).ok()?.checked_sub(1)?;
        let entry = self.entries.get_mut(index)?;
        if !entry.open {
            return None;
        }
        entry.open = false;
        if let Some(n) = self.open.get_mut(&entry.account) {
            *n = n.saturating_sub(1);
        }
        Some((entry.account, entry.cancel_on_disconnect))
    }

    /// The account of `session` if it is open.
    #[must_use]
    pub fn open_account(&self, session: SessionId) -> Option<AccountId> {
        let index = usize::try_from(session.0).ok()?.checked_sub(1)?;
        self.entries
            .get(index)
            .filter(|e| e.open)
            .map(|e| e.account)
    }

    /// Open sessions of `account`.
    #[must_use]
    pub fn open_count(&self, account: AccountId) -> u32 {
        self.open.get(&account).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(a: u32) -> SessionOpen {
        SessionOpen {
            account: AccountId(a),
            cancel_on_disconnect: true,
        }
    }

    #[test]
    fn ids_are_dense_among_accepted_opens() {
        let mut t = Sessions::new([(AccountId(7), 2)]);
        assert_eq!(t.open(open(7), true), Ok(SessionId(1)));
        assert_eq!(t.open(open(3), true), Err(OpenReject::NotExternal));
        assert_eq!(t.open(open(9), false), Err(OpenReject::UnknownAccount));
        assert_eq!(t.open(open(7), true), Ok(SessionId(2)));
        assert_eq!(t.open(open(7), true), Err(OpenReject::SessionLimit));
        assert_eq!(t.close(SessionId(1)), Some((AccountId(7), true)));
        assert_eq!(t.close(SessionId(1)), None);
        assert_eq!(t.close(SessionId(9)), None);
        assert_eq!(t.close(SessionId(0)), None);
        assert_eq!(t.open(open(7), true), Ok(SessionId(3)));
        assert_eq!(t.open_count(AccountId(7)), 2);
        assert_eq!(t.open_account(SessionId(1)), None);
        assert_eq!(t.open_account(SessionId(3)), Some(AccountId(7)));
    }
}
