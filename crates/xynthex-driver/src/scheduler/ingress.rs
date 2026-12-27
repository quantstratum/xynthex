//! Ingress (CORE 2.3, 7.3; `docs/design/gateway.md` sections 4 and 8.1):
//! the bounded multi-producer queue from the edges to the driver, and the
//! admission of its items into the event queue.
//!
//! - [`IngressHandles`] makes the producer handles, each bound to one
//!   producer when it is made, so an edge cannot build an item for another
//!   session: [`OperatorHandle`] (speed changes, the stop),
//!   [`PendingHandle`] (one open) and [`SessionHandle`] (commands, then one
//!   close). Pushes never block the driver; a full queue refuses commands
//!   and opens at once and lets closes and run control use the reserve.
//!   After the seal every push is refused with [`PushError::Closed`].
//! - [`Ingress`]: the driver side. [`Dispatcher::run_with_ingress`] drains
//!   it at the top of each iteration, before the peek: at most the items
//!   present when the drain starts, one `t_now` for the whole drain, and
//!   each item admitted at
//!   - `max((t_now > t_head ? t_head - 1 ns : t_now), t_last + 1 ns, t_prev)` for a
//!     session item, where `t_head` is the time of the event queue's next
//!     event (so under lag an item is not admitted behind the backlog),
//!     `t_last` is the queue watermark (not the last taped input) and
//!     `t_prev` the previous session admission;
//!   - `t_last + 1 ns` for an operator item, ahead of the backlog.
//!
//!   A class 0 item is pushed at `t_adm`, a class 3 item at `t_adm + L`.
//!
//! The item carries no wall time, transport timestamp or admission time,
//! and its `trace` never reaches a record (contract, gateway.md 4.1): the
//! payload types keep it for `diag/` and the dispatch notice, and the
//! hooks drop it when they build the core input.
//!
//! The trace counter is the run's [`TraceCounter`]: the queue's own by
//! default, or one given with [`Ingress::with_traces`], as the session
//! registry of `xynthex-gateway` does (XM4-09). A command's in-flight
//! allowance is released by the driver at its dispatch, or, with
//! `release_at_dispatch` false, through [`SessionHandle::dispatched`] when
//! the hub's `Dispatched` notice arrives (XM4-09). The session item type is
//! generic ([`SessionItem`]).
//!
//! [`Dispatcher::run_with_ingress`]: super::run::Dispatcher::run_with_ingress

use super::paced::{PushSignal, Speed, SpeedError, WallNanos};
use super::queue::{CoreEvent, EventQueue, ScheduleError};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use xynthex_types::{AccountId, Decimal, SessionId, SimDuration, SimTime};

/// The identifier of one ingress item, unique in the run. It goes to
/// `diag/` and the dispatch notice only, never to a record.
pub type Trace = u64;

/// The run's trace counter (gateway.md 4.1): one per run, owned by the
/// session registry when there is one (XM4-09), so two edges cannot
/// collide. Traces start at 1.
#[derive(Debug, Default)]
pub struct TraceCounter(AtomicU64);

impl TraceCounter {
    /// A counter whose first trace is 1.
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// The next trace.
    pub fn next(&self) -> Trace {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// What kind of session item it is (gateway.md 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// `SessionOpen`: class 0 at `t_adm`, no latency.
    Open,
    /// An order command: class 3 at `t_adm + L`.
    Command,
    /// A control of the session's account (its position mode, ADR 0028):
    /// class 0 at `t_adm + L`, pushed and counted in flight as a command.
    Control,
    /// `SessionClose`: class 3 at `t_adm + L`.
    Close,
}

/// A session item. The concrete items (`SessionOpen`, `Command`,
/// `SessionClose`) are XM4-07a's; the driver needs only their kind.
pub trait SessionItem {
    /// The kind.
    fn kind(&self) -> SessionKind;
}

/// No session item: a run whose ingress carries operator items only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoSession {}

impl SessionItem for NoSession {
    fn kind(&self) -> SessionKind {
        match *self {}
    }
}

/// Any arrival type serves a run with no session item: there is nothing to
/// convert.
impl<A> ArrivalFromIngress<NoSession> for A {
    fn from_session(admitted: SessionAdmitted<NoSession>) -> Self {
        match admitted.session {}
    }

    fn ingress_trace(&self) -> Option<Trace> {
        None
    }
}

/// Who pushed an item, set by the handle (gateway.md 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Producer {
    /// An open session, with its account's declared inbound latency.
    Session {
        /// The session.
        session: SessionId,
        /// Its account.
        account: AccountId,
        /// The account's inbound latency `L` (gateway.md 7.1).
        latency: SimDuration,
    },
    /// A connection whose `SessionOpen` is not dispatched yet.
    PendingSession {
        /// The account it logs on to.
        account: AccountId,
        /// The account's inbound latency `L`.
        latency: SimDuration,
    },
    /// The operator: the stop and speed changes.
    Operator,
}

