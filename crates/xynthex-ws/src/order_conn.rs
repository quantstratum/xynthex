//! One connection's order entry and account view state
//! (`docs/design/gateway.md` 13.8.4; XM4-15), driven by the server task.
//! The blocking waits (the open's answer, the hub's snapshot) are the
//! server's; everything here returns at once, with the frames to write.
//!
//! - **One order session per connection,** opened with the token's one
//!   [`Authenticated`] (a second `openSession` is `SessionLimit`).
//! - **Requests** become one ingress item each through the session
//!   ([`crate::orders::command`]); a refusal is an `edgeReject`, untaped.
//! - **Reports** come from the session's own queue (S6), rendered by
//!   [`crate::render::record`]; a recovery reads the account's store a
//!   bounded step at a time, while the live queue is below half (S7).
//! - **Close (S6):** `closeSession` or a clean WS close
//!   waits until the session has no command in flight, or `close_drain`,
//!   then pushes `Logout` (or `Disconnect`), so the acks of orders sent
//!   just before reach the session; a dropped socket or a slow consumer
//!   closes at once.
//! - **Account view:** one `AccountSnapshot` request registers the records
//!   and held views queues in the snapshot's own step (09e), so nothing is
//!   lost or doubled; [`AccountView`] renders the snapshot and updates.
//!   The account's own events (an ADL close, a liquidation record, a new
//!   position mode) go to it as the reports they are, once a connection.

use std::collections::BTreeSet;
use std::sync::Arc;

use xynthex_core::outputs::CoreOutput;
use xynthex_core::sessions::CloseReason;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::PushError;
use xynthex_gateway::auth::{AccountProof, Authenticated};
use xynthex_gateway::edge_limits::{Class, RateLimiter};
use xynthex_gateway::feeds::{HeldCollateral, ViewState};
use xynthex_gateway::outbound::{Outbound, OutboundState};
use xynthex_gateway::registry::{GatewaySession, LogonOutcome, LogonRefused};
use xynthex_gateway::reports::{AccountSnapshot, Record, ReplayCursor, SnapshotRefused};
use xynthex_gateway::s1::S1;
use xynthex_types::AccountId;

use crate::account::AccountView;
use crate::orders::{self, EdgeRefusal, OrderBookOfSession};
use crate::reasons;
use crate::render;
use crate::wire::{Digits, Server as Frame};
use crate::wire_orders::{OrderClient, OrderServer};

/// The `closeReason` of the `sessionClosed` a connection hears when another
/// connection of its account took its session over (gateway.md 5.2 step
/// 2a, 13.8.4). An edge name: the core's reason is `Logout`.
pub const TAKEN_OVER: &str = "takenOver";

/// Records per recovery step (S7 replay cap).
pub const REPLAY_STEP: usize = 1_000;

/// What the connection must do for an order frame.
#[derive(Debug)]
pub enum OrderAction {
    /// Write these frames.
    Send(Vec<String>),
    /// Push the logon and wait for its answer, then call
    /// [`OrderConn::opened`].
    Open {
        /// The `openSession` id.
        id: u32,
        /// The client's cancel on disconnect choice (`None`: the account's).
        cod: Option<bool>,
        /// Take the account's session over at its limit (gateway.md 5.2
        /// step 2a).
        takeover: bool,
    },
    /// Ask the hub for the account snapshot, then call
    /// [`OrderConn::snapshot`].
    Snapshot {
        /// The `subscribe` id.
        id: u32,
        /// The proof.
        proof: AccountProof,
        /// The view carries the positions' Greeks.
        greeks: bool,
    },
}

/// The account view queues of a connection, if subscribed.
pub type AccountQueues<'a> = (
    Option<&'a Outbound<Arc<Record>>>,
    Option<&'a Outbound<Arc<HeldCollateral>>>,
);

