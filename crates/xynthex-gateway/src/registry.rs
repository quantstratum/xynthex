//! The session registry (gateway.md 4.1, 5.2, 5.5, 8.1; XM4-09).
//!
//! - **Accounts from the manifest.** Each external account's inbound
//!   latency, `max_sessions` and `cancel_on_disconnect` come from the run's
//!   declared external accounts (gateway.md 7.1), never from an edge: the
//!   handles it makes carry that latency.
//! - **The trace counter.** One per run, here, so two edges cannot collide
//!   and a pending open is routed to exactly one connection.
//! - **Session accounting (I18).** An account counts its open, closing and
//!   pending sessions, from the pending open until the hub has seen its
//!   `SessionClosed` or `SessionOpenRejected`. A logon at `max_sessions` is
//!   refused here, untaped, so a reconnect's class 0 open cannot overtake
//!   the same account's class 3 close.
//! - **The in-flight count** of a session is released from the hub's
//!   `Dispatched` notice for each of its commands.
//! - **The REST slot (ADR 0022).** A session opened with
//!   [`LogonKind::Rest`] is counted apart from the interactive ones (WS,
//!   FIX, SBE), on its own counter: at most one per account. With
//!   [`Registry::set_rest_slot`] on, `serve` declares every external
//!   account to the core with its interactive sessions plus one, so an
//!   account with `max_sessions >= 2` gives its interactive logons
//!   `max_sessions - 1` ([`Registry::interactive_sessions`]) and its REST
//!   session the last one: neither kind ever takes the other's slot. With
//!   one slot (an account declared without the REST one), or with the
//!   setting off, the two kinds share the account's `max_sessions`. The
//!   core still counts every session against `max_sessions`.
//! - **Dead pending open (I12).** If the logon that pushed an open is gone
//!   when its `SessionOpened` arrives, the registry pushes `SessionClose {
//!   Disconnect }` for the new session at once.
//! - **Takeover (gateway.md 5.2 step 2a).** A logon over the limit that
//!   asks for it ([`Registry::logon_takeover`]) closes the oldest open
//!   interactive sessions of its own account, as a `Logout` of theirs
//!   (their cancel on disconnect applies), and waits here, its slot
//!   reserved for no one else, until the hub has seen their
//!   `SessionClosed`: only then is its `SessionOpen` pushed. The core sees
//!   a close followed by an open, as if the other client had logged out
//!   and this one logged on.
//!
//! The hub calls [`Registry::on_notice`] with every notice, in order.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use xynthex_core::ledger::PositionSide;
use xynthex_core::orders::OrderCommand;
use xynthex_core::sessions::{CloseReason, OpenReject};
use xynthex_core::triggers::TriggerCommand;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{
    HubNotice, Ingress, IngressDiag, IngressHandles, IngressLimits, PushError, SessionHandle,
    Trace, TraceCounter,
};
use xynthex_types::{AccountId, SessionId, SimDuration, SimTime};

use crate::auth::Authenticated;
use crate::hub::VenueOutputs;
use crate::outbound::{ConnectionKind, OUTBOUND_CAPACITY, Outbound};
use crate::reports::{
    AccountStore, REPORT_RETENTION, Record, Request, SessionCommand, SessionDirectory,
};
use xynthex_driver::session::IngressSession;

/// A declared external account: the manifest's own declaration (gateway.md
/// 7.1), so a session's latency cannot differ from it.
pub use xynthex_core::sessions::ExternalAccount;

/// The inbound latency of `account`'s sessions' class 3 items.
const fn latency_of(account: &ExternalAccount) -> SimDuration {
    SimDuration(account.inbound_latency_ns)
}

/// Why the registry refused a logon before anything reached ingress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogonRefused {
    /// The account already has `max_sessions` open, closing or pending
    /// sessions (gateway.md 5.2 step 2): the client retries.
    SessionLimit,
    /// The ingress queue refused the open (gateway.md 8.1).
    IngressFull,
    /// The run has ended.
    Closed,
}

/// The kind of order session a logon opens (ADR "REST order entry").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogonKind {
    /// A client's own session over a connection: WS, FIX or SBE.
    #[default]
    Interactive,
    /// The REST edge's session of the account: at most one per account,
    /// kept apart from the interactive slots when the REST slot is on.
    Rest,
}

/// A takeover logon waiting for the sessions it closed (gateway.md 5.2 step
/// 2a): its open is pushed once the account has a slot for it again.
struct Takeover {
    account: AccountId,
    limit: u32,
    latency: SimDuration,
    cancel_on_disconnect: bool,
    answer: Sender<LogonOutcome>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// The logon is still waited for: dropped with its [`PendingLogon`].
    alive: std::sync::Weak<()>,
}

impl std::fmt::Debug for Takeover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Takeover")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

/// What became of a pushed open.
#[derive(Debug)]
pub enum LogonOutcome {
    /// The core opened the session: the edge completes the logon.
    Opened(GatewaySession),
    /// The core refused the open (taped).
    Rejected(OpenReject),
    /// The run ended before the open was dispatched.
    RunEnded,
}

/// A logon whose open is pushed and not yet answered. Dropping it before
/// the answer makes the open a dead pending open (gateway.md 5.2 step 8).
#[derive(Debug)]
pub struct PendingLogon {
    trace: Trace,
    answer: Receiver<LogonOutcome>,
    /// Held while the logon is waited for: a takeover whose logon is gone
    /// pushes no open.
    _alive: Arc<()>,
}

impl PendingLogon {
    /// The open's trace; 0 (traces start at 1) for a takeover logon whose
    /// open waits for the sessions it closed (gateway.md 5.2 step 2a).
    #[must_use]
    pub const fn trace(&self) -> Trace {
        self.trace
    }