impl Producer {
    const fn latency(&self) -> SimDuration {
        match self {
            Self::Session { latency, .. } | Self::PendingSession { latency, .. } => *latency,
            Self::Operator => SimDuration(0),
        }
    }
}

/// What an item asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngressKind<S> {
    /// A session item.
    Session(S),
    /// A speed change, validated by the handle (gateway.md 3.4).
    SpeedChange(Speed),
    /// The run stop.
    Stop,
    /// Dynamic external account opening (ADR 0019).
    AccountOpen(xynthex_core::venue::AccountOpen),
    /// Mid-run balance adjustment / deposit (XM9-M4 / ADR 0019).
    AccountAdjust(xynthex_core::venue::AccountAdjust),
}

/// One ingress item (gateway.md 4.1). It has no field for a wall time, a
/// transport timestamp or an admission time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngressItem<S> {
    /// The producer, set by the handle.
    pub from: Producer,
    /// The request.
    pub kind: IngressKind<S>,
    /// The trace.
    pub trace: Trace,
}

/// An admitted item, as the payload types receive it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admitted<S> {
    /// The item.
    pub item: IngressItem<S>,
    /// Its admission time; a class 3 item is pushed at `t_adm + L`.
    pub t_adm: SimTime,
}

/// A class 3 session item as admitted: a command or a close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionAdmitted<S> {
    /// The session item.
    pub session: S,
    /// The producer.
    pub from: Producer,
    /// The trace.
    pub trace: Trace,
    /// The admission time; the arrival is at `t_adm + L`.
    pub t_adm: SimTime,
}

/// The arrival type `A` of a run with ingress: it carries an admitted
/// class 3 session item. The trace stays in the payload for the dispatch
/// notice; the hooks drop it when they build the core input.
pub trait ArrivalFromIngress<S>: Sized {
    /// The payload of an admitted command or close.
    fn from_session(admitted: SessionAdmitted<S>) -> Self;
    /// The trace, if this payload came from ingress.
    fn ingress_trace(&self) -> Option<Trace>;
}

/// The control type `C` of a run with ingress: it carries an admitted
/// class 0 item (an open, a speed change or a stop). The trace stays in
/// the payload for the dispatch notice; the hooks drop it when they build
/// the core input.
pub trait FromIngress<S>: Sized {
    /// The payload of an admitted class 0 item.
    fn from_ingress(admitted: Admitted<S>) -> Self;
    /// The trace, if this payload came from ingress.
    fn ingress_trace(&self) -> Option<Trace>;
}

/// Why a push was refused. A refused item is never queued and never taped
/// (I7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    /// The queue, or the session's in-flight allowance, is full
    /// (`IngressFull`): the edge rejects it to the client.
    #[error("the ingress queue is full")]
    Full,
    /// The run has ended (or its driver side is gone): nothing more is
    /// admitted.
    #[error("the run has ended")]
    Closed,
    /// A speed factor outside the range, refused before the queue.
    #[error(transparent)]
    Speed(#[from] SpeedError),
    /// The item breaks the producer rules of gateway.md 4.1 and 5.5: a
    /// pending session pushes only its open, an open session pushes no
    /// open, and nothing follows a session's close.
    #[error("the producer cannot push this item now")]
    Producer,
}

/// The queue limits (gateway.md 8.1), validated: `reserve < capacity` and
/// `in_flight >= 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngressLimits {
    capacity: usize,
    reserve: usize,
    in_flight: usize,
}

/// Limits that cannot work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("ingress limits need reserve < capacity and in_flight >= 1")]
pub struct BadLimits;

impl IngressLimits {
    /// Capacity `C`, reserve `R` for closes and run control, and the
    /// in-flight allowance `F` of a session.
    ///
    /// # Errors
    ///
    /// [`BadLimits`] unless `reserve < capacity` and `in_flight >= 1`.
    pub const fn new(capacity: usize, reserve: usize, in_flight: usize) -> Result<Self, BadLimits> {
        if reserve >= capacity || in_flight == 0 {
            return Err(BadLimits);
        }
        Ok(Self {
            capacity,
            reserve,
            in_flight,
        })
    }

    /// `C`.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// `R`.
    #[must_use]
    pub const fn reserve(&self) -> usize {
        self.reserve
    }

    /// `F`.
    #[must_use]
    pub const fn in_flight(&self) -> usize {
        self.in_flight
    }
}

impl Default for IngressLimits {
    /// `C = 4096`, `R = 64`, `F = 256`.
    fn default() -> Self {
        Self {
            capacity: 4096,
            reserve: 64,
            in_flight: 256,
        }
    }
}