/// A connection's order side.
pub struct OrderConn {
    account: Option<AccountId>,
    auth: Option<Authenticated>,
    proof: Option<AccountProof>,
    session: Option<GatewaySession>,
    cod: &'static str,
    book: OrderBookOfSession,
    replay: Option<ReplayCursor>,
    /// A client close waiting for the session's commands to drain.
    closing: Option<(CloseReason, tokio::time::Instant)>,
    /// The session's close was pushed; its `SessionClosed` ends it.
    close_taken: bool,
    /// A `closeSession` that came while the open was pending: the session
    /// closes right after it opens.
    close_after_open: Option<std::time::Duration>,
    /// The connection's one session opened (it may have closed since).
    opened: bool,
    view: Option<AccountView>,
    records: Option<Outbound<Arc<Record>>>,
    views: Option<Outbound<Arc<HeldCollateral>>>,
    /// The account subscribe asked for Greeks.
    greeks: bool,
    /// The account events told by one of the session's reports and the
    /// account view, and still to come by the other.
    told: Told,
    /// The open was pushed and not answered: the session's reports may hold
    /// events its account view tells meanwhile.
    opening: bool,
    /// The account snapshot was asked for and not answered: its queue may
    /// hold events the session's reports tell meanwhile.
    snapping: bool,
    /// The order entry limits (issue #27) and the connection's client
    /// address (`None` when it cannot be known).
    limiter: RateLimiter,
    client: Option<std::net::IpAddr>,
}

impl std::fmt::Debug for OrderConn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrderConn")
            .field("account", &self.account)
            .field("session", &self.session.as_ref().map(GatewaySession::id))
            .finish_non_exhaustive()
    }
}

fn json(f: &OrderServer) -> String {
    f.to_json()
}

fn error(id: Option<u32>, reason: String) -> String {
    Frame::Error {
        reason,
        id,
        instrument: None,
        req_id: None,
        cl_ord_id: None,
    }
    .to_json()
}

/// `k_cash` of an instrument from the connection's market data view.
fn scale(view: Option<&ViewState>) -> impl Fn(xynthex_types::InstrumentId) -> Option<u128> + '_ {
    move |i| {
        view.and_then(|v| v.instruments.get(&i))
            .map(|v| v.spec.k_cash())
    }
}

impl OrderConn {
    /// The order side of a connection whose hello proved `auth` (`None`
    /// for the operator or an account with no order entry).
    #[must_use]
    pub fn new(auth: Option<Authenticated>) -> Self {
        let proof = auth.as_ref().map(Authenticated::view_proof);
        Self {
            account: auth.as_ref().map(Authenticated::account),
            auth,
            proof,
            session: None,
            cod: "accountDefault",
            book: OrderBookOfSession::default(),
            replay: None,
            closing: None,
            close_taken: false,
            close_after_open: None,
            opened: false,
            view: None,
            records: None,
            views: None,
            greeks: false,
            told: Told::default(),
            opening: false,
            snapping: false,
            limiter: RateLimiter::default(),
            client: None,
        }
    }

    /// The order entry limits of the run and this connection's client
    /// address (issue #27): every order entry frame of the session takes a
    /// token from the account's and the address's buckets, which the other
    /// protocols share; over a limit it is an `edgeReject` `RateLimited`
    /// whose text says which limit and the wait.
    #[must_use]
    pub fn with_rate_limit(
        mut self,
        limiter: RateLimiter,
        client: Option<std::net::IpAddr>,
    ) -> Self {
        self.limiter = limiter;
        self.client = client;
        self
    }

    /// The open session, if any.
    #[must_use]
    pub const fn session(&self) -> Option<&GatewaySession> {
        self.session.as_ref()
    }

