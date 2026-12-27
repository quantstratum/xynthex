//! The fan-out hub (gateway.md 2, 6; XM4-09): the thread that reads the
//! driver's notices and the edges' requests and keeps the edge state built
//! from committed outputs: the session registry's answers, the book
//! replica, the released feed views and the held collateral views. The
//! report store comes with XM4-09d.
//!
//! **One inbox, two bounded queues** (review F7). The driver's notices and
//! the edges' requests reach the hub thread through one [`inbox`] with two
//! bounded queues: requests never take the driver's room, so they can never
//! block the driver; the hub serves the pending requests between two
//! notices. When the notice queue is full the driver waits (gateway.md
//! 6.1); a full request queue refuses at once.
//!
//! **Ends.** If the hub is gone (its thread ended or panicked), the driver's
//! next notice fails with [`HubGone`] and the run ends
//! (`AbortCause::HubGone`, review F2). If the driver ends without a seal
//! (its end dropped), the hub tells the registry: pending logons get
//! `RunEnded` and later logons are refused (review F3).
//!
//! The hub reads committed outputs only (edge rule 4) and never blocks on
//! a connection.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{DriverStatus, HubGone, HubNotice, HubSink, RunResults, Trace};
use xynthex_types::SimTime;

use std::collections::BTreeMap;

use xynthex_driver::external::ExternalFeedSpec;
use xynthex_types::AccountId;

use crate::auth::AccountProof;
use crate::feeds::{FeedView, HeldCollateral, HeldViews, MdMessage, SubscribeRefused, ViewState};
use crate::outbound::Outbound;
use crate::registry::Registry;
use crate::replica::{BookReplica, Levels, ReplicaError};
use crate::reports::Reports;

/// A committed output the hub can read as a [`VenueOutput`].
pub trait VenueOutputs {
    /// The venue output.
    fn venue_output(&self) -> &VenueOutput;
}

impl VenueOutputs for VenueOutput {
    fn venue_output(&self) -> &VenueOutput {
        self
    }
}

/// The hub's state, as the edges may know it (a request's answer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubStatus {
    /// The last committed input the hub has read.
    pub seq: u64,
    /// The run's results, once sealed.
    pub sealed: Option<RunResults>,
    /// The driver's last status: lag and speed (gateway.md 3.3; XM4-16).
    pub driver: Option<DriverStatus>,
    /// The simulated time of the last committed input the hub has read:
    /// how far the run has reached (`runStatus.t`, gateway.md 13.8.2).
    pub t: Option<SimTime>,
}

/// An account's positions as REST reads them (ADR 0024): its last released
/// collateral view, whose rows carry each position's economics and margin,
/// and every spec known, to price an option's Greeks when asked for.
#[derive(Debug, Clone)]
pub struct PositionsState {
    /// The last view released to the account; `None` before the first.
    pub view: Option<Arc<HeldCollateral>>,
    /// Every spec known, by instrument.
    pub specs: Arc<BTreeMap<xynthex_types::InstrumentId, xynthex_types::ValidatedSpec>>,
    /// The views split the margin per position (the M2 rules): a position
    /// the view's `margins` does not list has none. `false` under the
    /// scenario rule, which margins the account as one portfolio.
    pub margined: bool,
}

/// A request from an edge, answered on the hub thread between two
/// notices, from the released views only (I19).
#[non_exhaustive]
pub enum HubRequest {
    /// The hub's status.
    Status {
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<HubStatus>,
    },
    /// Subscribe a market data connection to feed `feed`; the reply is
    /// the snapshot it starts from (the view at the last release), or
    /// `None` for an unknown feed.
    Subscribe {
        /// The feed.
        feed: u32,
        /// The connection's queue.
        queue: Outbound<Arc<MdMessage>>,
        /// Where the snapshot goes, or why the subscription was refused.
        reply: std::sync::mpsc::SyncSender<Result<Arc<ViewState>, SubscribeRefused>>,
    },
    /// The released view of feed `feed` without subscribing (a REST
    /// query, 13.2), or `None` for an unknown feed.
    View {
        /// The feed.
        feed: u32,
        /// Where the view goes.
        reply: std::sync::mpsc::SyncSender<Option<Arc<ViewState>>>,
    },
    /// Subscribe an account view connection to its account's held
    /// collateral views. The account is the one `proof` authenticated.
    AccountViews {
        /// The connection's authentication.
        proof: AccountProof,
        /// The connection's queue.
        queue: Outbound<Arc<HeldCollateral>>,
    },
    /// Subscribe an account view connection to every record appended to
    /// its account's store, in commit order (13.8.4; no session needed).
    AccountRecords {
        /// The connection's authentication.
        proof: AccountProof,
        /// The connection's queue.
        queue: Outbound<Arc<crate::reports::Record>>,
    },
    /// An account view connection's snapshot (13.8.4; XM4-09e): the
    /// account's state as of its store's latest record, answered in one
    /// step with the subscription of `queue` to every later record and, if
    /// given, of `views` to every later released collateral view, so
    /// nothing is lost or doubled. The same proof, cap, pruning and seal
    /// rules as `AccountRecords` and `AccountViews`; a refusal closes both
    /// queues.
    AccountSnapshot {
        /// The connection's authentication.
        proof: AccountProof,
        /// The records after the snapshot.
        queue: Outbound<Arc<crate::reports::Record>>,
        /// The released views after the snapshot, if wanted.
        views: Option<Outbound<Arc<HeldCollateral>>>,
        /// The snapshot, or why it was refused.
        reply: std::sync::mpsc::SyncSender<
            Result<crate::reports::AccountSnapshot, crate::reports::SnapshotRefused>,
        >,
    },
    /// An account's view without subscribing (REST `GET /api/v1/account`,
    /// ADR 0024): the same state as an [`HubRequest::AccountSnapshot`]
    /// answered at this step, with its equity curve left out (REST has
    /// `GET /api/v1/equity`). `None` for an account with no store.
    AccountView {
        /// The account, from its token.
        account: AccountId,
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<Option<crate::reports::AccountSnapshot>>,
    },
    /// An account's positions with their economics (REST `GET
    /// /api/v1/positions`, ADR 0024): its last released collateral view and
    /// the specs to price an option's Greeks from. `None` for an account
    /// with no collateral views (no declared feed).
    Positions {
        /// The account, from its token.
        account: AccountId,
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<Option<PositionsState>>,
    },
    /// The open triggers of an account's sessions (XM8-15b), or `None`
    /// for an account with no store.
    Triggers {
        /// The account, from its token.
        account: AccountId,
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<Option<Vec<crate::reports::OpenTrigger>>>,
    },
    /// The open orders of an account's sessions (REST `GET /api/v1/orders`),
    /// by order id, or `None` for an account with no store.
    Orders {
        /// The account, from its token.
        account: AccountId,
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<Option<Vec<crate::reports::OpenOrder>>>,
    },
    /// The equity curve of an account released so far (XM8-16); `None`
    /// for an account with no collateral views (no declared feed).
    Equity {
        /// The account, from its token.
        account: AccountId,
        /// Where the answer goes.
        reply: std::sync::mpsc::SyncSender<Option<Vec<crate::feeds::EquityPoint>>>,
    },
    /// End one subscription: the queue is closed and
    /// removed now, not at the next release or record.
    Unsubscribe(Subscription),
}

