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

use std::sync::Arc;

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
    /// The `acctSeq` of the last position mode the connection was told: a
    /// mode reaches it by its session's reports and by its account view,
    /// and it hears it once (ADR 0028).
    mode_told: u64,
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
            mode_told: 0,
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
        let reason = match r {
            LogonRefused::SessionLimit => S1::SessionLimit,
            LogonRefused::IngressFull => S1::IngressFull,
            LogonRefused::Closed => S1::RunEnded,
        };
        vec![error(Some(id), reason.name().to_owned())]
    }

    /// Takes the token's one authentication for the logon.
    pub fn take_auth(&mut self) -> Option<Authenticated> {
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
        if let Some(s) = session {
            let sid = s.id();
            let k = scale(market);
            for r in reported {
                self.book.learn(sid, &r);
                if matches!(r.output, VenueOutput::PositionModeChanged(_)) {
                    self.mode_told = r.acct_seq;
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
                if matches!(r.output, VenueOutput::PositionModeChanged(_))
                    && r.acct_seq > self.mode_told
                {
                    self.mode_told = r.acct_seq;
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