    /// The answer, if the hub has delivered it.
    #[must_use]
    pub fn try_answer(&self) -> Option<LogonOutcome> {
        match self.answer.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(LogonOutcome::RunEnded),
        }
    }

    /// Waits for the answer.
    #[must_use]
    pub fn wait(self) -> LogonOutcome {
        self.answer.recv().unwrap_or(LogonOutcome::RunEnded)
    }

    /// Waits at most `timeout` for the answer (an edge's open wait, gateway.md
    /// 12.3). On expiry the pending logon comes back; dropping it makes the
    /// open a dead pending open, which its session's guard closes if the
    /// core opens it (I12).
    ///
    /// # Errors
    ///
    /// The pending logon, when `timeout` passed with no answer.
    pub fn wait_timeout(self, timeout: std::time::Duration) -> Result<LogonOutcome, Self> {
        match self.answer.recv_timeout(timeout) {
            Ok(outcome) => Ok(outcome),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(LogonOutcome::RunEnded),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(self),
        }
    }
}

/// The one owner of an open session's close (I12): when the last clone of
/// a [`GatewaySession`] goes, a session that never pushed its close pushes
/// `SessionClose { Disconnect }` here, with `try_close` and the registry's
/// deferred list when the queue is full. A dead pending open, an answer
/// never read and a session an edge lost are this one path; the ingress
/// handle refuses a second close, so there is exactly one close.
#[derive(Debug)]
struct SessionGuard {
    /// A close was asked for (by the edge, or by this guard): the one
    /// close of the session.
    requested: std::sync::atomic::AtomicBool,
    /// Its close was a takeover's (gateway.md 5.2 step 2a).
    taken_over: std::sync::atomic::AtomicBool,
    session: SessionId,
    account: AccountId,
    handle: SessionHandle<IngressSession>,
    /// Its live report queue (S6, S7).
    queue: ReportQueue,
    registry: Arc<Registry>,
}

impl SessionGuard {
    /// Takes the session's one close; false when it was taken already.
    ///
    /// A session whose close is taken is no longer live for routing (S6
    /// item 3, coordinator decision): its queue leaves the live
    /// set at once, so its later outputs, the cancel on disconnect `Done`s
    /// included, go to the account's other live sessions; it still hears
    /// its own `SessionClosed` (the FIX edge answers a Logout from it, the
    /// WS edge sends its close frame). This covers the edge's
    /// `SlowConsumer` close too. Never called with the registry lock held.
    fn take_close(&self) -> bool {
        let first = !self
            .requested
            .swap(true, std::sync::atomic::Ordering::SeqCst);
        if first {
            self.registry.lock().closing.insert(self.session);
        }
        first
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if self.take_close() {
            self.registry.close_or_defer(
                self.session,
                self.handle.clone(),
                CloseReason::Disconnect,
                true,
            );
        }
    }
}

/// What a non-blocking close did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseQueued {
    /// Pushed now, with this trace.
    Pushed(Trace),
    /// The queue was full: the registry pushes it at a later notice.
    Deferred,
}

/// An open session as an edge holds it: commands, then one close. Clones
/// share the session; when the last one is dropped without a close, the
/// close is pushed for it (I12).
#[derive(Debug, Clone)]
pub struct GatewaySession {
    inner: Arc<SessionGuard>,
}

/// The context of a command an edge pushes: the dialect's reference of the
/// request (gateway.md 12.1 S7 `request_ref`), kept under the same lock as
/// the push.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestRef {
    /// The dialect's bytes, opaque here (FIX `ClOrdID` and `OrigClOrdID`,
    /// SBE's own reference).
    pub opaque: Vec<u8>,
    /// The instrument a `New` named.
    pub instrument: Option<xynthex_types::InstrumentId>,
    /// The side a `New` named.
    pub side: Option<xynthex_core::orders::Side>,
    /// The leg a `New` named (ADR 0028).
    pub leg: Option<PositionSide>,
}

impl GatewaySession {
    /// The core's id of the session.
    #[must_use]
    pub fn id(&self) -> SessionId {
        self.inner.session
    }

    /// Its account.
    #[must_use]
    pub fn account(&self) -> AccountId {
        self.inner.account
    }

    /// The session was closed by another logon of its account that took it
    /// over (gateway.md 5.2 step 2a): its `SessionClosed` says `Logout`, and
    /// the edge tells its client the close was a takeover.
    #[must_use]
    pub fn taken_over(&self) -> bool {
        self.inner
            .taken_over
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// A takeover's close of this session: its one close, `Logout`, pushed
    /// now or deferred as [`Self::try_close`]. False when its close was
    /// taken already (it is closing anyway).
    fn take_over(&self) -> bool {
        if !self.inner.take_close() {
            return false;
        }
        self.inner
            .taken_over
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let record = IngressSession::Close(CloseReason::Logout);
        if matches!(self.inner.handle.try_close(record), Err(PushError::Full)) {
            self.inner.registry.lock().deferred_closes.push((
                self.inner.session,
                self.inner.handle.clone(),
                CloseReason::Logout,
                false,
            ));
        }
        true
    }

    /// The session's commands in flight: pushed, and not yet answered,
    /// that is until the hub has routed the response to their input to this
    /// session, or the run has sealed. An edge that drains before a close
    /// (S6, the Logout property) waits for 0, so every ack reaches the
    /// session before its close is taken.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.inner.handle.in_flight()
    }

    /// The session's commands that were pushed and never dispatched, with
    /// their trace, themselves and their request reference, in push order. After the run has
    /// ended (`Registry::is_ended`) none of them will be: the edge answers
    /// each with `RunEnded` (13.6). Before, they are the commands waiting
    /// for dispatch.
    #[must_use]
    pub fn pending_commands(&self) -> Vec<(Trace, SessionCommand, RequestRef)> {
        let session = self.inner.session;
        self.inner
            .registry
            .lock()
            .requests
            .iter()
            .filter(|(_, (s, ..))| *s == session)
            .map(|(trace, (_, c, r))| (*trace, *c, r.clone()))
            .collect()
    }

    /// The session's live report queue (S6, S7): the hub pushes, the
    /// connection task reads.
    #[must_use]
    pub fn reports(&self) -> &ReportQueue {
        &self.inner.queue
    }

    /// The account's report store, for recovery (S7).
    #[must_use]
    pub fn store(&self) -> Option<Arc<AccountStore>> {
        self.inner
            .registry
            .lock()
            .stores
            .get(&self.inner.account)
            .cloned()
    }