/// The state of one session, shared by every handle of it.
#[derive(Debug, Default)]
struct SessionState {
    /// Commands pushed and not yet dispatched.
    in_flight: AtomicUsize,
    /// Its close was pushed.
    closed: AtomicBool,
}

impl SessionState {
    /// One command left the in-flight count; never below zero.
    fn release(&self) {
        let _ = self
            .in_flight
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
    }
}

/// What a session item does to its session's state.
#[derive(Debug, Clone, Copy)]
enum SessionOp {
    Command,
    Close,
}

/// An item in the queue, with its session's state when it is a command.
struct Queued<S> {
    item: IngressItem<S>,
    session: Option<Arc<SessionState>>,
}

struct Items<S> {
    queue: VecDeque<Queued<S>>,
    /// Set at the seal and when the driver side is dropped; checked under
    /// this lock, so a push is either queued before it or refused after.
    closed: bool,
}

struct Shared<S> {
    items: Mutex<Items<S>>,
    /// The queue length, for a drain that finds nothing without locking.
    len: AtomicUsize,
    limits: IngressLimits,
    signal: PushSignal,
    traces: Arc<TraceCounter>,
    /// The driver releases a command's in-flight allowance at its dispatch
    /// (XM4-06); off when the session registry releases it from the hub's
    /// `Dispatched` notice instead (XM4-09).
    release_at_dispatch: bool,
    sessions: Mutex<BTreeMap<SessionId, Arc<SessionState>>>,
}

impl<S> Shared<S> {
    fn lock(&self) -> std::sync::MutexGuard<'_, Items<S>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state of session `id`. Entries are never pruned: one per
    /// session opened in the run, which bounds it (XM4-09 may prune closed
    /// sessions once their handles are gone).
    fn session(&self, id: SessionId) -> Arc<SessionState> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(sessions.entry(id).or_default())
    }

    /// Queues `kind` if there is room below `limit` items. A session's
    /// rules are checked and updated under the same lock as the push, so
    /// for every interleaving of its handles' threads the close is the
    /// session's last item in queue order: a command takes the in-flight
    /// allowance and is refused after the close; the close sets the
    /// session closed.
    fn enqueue(
        &self,
        from: Producer,
        kind: IngressKind<S>,
        limit: usize,
        session: Option<(&Arc<SessionState>, SessionOp)>,
    ) -> Result<Trace, (PushError, IngressKind<S>)> {
        let mut items = self.lock();
        if items.closed {
            return Err((PushError::Closed, kind));
        }
        if let Some((state, _)) = session
            && state.closed.load(Ordering::SeqCst)
        {
            return Err((PushError::Producer, kind));
        }
        if items.queue.len() >= limit {
            return Err((PushError::Full, kind));
        }
        let counted = match session {
            Some((state, SessionOp::Command)) => {
                if state.in_flight.load(Ordering::SeqCst) >= self.limits.in_flight {
                    return Err((PushError::Full, kind));
                }
                state.in_flight.fetch_add(1, Ordering::SeqCst);
                Some(Arc::clone(state))
            }
            Some((state, SessionOp::Close)) => {
                state.closed.store(true, Ordering::SeqCst);
                None
            }
            None => None,
        };
        let trace = self.traces.next();
        items.queue.push_back(Queued {
            item: IngressItem { from, kind, trace },
            session: counted,
        });
        self.len.store(items.queue.len(), Ordering::SeqCst);
        drop(items);
        self.signal.raise();
        Ok(trace)
    }

    /// Queues `kind` into the reserve. `wait`: retry every wall millisecond
    /// while even the reserve is full, until it is queued or the run ends.
    fn reserved(
        &self,
        session: Option<&Arc<SessionState>>,
        from: Producer,
        kind: IngressKind<S>,
        wait: bool,
    ) -> Result<Trace, PushError> {
        let mut kind = kind;
        loop {
            let op = session.map(|state| (state, SessionOp::Close));
            match self.enqueue(from, kind, self.limits.capacity, op) {
                Ok(trace) => return Ok(trace),
                Err((PushError::Full, back)) if wait => {
                    kind = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err((error, _)) => return Err(error),
            }
        }
    }

    fn close(&self) -> Vec<Queued<S>> {
        let mut items = self.lock();
        items.closed = true;
        self.len.store(0, Ordering::SeqCst);
        items.queue.drain(..).collect()
    }
}

/// Makes producer handles; clonable and `Send`, so the edges and the
/// session registry can open handles while the run goes on. Two handles of
/// the same session share its in-flight count and its closed state.
pub struct IngressHandles<S> {
    shared: Arc<Shared<S>>,
}