    /// The account view queues, to unsubscribe at the end.
    #[must_use]
    pub fn account_queues(&self) -> AccountQueues<'_> {
        (self.records.as_ref(), self.views.as_ref())
    }

    /// The account, if the token has one.
    #[must_use]
    pub const fn account(&self) -> Option<AccountId> {
        self.account
    }

    fn reject(r: &EdgeRefusal) -> String {
        json(&r.frame())
    }

    fn not_logged_on(req: &OrderClient) -> String {
        let (template, req_id, cl, order) = orders::req_id_of(req);
        Self::reject(&EdgeRefusal {
            ref_template: template,
            req_id,
            cl_ord_id: cl,
            order_id: order,
            reason: S1::NotLoggedOn.name(),
        })
    }

    /// One order entry or account view frame.
    pub fn on_client(
        &mut self,
        req: OrderClient,
        now: tokio::time::Instant,
        drain: std::time::Duration,
    ) -> OrderAction {
        match req {
            OrderClient::OpenSession { id, cod, takeover } => {
                if self.account.is_none() {
                    return OrderAction::Send(vec![error(
                        Some(id),
                        S1::NotAuthorized.name().to_owned(),
                    )]);
                }
                if self.session.is_some() || self.auth.is_none() {
                    // One order session per connection.
                    return OrderAction::Send(vec![error(
                        Some(id),
                        S1::SessionLimit.name().to_owned(),
                    )]);
                }
                let (flag, name) = match cod.as_str() {
                    "accountDefault" => (None, "accountDefault"),
                    "on" => (Some(true), "on"),
                    "off" => (Some(false), "off"),
                    _ => {
                        return OrderAction::Send(vec![error(
                            Some(id),
                            S1::Unsupported.name().to_owned(),
                        )]);
                    }
                };
                self.cod = name;
                OrderAction::Open {
                    id,
                    cod: flag,
                    takeover,
                }
            }
            OrderClient::Subscribe { id, scope, greeks } => {
                if scope != "account" {
                    return OrderAction::Send(vec![error(
                        Some(id),
                        S1::Unsupported.name().to_owned(),
                    )]);
                }
                let Some(proof) = self.proof else {
                    return OrderAction::Send(vec![error(
                        Some(id),
                        S1::NotAuthorized.name().to_owned(),
                    )]);
                };
                if self.view.is_some() {
                    return OrderAction::Send(vec![error(
                        Some(id),
                        S1::Unsupported.name().to_owned(),
                    )]);
                }
                self.snapping = true;
                OrderAction::Snapshot { id, proof, greeks }
            }
            OrderClient::CloseSession {} => {
                if self.session.is_some() {
                    if self.closing.is_none() && !self.close_taken {
                        self.closing = Some((CloseReason::Logout, now + drain));
                    }
                } else if self.auth.is_none() && self.account.is_some() && !self.opened {
                    // The open is pending: close it once it opens.
                    self.close_after_open = Some(drain);
                } else {
                    return OrderAction::Send(vec![Self::not_logged_on(
                        &OrderClient::CloseSession {},
                    )]);
                }
                OrderAction::Send(Vec::new())
            }
            OrderClient::ReportReplayRequest { req_id, from } => {
                let Some(s) = &self.session else {
                    return OrderAction::Send(vec![Self::not_logged_on(
                        &OrderClient::ReportReplayRequest { req_id, from },
                    )]);
                };
                match s.store() {
                    Some(store) => {
                        // One recovery at a time: a new request replaces the one in
                        // progress; its frames carry no `reqRef` (13.6.4).
                        self.replay = Some(ReplayCursor::new(store, from.0));
                        OrderAction::Send(Vec::new())
                    }
                    None => OrderAction::Send(vec![Self::reject(&EdgeRefusal {
                        ref_template: "reportReplayRequest",
                        req_id: req_id.0,
                        cl_ord_id: 0,
                        order_id: 0,
                        reason: S1::NotExternal.name(),
                    })]),
                }
            }
            req @ (OrderClient::NewOrder { .. }
            | OrderClient::CancelOrder { .. }
            | OrderClient::ReplaceOrder { .. }
            | OrderClient::MassCancel { .. }
            | OrderClient::PlaceTrigger { .. }
            | OrderClient::CancelTrigger { .. }
            | OrderClient::SetPositionMode { .. }) => {
                let (Some(s), Some(account)) = (&self.session, self.account) else {
                    return OrderAction::Send(vec![Self::not_logged_on(&req)]);
                };
                if self.closing.is_some() || self.close_taken {
                    return OrderAction::Send(vec![Self::not_logged_on(&req)]);
                }
                if let Err(l) = self.limiter.order_entry(account, self.client) {
                    let (template, req_id, cl, order) = orders::req_id_of(&req);
                    return OrderAction::Send(vec![json(&OrderServer::EdgeReject {
                        ref_template: template.to_owned(),
                        req_ref: Digits(req_id),
                        cl_ord_id: Digits(cl),
                        order_id: Digits(order),
                        reason: S1::RateLimited.name().to_owned(),
                        text: l.text(Class::OrderEntry),
                    })]);
                }
                let pushed = if let OrderClient::SetPositionMode { req_id, mode } = &req {
                    match orders::position_mode(req_id.0, mode) {
                        Ok((hedge, context)) => s.position_mode(hedge, context),
                        Err(r) => return OrderAction::Send(vec![Self::reject(&r)]),
                    }
                } else if matches!(
                    req,
                    OrderClient::PlaceTrigger { .. } | OrderClient::CancelTrigger { .. }
                ) {
                    match orders::trigger(&req, s.id(), account) {
                        Ok((cmd, context)) => s.trigger(cmd, context),
                        Err(r) => return OrderAction::Send(vec![Self::reject(&r)]),
                    }
                } else {
                    match orders::command(&req, s.id(), account, &self.book) {
                        Ok((cmd, context)) => s.command(cmd, context),
                        Err(r) => return OrderAction::Send(vec![Self::reject(&r)]),
                    }
                };
                match pushed {
                    Ok(_) => OrderAction::Send(Vec::new()),
                    Err(e) => {
                        let (template, req_id, cl, order) = orders::req_id_of(&req);
                        let reason = match e {
                            PushError::Closed => S1::RunEnded,
                            PushError::Full => S1::IngressFull,
                            _ => S1::SessionNotOpen,
                        };
                        OrderAction::Send(vec![Self::reject(&EdgeRefusal {
                            ref_template: template,
                            req_id,
                            cl_ord_id: cl,
                            order_id: order,
                            reason: reason.name(),
                        })])
                    }
                }
            }
        }
    }

    /// The logon's refusal before anything reached ingress.
    #[must_use]
    pub fn refused(&mut self, id: u32, r: LogonRefused) -> Vec<String> {
        self.opening = false;
        let reason = match r {
            LogonRefused::SessionLimit => S1::SessionLimit,
            LogonRefused::IngressFull => S1::IngressFull,
            LogonRefused::Closed => S1::RunEnded,
        };
        vec![error(Some(id), reason.name().to_owned())]
    }

    /// Takes the token's one authentication for the logon.
    pub fn take_auth(&mut self) -> Option<Authenticated> {
        self.opening = self.auth.is_some();
        self.auth.take()
    }

    /// The open's answer.
    pub fn opened(
        &mut self,
        id: u32,
        outcome: Option<LogonOutcome>,
        cash_decimals: u32,
        xyz_quantum: crate::wire::Published,
        unanswered: String,
    ) -> Vec<String> {
        self.opening = false;
        match outcome {
            Some(LogonOutcome::Opened(s)) => {
                let frame = OrderServer::SessionInfo {
                    session: s.id().0,
                    account: s.account().0,
                    cod: self.cod.to_owned(),
                    cash_decimals,
                    xyz_quantum,
                };
                self.session = Some(s);
                self.opened = true;
                if let Some(drain) = self.close_after_open.take() {
                    self.closing = Some((CloseReason::Logout, tokio::time::Instant::now() + drain));
                }
                vec![json(&frame)]
            }
            Some(LogonOutcome::Rejected(r)) => {
                vec![error(Some(id), reasons::open(r).name.to_owned())]
            }
            Some(LogonOutcome::RunEnded) => vec![error(Some(id), S1::RunEnded.name().to_owned())],
            // No answer in time: the dropped pending logon is closed by its
            // guard if the core opens it (I12). `unanswered` is the run's
            // end once it is over (13.8.2), else `IngressFull:hub`.
            None => vec![error(Some(id), unanswered)],
        }
    }

    /// Whether the account view about to start carries the positions'
    /// Greeks (`greeks` of its [`OrderAction::Snapshot`]); call it before
    /// [`Self::snapshot`].
    pub const fn set_greeks(&mut self, greeks: bool) {
        self.greeks = greeks;
    }

    /// The account view queues are registered: the hub's answer.
    pub fn snapshot(
        &mut self,
        id: u32,
        answer: Option<Result<AccountSnapshot, SnapshotRefused>>,
        records: Outbound<Arc<Record>>,
        views: Outbound<Arc<HeldCollateral>>,
        unanswered: String,
    ) -> Result<Vec<String>, Vec<String>> {
        self.snapping = false;
        let snap = match answer {
            Some(Ok(s)) => s,
            Some(Err(r)) => {
                let reason = match r {
                    SnapshotRefused::NoStore => S1::NotExternal.name().to_owned(),
                    SnapshotRefused::Full => "SessionLimit:subscribers".to_owned(),
                    SnapshotRefused::Sealed => S1::RunEnded.name().to_owned(),
                };
                return Err(vec![error(Some(id), reason)]);
            }
            None => return Err(vec![error(Some(id), unanswered)]),
        };
        let view = AccountView::of_snapshot_with(&snap, self.greeks);
        let frame = view.snapshot(id);
        self.view = Some(view);
        self.records = Some(records);
        self.views = Some(views);
        Ok(vec![json(&frame)])
    }

    /// Drains every queue that woke the connection; the frames to write,
    /// and whether the connection must close (a dropped queue: the slow
    /// consumer rule, 8.3).
    pub fn drain(&mut self, market: Option<&ViewState>) -> (Vec<String>, bool) {
        let mut out = Vec::new();
        let mut close = false;
        let session = self.session.clone();
        if let Some(s) = &session
            && s.reports().state() == OutboundState::Dropped
        {
            let _ = s.try_close(CloseReason::SlowConsumer);
            return (out, true);
        }
        let (viewed, reported) = take_in_order(
            self.records.as_ref(),
            session.as_ref().map(GatewaySession::reports),
            || {},
        );
        let viewing = self.view.is_some() || self.snapping;
        if let Some(s) = session {
            let sid = s.id();
            let k = scale(market);
            for r in reported {
                self.book.learn(sid, &r);
                if !self.told.by_report(r.acct_seq, account_event(&r), viewing) {
                    continue;
                }
                let own_close = matches!(r.output, VenueOutput::SessionClosed { session, .. } if session == sid);
                if let Some(mut f) = render::record(&r, false, &k) {
                    // A takeover closed it (gateway.md 5.2 step 2a): the core's
                    // reason is `Logout`, the client hears why.
                    if own_close
                        && s.taken_over()
                        && let OrderServer::SessionClosed { close_reason, .. } = &mut f
                    {
                        TAKEN_OVER.clone_into(close_reason);
                    }
                    out.push(json(&f));
                }
                if own_close {
                    // Its own close: the session is over (13.8.4); the
                    // connection stays for market data.
                    self.session = None;
                    self.closing = None;
                    self.close_taken = false;
                    self.replay = None;
                    break;
                }
            }
        }
        if let (Some(view), Some((state, records))) = (self.view.as_mut(), viewed) {
            if state == OutboundState::Dropped {
                close = true;
            }
            for r in records {
                // Before the `position` it causes, as a report goes before
                // its view update (13.8.4).
                if account_event(&r) && self.told.by_view(r.acct_seq, self.opening) {
                    out.extend(render::record(&r, false, &|_| None).map(|f| json(&f)));
                }
                for f in view.apply(&r) {
                    out.push(json(&f));
                }
            }
        }
        if let (Some(view), Some(q)) = (self.view.as_mut(), self.views.as_ref()) {
            if q.state() == OutboundState::Dropped {
                close = true;
            }
            for h in q.drain() {
                if let Some(f) = view.collateral(&h) {
                    out.push(json(&f));
                }
            }
        }
        (out, close)
    }

    /// One bounded recovery step, if one is due and the live queue is
    /// below half (S7).
    pub fn replay_step(&mut self, market: Option<&ViewState>) -> Vec<String> {
        let mut out = Vec::new();
        let (Some(s), Some(cursor)) = (&self.session, self.replay.as_mut()) else {
            return out;
        };
        let Some(answer) = cursor.step(s.reports(), REPLAY_STEP) else {
            return out;
        };
        if let Some(oldest) = answer.gap {
            out.push(json(&OrderServer::ReplayGap {
                oldest: Digits(oldest),
            }));
        }
        let k = scale(market);
        for r in &answer.records {
            if let Some(f) = render::record(r, true, &k) {
                out.push(json(&f));
            }
        }
        if cursor.done() || answer.records.is_empty() {
            out.push(json(&OrderServer::ReplayComplete {
                through: Digits(answer.through),
                latest: Digits(answer.latest),
            }));
            self.replay = None;
        }
        out
    }

    /// A recovery is in progress.
    #[must_use]
    pub const fn replaying(&self) -> bool {
        self.replay.is_some()
    }

    /// The pending client close's deadline, while it waits for in-flight
    /// commands.
    #[must_use]
    pub fn close_deadline(&self) -> Option<tokio::time::Instant> {
        self.closing.map(|(_, d)| d)
    }

    /// Takes the pending client close once nothing is in flight or its
    /// deadline passed. True when it was taken.
    pub fn try_take_close(&mut self, now: tokio::time::Instant) -> bool {
        let (Some(s), Some((reason, deadline))) = (&self.session, self.closing) else {
            return false;
        };
        if s.in_flight() > 0 && now < deadline {
            return false;
        }
        let _ = s.try_close(reason);
        self.closing = None;
        self.close_taken = true;
        true
    }

    /// The connection ends: a clean close waits for in-flight commands
    /// (the caller loops on [`Self::try_take_close`]), any other end
    /// closes at once.
    pub fn end(&mut self, clean: bool, now: tokio::time::Instant, drain: std::time::Duration) {
        let Some(s) = &self.session else {
            return;
        };
        if clean {
            if self.closing.is_none() && !self.close_taken {
                self.closing = Some((CloseReason::Disconnect, now + drain));
            }
        } else {
            let _ = s.try_close(CloseReason::Disconnect);
            self.session = None;
        }
    }
}