    /// Pushes an order command with its request context. Its in-flight
    /// allowance is released when the hub sees it dispatched; the context
    /// is stored under the same lock as the push, so the hub never sees the
    /// dispatch of a command whose context is not there.
    ///
    /// # Errors
    ///
    /// [`PushError`] as [`SessionHandle::command`].
    pub fn command(&self, command: OrderCommand, context: RequestRef) -> Result<Trace, PushError> {
        let registry = &self.inner.registry;
        let mut state = registry.lock();
        let trace = self
            .inner
            .handle
            .command(IngressSession::Command(command))?;
        state.commands.insert(trace, self.inner.handle.clone());
        state.requests.insert(
            trace,
            (self.inner.session, SessionCommand::Order(command), context),
        );
        Ok(trace)
    }

    /// Pushes a trigger command with its request context, as
    /// [`Self::command`] an order command (XM8-15b).
    ///
    /// # Errors
    ///
    /// [`PushError`] as [`SessionHandle::command`].
    pub fn trigger(
        &self,
        command: TriggerCommand,
        context: RequestRef,
    ) -> Result<Trace, PushError> {
        let registry = &self.inner.registry;
        let mut state = registry.lock();
        let trace = self
            .inner
            .handle
            .command(IngressSession::Trigger(command))?;
        state.commands.insert(trace, self.inner.handle.clone());
        state.requests.insert(
            trace,
            (
                self.inner.session,
                SessionCommand::Trigger(command),
                context,
            ),
        );
        Ok(trace)
    }

    /// Pushes a change of the account's position mode with its request
    /// context (ADR 0028), as [`Self::command`] an order command: it is a
    /// taped input, so a replay sets the mode at the same one.
    ///
    /// # Errors
    ///
    /// [`PushError`] as [`SessionHandle::command`].
    pub fn position_mode(&self, hedge: bool, context: RequestRef) -> Result<Trace, PushError> {
        let registry = &self.inner.registry;
        let mut state = registry.lock();
        let trace = self
            .inner
            .handle
            .command(IngressSession::PositionMode { hedge })?;
        state.commands.insert(trace, self.inner.handle.clone());
        state.requests.insert(
            trace,
            (
                self.inner.session,
                SessionCommand::PositionMode { hedge },
                context,
            ),
        );
        Ok(trace)
    }

    /// Pushes the session's close (it may use the reserve and retries while
    /// that is full). The account's slot is freed when the hub sees the
    /// `SessionClosed`.
    ///
    /// # Errors
    ///
    /// [`PushError::Producer`] for a second close, [`PushError::Closed`].
    pub fn close(&self, reason: CloseReason) -> Result<Trace, PushError> {
        if !self.inner.take_close() {
            return Err(PushError::Producer);
        }
        self.inner.handle.close(IngressSession::Close(reason))
    }

    /// The session's close, never blocking (for an async edge): pushed now
    /// if the queue has room, else left to the registry, which pushes it at
    /// a later notice, as it does for a guard's close. Exactly one close in
    /// every interleaving with [`Self::close`] and the guard.
    ///
    /// # Errors
    ///
    /// [`PushError::Producer`] when the session's close was already taken,
    /// [`PushError::Closed`] when the run has ended.
    pub fn try_close(&self, reason: CloseReason) -> Result<CloseQueued, PushError> {
        if !self.inner.take_close() {
            return Err(PushError::Producer);
        }
        let record = IngressSession::Close(reason);
        match self.inner.handle.try_close(record) {
            Ok(trace) => Ok(CloseQueued::Pushed(trace)),
            Err(PushError::Full) => {
                self.inner.registry.lock().deferred_closes.push((
                    self.inner.session,
                    self.inner.handle.clone(),
                    reason,
                    false,
                ));
                Ok(CloseQueued::Deferred)
            }
            Err(e) => Err(e),
        }
    }
}

/// A pushed open waiting for its answer.
struct Pending {
    account: AccountId,
    answer: Sender<LogonOutcome>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

/// A session's live report queue.
pub type ReportQueue = Outbound<Arc<Record>>;

#[derive(Debug, Default)]
struct State {
    /// Declared and dynamically registered external accounts.
    accounts: BTreeMap<AccountId, ExternalAccount>,
    /// Per-account report stores.
    stores: BTreeMap<AccountId, Arc<AccountStore>>,
    /// Open, closing and pending sessions per account (I18).
    counts: BTreeMap<AccountId, u32>,
    /// Opens pushed and not answered, by trace.
    pending: BTreeMap<Trace, Pending>,
    /// Pending opens dispatched, by their input's `seq`, until its
    /// `Committed` notice.
    dispatched_opens: BTreeMap<u64, Trace>,
    /// Commands pushed and not yet dispatched, with their session's
    /// handle (the in-flight release).
    commands: BTreeMap<Trace, SessionHandle<IngressSession>>,
    /// Open, closing and pending REST sessions per account (part of
    /// `counts`).
    rest_counts: BTreeMap<AccountId, u32>,
    /// Pending opens of REST logons, by trace.
    rest_pending: std::collections::BTreeSet<Trace>,
    /// REST sessions the core opened and has not closed.
    rest_sessions: std::collections::BTreeSet<SessionId>,
    /// Sessions the core opened and has not closed, with their account and
    /// live report queue.
    sessions: BTreeMap<SessionId, (AccountId, Option<ReportQueue>)>,
    /// The edges' hold on the open sessions, for a takeover's close.
    guards: BTreeMap<SessionId, std::sync::Weak<SessionGuard>>,
    /// Takeover logons waiting for the sessions they closed, in arrival
    /// order; each one's slot is reserved for it.
    takeovers: Vec<Takeover>,
    /// Every session's account, closed ones included (S6).
    accounts_of: BTreeMap<SessionId, AccountId>,
    /// Sessions whose close is taken and not yet `SessionClosed`: not live
    /// for routing (S6 item 3).
    closing: std::collections::BTreeSet<SessionId>,
    /// Session commands not yet dispatched, with their context (S7).
    requests: BTreeMap<Trace, (SessionId, SessionCommand, RequestRef)>,
    /// Commands dispatched as input `seq` whose outputs are not routed yet:
    /// their in-flight allowance is held until the hub has routed the
    /// input's records, the response to the requester included (S6 close
    /// drain), and released at that input's `Committed`.
    awaiting: BTreeMap<u64, SessionHandle<IngressSession>>,
    /// Sessions closed by their guard: dead pending opens, unread answers,
    /// sessions an edge dropped (I12).
    dead_closed: u64,
    /// Guard closes the full queue refused: retried at every notice. Never
    /// waited for, since the hub may run on the driver's own thread
    /// ([`crate::hub::InlineHub`]).
    /// With the close's reason, and whether it is a guard's (counted in
    /// `dead_closed`).
    deferred_closes: Vec<(SessionId, SessionHandle<IngressSession>, CloseReason, bool)>,
    sealed: bool,
}

/// The session registry of one run. Shared by the edges and the hub.
#[derive(Debug)]
pub struct Registry {
    handles: IngressHandles<IngressSession>,
    report_retention: usize,
    outbound_capacity: usize,
    /// The run's trace counter, which the ingress queue draws from.
    traces: Arc<TraceCounter>,
    /// The REST slot is kept apart from the interactive ones.
    rest_slot: std::sync::atomic::AtomicBool,
    state: Mutex<State>,
}

impl Registry {
    /// The report store of the account `proof` authenticated, if it is a
    /// declared external account: for an account view connection, which
    /// has no session (13.8.4; the proof); live records
    /// come through `HubRequest::AccountRecords`.
    #[must_use]
    pub fn store(&self, proof: &crate::auth::AccountProof) -> Option<Arc<AccountStore>> {
        self.lock().stores.get(&proof.account()).cloned()
    }