impl<S> Clone for IngressHandles<S> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<S: SessionItem> IngressHandles<S> {
    /// The operator's handle.
    #[must_use]
    pub fn operator(&self) -> OperatorHandle<S> {
        OperatorHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// The handle of a connection logging on to `account`, before its open
    /// is dispatched: it pushes its open and nothing else, once.
    #[must_use]
    pub fn pending(&self, account: AccountId, latency: SimDuration) -> PendingHandle<S> {
        PendingHandle {
            shared: Arc::clone(&self.shared),
            from: Producer::PendingSession { account, latency },
        }
    }

    /// The handle of open session `session`: commands, then one close.
    #[must_use]
    pub fn session(
        &self,
        session: SessionId,
        account: AccountId,
        latency: SimDuration,
    ) -> SessionHandle<S> {
        SessionHandle {
            state: self.shared.session(session),
            shared: Arc::clone(&self.shared),
            from: Producer::Session {
                session,
                account,
                latency,
            },
        }
    }
}

/// The operator's handle: speed changes and the stop. Both may use the
/// reserve.
pub struct OperatorHandle<S> {
    shared: Arc<Shared<S>>,
}

impl<S> Clone for OperatorHandle<S> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<S: SessionItem> OperatorHandle<S> {
    /// Validates `k` and pushes a speed change; retries every wall
    /// millisecond while even the reserve is full.
    ///
    /// # Errors
    ///
    /// [`PushError::Speed`] for a factor outside the range (it never
    /// reaches the queue), [`PushError::Closed`] after the run ended.
    pub fn speed_change(&self, k: Decimal) -> Result<Trace, PushError> {
        let k = Speed::new(k)?;
        self.shared
            .reserved(None, Producer::Operator, IngressKind::SpeedChange(k), true)
    }

    /// As [`Self::speed_change`], refusing with [`PushError::Full`] instead
    /// of retrying.
    ///
    /// # Errors
    ///
    /// As [`Self::speed_change`], and [`PushError::Full`].
    pub fn try_speed_change(&self, k: Decimal) -> Result<Trace, PushError> {
        let k = Speed::new(k)?;
        self.shared
            .reserved(None, Producer::Operator, IngressKind::SpeedChange(k), false)
    }

    /// Pushes the run stop; retries while even the reserve is full.
    ///
    /// # Errors
    ///
    /// [`PushError::Closed`] after the run ended.
    pub fn stop(&self) -> Result<Trace, PushError> {
        self.shared
            .reserved(None, Producer::Operator, IngressKind::Stop, true)
    }

    /// As [`Self::stop`], refusing with [`PushError::Full`] instead of
    /// retrying.
    ///
    /// # Errors
    ///
    /// [`PushError::Full`] or [`PushError::Closed`].
    pub fn try_stop(&self) -> Result<Trace, PushError> {
        self.shared
            .reserved(None, Producer::Operator, IngressKind::Stop, false)
    }

    /// Pushes a dynamic external account open (ADR 0019), refusing with
    /// [`PushError::Full`] if the operator reserve is full.
    ///
    /// # Errors
    ///
    /// [`PushError::Full`] or [`PushError::Closed`].
    pub fn try_account_open(
        &self,
        open: xynthex_core::venue::AccountOpen,
    ) -> Result<Trace, PushError> {
        self.shared.reserved(
            None,
            Producer::Operator,
            IngressKind::AccountOpen(open),
            false,
        )
    }

    /// Pushes a mid-run account balance adjustment (XM9-M4 / ADR 0019),
    /// refusing with [`PushError::Full`] if the operator reserve is full.
    ///
    /// # Errors
    ///
    /// [`PushError::Full`] or [`PushError::Closed`].
    pub fn try_account_adjust(
        &self,
        adjust: xynthex_core::venue::AccountAdjust,
    ) -> Result<Trace, PushError> {
        self.shared.reserved(
            None,
            Producer::Operator,
            IngressKind::AccountAdjust(adjust),
            false,
        )
    }
}

/// A pending connection's handle. [`Self::open`] consumes it: the open is
/// its one item.
pub struct PendingHandle<S> {
    shared: Arc<Shared<S>>,
    from: Producer,
}

impl<S: SessionItem> PendingHandle<S> {
    /// Pushes the open; refused at `C - R` items.
    ///
    /// # Errors
    ///
    /// [`PushError::Producer`] if `item` is not an open (the handle is
    /// returned unused), [`PushError::Full`] or [`PushError::Closed`].
    pub fn open(self, item: S) -> Result<Trace, (PushError, Self)> {
        if item.kind() != SessionKind::Open {
            return Err((PushError::Producer, self));
        }
        let limit = self.shared.limits.capacity - self.shared.limits.reserve;
        match self
            .shared
            .enqueue(self.from, IngressKind::Session(item), limit, None)
        {
            Ok(trace) => Ok(trace),
            Err((error, _)) => Err((error, self)),
        }
    }
}

/// An open session's handle: commands, then one close. Clones share the
/// session's in-flight count and closed state.
pub struct SessionHandle<S> {
    shared: Arc<Shared<S>>,
    state: Arc<SessionState>,
    from: Producer,
}

impl<S> Clone for SessionHandle<S> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            state: Arc::clone(&self.state),
            from: self.from,
        }
    }
}