/// Whether `r` is an event of the account and of no order of it: an ADL
/// close, a liquidation record or a new position mode. Every session of the
/// account and every account view hears it, with one `acctSeq` (13.8.4).
const fn account_event(r: &Record) -> bool {
    matches!(
        r.output,
        VenueOutput::Core(CoreOutput::AdlClose(_))
            | VenueOutput::Liquidation(_)
            | VenueOutput::PositionModeChanged(_)
    )
}

/// The account events a connection with a session and an account view was
/// told by one and is still to take from the other, by `acctSeq`: it hears
/// each once. Either can be ahead, and one the session never gets (from
/// before its open, or once its close is taken, S6) is the view's to tell,
/// so the last one told is not enough. Each queue is in `acctSeq` order:
/// what it has passed is forgotten.
#[derive(Debug, Default)]
struct Told {
    by_report: BTreeSet<u64>,
    by_view: BTreeSet<u64>,
}

impl Told {
    /// Takes report `n`: whether to write it. `viewing`: the account view
    /// has, or may have, `n` too.
    fn by_report(&mut self, n: u64, event: bool, viewing: bool) -> bool {
        let told = self.by_view.contains(&n);
        self.by_view = self.by_view.split_off(&n);
        if event && !told && viewing {
            self.by_report.insert(n);
        }
        !told
    }