/// One subscription, to end with [`HubRequest::Unsubscribe`].
#[derive(Clone)]
pub enum Subscription {
    /// A feed subscriber.
    Feed {
        /// The feed.
        feed: u32,
        /// Its queue.
        queue: Outbound<Arc<MdMessage>>,
    },
    /// An account view connection's held views.
    AccountViews {
        /// The account.
        account: AccountId,
        /// Its queue.
        queue: Outbound<Arc<HeldCollateral>>,
    },
    /// An account view connection's records.
    AccountRecords {
        /// The account.
        account: AccountId,
        /// Its queue.
        queue: Outbound<Arc<crate::reports::Record>>,
    },
}

impl std::fmt::Debug for HubRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { .. } => f.write_str("Status"),
            Self::Subscribe { feed, .. } => write!(f, "Subscribe({feed})"),
            Self::View { feed, .. } => write!(f, "View({feed})"),
            Self::AccountViews { proof, .. } => write!(f, "AccountViews({:?})", proof.account()),
            Self::AccountRecords { proof, .. } => {
                write!(f, "AccountRecords({:?})", proof.account())
            }
            Self::AccountSnapshot { proof, .. } => {
                write!(f, "AccountSnapshot({:?})", proof.account())
            }
            Self::AccountView { account, .. } => write!(f, "AccountView({account:?})"),
            Self::Positions { account, .. } => write!(f, "Positions({account:?})"),
            Self::Triggers { account, .. } => write!(f, "Triggers({account:?})"),
            Self::Orders { account, .. } => write!(f, "Orders({account:?})"),
            Self::Equity { account, .. } => write!(f, "Equity({account:?})"),
            Self::Unsubscribe(Subscription::Feed { feed, .. }) => {
                write!(f, "Unsubscribe(feed {feed})")
            }
            Self::Unsubscribe(
                Subscription::AccountViews { account, .. }
                | Subscription::AccountRecords { account, .. },
            ) => write!(f, "Unsubscribe({account:?})"),
        }
    }
}

/// An external account whose feed is not declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("external account {account:?} reads feed {feed}, which is not declared")]
pub struct UndeclaredFeed {
    /// The account.
    pub account: AccountId,
    /// Its feed.
    pub feed: u32,
}

/// The hub's state: the registry it answers, the book replica, the
/// released feed views and the held collateral views.
#[derive(Debug)]
pub struct Hub {
    registry: Option<Arc<Registry>>,
    replica: BookReplica,
    fault: Option<ReplicaError>,
    feeds: BTreeMap<u32, FeedView>,
    held: HeldViews,
    reports: Reports,
    /// The accounts' fills and cash rows for the history store.
    account_log: Option<crate::account_log::AccountLog>,
    sealed: Option<RunResults>,
    driver: Option<DriverStatus>,
    t: Option<SimTime>,
}