impl<S: SessionItem> SessionHandle<S> {
    /// The producer it is bound to.
    #[must_use]
    pub const fn producer(&self) -> Producer {
        self.from
    }

    /// The session's commands pushed and not yet dispatched.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.state.in_flight.load(Ordering::SeqCst)
    }

    /// One of the session's commands was dispatched (the hub's
    /// `Dispatched` notice): releases its in-flight allowance. Only for an
    /// ingress built with `release_at_dispatch` false
    /// ([`Ingress::with_traces`]); otherwise the driver releases it.
    pub fn dispatched(&self) {
        if !self.shared.release_at_dispatch {
            self.state.release();
        }
    }

    /// Pushes a command or a control; refused at `C - R` items or with `F`
    /// of them of the session in flight.
    ///
    /// # Errors
    ///
    /// [`PushError::Producer`] for an item that is neither or after the
    /// close, [`PushError::Full`], [`PushError::Closed`].
    pub fn command(&self, item: S) -> Result<Trace, PushError> {
        if !matches!(item.kind(), SessionKind::Command | SessionKind::Control) {
            return Err(PushError::Producer);
        }
        let limit = self.shared.limits.capacity - self.shared.limits.reserve;
        self.shared
            .enqueue(
                self.from,
                IngressKind::Session(item),
                limit,
                Some((&self.state, SessionOp::Command)),
            )
            .map_err(|(error, _)| error)
    }

    /// Pushes the close, the session's last item; it may use the reserve,
    /// and retries every wall millisecond while that is full too.
    ///
    /// # Errors
    ///
    /// [`PushError::Producer`] for an item that is not a close or a second
    /// close, [`PushError::Closed`].
    pub fn close(&self, item: S) -> Result<Trace, PushError> {
        self.close_inner(item, true)
    }

    /// As [`Self::close`], refusing with [`PushError::Full`] instead of
    /// retrying; the session stays open then.
    ///
    /// # Errors
    ///
    /// As [`Self::close`], and [`PushError::Full`].
    pub fn try_close(&self, item: S) -> Result<Trace, PushError> {
        self.close_inner(item, false)
    }

    fn close_inner(&self, item: S, wait: bool) -> Result<Trace, PushError> {
        if item.kind() != SessionKind::Close {
            return Err(PushError::Producer);
        }
        self.shared.reserved(
            Some(&self.state),
            self.from,
            IngressKind::Session(item),
            wait,
        )
    }
}

/// One admission, for `diag/driver.jsonl` (gateway.md 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionLine {
    /// The item's trace.
    pub trace: Trace,
    /// Who pushed it.
    pub from: Producer,
    /// `t_last + 1 ns` at the drain (the run start before the first pop).
    pub floor: SimTime,
    /// The wall reading of the drain.
    pub wall: WallNanos,
    /// `t_now` of the drain.
    pub t_now: SimTime,
    /// The time of the queue's next event at the drain, read once before
    /// its first push (`None`: the queue was empty): `t_adm` below `t_now`
    /// is the clamp to it (XM8-BE1).
    pub t_head: Option<SimTime>,
    /// The admission time.
    pub t_adm: SimTime,
    /// The latency added for a class 3 item.
    pub latency: SimDuration,
    /// The queue depth when the drain started.
    pub depth: usize,
}

/// A driver line of the ingress side in `diag/driver.jsonl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngressLine {
    /// An item admitted.
    Admission(AdmissionLine),
    /// An admitted item dispatched as input `seq`.
    Dispatch {
        /// The trace.
        trace: Trace,
        /// The input.
        seq: u64,
        /// The wall reading after it was taped and applied.
        wall: WallNanos,
    },
    /// At the seal: an admitted item never dispatched, so never taped.
    Undispatched {
        /// The trace.
        trace: Trace,
        /// Its admission time.
        t_adm: SimTime,
        /// What it was.
        item: ItemKind,
    },
    /// At the seal: an item pushed and never admitted (still queued at the
    /// end, or dropped by a failed drain), so never taped.
    Unadmitted {
        /// The trace.
        trace: Trace,
    },
}

/// Where the ingress side writes its `diag/` lines. A failing `diag/`
/// never stops the run.
pub trait IngressDiag {
    /// Writes one line.
    fn line(&mut self, line: IngressLine);
}

impl IngressDiag for () {
    fn line(&mut self, _line: IngressLine) {}
}

impl<W: std::io::Write> IngressDiag for super::paced::JsonLines<W> {
    fn line(&mut self, line: IngressLine) {
        self.write_line(&ingress_text(line));
    }
}