    /// Takes event `n` of the account view: whether to write it.
    /// `opening`: a session about to open may have `n` too.
    fn by_view(&mut self, n: u64, opening: bool) -> bool {
        let told = self.by_report.contains(&n);
        self.by_report = self.by_report.split_off(&n);
        if !told && opening {
            self.by_view.insert(n);
        }
        !told
    }
}

/// The view's records, then the session's reports (XM8-18): the hub pushes
/// each record to the session's reports first and to the account view
/// after, so every view record taken here already has its report queued
/// and taken by the second drain. A report (`orderAccepted`) is never
/// written after the view frame its record causes (`openOrder`); reports
/// pushed after the view drain have their view records taken next time.
/// `between` runs between the two takes (a test drives the race there).
fn take_in_order<T>(
    view: Option<&Outbound<T>>,
    reports: Option<&Outbound<T>>,
    between: impl FnOnce(),
) -> (Option<(OutboundState, Vec<T>)>, Vec<T>) {
    let viewed = view.map(|q| (q.state(), q.drain()));
    between();
    let reported = reports.map(Outbound::drain).unwrap_or_default();
    (viewed, reported)
}

#[cfg(test)]
mod drain_order {
    use super::*;
    use xynthex_gateway::outbound::ConnectionKind;

    /// The hub's order for one record: the session's reports, then the
    /// account view's watchers.
    fn hub_push(reports: &Outbound<u32>, view: &Outbound<u32>, record: u32) {
        reports.try_push(record).unwrap();
        view.try_push(record).unwrap();
    }