impl Hub {
    /// A hub for a run with sessions.
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry: Some(registry),
            replica: BookReplica::new(),
            fault: None,
            feeds: BTreeMap::new(),
            held: HeldViews::default(),
            reports: Reports::new(),
            account_log: None,
            sealed: None,
            driver: None,
            t: None,
        }
    }

    /// A hub for a run with no sessions (market data only).
    #[must_use]
    pub fn without_sessions() -> Self {
        Self {
            registry: None,
            replica: BookReplica::new(),
            fault: None,
            feeds: BTreeMap::new(),
            held: HeldViews::default(),
            reports: Reports::new(),
            account_log: None,
            sealed: None,
            driver: None,
            t: None,
        }
    }

    /// The hub with the declared external feeds `feeds` and each external
    /// account's feed, `accounts` (13.2, 13.8.4).
    ///
    /// # Errors
    ///
    /// [`UndeclaredFeed`] for an account whose feed is not one of `feeds`:
    /// its collateral views could never be released.
    pub fn with_feeds(
        mut self,
        feeds: &[ExternalFeedSpec],
        accounts: impl IntoIterator<Item = (AccountId, u32)>,
        trades_kept: usize,
        collateral_held: usize,
    ) -> Result<Self, UndeclaredFeed> {
        self.feeds = feeds
            .iter()
            .map(|f| (f.id, FeedView::new(f, trades_kept)))
            .collect();
        // The margin rule set by `with_margin` and the modes set by
        // `with_hedged` survive, in either order.
        let margin = self.held.margin();
        let hedged = self.held.hedged().clone();
        self.held = HeldViews::new(accounts, collateral_held);
        self.held.set_margin(margin);
        self.held.set_hedged(hedged);
        if let Some((account, feed)) = self
            .held
            .feeds_of()
            .find(|(_, f)| !self.feeds.contains_key(f))
        {
            return Err(UndeclaredFeed {
                account: *account,
                feed: *feed,
            });
        }
        Ok(self)
    }

    /// The instruments a venue was built with (no `Listed` output names
    /// them), for pricing the collateral views' per-position margins and
    /// economics (XM8-16; ADR 0024). After [`Self::with_feeds`], which
    /// starts the held views afresh.
    #[must_use]
    pub fn with_specs(
        mut self,
        specs: impl IntoIterator<Item = xynthex_types::ValidatedSpec>,
    ) -> Self {
        for spec in specs {
            if let Some(log) = &mut self.account_log {
                log.define(spec.clone());
            }
            self.held.define(spec);
        }
        self
    }

    /// The accounts that start the run in hedge mode (ADR 0028): the
    /// venue's own set, which no output tells.
    #[must_use]
    pub fn with_hedged(
        mut self,
        accounts: impl IntoIterator<Item = AccountId, IntoIter: Clone>,
    ) -> Self {
        let accounts = accounts.into_iter();
        self.reports.set_hedged(accounts.clone());
        if let Some(log) = &mut self.account_log {
            log.set_hedged(accounts.clone());
        }
        self.held.set_hedged(accounts);
        self
    }

    /// The accounts' fills, ADL closes, funding payments and settlements
    /// go to `sink`, input by input (ADR 0026 addendum): the history
    /// store's. Only a hub with sessions has accounts.
    #[must_use]
    pub fn with_account_log(mut self, sink: Box<dyn crate::account_log::AccountSink>) -> Self {
        let mut log = crate::account_log::AccountLog::new(sink);
        for spec in self.held.specs().values() {
            log.define(spec.clone());
        }
        log.set_hedged(self.held.hedged().iter().copied());
        self.account_log = Some(log);
        self
    }

    /// Feed `id`'s released view.
    #[must_use]
    pub fn feed(&self, id: u32) -> Option<&FeedView> {
        self.feeds.get(&id)
    }

    /// Feed `id`'s released view, to subscribe on the hub's thread.
    pub fn feed_mut(&mut self, id: u32) -> Option<&mut FeedView> {
        self.feeds.get_mut(&id)
    }

    /// The routing state of the reports (S6).
    #[must_use]
    pub const fn reports(&self) -> &Reports {
        &self.reports
    }

    /// The held collateral views.
    #[must_use]
    pub const fn held(&self) -> &HeldViews {
        &self.held
    }

    fn release_held(&mut self) {
        let feeds = &self.feeds;
        // A feed with no view releases nothing (fail closed, M1).
        self.held
            .release(|f| feeds.get(&f).map(FeedView::oldest_pending));
    }

    /// One notice, in the order the driver sent them.
    pub fn on_notice<O: VenueOutputs>(&mut self, notice: &HubNotice<O>) {
        // Reports first: a command's context is taken before the registry
        // forgets it. A session whose close was taken is no longer live
        // (S6 item 3): its later outputs go to the account's other live
        // sessions, and it hears its own `SessionClosed` only.
        if let Some(registry) = &self.registry {
            match notice {
                HubNotice::Dispatched { trace, seq } => {
                    self.reports.on_dispatched(registry.as_ref(), *trace, *seq);
                }
                HubNotice::Committed { seq, t, outputs } => {
                    self.reports.on_committed(
                        registry.as_ref(),
                        *seq,
                        *t,
                        outputs.iter().map(VenueOutputs::venue_output),
                    );
                    // After the stores: a fill's row carries its record.
                    if let Some(log) = &mut self.account_log {
                        log.on_committed(
                            registry.as_ref(),
                            *seq,
                            *t,
                            outputs.iter().map(VenueOutputs::venue_output),
                        );
                    }
                }
                _ => {}
            }
            registry.on_notice(notice);
        }
        match notice {
            HubNotice::Committed { seq, t, outputs } => {
                self.t = Some(*t);
                if self.fault.is_none()
                    && let Err(e) = self.replica.apply(*seq, outputs)
                {
                    self.fault = Some(e);
                }
                for feed in self.feeds.values_mut() {
                    feed.on_committed(*seq, *t, outputs.iter().map(VenueOutputs::venue_output));
                }
                self.open_accounts(outputs.iter().map(VenueOutputs::venue_output));
                self.held
                    .on_committed(*seq, *t, outputs.iter().map(VenueOutputs::venue_output));
                self.release_held();
            }
            HubNotice::Release { feed, seq, t } => {
                if let Some(view) = self.feeds.get_mut(feed) {
                    view.release(*seq, *t);
                }
                self.release_held();
            }
            HubNotice::Sealed { results } => {
                self.held.seal();
                self.reports.seal();
                for feed in self.feeds.values_mut() {
                    feed.seal();
                }
                self.sealed = Some(*results);
            }
            HubNotice::Status(status) => self.driver = Some(*status),
            HubNotice::Dispatched { .. } => {}
        }
    }

    /// Accounts opened during the run (ADR 0019): each `AccountOpened` the
    /// registry knows (the edge registers the account, with its feed,
    /// before it pushes the open) gets collateral views from this input
    /// on, as a declared account, when its feed is declared; otherwise it
    /// has none (fail closed, as [`Self::with_feeds`] refuses such a feed).
    fn open_accounts<'a>(&mut self, outputs: impl IntoIterator<Item = &'a VenueOutput>) {
        let Some(registry) = &self.registry else {
            return;
        };
        for out in outputs {
            if let VenueOutput::AccountOpened(open) = out
                && let Some(account) = registry.account(open.account)
                && self.feeds.contains_key(&account.feed.0)
            {
                let _ = self.held.add_account(open.account, account.feed.0);
            }
        }
    }

    /// An account the edge registered whose open is not committed yet: its
    /// client may ask for its views first (QA N68), and they must reach it
    /// from the first one on, so its feed is known from now.
    fn await_views(&mut self, account: AccountId) {
        if let Some(registry) = &self.registry
            && let Some(known) = registry.account(account)
            && self.feeds.contains_key(&known.feed.0)
        {
            let _ = self.held.add_account(account, known.feed.0);
        }
    }

    /// The driver ended without a seal (its end dropped): the registry
    /// answers every pending logon with `RunEnded` and refuses new ones.
    pub fn on_driver_gone(&mut self) {
        if let Some(registry) = &self.registry {
            registry.driver_gone();
        }
    }

    /// One request.
    pub fn on_request(&mut self, request: HubRequest) {
        match request {
            HubRequest::Status { reply } => {
                let _ = reply.try_send(self.status());
            }
            HubRequest::Subscribe { feed, queue, reply } => {
                let answer = self
                    .feeds
                    .get_mut(&feed)
                    .ok_or(SubscribeRefused::UnknownFeed)
                    .and_then(|f| f.subscribe(queue));
                let _ = reply.try_send(answer);
            }
            HubRequest::View { feed, reply } => {
                let _ = reply.try_send(self.feeds.get_mut(&feed).map(FeedView::snapshot));
            }
            HubRequest::AccountViews { proof, queue } => {
                self.await_views(proof.account());
                self.held.subscribe(proof.account(), queue);
            }
            HubRequest::AccountRecords { proof, queue } => {
                // With no registry there is no store: refused (L1).
                match &self.registry {
                    Some(registry) => {
                        let _ = self
                            .reports
                            .watch(registry.as_ref(), proof.account(), queue);
                    }
                    None => queue.close(),
                }
            }
            HubRequest::AccountSnapshot {
                proof,
                queue,
                views,
                reply,
            } => {
                let answer = self.account_snapshot(proof.account(), queue, views);
                let _ = reply.try_send(answer);
            }
            HubRequest::AccountView { account, reply } => {
                let answer = self.account_view(account);
                let _ = reply.try_send(answer);
            }
            HubRequest::Positions { account, reply } => {
                // Registered, not opened yet: no view yet, not "no account" (QA P10).
                self.await_views(account);
                let answer = self.held.has_feed(account).then(|| PositionsState {
                    view: self.held.last_sent(account),
                    specs: self.held.specs(),
                    margined: self.held.margin().is_some(),
                });
                let _ = reply.try_send(answer);
            }
            HubRequest::Triggers { account, reply } => {
                let answer = self
                    .registry
                    .as_ref()
                    .and_then(|r| self.reports.triggers_of(r.as_ref(), account));
                let _ = reply.try_send(answer);
            }
            HubRequest::Orders { account, reply } => {
                let answer = self
                    .registry
                    .as_ref()
                    .and_then(|r| self.reports.orders_of(r.as_ref(), account));
                let _ = reply.try_send(answer);
            }
            HubRequest::Equity { account, reply } => {
                self.await_views(account);
                let answer = self
                    .held
                    .has_feed(account)
                    .then(|| self.held.equity_history(account));
                let _ = reply.try_send(answer);
            }
            HubRequest::Unsubscribe(sub) => match sub {
                Subscription::Feed { feed, queue } => {
                    queue.close();
                    if let Some(f) = self.feeds.get_mut(&feed) {
                        f.prune();
                    }
                }
                Subscription::AccountViews { account, queue } => {
                    queue.close();
                    self.held.prune(account);
                }
                Subscription::AccountRecords { account, queue } => {
                    queue.close();
                    self.reports.prune(account);
                }
            },
        }
    }

    /// An account snapshot and its subscriptions in one step on the hub
    /// thread (13.8.4; XM4-09e): the state as of the store's latest record,
    /// `queue` registered for every later record, and `views`, if given,
    /// for every later released collateral view. A refusal closes both.
    fn account_snapshot(
        &mut self,
        account: AccountId,
        queue: Outbound<Arc<crate::reports::Record>>,
        views: Option<Outbound<Arc<HeldCollateral>>>,
    ) -> Result<crate::reports::AccountSnapshot, crate::reports::SnapshotRefused> {
        use crate::reports::SnapshotRefused;
        let refuse = |why, views: Option<Outbound<Arc<HeldCollateral>>>| {
            queue.close();
            if let Some(v) = views {
                v.close();
            }
            Err(why)
        };
        self.await_views(account);
        let Some(registry) = &self.registry else {
            return refuse(SnapshotRefused::NoStore, views);
        };
        if let Err(why) = self.reports.can_watch(registry.as_ref(), account) {
            return refuse(why, views);
        }
        // An account with no feed has no views (I29): the snapshot is
        // answered with no collateral and its views queue closed at once,
        // as an `AccountViews` for it would be.
        let views = match views {
            Some(v) if !self.held.has_feed(account) => {
                v.close();
                None
            }
            Some(v) if !self.held.can_subscribe(account) => {
                return refuse(SnapshotRefused::Full, Some(v));
            }
            other => other,
        };
        let Some(mut snapshot) = self.account_view(account) else {
            return refuse(SnapshotRefused::NoStore, views);
        };
        snapshot.equity = self.held.equity_history(account);
        self.reports.watch(registry.as_ref(), account, queue)?;
        if let Some(v) = views {
            self.held.subscribe(account, v);
        }
        Ok(snapshot)
    }

    /// The account's state as of its store's latest record, with the last
    /// collateral view released to it and no equity curve: the one
    /// snapshot both the WS account view and REST read (ADR 0024).
    fn account_view(&self, account: AccountId) -> Option<crate::reports::AccountSnapshot> {
        let registry = self.registry.as_ref()?;
        let mut snapshot = self.reports.snapshot_of(registry.as_ref(), account)?;
        snapshot.collateral = self.held.last_sent(account);
        Some(snapshot)
    }

    /// Per-position margins on the collateral views (XM8-16): the M2
    /// rates and `c_q`, or `None` under the scenario rule (no per-position
    /// split: the account is margined as one portfolio). Before or after
    /// [`Self::with_feeds`]: it keeps the rule.
    #[must_use]
    pub fn with_margin(
        mut self,
        margin: Option<(
            xynthex_core::ledger::collateral::MarginParams,
            xynthex_types::CashQuantum,
        )>,
    ) -> Self {
        self.held.set_margin(margin);
        self
    }

    /// The hub's status.
    #[must_use]
    pub const fn status(&self) -> HubStatus {
        HubStatus {
            seq: self.replica.seq(),
            sealed: self.sealed,
            driver: self.driver,
            t: self.t,
        }
    }

    /// The replica's fault, if a notice broke it (a seq out of order): the
    /// replica stops there.
    #[must_use]
    pub const fn fault(&self) -> Option<ReplicaError> {
        self.fault
    }

    /// For the differential test (I14): the first difference between the
    /// at-commit replica and `core`, the core's books after the same input,
    /// or `None` when they are equal. The replica itself is never handed
    /// out: no edge reads market data from it (I19).
    #[must_use]
    pub fn replica_differs_from(&self, core: &Levels) -> Option<String> {
        self.replica.differs_from(core)
    }

    /// As [`Self::replica_differs_from`], on the books of `ids` only.
    #[must_use]
    pub fn replica_differs_on(
        &self,
        core: &Levels,
        ids: &std::collections::BTreeSet<xynthex_types::InstrumentId>,
    ) -> Option<String> {
        self.replica.differs_on(core, ids)
    }

    /// The instruments the replica has seen listed, for the differential
    /// test.
    #[must_use]
    pub fn replica_listed(&self) -> usize {
        self.replica.listed().len()
    }

    /// The results, once sealed.
    #[must_use]
    pub const fn sealed(&self) -> Option<RunResults> {
        self.sealed
    }
}