/// The JSON text of an ingress line in `diag/driver.jsonl`.
#[must_use]
pub fn ingress_text(line: IngressLine) -> String {
    {
        match line {
            IngressLine::Admission(a) => format!(
                "{{\"kind\":\"admission\",\"trace\":{},\"operator\":{},\"wall\":{},\"t_now\":\"{}\",\"t_head\":{},\"floor\":\"{}\",\"t_adm\":\"{}\",\"latency\":{},\"depth\":{}}}",
                a.trace,
                a.from == Producer::Operator,
                a.wall,
                a.t_now.0,
                a.t_head
                    .map_or_else(|| "null".to_owned(), |t| format!("\"{}\"", t.0)),
                a.floor.0,
                a.t_adm.0,
                a.latency.0,
                a.depth
            ),
            IngressLine::Dispatch { trace, seq, wall } => {
                format!("{{\"kind\":\"dispatch\",\"trace\":{trace},\"seq\":{seq},\"wall\":{wall}}}")
            }
            IngressLine::Unadmitted { trace } => {
                format!("{{\"kind\":\"unadmitted\",\"trace\":{trace}}}")
            }
            IngressLine::Undispatched { trace, t_adm, item } => format!(
                "{{\"kind\":\"undispatched\",\"trace\":{trace},\"t_adm\":\"{}\",\"item\":\"{}\"}}",
                t_adm.0,
                item.name()
            ),
        }
    }
}

/// What an ingress item was, for `diag/` (the `item` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A session open.
    Open,
    /// An order command.
    Command,
    /// A control of a session's account.
    Control,
    /// A session close.
    Close,
    /// A speed change.
    SpeedChange,
    /// A stop.
    Stop,
    /// A dynamic account open.
    AccountOpen,
    /// A mid-run account adjustment.
    AccountAdjust,
}

impl ItemKind {
    /// The name written in `diag/`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Command => "command",
            Self::Control => "control",
            Self::Close => "close",
            Self::SpeedChange => "speed_change",
            Self::Stop => "stop",
            Self::AccountOpen => "account_open",
            Self::AccountAdjust => "account_adjust",
        }
    }

    fn of<S: SessionItem>(kind: &IngressKind<S>) -> Self {
        match kind {
            IngressKind::Session(s) => match s.kind() {
                SessionKind::Open => Self::Open,
                SessionKind::Command => Self::Command,
                SessionKind::Control => Self::Control,
                SessionKind::Close => Self::Close,
            },
            IngressKind::SpeedChange(_) => Self::SpeedChange,
            IngressKind::Stop => Self::Stop,
            IngressKind::AccountOpen(_) => Self::AccountOpen,
            IngressKind::AccountAdjust(_) => Self::AccountAdjust,
        }
    }
}

/// An admitted item not yet dispatched.
struct Pending {
    t_adm: SimTime,
    item: ItemKind,
    session: Option<Arc<SessionState>>,
}

/// The driver's side of the ingress queue. Dropping it closes the queue.
pub struct Ingress<S, G = ()> {
    shared: Arc<Shared<S>>,
    start: SimTime,
    t_prev: Option<SimTime>,
    pending: BTreeMap<Trace, Pending>,
    /// Items pushed but never admitted: dropped by a failed drain, or found
    /// in the queue at the seal.
    unadmitted: Vec<Trace>,
    sealed: bool,
    diag: G,
}

impl<S: SessionItem> Ingress<S> {
    /// A queue with `limits`, for a run that starts at `start`, with no
    /// `diag/`.
    #[must_use]
    pub fn new(limits: IngressLimits, start: SimTime) -> Self {
        Self::with_diag(limits, start, ())
    }
}

impl<S: SessionItem, G: IngressDiag> Ingress<S, G> {
    /// As [`Ingress::new`], writing its lines to `diag`.
    #[must_use]
    pub fn with_diag(limits: IngressLimits, start: SimTime, diag: G) -> Self {
        Self::with_traces(limits, start, diag, Arc::new(TraceCounter::new()), true)
    }