    /// A record the hub routes between the view drain and the reports
    /// drain: its report is written now and its view frame next time, so
    /// across both drains every view record follows its report.
    #[test]
    fn a_report_is_taken_no_later_than_its_view_record() {
        let reports = Outbound::new(ConnectionKind::Session, 16, || {});
        let view = Outbound::new(ConnectionKind::Subscriber, 16, || {});
        hub_push(&reports, &view, 1);
        let (viewed, reported) =
            take_in_order(Some(&view), Some(&reports), || hub_push(&reports, &view, 2));
        assert_eq!(viewed.map(|v| v.1), Some(vec![1]));
        assert_eq!(reported, vec![1, 2], "the racing report is taken now");
        let (viewed, reported) = take_in_order(Some(&view), Some(&reports), || {});
        assert_eq!(viewed.map(|v| v.1), Some(vec![2]), "its view record next");
        assert!(reported.is_empty());
    }

    /// The race the order prevents: reports taken first, a record routed
    /// in between leaves its view record ahead of its report.
    #[test]
    fn reports_first_would_write_a_view_frame_before_its_report() {
        let reports = Outbound::new(ConnectionKind::Session, 16, || {});
        let view = Outbound::new(ConnectionKind::Subscriber, 16, || {});
        let reported = reports.drain();
        hub_push(&reports, &view, 1);
        let viewed = view.drain();
        assert!(reported.is_empty());
        assert_eq!(
            viewed,
            vec![1],
            "the view frame of 1 comes before its report"
        );
    }
}