    /// Registers a dynamically opened external account (ADR 0019) in the live
    /// registry together with its report store. Returns `true` if newly added
    /// and `false` if already present.
    pub fn register_account(&self, account: ExternalAccount) -> bool {
        let mut s = self.lock();
        if s.accounts.contains_key(&account.account) {
            return false;
        }
        let id = account.account;
        s.accounts.insert(id, account);
        s.stores
            .insert(id, Arc::new(AccountStore::new(self.report_retention)));
        true
    }

    /// The run's ingress queue and its registry: the queue takes its traces
    /// from the registry's counter, and leaves each command's in-flight
    /// allowance to the registry, which releases it from the hub's
    /// `Dispatched` notice. `accounts` are the manifest's external accounts.
    #[must_use]
    pub fn with_ingress<G: IngressDiag>(
        limits: IngressLimits,
        start: SimTime,
        diag: G,
        accounts: impl IntoIterator<Item = ExternalAccount>,
    ) -> (Ingress<IngressSession, G>, Arc<Self>) {
        let traces = Arc::new(TraceCounter::new());
        let ingress = Ingress::with_traces(limits, start, diag, Arc::clone(&traces), false);
        let accounts: BTreeMap<AccountId, ExternalAccount> =
            accounts.into_iter().map(|a| (a.account, a)).collect();
        let stores = accounts
            .keys()
            .map(|a| (*a, Arc::new(AccountStore::new(REPORT_RETENTION))))
            .collect();
        let registry = Arc::new(Self {
            handles: ingress.handles(),
            report_retention: REPORT_RETENTION,
            outbound_capacity: OUTBOUND_CAPACITY,
            traces,
            rest_slot: std::sync::atomic::AtomicBool::new(false),
            state: Mutex::new(State {
                accounts,
                stores,
                ..State::default()
            }),
        });
        (ingress, registry)
    }