    /// As [`Ingress::with_diag`], with the run's trace counter `traces`
    /// owned elsewhere (the session registry, XM4-09). With
    /// `release_at_dispatch` false the driver leaves each command's
    /// in-flight allowance taken: its owner releases it with
    /// [`SessionHandle::dispatched`] when the hub's `Dispatched` notice
    /// arrives.
    #[must_use]
    pub fn with_traces(
        limits: IngressLimits,
        start: SimTime,
        diag: G,
        traces: Arc<TraceCounter>,
        release_at_dispatch: bool,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                items: Mutex::new(Items {
                    queue: VecDeque::new(),
                    closed: false,
                }),
                len: AtomicUsize::new(0),
                limits,
                signal: PushSignal::new(),
                traces,
                release_at_dispatch,
                sessions: Mutex::new(BTreeMap::new()),
            }),
            start,
            t_prev: None,
            pending: BTreeMap::new(),
            unadmitted: Vec::new(),
            sealed: false,
            diag,
        }
    }

    /// The signal raised after each push: give it to the paced mode
    /// ([`super::paced::Paced::with_signal`]) so a push wakes its wait.
    #[must_use]
    pub fn signal(&self) -> PushSignal {
        self.shared.signal.clone()
    }

    /// The factory of producer handles.
    #[must_use]
    pub fn handles(&self) -> IngressHandles<S> {
        IngressHandles {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Items pushed and not yet drained.
    #[must_use]
    pub fn queued(&self) -> usize {
        self.shared.lock().queue.len()
    }

    /// The `diag/` sink.
    pub const fn diag(&self) -> &G {
        &self.diag
    }

    /// The traces admitted and not yet dispatched, with their admission
    /// times.
    #[must_use]
    pub fn undispatched(&self) -> Vec<(Trace, SimTime)> {
        self.pending.iter().map(|(t, p)| (*t, p.t_adm)).collect()
    }

    /// The traces pushed and never admitted (after the seal: everything
    /// that was still queued, and what a failed drain dropped).
    #[must_use]
    pub fn unadmitted(&self) -> &[Trace] {
        &self.unadmitted
    }

    /// True once the run has ended: pushes are refused.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.lock().closed
    }

    /// Admits the items present when it starts (gateway.md 4.2) and pushes
    /// them into `queue`. `now` gives `t_now` and its wall reading, read
    /// once for the whole drain and only when something is queued.
    ///
    /// # Errors
    ///
    /// A queue rejection, which only time exhaustion can cause; the items
    /// of the drain not yet pushed are kept as unadmitted and listed at the
    /// seal, and the run aborts.
    pub fn drain<C, A, D>(
        &mut self,
        queue: &mut EventQueue<C, A, D>,
        now: impl FnOnce() -> (SimTime, WallNanos),
    ) -> Result<usize, ScheduleError>
    where
        C: FromIngress<S>,
        A: ArrivalFromIngress<S>,
    {
        if self.shared.len.load(Ordering::SeqCst) == 0 {
            return Ok(0);
        }
        let batch: Vec<Queued<S>> = {
            let mut items = self.shared.lock();
            self.shared.len.store(0, Ordering::SeqCst);
            items.queue.drain(..).collect()
        };
        let depth = batch.len();
        if depth == 0 {
            return Ok(0);
        }
        let (t_now, wall) = now();
        let mut batch = batch.into_iter();
        let result = self.admit(&mut batch, queue, t_now, wall, depth);
        if result.is_err() {
            self.unadmitted.extend(batch.map(|q| q.item.trace));
        }
        result.map(|()| depth)
    }

    fn admit<C, A, D>(
        &mut self,
        batch: &mut std::vec::IntoIter<Queued<S>>,
        queue: &mut EventQueue<C, A, D>,
        t_now: SimTime,
        wall: WallNanos,
        depth: usize,
    ) -> Result<(), ScheduleError>
    where
        C: FromIngress<S>,
        A: ArrivalFromIngress<S>,
    {
        let floor = match queue.watermark() {
            Some(w) => {
                w.t.checked_add(SimDuration(1))
                    .map_err(|_| ScheduleError::TimeExhausted { now: w.t })?
            }
            None => self.start,
        };
        // Under lag the queue's next event is due already: `t_now` is
        // clamped to just before it, so a session item is admitted at the
        // simulated instant the driver has reached and dispatched next,
        // not behind the whole backlog (gateway.md 4.2; issue #7). On time
        // the next event is at or after `t_now`, and the clamp changes
        // nothing: an item at the instant of the next event keeps it.
        let t_head = queue.peek_key().map(|k| k.t);
        let t_clock = match t_head {
            Some(h) if t_now > h => SimTime(h.0.saturating_sub(1)),
            _ => t_now,
        };
        for Queued { item, session } in batch.by_ref() {
            let (trace, from, kind) = (item.trace, item.from, ItemKind::of(&item.kind));
            let t_adm = if from == Producer::Operator {
                floor
            } else {
                t_clock.max(floor).max(self.t_prev.unwrap_or(floor))
            };
            let pushed = match item.kind {
                IngressKind::Session(s)
                    if !matches!(s.kind(), SessionKind::Open | SessionKind::Control) =>
                {
                    let latency = from.latency();
                    let arrival = A::from_session(SessionAdmitted {
                        session: s,
                        from,
                        trace,
                        t_adm,
                    });
                    t_adm
                        .checked_add(latency)
                        .map_err(|_| ScheduleError::TimeExhausted { now: t_adm })
                        .and_then(|t| queue.push_arrival(t, arrival))
                        .map(|_| latency)
                }
                kind => {
                    // A session's control waits its latency, so it does not
                    // overtake the commands the session sent before it.
                    let latency = match &kind {
                        IngressKind::Session(s) if s.kind() == SessionKind::Control => {
                            from.latency()
                        }
                        _ => SimDuration(0),
                    };
                    let item = IngressItem { from, kind, trace };
                    t_adm
                        .checked_add(latency)
                        .map_err(|_| ScheduleError::TimeExhausted { now: t_adm })
                        .and_then(|t| {
                            queue.push_control(t, C::from_ingress(Admitted { item, t_adm }))
                        })
                        .map(|_| latency)
                }
            };
            let latency = match pushed {
                Ok(latency) => latency,
                Err(error) => {
                    self.unadmitted.push(trace);
                    return Err(error);
                }
            };
            if from != Producer::Operator {
                self.t_prev = Some(t_adm);
            }
            self.pending.insert(
                trace,
                Pending {
                    t_adm,
                    item: kind,
                    session,
                },
            );
            self.diag.line(IngressLine::Admission(AdmissionLine {
                trace,
                from,
                floor,
                wall,
                t_now,
                t_head,
                t_adm,
                latency,
                depth,
            }));
        }
        Ok(())
    }

    /// Marks `trace` dispatched as input `seq`: it is taped and applied.
    /// Releases the session's in-flight allowance (the stand-in for the
    /// hub's `Dispatched` notice, XM4-09).
    pub fn dispatched(&mut self, trace: Trace, seq: u64, wall: WallNanos) {
        if let Some(p) = self.pending.remove(&trace) {
            if let Some(state) = p.session
                && self.shared.release_at_dispatch
            {
                state.release();
            }
            self.diag.line(IngressLine::Dispatch { trace, seq, wall });
        }
    }

    /// At the end of the run: closes the queue (later pushes are refused),
    /// takes what it still holds, and lists every item that will never be
    /// taped: admitted and not dispatched (I20), and pushed and never
    /// admitted.
    pub fn seal(&mut self) {
        if self.sealed {
            return;
        }
        self.sealed = true;
        let left = self.shared.close();
        self.unadmitted
            .extend(left.into_iter().map(|q| q.item.trace));
        for (trace, p) in &self.pending {
            self.diag.line(IngressLine::Undispatched {
                trace: *trace,
                t_adm: p.t_adm,
                item: p.item,
            });
        }
        for trace in &self.unadmitted {
            self.diag.line(IngressLine::Unadmitted { trace: *trace });
        }
    }
}