#[cfg(test)]
mod account_events {
    use super::*;
    use std::collections::BTreeMap;
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_core::liquidation::{LiquidationRecord, Outcome};
    use xynthex_core::orders::Side;
    use xynthex_core::outputs::AdlFill;
    use xynthex_core::venue::PositionModeChange;
    use xynthex_gateway::outbound::ConnectionKind;
    use xynthex_gateway::positions::LegLots;
    use xynthex_types::{ExecId, InstrumentId, Lots, Seq, SimTime};

    const ACCOUNT: AccountId = AccountId(7);
    const PERP: InstrumentId = InstrumentId(42);

    /// A connection with no session, its account view as of record 10, and
    /// the view's queue.
    fn viewer(hedged: bool) -> (OrderConn, Outbound<Arc<Record>>) {
        let mut c = OrderConn::new(None);
        let records = Outbound::new(ConnectionKind::Subscriber, 16, || {});
        let legs = LegLots { long: 8, short: -2 };
        let answer = AccountSnapshot {
            acct_seq: 10,
            seq: 100,
            t: SimTime(1_000),
            orders: Vec::new(),
            triggers: Vec::new(),
            hedged,
            positions: BTreeMap::from([(PERP, 6)]),
            legs: hedged.then_some((PERP, legs)).into_iter().collect(),
            liquidation: None,
            settled: Vec::new(),
            collateral: None,
            equity: Vec::new(),
        };
        c.snapshot(
            1,
            Some(Ok(answer)),
            records.clone(),
            Outbound::new(ConnectionKind::Subscriber, 16, || {}),
            String::new(),
        )
        .expect("a snapshot");
        (c, records)
    }

    fn rec(acct_seq: u64, output: VenueOutput) -> Arc<Record> {
        Arc::new(Record {
            acct_seq,
            seq: 200,
            index: 3,
            t: SimTime(2_000),
            output,
            owner_session: 0,
            requesting_session: None,
            request_ref: None,
            as_of: None,
            position_side: None,
            legs: None,
            trigger: None,
            expired: false,
        })
    }

    fn adl(acct_seq: u64, position: i64, legs: Option<LegLots>) -> Arc<Record> {
        let mut r = (*rec(
            acct_seq,
            VenueOutput::Core(CoreOutput::AdlClose(AdlFill {
                exec: ExecId {
                    seq: Seq(200),
                    index: 3,
                },
                account: ACCOUNT,
                instrument: PERP,
                lots: Lots(4),
                position,
                cash: 1_234,
                at_mark: false,
            })),
        ))
        .clone();
        r.position_side = Some(Side::Buy);
        r.legs = legs;
        Arc::new(r)
    }

    fn drained(c: &mut OrderConn) -> Vec<serde_json::Value> {
        let (frames, close) = c.drain(None);
        assert!(!close);
        frames
            .iter()
            .map(|f| serde_json::from_str(f).expect("json"))
            .collect()
    }