// ---- The inbox ----
//
// Two queues with their own locks, so edges sending requests never contend
// with the driver's push (review R1): the driver takes the notices' lock
// only, an edge the requests' lock only. The hub sleeps on a third, which a
// producer takes only when the hub is asleep.

struct Shared<O> {
    notices: Mutex<VecDeque<HubNotice<O>>>,
    /// The driver waits on it, with the notices' lock, for room.
    room: Condvar,
    requests: Mutex<VecDeque<HubRequest>>,
    /// The hub sleeps on it, with `sleep`, for a notice or a request.
    sleep: Mutex<()>,
    wake: Condvar,
    asleep: AtomicBool,
    notice_len: AtomicUsize,
    request_len: AtomicUsize,
    driver_alive: AtomicBool,
    hub_alive: AtomicBool,
    notice_capacity: usize,
    request_capacity: usize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<O> Shared<O> {
    /// Wakes the hub if it sleeps.
    fn wake_hub(&self) {
        if self.asleep.load(Ordering::SeqCst) {
            let _g = lock(&self.sleep);
            self.wake.notify_one();
        }
    }
}

/// The driver's end of the inbox: a [`HubSink`] that waits while the
/// notice queue is full and fails with [`HubGone`] once the hub is gone.
pub struct NoticeSink<O> {
    shared: Arc<Shared<O>>,
    waits: u64,
}

/// An edge's end of the inbox: requests, refused at once when the request
/// queue is full or the hub is gone.
pub struct RequestSender<O> {
    shared: Arc<Shared<O>>,
}

impl<O> Clone for RequestSender<O> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

/// The hub's end of the inbox.
pub struct Inbox<O> {
    shared: Arc<Shared<O>>,
    /// Requests the hub may still serve before a pending notice (review
    /// R1): [`REQUESTS_PER_NOTICE`] after each notice.
    budget: std::cell::Cell<usize>,
    /// Notices taken since the last request served: the request floor
    /// ([`NOTICES_PER_FLOOR_REQUEST`]).
    since_request: std::cell::Cell<usize>,
}

/// What the hub's end returns.
#[derive(Debug)]
pub enum Next<O> {
    /// A request, served between two notices.
    Request(HubRequest),
    /// A notice.
    Notice(HubNotice<O>),
    /// The driver's end is gone and every notice is read.
    DriverGone,
}

/// Why a request was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestRefused {
    /// The request queue is full: refuse to the client (REST: HTTP 503;
    /// WS: `error` `IngressFull:hub`, then close).
    Full,
    /// The hub is gone.
    HubGone,
}