    /// The registry with `retention` records per account store and
    /// `capacity` messages per session's live queue (gateway.md 7.2). Only
    /// before the registry is shared.
    ///
    /// # Panics
    ///
    /// If the registry is already shared.
    #[must_use]
    pub fn with_limits(self: Arc<Self>, retention: usize, capacity: usize) -> Arc<Self> {
        let mut me = Arc::try_unwrap(self).unwrap_or_else(|_| panic!("configure before sharing"));
        me.report_retention = retention;
        {
            let s = me.state.get_mut().unwrap_or_else(PoisonError::into_inner);
            s.stores = s
                .accounts
                .keys()
                .map(|a| (*a, Arc::new(AccountStore::new(retention))))
                .collect();
        }
        me.outbound_capacity = capacity.max(1);
        Arc::new(me)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The declared account, if any.
    #[must_use]
    pub fn account(&self, account: AccountId) -> Option<ExternalAccount> {
        self.lock().accounts.get(&account).cloned()
    }

    /// The run's trace counter (gateway.md 4.1): the registry owns it, the
    /// ingress queue draws every item's trace from it.
    #[must_use]
    pub fn traces(&self) -> &Arc<TraceCounter> {
        &self.traces
    }

    /// True once the run has ended for the gateway: the hub saw the seal,
    /// or the driver went without one. Logons are refused from then on.
    #[must_use]
    pub fn is_ended(&self) -> bool {
        self.lock().sealed
    }

    /// The account's open, closing and pending sessions.
    #[must_use]
    pub fn sessions_of(&self, account: AccountId) -> u32 {
        self.lock().counts.get(&account).copied().unwrap_or(0)
    }

    /// Sessions closed by their guard (I12): a dead pending open, an answer
    /// never read, a session an edge dropped without closing.
    #[must_use]
    pub fn dead_opens_closed(&self) -> u64 {
        self.lock().dead_closed
    }

    /// A guard's close: `SessionClose { Disconnect }` unless the session
    /// already pushed its close; deferred when the queue is full.
    fn close_or_defer(
        &self,
        session: SessionId,
        handle: SessionHandle<IngressSession>,
        reason: CloseReason,
        guard: bool,
    ) {
        let mut state = self.lock();
        match Self::push_close(&handle, reason) {
            Ok(()) => state.dead_closed += u64::from(guard),
            Err(PushError::Full) => state.deferred_closes.push((session, handle, reason, guard)),
            Err(_) => {}
        }
    }

    /// A client that proved `auth` (only [`crate::auth::Credentials`]
    /// builds one) asks to log on (gateway.md 5.2 steps 2 and 3): pushes `SessionOpen` unless the account is at its
    /// limit. `cancel_on_disconnect` overrides the account's default when
    /// the protocol lets the client ask. An account that is not declared
    /// external is pushed all the same, with a limit of one and no latency:
    /// the core refuses it, taped (`UnknownAccount` or `NotExternal`).
    ///
    /// # Errors
    ///
    /// [`LogonRefused`], untaped.
    pub fn logon(
        self: &Arc<Self>,
        auth: Authenticated,
        cancel_on_disconnect: Option<bool>,
    ) -> Result<PendingLogon, LogonRefused> {
        self.logon_with(auth, cancel_on_disconnect, || {})
    }

    /// As [`Self::logon`], with the callback that wakes the connection's
    /// task when its report queue changes (the contract of
    /// [`Outbound::new`]).
    ///
    /// # Errors
    ///
    /// As [`Self::logon`].
    pub fn logon_with(
        self: &Arc<Self>,
        auth: Authenticated,
        cancel_on_disconnect: Option<bool>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<PendingLogon, LogonRefused> {
        self.logon_kind(auth, cancel_on_disconnect, wake, LogonKind::Interactive)
    }

    /// Keeps the REST slot apart (ADR 0022): from now on an account with
    /// `max_sessions >= 2` gives its interactive logons `max_sessions - 1`
    /// slots and keeps the last one for its REST session. Off by default:
    /// every slot is for any kind. `serve` sets it before any edge starts,
    /// with every external account declared with its REST slot.
    pub fn set_rest_slot(&self, on: bool) {
        self.rest_slot
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether the REST slot is kept apart.
    #[must_use]
    pub fn rest_slot(&self) -> bool {
        self.rest_slot.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The account's REST sessions: open, closing or pending.
    #[must_use]
    pub fn rest_sessions_of(&self, account: AccountId) -> u32 {
        self.lock().rest_counts.get(&account).copied().unwrap_or(0)
    }

    /// The interactive sessions (WS, FIX, SBE) of an account with `limit`
    /// slots: all of them, less the REST one when it is kept apart.
    fn interactive_cap(&self, limit: u32) -> u32 {
        if self.rest_slot() && limit >= 2 {
            limit - 1
        } else {
            limit
        }
    }

    /// The interactive sessions (WS, FIX, SBE) `account` may have open at
    /// once: its `max_sessions`, less the REST slot when it is kept apart;
    /// 1 for an undeclared account. The FIX edge numbers its CompIDs by it.
    #[must_use]
    pub fn interactive_sessions(&self, account: AccountId) -> u32 {
        self.interactive_cap(self.account(account).map_or(1, |a| a.max_sessions))
    }

    /// Whether `kind` may take one more slot of an account with `limit`
    /// slots, `total` of them taken, `rest` of those by REST. With the REST
    /// slot apart each kind has its own counter: the interactive sessions
    /// against `limit - 1`, the REST one against 1, so a full set of
    /// interactive sessions never refuses REST and REST never refuses an
    /// interactive logon.
    fn admits(&self, kind: LogonKind, limit: u32, total: u32, rest: u32) -> bool {
        let interactive = total.saturating_sub(rest);
        let apart = self.rest_slot() && limit >= 2;
        match kind {
            LogonKind::Rest if apart => rest == 0,
            LogonKind::Interactive if apart => interactive < self.interactive_cap(limit),
            // One shared slot (or the setting off): any kind while one is
            // free, one REST session at most.
            LogonKind::Rest => rest == 0 && total < limit,
            LogonKind::Interactive => total < limit,
        }
    }

    /// As [`Self::logon_with`], for a session of `kind`.
    ///
    /// # Errors
    ///
    /// As [`Self::logon`]; `SessionLimit` also when the kind's own slots
    /// are taken.
    pub fn logon_kind(
        self: &Arc<Self>,
        auth: Authenticated,
        cancel_on_disconnect: Option<bool>,
        wake: impl Fn() + Send + Sync + 'static,
        kind: LogonKind,
    ) -> Result<PendingLogon, LogonRefused> {
        let account = auth.account();
        let declared = self.account(account);
        let limit = declared.map_or(1, |a| a.max_sessions);
        let latency = declared.as_ref().map_or(SimDuration(0), latency_of);
        let flag = cancel_on_disconnect
            .or_else(|| declared.map(|a| a.cancel_on_disconnect))
            .unwrap_or(true);
        // Under the lock, so the hub cannot see the open's `Dispatched`
        // before it is pending here.
        let mut state = self.lock();
        if state.sealed {
            return Err(LogonRefused::Closed);
        }
        let count = state.counts.get(&account).copied().unwrap_or(0);
        let rest = state.rest_counts.get(&account).copied().unwrap_or(0);
        if !self.admits(kind, limit, count, rest) {
            return Err(LogonRefused::SessionLimit);
        }
        let (tx, rx) = channel();
        let trace = self
            .push_open(&mut state, account, latency, flag, kind, tx, Arc::new(wake))
            .map_err(|(e, _)| e)?;
        Ok(PendingLogon {
            trace,
            answer: rx,
            _alive: Arc::new(()),
        })
    }

    /// Pushes an admitted logon's `SessionOpen` and counts its slot, under
    /// the lock (so the hub cannot see its `Dispatched` before it is
    /// pending). On a refusal the answer comes back.
    #[allow(clippy::too_many_arguments)] // one open's fields
    fn push_open(
        &self,
        state: &mut State,
        account: AccountId,
        latency: SimDuration,
        cancel_on_disconnect: bool,
        kind: LogonKind,
        answer: Sender<LogonOutcome>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Trace, (LogonRefused, Sender<LogonOutcome>)> {
        let open = IngressSession::Open {
            cancel_on_disconnect,
        };
        let trace = match self.handles.pending(account, latency).open(open) {
            Ok(trace) => trace,
            Err((PushError::Closed, _)) => return Err((LogonRefused::Closed, answer)),
            Err(_) => return Err((LogonRefused::IngressFull, answer)),
        };
        *state.counts.entry(account).or_insert(0) += 1;
        if kind == LogonKind::Rest {
            *state.rest_counts.entry(account).or_insert(0) += 1;
            state.rest_pending.insert(trace);
        }
        state.pending.insert(
            trace,
            Pending {
                account,
                answer,
                wake,
            },
        );
        Ok(trace)
    }

    /// As [`Self::logon_with`] (an interactive logon), taking the account's
    /// session over when it is at its limit (gateway.md 5.2 step 2a): the
    /// oldest open interactive sessions of the account `auth` proved, as
    /// many as free one slot, are closed with `Logout` (their cancel on
    /// disconnect applies; [`GatewaySession::taken_over`] says why to their
    /// edges), and this logon's open is pushed once the hub has seen their
    /// `SessionClosed`, its slot held for it meanwhile. Below the limit it is
    /// a plain logon. Only sessions of the proved account are ever closed,
    /// never a REST session; the answer comes as for any logon, within the
    /// edge's open wait.
    ///
    /// # Errors
    ///
    /// As [`Self::logon`]; `SessionLimit` also when the slots are held by
    /// sessions it cannot close (pending opens, the REST session) or when
    /// another takeover of the account is waiting.
    pub fn logon_takeover(
        self: &Arc<Self>,
        auth: Authenticated,
        cancel_on_disconnect: Option<bool>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<PendingLogon, LogonRefused> {
        let account = auth.account();
        let declared = self.account(account);
        let limit = declared.map_or(1, |a| a.max_sessions);
        let latency = declared.as_ref().map_or(SimDuration(0), latency_of);
        let flag = cancel_on_disconnect
            .or_else(|| declared.map(|a| a.cancel_on_disconnect))
            .unwrap_or(true);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (tx, rx) = channel();
        let alive = Arc::new(());
        let victims = {
            let mut state = self.lock();
            if state.sealed {
                return Err(LogonRefused::Closed);
            }
            let count = state.counts.get(&account).copied().unwrap_or(0);
            let rest = state.rest_counts.get(&account).copied().unwrap_or(0);
            if self.admits(LogonKind::Interactive, limit, count, rest) {
                let trace = self
                    .push_open(
                        &mut state,
                        account,
                        latency,
                        flag,
                        LogonKind::Interactive,
                        tx,
                        wake,
                    )
                    .map_err(|(e, _)| e)?;
                return Ok(PendingLogon {
                    trace,
                    answer: rx,
                    _alive: alive,
                });
            }
            if state.takeovers.iter().any(|t| t.account == account) {
                return Err(LogonRefused::SessionLimit);
            }
            // The slots to free: the interactive ones over the cap, or any
            // over the limit when the kinds share them; a session already
            // closing frees its own.
            let apart = self.rest_slot() && limit >= 2;
            let (taken, cap) = if apart {
                (count.saturating_sub(rest), self.interactive_cap(limit))
            } else {
                (count, limit)
            };
            let mine = |s: &SessionId| {
                state.accounts_of.get(s) == Some(&account)
                    && state.sessions.contains_key(s)
                    && (!apart || !state.rest_sessions.contains(s))
            };
            let closing = state.closing.iter().filter(|s| mine(s)).count();
            let need = usize::try_from((taken + 1).saturating_sub(cap))
                .unwrap_or(usize::MAX)
                .saturating_sub(closing);
            let open: Vec<Arc<SessionGuard>> = state
                .guards
                .iter()
                .filter(|(s, _)| {
                    mine(s) && !state.closing.contains(s) && !state.rest_sessions.contains(s)
                })
                .filter_map(|(_, g)| g.upgrade())
                .take(need)
                .collect();
            if open.len() < need || (need == 0 && closing == 0) {
                return Err(LogonRefused::SessionLimit);
            }
            state.takeovers.push(Takeover {
                account,
                limit,
                latency,
                cancel_on_disconnect: flag,
                answer: tx,
                wake,
                alive: Arc::downgrade(&alive),
            });
            open
        };
        // Outside the lock: a close takes it.
        for inner in victims {
            GatewaySession { inner }.take_over();
        }
        Ok(PendingLogon {
            trace: 0,
            answer: rx,
            _alive: alive,
        })
    }

    /// Pushes the opens of the waiting takeovers whose account has a slot
    /// again (the hub saw the closed sessions' `SessionClosed`); a takeover
    /// whose logon is gone is dropped, one the full queue refused waits for
    /// the next notice.
    fn admit_takeovers(
        &self,
        state: &mut State,
        answers: &mut Vec<(Sender<LogonOutcome>, LogonOutcome)>,
    ) {
        for t in std::mem::take(&mut state.takeovers) {
            if t.alive.upgrade().is_none() {
                continue;
            }
            let count = state.counts.get(&t.account).copied().unwrap_or(0);
            let rest = state.rest_counts.get(&t.account).copied().unwrap_or(0);
            if !self.admits(LogonKind::Interactive, t.limit, count, rest) {
                state.takeovers.push(t);
                continue;
            }
            let Takeover {
                account,
                limit,
                latency,
                cancel_on_disconnect,
                answer,
                wake,
                alive,
            } = t;
            match self.push_open(
                state,
                account,
                latency,
                cancel_on_disconnect,
                LogonKind::Interactive,
                answer,
                Arc::clone(&wake),
            ) {
                Ok(_) => {}
                Err((LogonRefused::IngressFull, answer)) => state.takeovers.push(Takeover {
                    account,
                    limit,
                    latency,
                    cancel_on_disconnect,
                    answer,
                    wake,
                    alive,
                }),
                Err((_, answer)) => answers.push((answer, LogonOutcome::RunEnded)),
            }
        }
    }

    /// One hub notice, in the order the driver sent them. The registry's
    /// lock is taken once per notice (review F11); answers go out after it
    /// is released, so a dropped answer's close (its guard) can take it.
    pub fn on_notice<O: VenueOutputs>(self: &Arc<Self>, notice: &HubNotice<O>) {
        let mut answers: Vec<(Sender<LogonOutcome>, LogonOutcome)> = Vec::new();
        {
            let mut state = self.lock();
            Self::retry_closes(&mut state);
            match notice {
                HubNotice::Dispatched { trace, seq } => {
                    if let Some(handle) = state.commands.remove(trace) {
                        // Still in flight until its response is routed.
                        state.awaiting.insert(*seq, handle);
                    } else if state.pending.contains_key(trace) {
                        state.dispatched_opens.insert(*seq, *trace);
                    }
                }
                HubNotice::Committed { seq, outputs, .. } => {
                    for out in outputs {
                        self.on_output(&mut state, *seq, out.venue_output(), &mut answers);
                    }
                    if !state.takeovers.is_empty() {
                        self.admit_takeovers(&mut state, &mut answers);
                    }
                    // The hub routed this input's records before telling the
                    // registry: the response is on the requester's queue.
                    if let Some(handle) = state.awaiting.remove(seq) {
                        handle.dispatched();
                    }
                }
                HubNotice::Release { .. } | HubNotice::Status(_) => {}
                HubNotice::Sealed { .. } => Self::end(&mut state, &mut answers),
            }
        }
        for (tx, outcome) in answers {
            let _ = tx.send(outcome);
        }
    }

    /// The driver ended without a seal (review F3): as at the seal, pending
    /// logons get `RunEnded` and later logons are refused.
    pub fn driver_gone(&self) {
        let mut answers = Vec::new();
        Self::end(&mut self.lock(), &mut answers);
        for (tx, outcome) in answers {
            let _ = tx.send(outcome);
        }
    }

    fn end(state: &mut State, answers: &mut Vec<(Sender<LogonOutcome>, LogonOutcome)>) {
        state.sealed = true;
        // Nothing more is dispatched or routed: every allowance goes. The
        // commands never dispatched stay in `requests` for the edges to
        // answer `RunEnded` (13.6; `GatewaySession::pending_commands`).
        for (_, handle) in std::mem::take(&mut state.awaiting) {
            handle.dispatched();
        }
        for (_, handle) in std::mem::take(&mut state.commands) {
            handle.dispatched();
        }
        // A close taken and never taped (pushed behind the stop, or left
        // deferred) leaves its session in `closing`: the run is over, so
        // nothing routes any more.
        state.closing.clear();
        for (_, pending) in std::mem::take(&mut state.pending) {
            answers.push((pending.answer, LogonOutcome::RunEnded));
        }
        for t in std::mem::take(&mut state.takeovers) {
            answers.push((t.answer, LogonOutcome::RunEnded));
        }
    }

    fn retry_closes(state: &mut State) {
        let deferred = std::mem::take(&mut state.deferred_closes);
        for (session, handle, reason, guard) in deferred {
            match Self::push_close(&handle, reason) {
                Ok(()) => state.dead_closed += u64::from(guard),
                Err(PushError::Full) => {
                    state.deferred_closes.push((session, handle, reason, guard))
                }
                Err(_) => {}
            }
        }
    }

    fn push_close(
        handle: &SessionHandle<IngressSession>,
        reason: CloseReason,
    ) -> Result<(), PushError> {
        handle.try_close(IngressSession::Close(reason)).map(|_| ())
    }

    fn release(state: &mut State, account: AccountId) {
        if let Some(n) = state.counts.get_mut(&account) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                state.counts.remove(&account);
            }
        }
    }

    fn release_rest(state: &mut State, account: AccountId) {
        if let Some(n) = state.rest_counts.get_mut(&account) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                state.rest_counts.remove(&account);
            }
        }
    }

    fn on_output(
        self: &Arc<Self>,
        state: &mut State,
        seq: u64,
        out: &VenueOutput,
        answers: &mut Vec<(Sender<LogonOutcome>, LogonOutcome)>,
    ) {
        match *out {
            VenueOutput::SessionOpened { session, account } => {
                state.sessions.insert(session, (account, None));
                state.accounts_of.insert(session, account);
                let Some(trace) = state.dispatched_opens.remove(&seq) else {
                    return;
                };
                if state.rest_pending.remove(&trace) {
                    state.rest_sessions.insert(session);
                }
                let Some(pending) = state.pending.remove(&trace) else {
                    return;
                };
                let latency = state
                    .accounts
                    .get(&pending.account)
                    .map_or(SimDuration(0), latency_of);
                let handle = self.handles.session(session, account, latency);
                let wake = Arc::clone(&pending.wake);
                let queue =
                    Outbound::new(ConnectionKind::Session, self.outbound_capacity, move || {
                        wake();
                    });
                if let Some(entry) = state.sessions.get_mut(&session) {
                    entry.1 = Some(queue.clone());
                }
                // A dead pending open (gateway.md 5.2 step 8), an answer
                // never read, a session lost: the guard closes it when the
                // last clone goes, after the lock is released.
                let live = GatewaySession {
                    inner: Arc::new(SessionGuard {
                        requested: std::sync::atomic::AtomicBool::new(false),
                        taken_over: std::sync::atomic::AtomicBool::new(false),
                        session,
                        account,
                        handle,
                        queue,
                        registry: Arc::clone(self),
                    }),
                };
                state.guards.insert(session, Arc::downgrade(&live.inner));
                answers.push((pending.answer, LogonOutcome::Opened(live)));
            }
            VenueOutput::SessionOpenRejected { account, reason } => {
                if let Some(trace) = state.dispatched_opens.remove(&seq)
                    && let Some(pending) = state.pending.remove(&trace)
                {
                    Self::release(state, account);
                    if state.rest_pending.remove(&trace) {
                        Self::release_rest(state, account);
                    }
                    answers.push((pending.answer, LogonOutcome::Rejected(reason)));
                }
            }
            VenueOutput::SessionClosed { session, .. } => {
                state.closing.remove(&session);
                state.guards.remove(&session);
                if let Some((account, _)) = state.sessions.remove(&session) {
                    Self::release(state, account);
                    if state.rest_sessions.remove(&session) {
                        Self::release_rest(state, account);
                    }
                }
            }
            _ => {}
        }
    }
}

impl SessionDirectory for Registry {
    fn account_of(&self, id: SessionId) -> Option<AccountId> {
        self.lock().accounts_of.get(&id).copied()
    }

    fn live(&self, account: AccountId) -> Vec<(SessionId, ReportQueue)> {
        let state = self.lock();
        state
            .sessions
            .iter()
            .filter(|(s, (a, _))| *a == account && !state.closing.contains(s))
            .filter_map(|(s, (_, q))| q.clone().map(|q| (*s, q)))
            .collect()
    }

    fn own_queue(&self, session: SessionId) -> Option<ReportQueue> {
        self.lock()
            .sessions
            .get(&session)
            .and_then(|(_, q)| q.clone())
    }

    fn store(&self, account: AccountId) -> Option<Arc<AccountStore>> {
        self.lock().stores.get(&account).cloned()
    }

    fn take_request(&self, trace: u64) -> Option<Request> {
        self.lock()
            .requests
            .remove(&trace)
            .map(|(session, command, request_ref)| Request {
                session,
                command,
                request_ref,
            })
    }
}

#[cfg(test)]
mod rest_slot_tests {
    use super::*;
    use crate::auth::Credentials;
    use xynthex_driver::scheduler::IngressLimits;
    use xynthex_types::{BaseQ, CashQ, FeedId};

    fn account(id: u32, max_sessions: u32) -> ExternalAccount {
        ExternalAccount {
            account: AccountId(id),
            cash: CashQ(1),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }
    }

    /// Logons of `kind` for account `id`, untaped refusals as `Err`; the
    /// pending logons are kept so their slots stay taken.
    fn logon(
        registry: &Arc<Registry>,
        credentials: &Credentials,
        id: u32,
        kind: LogonKind,
        kept: &mut Vec<PendingLogon>,
    ) -> Result<(), LogonRefused> {
        let auth = credentials
            .authenticate(AccountId(id), b"secret")
            .expect("the account's secret");
        registry
            .logon_kind(auth, Some(false), || {}, kind)
            .map(|p| kept.push(p))
    }

    #[test]
    fn the_rest_slot_is_kept_apart_from_the_interactive_ones() {
        let (_ingress, registry) = Registry::with_ingress(
            IngressLimits::default(),
            SimTime(0),
            (),
            [account(1, 1), account(2, 2), account(3, 3)],
        );
        let credentials = Credentials::new([1, 2, 3].map(|a| (AccountId(a), b"secret".to_vec())))
            .expect("credentials");
        let mut kept = Vec::new();
        let mut go = |id, kind| logon(&registry, &credentials, id, kind, &mut kept);
        // Off: every slot is for any kind, one REST session at most.
        assert_eq!(go(2, LogonKind::Interactive), Ok(()));
        assert_eq!(go(2, LogonKind::Interactive), Ok(()));
        assert_eq!(go(2, LogonKind::Rest), Err(LogonRefused::SessionLimit));
        drop(go);
        assert!(!registry.rest_slot());
        registry.set_rest_slot(true);
        let mut go = |id, kind| logon(&registry, &credentials, id, kind, &mut kept);
        // On, three slots: two interactive, the last one for REST, one
        // REST session only.
        assert_eq!(go(3, LogonKind::Rest), Ok(()));
        assert_eq!(go(3, LogonKind::Rest), Err(LogonRefused::SessionLimit));
        assert_eq!(go(3, LogonKind::Interactive), Ok(()));
        assert_eq!(go(3, LogonKind::Interactive), Ok(()));
        assert_eq!(
            go(3, LogonKind::Interactive),
            Err(LogonRefused::SessionLimit)
        );
        // On, one slot: the kinds share it.
        assert_eq!(go(1, LogonKind::Interactive), Ok(()));
        assert_eq!(go(1, LogonKind::Rest), Err(LogonRefused::SessionLimit));
        drop(go);
        assert_eq!(registry.rest_sessions_of(AccountId(3)), 1);
        assert_eq!(registry.sessions_of(AccountId(3)), 3);
        assert_eq!(registry.rest_sessions_of(AccountId(2)), 0);
    }

    /// QA 90: the interactive sessions leave the REST slot out once it is
    /// kept apart; the FIX edge numbers its CompIDs by them.
    #[test]
    fn the_interactive_sessions_leave_the_rest_slot_out() {
        let (_ingress, registry) = Registry::with_ingress(
            IngressLimits::default(),
            SimTime(0),
            (),
            [account(1, 1), account(3, 3)],
        );
        assert_eq!(registry.interactive_sessions(AccountId(3)), 3);
        registry.set_rest_slot(true);
        assert_eq!(registry.interactive_sessions(AccountId(3)), 2);
        assert_eq!(registry.interactive_sessions(AccountId(1)), 1);
        assert_eq!(registry.interactive_sessions(AccountId(9)), 1);
    }

    /// QA 90: with the slot apart, a full set of interactive sessions does
    /// not refuse REST, and the REST session does not refuse an
    /// interactive logon, whichever comes first.
    #[test]
    fn with_the_slot_apart_the_kinds_never_refuse_each_other() {
        for first in [LogonKind::Interactive, LogonKind::Rest] {
            let (_ingress, registry) =
                Registry::with_ingress(IngressLimits::default(), SimTime(0), (), [account(2, 3)]);
            registry.set_rest_slot(true);
            let credentials =
                Credentials::new([(AccountId(2), b"secret".to_vec())]).expect("credentials");
            let mut kept = Vec::new();
            let mut go = |kind| logon(&registry, &credentials, 2, kind, &mut kept);
            let second = if first == LogonKind::Rest {
                LogonKind::Interactive
            } else {
                LogonKind::Rest
            };
            assert_eq!(go(first), Ok(()));
            assert_eq!(go(second), Ok(()));
            assert_eq!(go(LogonKind::Interactive), Ok(()));
            assert_eq!(go(LogonKind::Interactive), Err(LogonRefused::SessionLimit));
            assert_eq!(go(LogonKind::Rest), Err(LogonRefused::SessionLimit));
        }
    }

    #[test]
    fn with_the_slot_on_an_interactive_logon_never_takes_the_rest_slot() {
        let (_ingress, registry) =
            Registry::with_ingress(IngressLimits::default(), SimTime(0), (), [account(2, 2)]);
        registry.set_rest_slot(true);
        let credentials =
            Credentials::new([(AccountId(2), b"secret".to_vec())]).expect("credentials");
        let mut kept = Vec::new();
        let mut go = |kind| logon(&registry, &credentials, 2, kind, &mut kept);
        assert_eq!(go(LogonKind::Interactive), Ok(()));
        assert_eq!(go(LogonKind::Interactive), Err(LogonRefused::SessionLimit));
        assert_eq!(go(LogonKind::Rest), Ok(()));
        assert_eq!(go(LogonKind::Rest), Err(LogonRefused::SessionLimit));
    }
}