impl<S, G> Drop for Ingress<S, G> {
    fn drop(&mut self) {
        let mut items = self
            .shared
            .items
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        items.closed = true;
    }
}

/// The ingress side of a run, as the dispatch loop sees it.
pub trait IngressPort<C, A, D> {
    /// Drains the queue into `queue` (gateway.md 4.2). `now` is called at
    /// most once, and only when something is queued.
    ///
    /// # Errors
    ///
    /// A queue rejection.
    fn drain(
        &mut self,
        queue: &mut EventQueue<C, A, D>,
        now: &mut dyn FnMut() -> (SimTime, WallNanos),
    ) -> Result<(), ScheduleError>;
    /// The trace of a core event, if it came from ingress.
    fn trace(&self, event: &CoreEvent<C, A>) -> Option<Trace>;
    /// `trace` was dispatched as input `seq`.
    fn dispatched(&mut self, trace: Trace, seq: u64, wall: WallNanos);
    /// The run ended.
    fn seal(&mut self);
}

impl<S, G, C, A, D> IngressPort<C, A, D> for Ingress<S, G>
where
    S: SessionItem,
    G: IngressDiag,
    C: FromIngress<S>,
    A: ArrivalFromIngress<S>,
{
    fn drain(
        &mut self,
        queue: &mut EventQueue<C, A, D>,
        now: &mut dyn FnMut() -> (SimTime, WallNanos),
    ) -> Result<(), ScheduleError> {
        Self::drain(self, queue, now).map(|_| ())
    }
    fn trace(&self, event: &CoreEvent<C, A>) -> Option<Trace> {
        match event {
            CoreEvent::Control(c) => c.ingress_trace(),
            CoreEvent::Arrival(a) => a.ingress_trace(),
            _ => None,
        }
    }
    fn dispatched(&mut self, trace: Trace, seq: u64, wall: WallNanos) {
        Self::dispatched(self, trace, seq, wall);
    }
    fn seal(&mut self) {
        Self::seal(self);
    }
}

impl<S> std::fmt::Debug for PendingHandle<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHandle")
            .field("from", &self.from)
            .finish()
    }
}

impl<S> std::fmt::Debug for SessionHandle<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("from", &self.from)
            .finish()
    }
}

impl<S> std::fmt::Debug for OperatorHandle<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperatorHandle").finish()
    }
}

impl<S> std::fmt::Debug for IngressHandles<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IngressHandles").finish()
    }
}