/// Requests served between two notices while a notice is pending.
pub const REQUESTS_PER_NOTICE: usize = 1;

/// The request floor: after this many notices with no request served, the
/// hub serves one queued request even while the notice queue is full, so a
/// driver that keeps the queue full cannot starve the edges either. The
/// cost to the driver: while it waits on a full queue, one request's service
/// time per this many notices, at most 1 in `NOTICES_PER_FLOOR_REQUEST + 1`
/// of the hub's turns; a request is a lookup in the replica or the feed
/// views, never a write the driver waits on, and nothing from it reaches a
/// hash.
pub const NOTICES_PER_FLOOR_REQUEST: usize = 64;

/// The default request capacity.
pub const REQUEST_CAPACITY: usize = 256;

/// One inbox: `notice_capacity` driver notices and `request_capacity` edge
/// requests, each bounded on its own.
///
/// # Panics
///
/// If a capacity is zero.
#[must_use]
pub fn inbox<O>(
    notice_capacity: usize,
    request_capacity: usize,
) -> (NoticeSink<O>, RequestSender<O>, Inbox<O>) {
    assert!(
        notice_capacity > 0 && request_capacity > 0,
        "a queue holds at least one item"
    );
    let shared = Arc::new(Shared {
        notices: Mutex::new(VecDeque::new()),
        room: Condvar::new(),
        requests: Mutex::new(VecDeque::new()),
        sleep: Mutex::new(()),
        wake: Condvar::new(),
        asleep: AtomicBool::new(false),
        notice_len: AtomicUsize::new(0),
        request_len: AtomicUsize::new(0),
        driver_alive: AtomicBool::new(true),
        hub_alive: AtomicBool::new(true),
        notice_capacity,
        request_capacity,
    });
    (
        NoticeSink {
            shared: Arc::clone(&shared),
            waits: 0,
        },
        RequestSender {
            shared: Arc::clone(&shared),
        },
        Inbox {
            shared,
            budget: std::cell::Cell::new(0),
            since_request: std::cell::Cell::new(0),
        },
    )
}