    /// QA P74: with no session an ADL close is told as the report it is,
    /// then the position it left.
    #[test]
    fn an_account_view_hears_an_adl_close_before_its_position() {
        let (mut c, records) = viewer(false);
        records.try_push(adl(11, 2, None)).expect("room");
        assert_eq!(
            drained(&mut c),
            [
                serde_json::json!({
                    "type": "adlClose", "acctSeq": "11", "seq": "200", "index": 3, "t": "2000",
                    "session": 0, "replayed": false, "instrument": 42, "side": "buy",
                    "lots": "4", "position": "2", "cash": "1234", "atMark": false,
                }),
                serde_json::json!({
                    "type": "position", "seq": "200", "t": "2000", "instrument": 42, "lots": "2",
                }),
            ]
        );
    }

    /// In hedge mode it names the leg it closed, whose lots follow; the
    /// other leg is not told.
    #[test]
    fn an_adl_close_of_a_hedged_account_names_its_leg() {
        let (mut c, records) = viewer(true);
        let now = LegLots { long: 4, short: -2 };
        records.try_push(adl(11, 2, Some(now))).expect("room");
        let told = drained(&mut c);
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(
            (
                &told[0]["type"],
                &told[0]["positionSide"],
                &told[0]["position"]
            ),
            (&"adlClose".into(), &"long".into(), &"2".into())
        );
        assert_eq!(
            (&told[1]["type"], &told[1]["positionId"], &told[1]["lots"]),
            (&"position".into(), &"42:long".into(), &"4".into())
        );
    }

    /// A liquidation's start and end, and a mode set elsewhere, in the order
    /// of their records.
    #[test]
    fn an_account_view_hears_its_liquidation_and_its_mode() {
        let (mut c, records) = viewer(false);
        let started = LiquidationRecord::Started(CollateralView {
            account: ACCOUNT,
            cash_usdc: 0,
            xyz: 0,
            equity: 0,
            collateral: 0,
            im: 0,
            mm: 1,
            state: AccountState::ReduceOnly,
            debt: 0,
        });
        let ended = LiquidationRecord::Ended {
            account: ACCOUNT,
            outcome: Outcome::ClosedByAdl,
        };
        let mode = PositionModeChange {
            account: ACCOUNT,
            hedge: true,
        };
        for r in [
            rec(11, VenueOutput::Liquidation(started)),
            adl(12, 0, None),
            rec(13, VenueOutput::Liquidation(ended)),
            rec(14, VenueOutput::PositionModeChanged(mode)),
        ] {
            records.try_push(r).expect("room");
        }
        let told: Vec<_> = drained(&mut c)
            .iter()
            .map(|v| {
                let text = |k: &str| v[k].as_str().unwrap_or("").to_owned();
                (
                    text("type"),
                    text("acctSeq"),
                    text("state"),
                    text("outcome"),
                )
            })
            .collect();
        let row = |a: &str, b: &str, c: &str, d: &str| {
            (a.to_owned(), b.to_owned(), c.to_owned(), d.to_owned())
        };
        assert_eq!(
            told,
            [
                row("liquidationStatus", "11", "started", "none"),
                row("adlClose", "12", "", ""),
                row("position", "", "", ""),
                row("liquidationStatus", "13", "ended", "closedByAdl"),
                row("positionModeChanged", "14", "", ""),
            ]
        );
    }

    /// A connection with both hears each event once, whichever is ahead.
    #[test]
    fn an_event_is_told_once_by_the_report_or_by_the_view() {
        let mut t = Told::default();
        // The report first, then the view: the usual order.
        assert!(t.by_report(5, true, true));
        assert!(!t.by_view(5, false));
        // The view first, while the open waits for its answer.
        assert!(t.by_view(6, true));
        assert!(t.by_view(8, true));
        assert!(!t.by_report(6, true, true));
        assert!(t.by_report(7, false, true), "a fill is only a report");
        assert!(!t.by_report(8, true, true));
        // One the session never got, older than one it was told.
        assert!(t.by_report(10, true, true));
        assert!(t.by_view(9, false));
        assert!(!t.by_view(10, false));
        // With no view nothing is kept; what a queue passed is forgotten.
        assert!(t.by_report(11, true, false));
        assert!(t.by_report(12, true, true));
        assert!(t.by_view(13, false));
        assert!(t.by_report.is_empty());
        assert!(t.by_report(14, false, true));
        assert!(t.by_view.is_empty());
    }
}