impl<O> NoticeSink<O> {
    /// Notices that found the queue full and waited (lag).
    #[must_use]
    pub const fn waits(&self) -> u64 {
        self.waits
    }

    fn send(&mut self, notice: HubNotice<O>) -> Result<(), HubGone> {
        let shared = &self.shared;
        let mut q = lock(&shared.notices);
        let mut waited = false;
        while shared.hub_alive.load(Ordering::SeqCst) && q.len() >= shared.notice_capacity {
            waited = true;
            q = shared.room.wait(q).unwrap_or_else(PoisonError::into_inner);
        }
        if !shared.hub_alive.load(Ordering::SeqCst) {
            return Err(HubGone);
        }
        q.push_back(notice);
        shared.notice_len.store(q.len(), Ordering::SeqCst);
        drop(q);
        shared.wake_hub();
        if waited {
            self.waits += 1;
        }
        Ok(())
    }
}

impl<O> Drop for NoticeSink<O> {
    fn drop(&mut self) {
        self.shared.driver_alive.store(false, Ordering::SeqCst);
        let _g = lock(&self.shared.sleep);
        self.shared.wake.notify_all();
    }
}

impl<O: Clone> HubSink<O> for NoticeSink<O> {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        self.send(HubNotice::Dispatched { trace, seq })
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[O]) -> Result<(), HubGone> {
        self.send(HubNotice::Committed {
            seq,
            t,
            outputs: outputs.to_vec(),
        })
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.send(HubNotice::Release { feed, seq, t })
    }
    fn status(&mut self, status: &DriverStatus) -> Result<(), HubGone> {
        self.send(HubNotice::Status(*status))
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        self.send(HubNotice::Sealed { results: *results })
    }
}

impl<O> RequestSender<O> {
    /// Queues a request.
    ///
    /// # Errors
    ///
    /// [`RequestRefused`]; the request is dropped.
    pub fn try_send(&self, request: HubRequest) -> Result<(), RequestRefused> {
        let shared = &self.shared;
        if !shared.hub_alive.load(Ordering::SeqCst) {
            return Err(RequestRefused::HubGone);
        }
        let mut q = lock(&shared.requests);
        if q.len() >= shared.request_capacity {
            return Err(RequestRefused::Full);
        }
        q.push_back(request);
        shared.request_len.store(q.len(), Ordering::SeqCst);
        drop(q);
        shared.wake_hub();
        Ok(())
    }
}

impl<O> Inbox<O> {
    fn pop_request(&self) -> Option<HubRequest> {
        let mut q = lock(&self.shared.requests);
        let r = q.pop_front();
        self.shared.request_len.store(q.len(), Ordering::SeqCst);
        r
    }

    fn pop_notice(&self) -> Option<HubNotice<O>> {
        let mut q = lock(&self.shared.notices);
        let n = q.pop_front();
        self.shared.notice_len.store(q.len(), Ordering::SeqCst);
        drop(q);
        if n.is_some() {
            self.shared.room.notify_one();
        }
        n
    }

    /// The next item; waits for one. While a notice is pending the hub
    /// serves at most [`REQUESTS_PER_NOTICE`] requests before taking it,
    /// and none while the notice queue is full, that is while the driver
    /// waits (review R1): edges sending without pause cannot starve it.
    /// The floor bounds the other side: after [`NOTICES_PER_FLOOR_REQUEST`]
    /// notices with no request served, one request is served even then.
    /// With no notice pending, requests are served as they come.
    #[must_use]
    pub fn next(&self) -> Next<O> {
        let shared = &self.shared;
        loop {
            let notices = shared.notice_len.load(Ordering::SeqCst);
            let requests = shared.request_len.load(Ordering::SeqCst);
            let driver_waits = notices >= shared.notice_capacity;
            let floor = self.since_request.get() >= NOTICES_PER_FLOOR_REQUEST;
            if requests > 0
                && (floor || (!driver_waits && (self.budget.get() > 0 || notices == 0)))
                && let Some(r) = self.pop_request()
            {
                self.budget.set(self.budget.get().saturating_sub(1));
                self.since_request.set(0);
                return Next::Request(r);
            }
            if notices > 0
                && let Some(n) = self.pop_notice()
            {
                self.budget.set(REQUESTS_PER_NOTICE);
                self.since_request
                    .set(self.since_request.get().saturating_add(1));
                return Next::Notice(n);
            }
            if requests > 0 {
                continue;
            }
            // Nothing queued: sleep until a producer wakes the hub.
            let g = lock(&shared.sleep);
            shared.asleep.store(true, Ordering::SeqCst);
            let empty = shared.notice_len.load(Ordering::SeqCst) == 0
                && shared.request_len.load(Ordering::SeqCst) == 0;
            if empty && !shared.driver_alive.load(Ordering::SeqCst) {
                shared.asleep.store(false, Ordering::SeqCst);
                return Next::DriverGone;
            }
            if empty {
                let _g = shared.wake.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
            shared.asleep.store(false, Ordering::SeqCst);
        }
    }
}

impl<O> Drop for Inbox<O> {
    fn drop(&mut self) {
        // The hub is gone (its thread ended or panicked): the driver's next
        // notice fails, and requests are refused.
        self.shared.hub_alive.store(false, Ordering::SeqCst);
        lock(&self.shared.requests).clear();
        let _q = lock(&self.shared.notices);
        self.shared.room.notify_all();
    }
}

/// Runs `hub` on its own thread over `inbox` until the run is sealed, the
/// driver's end is gone, or the replica faults (review R3: a seq out of
/// order means the hub missed a notice), and returns it. When the thread
/// ends early or panics, the inbox is dropped with it and the driver's next
/// notice fails: the run ends with `HubGone`.
#[must_use]
pub fn spawn<O>(inbox: Inbox<O>, mut hub: Hub) -> JoinHandle<Hub>
where
    O: VenueOutputs + Send + 'static,
{
    std::thread::spawn(move || {
        loop {
            match inbox.next() {
                Next::Request(r) => hub.on_request(r),
                Next::Notice(notice) => {
                    hub.on_notice(&notice);
                    if matches!(notice, HubNotice::Sealed { .. }) || hub.fault().is_some() {
                        break;
                    }
                }
                Next::DriverGone => {
                    hub.on_driver_gone();
                    break;
                }
            }
        }
        hub
    })
}

/// A hub sink that runs the hub on the driver's own thread, at once: for
/// scripted, single-thread runs and tests, where the order of edge actions
/// and notices must be fixed.
#[derive(Debug)]
pub struct InlineHub {
    hub: Hub,
}

impl InlineHub {
    /// The inline hub of `registry`.
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            hub: Hub::new(registry),
        }
    }

    /// The inline hub of `hub`.
    #[must_use]
    pub const fn of(hub: Hub) -> Self {
        Self { hub }
    }

    /// The hub.
    #[must_use]
    pub const fn hub(&self) -> &Hub {
        &self.hub
    }

    /// The hub, to subscribe between two notices.
    pub fn hub_mut(&mut self) -> &mut Hub {
        &mut self.hub
    }
}

impl<O: VenueOutputs + Clone> HubSink<O> for InlineHub {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        self.hub
            .on_notice::<O>(&HubNotice::Dispatched { trace, seq });
        Ok(())
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[O]) -> Result<(), HubGone> {
        self.hub.on_notice(&HubNotice::Committed {
            seq,
            t,
            outputs: outputs.to_vec(),
        });
        Ok(())
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.hub
            .on_notice::<O>(&HubNotice::Release { feed, seq, t });
        Ok(())
    }
    fn status(&mut self, status: &DriverStatus) -> Result<(), HubGone> {
        self.hub.on_notice::<O>(&HubNotice::Status(*status));
        Ok(())
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        self.hub
            .on_notice::<O>(&HubNotice::Sealed { results: *results });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_core::venue::AccountOpen;
    use xynthex_driver::external::FeedSet;
    use xynthex_driver::feed::{Conflation, LatencyModel};
    use xynthex_driver::scheduler::IngressLimits;
    use xynthex_types::{BaseQ, CashQ, FeedId, SimDuration};

    use crate::auth::Credentials;
    use crate::feeds::{COLLATERAL_HELD, TRADES_KEPT};
    use crate::outbound::{ConnectionKind, OutboundState};
    use crate::registry::ExternalAccount;

    const GUEST: AccountId = AccountId(42);

    fn view(equity: i128) -> VenueOutput {
        VenueOutput::Collateral(CollateralView {
            account: GUEST,
            cash_usdc: equity,
            xyz: 0,
            equity,
            collateral: equity,
            im: 0,
            mm: 0,
            state: AccountState::Healthy,
            debt: 0,
        })
    }

    fn committed(seq: u64, outputs: Vec<VenueOutput>) -> HubNotice<VenueOutput> {
        HubNotice::Committed {
            seq,
            t: SimTime(seq),
            outputs,
        }
    }

    const fn release(seq: u64) -> HubNotice<VenueOutput> {
        HubNotice::Release {
            feed: 1,
            seq,
            t: SimTime(seq),
        }
    }

    /// QA batch 2, bug B: an account opened during the run (a guest or a
    /// sign up through `admin/account/open`, ADR 0019) is not in the
    /// declared accounts `with_feeds` took. From its `AccountOpened` on,
    /// its collateral views are held and released, so its account
    /// snapshot carries the last one and its views queue the next ones.
    #[test]
    fn an_account_opened_during_the_run_gets_collateral_views() {
        let (_ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), SimTime(0), (), []);
        let feed = ExternalFeedSpec {
            id: 1,
            set: FeedSet::Listed,
            latency: LatencyModel::Fixed(SimDuration(0)),
            conflation: Conflation::EveryDelta,
        };
        let mut hub = Hub::new(Arc::clone(&registry))
            .with_feeds(&[feed], [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("feeds");
        // What the admin route does before it pushes the open.
        assert!(registry.register_account(ExternalAccount {
            account: GUEST,
            cash: CashQ(5),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 2,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }));
        // A view before the open is no view of a known account.
        hub.on_notice(&committed(1, vec![view(1)]));
        hub.on_notice(&release(1));
        assert!(!hub.held().has_feed(GUEST));
        hub.on_notice(&committed(
            2,
            vec![
                VenueOutput::AccountOpened(AccountOpen {
                    account: GUEST,
                    max_sessions: 2,
                    cash: 5,
                    base: 0,
                }),
                view(5),
            ],
        ));
        hub.on_notice(&release(2));
        assert!(hub.held().has_feed(GUEST));
        let proof = Credentials::new([(GUEST, b"guest".to_vec())])
            .expect("credentials")
            .authenticate(GUEST, b"guest")
            .expect("proof")
            .view_proof();
        let records = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        let views = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        let (tx, rx) = sync_channel(1);
        hub.on_request(HubRequest::AccountSnapshot {
            proof,
            queue: records,
            views: Some(views.clone()),
            reply: tx,
        });
        let snap = rx.try_recv().expect("answered").expect("a snapshot");
        let collateral = snap.collateral.expect("the last released view");
        assert_eq!((collateral.seq, collateral.view.equity), (2, 5));
        assert_eq!(views.state(), OutboundState::Open, "subscribed to views");
        // The next view reaches the account view connection.
        hub.on_notice(&committed(3, vec![view(7)]));
        hub.on_notice(&release(3));
        let live: Vec<i128> = views.drain().iter().map(|h| h.view.equity).collect();
        assert_eq!(live, [7]);
        // A second account's client asks before its open is committed (QA
        // N68): no collateral yet, and its first view reaches it.
        assert!(registry.register_account(ExternalAccount {
            account: AccountId(44),
            cash: CashQ(5),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 2,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }));
        let early = Credentials::new([(AccountId(44), b"early".to_vec())])
            .expect("credentials")
            .authenticate(AccountId(44), b"early")
            .expect("proof")
            .view_proof();
        let views = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        let (tx, rx) = sync_channel(1);
        hub.on_request(HubRequest::AccountSnapshot {
            proof: early,
            queue: Outbound::new(ConnectionKind::Subscriber, 8, || {}),
            views: Some(views.clone()),
            reply: tx,
        });
        let snap = rx.try_recv().expect("answered").expect("a snapshot");
        assert!(snap.collateral.is_none());
        let mut first = view(9);
        if let VenueOutput::Collateral(c) = &mut first {
            c.account = AccountId(44);
        }
        hub.on_notice(&committed(
            4,
            vec![
                VenueOutput::AccountOpened(AccountOpen {
                    account: AccountId(44),
                    max_sessions: 2,
                    cash: 5,
                    base: 0,
                }),
                first,
            ],
        ));
        hub.on_notice(&release(4));
        let live: Vec<i128> = views.drain().iter().map(|h| h.view.equity).collect();
        assert_eq!(live, [9]);
        // A second open of the same account changes nothing.
        let mut held = HeldViews::new([(GUEST, 1)], 4);
        assert!(!held.add_account(GUEST, 2));
        held.seal();
        assert!(!held.add_account(AccountId(43), 1), "after the seal");
    }

    /// QA P10: positions and the equity curve asked before the open is
    /// committed: no view yet, not an account that cannot trade.
    #[test]
    fn a_registered_account_has_its_paths_before_its_open_is_committed() {
        let (_ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), SimTime(0), (), []);
        let feed = ExternalFeedSpec {
            id: 1,
            set: FeedSet::Listed,
            latency: LatencyModel::Fixed(SimDuration(0)),
            conflation: Conflation::EveryDelta,
        };
        let ask = |positions: bool| {
            let mut hub = Hub::new(Arc::clone(&registry))
                .with_feeds(
                    std::slice::from_ref(&feed),
                    [],
                    TRADES_KEPT,
                    COLLATERAL_HELD,
                )
                .expect("feeds");
            if positions {
                let (tx, rx) = sync_channel(1);
                hub.on_request(HubRequest::Positions {
                    account: GUEST,
                    reply: tx,
                });
                rx.try_recv().expect("answered").map(|s| s.view.is_none())
            } else {
                let (tx, rx) = sync_channel(1);
                hub.on_request(HubRequest::Equity {
                    account: GUEST,
                    reply: tx,
                });
                rx.try_recv().expect("answered").map(|e| e.is_empty())
            }
        };
        assert_eq!((ask(true), ask(false)), (None, None), "not registered");
        assert!(registry.register_account(ExternalAccount {
            account: GUEST,
            cash: CashQ(5),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 2,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }));
        assert_eq!((ask(true), ask(false)), (Some(true), Some(true)));
    }
}
