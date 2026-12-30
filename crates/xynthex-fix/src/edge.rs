//! The FIX edge: configuration, the CompID lookup, the connection task and
//! the accept loop (`docs/design/gateway.md` 12.2, 12.3, 7.2).

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use ironfix_core::types::CompId;
use ironfix_engine::{
    Acceptor, AcceptorRegistry, InboundValidation, LogonIdentity, LookupError, SessionConfig,
    SessionLookup, ValidationPolicy,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use xynthex_core::sessions::CloseReason;
use xynthex_gateway::auth::{Credentials, SignedTokenVerifier};
use xynthex_gateway::edge_limits::RateLimiter;
use xynthex_gateway::registry::Registry;
use xynthex_types::AccountId;

use crate::app::{CONNECTION, Context, FixApp, Live, ViewSource, close_reason_of};
use crate::definitions::{security_list, security_list_refused, security_status};
use crate::dictionary::xynthex_fix44;
use crate::inbound::{EdgeS1, OwnOrder, Rejected, ids_of};
use crate::outbound::{
    Report, end_marker, gap_marker, needs_tick, record_instrument, render, render_edge_reject,
    replayed,
};
use crate::pace::{Pace, Paced};
use crate::unused::{first_byte, reset_on_close};
use ironfix_core::MsgType;
use ironfix_engine::Connection;
use xynthex_core::orders::{OrderCommand, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::triggers::TriggerCommand;
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::reports::{ReplayCursor, SessionCommand};

/// The FIX edge's part of the gateway configuration (gateway.md 7.2, 12.3).
/// It holds no secret: the passwords are in the gateway's [`Credentials`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixConfig {
    /// `TargetCompID (56)` of every session: `XYNTHEX`.
    pub target_comp_id: String,
    /// Each client `SenderCompID` and the account it is declared for. An
    /// account lists at least `max_sessions` CompIDs.
    pub comp_ids: BTreeMap<String, AccountId>,
    /// The bound on the wait for an open's pairing (default 10 s).
    pub open_wait: Duration,
    /// The largest `HeartBtInt (108)` a client may ask for, in seconds
    /// (default [`DEFAULT_MAX_HEARTBEAT_SECS`]), well under the engine's
    /// 3 600; 0 is always refused.
    pub max_heartbeat_secs: u64,
    /// The most connections at once; more are refused at accept.
    pub max_connections: usize,
    /// The run's cash decimals, for `CashDecimals (20017)`.
    pub cash_decimals: u32,
    /// The XYZ base quantum as a published decimal, for `XyzQuantum (20018)`.
    pub xyz_quantum: String,
}

/// The default largest `HeartBtInt` a client may ask for.
pub const DEFAULT_MAX_HEARTBEAT_SECS: u64 = 120;

impl FixConfig {
    /// The account `comp_id` is declared for.
    #[must_use]
    pub fn account_of(&self, comp_id: &str) -> Option<AccountId> {
        self.comp_ids.get(comp_id).copied()
    }
}

/// The [`SessionLookup`] of the edge: a Logon from a declared CompID to
/// `XYNTHEX` gets a session, any other is refused by the engine.
pub struct CompIdLookup {
    app: Arc<FixApp>,
    config: Arc<FixConfig>,
    validation: InboundValidation,
}

impl std::fmt::Debug for CompIdLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompIdLookup").finish_non_exhaustive()
    }
}

#[async_trait]
impl SessionLookup<FixApp> for CompIdLookup {
    async fn lookup(
        &self,
        identity: &LogonIdentity,
    ) -> Result<Option<Acceptor<FixApp>>, LookupError> {
        let target = identity.target_comp_id().as_str();
        let sender = identity.sender_comp_id().as_str();
        if target != self.config.target_comp_id
            || (self.config.account_of(sender).is_none() && !self.app.allows_dynamic_comp_ids())
        {
            return Ok(None);
        }
        let ours = CompId::new(&self.config.target_comp_id)
            .map_err(|e| LookupError::new(e.to_string()))?;
        let theirs = CompId::new(sender).map_err(|e| LookupError::new(e.to_string()))?;
        let config = SessionConfig::new(ours, theirs, "FIX.4.4");
        Ok(Some(
            Acceptor::new(config, Arc::clone(&self.app))
                .with_inbound_validation(self.validation.clone()),
        ))
    }
}

/// What one connection task pushed when it ended (12.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionEnd {
    /// The handshake failed with no accepted open: nothing was pushed.
    Refused,
    /// The handshake failed after the open was accepted: one close,
    /// `Disconnect`.
    HandshakeFailed,
    /// The established session ended: one close with this reason.
    Closed(CloseReason),
}

/// Why the edge could not be built.
#[derive(Debug, thiserror::Error)]
pub enum FixError {
    /// The dictionary failed to load.
    #[error("the FIX 4.4 dictionary: {0}")]
    Dictionary(String),
    /// An account lists fewer CompIDs than its interactive sessions (its
    /// `max_sessions`, less the REST slot when the registry keeps it
    /// apart): its concurrent sessions need distinct CompIDs (12.3).
    #[error("account {account} lists {listed} CompIDs for {max_sessions} sessions")]
    TooFewCompIds {
        /// The account.
        account: u32,
        /// CompIDs listed.
        listed: usize,
        /// Its interactive sessions.
        max_sessions: u32,
    },
}

/// The FIX order entry edge.
pub struct FixEdge {
    registry: Arc<AcceptorRegistry<FixApp>>,
    app: Arc<FixApp>,
    connections: Arc<Semaphore>,
    max_connections: usize,
    accept_errors: AtomicU64,
}

impl std::fmt::Debug for FixEdge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixEdge")
            .field("max_connections", &self.max_connections)
            .finish_non_exhaustive()
    }
}

impl FixEdge {
    /// The edge over the gateway's session registry and configured secrets.
    ///
    /// # Errors
    ///
    /// [`FixError`] if the dictionary fails to load.
    pub fn new(
        registry: Arc<Registry>,
        credentials: Arc<Credentials>,
        config: FixConfig,
        views: Arc<dyn ViewSource>,
    ) -> Result<Self, FixError> {
        Self::new_with_verifier(registry, credentials, None, config, views)
    }

    /// The edge over the gateway's session registry, configured secrets, and an
    /// optional Ed25519 [`SignedTokenVerifier`] for dynamic `SenderCompID`
    /// public logons (ADR 0019).
    ///
    /// # Errors
    ///
    /// [`FixError`] if the dictionary fails to load or static CompIDs are
    /// insufficient.
    pub fn new_with_verifier(
        registry: Arc<Registry>,
        credentials: Arc<Credentials>,
        signed_verifier: Option<SignedTokenVerifier>,
        config: FixConfig,
        views: Arc<dyn ViewSource>,
    ) -> Result<Self, FixError> {
        // Each declared account with CompIDs lists at least one per
        // interactive session (12.3; review L6): the REST slot of ADR 0022
        // is no FIX session.
        let mut listed: std::collections::BTreeMap<AccountId, usize> =
            std::collections::BTreeMap::new();
        for account in config.comp_ids.values() {
            *listed.entry(*account).or_default() += 1;
        }
        for (account, n) in &listed {
            let sessions = registry.interactive_sessions(*account);
            if registry.account(*account).is_some() && *n < sessions as usize {
                return Err(FixError::TooFewCompIds {
                    account: account.0,
                    listed: *n,
                    max_sessions: sessions,
                });
            }
        }
        let dict = xynthex_fix44().map_err(|e| FixError::Dictionary(e.to_string()))?;
        let validation = InboundValidation::new(Arc::new(dict), ValidationPolicy::Reject);
        let config = Arc::new(config);
        let mut fix_app = FixApp::new(registry, credentials, Arc::clone(&config), views);
        if let Some(verifier) = signed_verifier {
            fix_app = fix_app.with_signed_verifier(verifier);
        }
        let app = Arc::new(fix_app);
        let lookup = CompIdLookup {
            app: Arc::clone(&app),
            config: Arc::clone(&config),
            validation,
        };
        let max_connections = config.max_connections;
        Ok(Self {
            registry: Arc::new(AcceptorRegistry::new().with_lookup(Arc::new(lookup))),
            app,
            connections: Arc::new(Semaphore::new(max_connections)),
            max_connections,
            accept_errors: AtomicU64::new(0),
        })
    }

    /// Serves one connection to its end and pushes at most one close for
    /// it (12.3, keyed by connection). Socketless tests call it on an
    /// in-memory stream.
    pub async fn serve_connection<S>(&self, stream: S) -> ConnectionEnd
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.serve_connection_from(stream, None).await
    }

    /// As [`Self::serve_connection`], from the TCP peer `peer` (the
    /// order entry limits' client address, issue #27).
    pub async fn serve_connection_from<S>(&self, stream: S, peer: Option<IpAddr>) -> ConnectionEnd
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let registry = Arc::clone(&self.registry);
        let app = Arc::clone(&self.app);
        let pace = Arc::new(Pace::default());
        let stream = Paced::new(stream, Arc::clone(&pace));
        let context = Context {
            peer,
            pace: Arc::clone(&pace),
            ..Context::default()
        };
        CONNECTION
            .scope(std::cell::RefCell::new(context), async move {
                let served = registry.serve_stream(stream).await;
                let opened = CONNECTION.with(|c| c.borrow_mut().opened.take());
                match (served, opened) {
                    (Err(_), None) => ConnectionEnd::Refused,
                    (Err(_), Some(session)) => {
                        close_off_runtime(&session, CloseReason::Disconnect);
                        ConnectionEnd::HandshakeFailed
                    }
                    (Ok(connection), opened) => {
                        let connection = Arc::new(connection);
                        pace.attach(&connection);
                        let live = CONNECTION.with(|c| c.borrow_mut().live.take());
                        match live {
                            Some((live, inbox)) => {
                                session_loop(&app, &connection, &live, inbox).await;
                                app.forget(connection.session_id(), &live);
                            }
                            None => connection.wait_closed().await,
                        }
                        let reason = close_reason_of(connection.close_reason().as_ref());
                        match opened {
                            Some(session) => {
                                close_off_runtime(&session, reason);
                                ConnectionEnd::Closed(reason)
                            }
                            // An established session always went through
                            // from_admin in this task; without an accepted
                            // open nothing is pushed.
                            None => ConnectionEnd::Refused,
                        }
                    }
                }
            })
            .await
    }

    /// The accept loop: at most `max_connections` connections at once; a
    /// connection over the limit is closed at accept, before any FIX byte.
    ///
    /// # Errors
    ///
    /// The listener failed.
    pub async fn run(self: Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
        self.run_on(listener).await
    }

    /// The accept loop over any [`Listen`]: a transient accept error (out
    /// of descriptors, an aborted connection) is counted, followed by a
    /// short pause, and the loop goes on; only an error that means the
    /// listener itself is gone ends it (review M3).
    ///
    /// # Errors
    ///
    /// The listener is gone.
    pub async fn run_on<L: Listen>(self: Arc<Self>, mut listener: L) -> std::io::Result<()> {
        loop {
            let (stream, peer) = match listener.accept_with_peer().await {
                Ok(accepted) => accepted,
                Err(e) if transient(&e) => {
                    self.accept_errors.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let Ok(permit) = Arc::clone(&self.connections).try_acquire_owned() else {
                drop(stream);
                continue;
            };
            let edge = Arc::clone(&self);
            let deadline = tokio::time::Instant::now() + self.registry.logon_timeout();
            tokio::spawn(async move {
                let Some(stream) = L::used(stream, deadline).await else {
                    return;
                };
                let _end = edge
                    .serve_connection_from(stream, peer.map(|p| p.ip()))
                    .await;
                drop(permit);
            });
        }
    }

    /// `AdlClose` records not rendered for a missing position side, a hub
    /// defect: `serve` reports it in `diag/` with
    /// [`FixEdge::accept_errors`] (XM4-16).
    #[must_use]
    pub fn adl_without_side(&self) -> u64 {
        self.app.adl_without_side.load(Ordering::Relaxed)
    }

    /// Sets the run's rate limiter (issue #27): every order entry message
    /// (`D`, `F`, `G`) of a session takes a token from its account's and
    /// its client address's buckets, which the other protocols share. Over
    /// a limit the message is rejected `RateLimited` (`8` or `9`, Text
    /// `RateLimited`). Only the first call takes effect.
    #[must_use]
    pub fn with_rate_limiter(self, limiter: RateLimiter) -> Self {
        let _ = self.app.limiter.set(limiter);
        self
    }

    /// Transient accept errors seen so far.
    #[must_use]
    pub fn accept_errors(&self) -> u64 {
        self.accept_errors.load(Ordering::Relaxed)
    }
}

/// The pause after a transient accept error.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(10);

/// Accept errors that pass: the listener is still there.
fn transient(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    matches!(
        e.kind(),
        K::ConnectionAborted | K::ConnectionReset | K::Interrupted | K::WouldBlock | K::TimedOut
    ) || e.raw_os_error().is_some_and(|code| {
        // Out of descriptors, buffers or memory: the libc values of the
        // target, so Linux and macOS behave the same (ENOBUFS is 105 on
        // one and 55 on the other).
        [libc::ENFILE, libc::EMFILE, libc::ENOBUFS, libc::ENOMEM].contains(&code)
    })
}

/// A source of accepted connections.
pub trait Listen: Send {
    /// The accepted stream.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    /// The next connection.
    fn accept(&mut self)
    -> impl std::future::Future<Output = std::io::Result<Self::Stream>> + Send;

    /// The next connection and its peer, if known (the order entry
    /// limits' client address, issue #27). By default the peer is unknown.
    fn accept_with_peer(
        &mut self,
    ) -> impl std::future::Future<Output = std::io::Result<(Self::Stream, Option<SocketAddr>)>> + Send
    {
        async move { self.accept().await.map(|s| (s, None)) }
    }

    /// The stream once its client has used it: `None`, and the connection
    /// closed, if it sent nothing by `deadline`. By default the stream is
    /// served at once, and the engine waits for the Logon.
    fn used(
        stream: Self::Stream,
        _deadline: tokio::time::Instant,
    ) -> impl std::future::Future<Output = Option<Self::Stream>> + Send {
        async move { Some(stream) }
    }
}

impl Listen for TcpListener {
    type Stream = tokio::net::TcpStream;
    async fn accept(&mut self) -> std::io::Result<Self::Stream> {
        self.accept_with_peer().await.map(|(s, _)| s)
    }

    async fn accept_with_peer(&mut self) -> std::io::Result<(Self::Stream, Option<SocketAddr>)> {
        let (stream, peer) = TcpListener::accept(self).await?;
        reset_on_close(&stream);
        Ok((stream, Some(peer)))
    }

    async fn used(stream: Self::Stream, deadline: tokio::time::Instant) -> Option<Self::Stream> {
        first_byte(&stream, deadline).await.then_some(stream)
    }
}

/// Pushes a session's close without blocking the async runtime (review
/// M2): `try_close` never waits; when the ingress reserve is full the
/// registry defers it and pushes it, with this reason, at a later notice.
/// It is the session's one close either way.
fn close_off_runtime(session: &xynthex_gateway::registry::GatewaySession, reason: CloseReason) {
    let _ = session.try_close(reason);
}

/// Writes one report to the connection.
async fn send(connection: &Connection, report: &Report) {
    let Ok(msg_type) = report.msg_type.parse::<MsgType>() else {
        return;
    };
    let mut message = connection.acquire(msg_type);
    for (tag, value) in &report.fields {
        message.push_str(*tag, value);
    }
    let _ = connection.send(message).await;
}

/// How often a session looks for the run's end, as the SBE edge does.
const RUN_END_POLL: Duration = Duration::from_millis(5);

/// Returns once the run has ended for the gateway.
async fn run_ended(app: &FixApp) {
    let mut tick = tokio::time::interval(RUN_END_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    while !app.run_ended() {
        tick.tick().await;
    }
}

/// The `RunEnded` rejects of the session's commands the run ended before
/// dispatching (4.3), in push order. Their `ExecID (17)` is `R` and the
/// command's trace: their `MsgSeqNum` is not kept.
fn undispatched(live: &Live, owner: u32) -> Vec<Report> {
    let catalog = FixApp::catalog_of(live);
    live.gateway
        .pending_commands()
        .into_iter()
        // No FIX message sets the position mode (ADR 0028).
        .filter(|(_, command, _)| !matches!(command, SessionCommand::PositionMode { .. }))
        .map(|(trace, command, request)| {
            let (cl_ord_id, orig_cl_ord_id) = ids_of(&request);
            let (msg_type, order_id) = match command {
                SessionCommand::Order(OrderCommand::New(_))
                | SessionCommand::Trigger(TriggerCommand::Place(_)) => ("D", None),
                SessionCommand::Order(OrderCommand::Replace(r)) => ("G", Some(r.order.0)),
                SessionCommand::Order(OrderCommand::MassCancel(_)) => ("q", None),
                SessionCommand::Order(OrderCommand::Cancel(c)) => ("F", Some(c.order.0)),
                SessionCommand::Trigger(_) | SessionCommand::PositionMode { .. } => ("F", None),
            };
            let mut echo = Vec::new();
            if let Some(id) = request.instrument {
                if let Some(listed) = catalog.get(&id) {
                    echo.push((55, listed.symbol.clone()));
                }
                echo.push((48, id.0.to_string()));
                echo.push((22, "8".to_owned()));
            }
            if let Some(side) = request.side {
                echo.push((54, if side == Side::Buy { "1" } else { "2" }.to_owned()));
            }
            if msg_type == "q" {
                let all = request.instrument.is_none();
                echo.push((530, if all { "7" } else { "1" }.to_owned()));
            }
            let rejected = Rejected {
                s1: EdgeS1::RunEnded,
                msg_type: msg_type.into(),
                cl_ord_id,
                orig_cl_ord_id,
                order_id: order_id.map(|o| o.to_string()),
                echo,
            };
            let mut report = render_edge_reject(&rejected, owner, 0);
            for (_, value) in report.fields.iter_mut().filter(|(t, _)| *t == 17) {
                *value = format!("R{trace}");
            }
            report
        })
        .collect()
}

/// An established session (12.6): the records the hub queues for it,
/// rendered in order, and the edge rejects of its inbound messages, until
/// the connection closes. The session's own `Accepted` records feed its
/// `ClOrdId` map (S5) before their `8` is written.
async fn session_loop(
    app: &FixApp,
    connection: &Connection,
    live: &Live,
    mut inbox: tokio::sync::mpsc::UnboundedReceiver<Report>,
) {
    let me = live.gateway.id().0;
    // At most one record taken from the queue and not yet written: one whose
    // instrument the session's catalog does not know, waiting for a refresh
    // to learn it (nothing is rendered with a guessed
    // tick). While it waits nothing more is taken, so later records stay in
    // the bounded queue, whose overflow closes the session `SlowConsumer`
    // (8.3, I13).
    let mut blocked: Option<Held> = None;
    // The answer to the `U1` being served (12.8): at most 1,000 records and
    // two markers, taken from the store only while the live queue is below
    // half its capacity (S7) and only once the previous answer is written.
    let mut answer: std::collections::VecDeque<Held> = std::collections::VecDeque::new();
    let mut replay: Option<Replay> = None;
    // The session's definition subscription (12.5, `263 = 1`), if any.
    let mut listing = Listings::default();
    // The run's end (12.3): seen once, then the records already queued are
    // written and the client is logged out.
    let run_end = run_ended(app);
    tokio::pin!(run_end);
    let mut ended = false;
    loop {
        // The logon's token was revoked (issue #26) or expired: the session is closed
        // `Operator` and the client logged out with the reason.
        if let Some(reason) = live
            .revocation
            .as_ref()
            .and_then(xynthex_gateway::auth::RevocationWatch::ended)
        {
            close_off_runtime(&live.gateway, CloseReason::Operator);
            let _ = connection.logout_with_text(reason).await;
            connection.wait_closed().await;
            listing.close();
            return;
        }
        listing.serve(app, connection, live).await;
        // A queue the hub marked slow (8.3, I13): the session is closed
        // `SlowConsumer` (the one close, if no other was taken first) and the
        // client is logged out with that reason.
        if live.gateway.reports().state() == xynthex_gateway::outbound::OutboundState::Slow {
            if live.gateway.reports().take_slow_close() {
                close_off_runtime(&live.gateway, CloseReason::SlowConsumer);
            }
            let _ = connection.logout_with_text("SlowConsumer").await;
            connection.wait_closed().await;
            return;
        }
        if replay.is_none()
            && answer.is_empty()
            && let Some((req, from)) = live
                .replays
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()
        {
            match live.gateway.store() {
                Some(store) => {
                    replay = Some(Replay {
                        cursor: ReplayCursor::new(store, from),
                        req,
                        left: REPLAY_MAX,
                    });
                }
                None => answer.push_back(Held::End(end_marker(&req, from - 1, 0))),
            }
        }
        // One slice of the answer at a time, each taken only while the live
        // queue is below half its capacity, with the live queue drained
        // between slices: a replay cannot push the live
        // queue into `SlowConsumer`.
        if answer.is_empty()
            && let Some(r) = &mut replay
            && let Some(step) = r
                .cursor
                .step(live.gateway.reports(), REPLAY_SLICE.min(r.left))
        {
            if let Some(oldest) = step.gap {
                answer.push_back(Held::Marker(gap_marker(&r.req, oldest)));
            }
            let n = step.records.len();
            for record in step.records {
                answer.push_back(Held::Replay(record, r.req.clone()));
            }
            r.left -= n;
            if r.left == 0 || n == 0 || step.through >= step.latest {
                answer.push_back(Held::End(end_marker(&r.req, step.through, step.latest)));
                replay = None;
            }
        }
        let mut refreshed = false;
        let mut answered = false;
        let mut taken_over = false;
        while let Some(item) = blocked
            .take()
            .or_else(|| answer.pop_front())
            .or_else(|| live.gateway.reports().pop().map(Held::Live))
        {
            if let Some(id) = item.record().and_then(record_instrument) {
                let known = |live: &Live| {
                    live.catalog
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains_key(&id)
                };
                if !known(live) && !refreshed {
                    refreshed = true;
                    answered = app.refresh(live).await;
                }
                // A refusal waits only for the hub's answer: the instrument
                // it names may never exist (QA P2).
                let writable = answered && !item.record().is_some_and(needs_tick);
                if !known(live) && !writable {
                    blocked = Some(item);
                    break;
                }
            }
            let catalog = FixApp::catalog_of(live);
            let report = match item {
                Held::Live(record) => {
                    // The last record a taken over session hears (S6 item 3).
                    taken_over |= live.gateway.taken_over()
                        && matches!(record.output, VenueOutput::SessionClosed { session, .. } if session.0 == me);
                    note_own_order(live, &record, me);
                    count_defects(app, &record);
                    render(
                        &record,
                        &catalog,
                        Some(live.gateway.id()),
                        app.cash_decimals(),
                    )
                }
                Held::Replay(record, req) => {
                    render(&record, &catalog, None, app.cash_decimals()).map(|r| replayed(r, &req))
                }
                Held::Marker(report) => Some(report),
                Held::End(report) => {
                    let _ = live.recoveries.try_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |n| n.checked_sub(1),
                    );
                    Some(report)
                }
            };
            if let Some(report) = report {
                send(connection, &report).await;
            }
        }
        // Another logon took the session over (5.2 step 2a): the client is
        // told and logged out, or it would go on sending to a closed session
        // and hold its CompID (QA P44).
        if taken_over {
            while let Ok(report) = inbox.try_recv() {
                send(connection, &report).await;
            }
            listing.close();
            let _ = connection
                .logout_with_text(crate::app::s1::SESSION_TAKEN_OVER)
                .await;
            connection.wait_closed().await;
            return;
        }
        if ended {
            while let Ok(report) = inbox.try_recv() {
                send(connection, &report).await;
            }
            for report in undispatched(live, me) {
                send(connection, &report).await;
            }
            listing.close();
            let _ = connection.logout_with_text(crate::app::s1::RUN_ENDED).await;
            connection.wait_closed().await;
            return;
        }
        // A pending `U1` is taken as soon as the previous answer is written.
        let pending = !live
            .replays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let retry = async {
            if blocked.is_some() {
                tokio::time::sleep(HELD_RETRY).await;
            } else if replay.is_some() || pending {
                // The next slice or request, as soon as the live queue
                // allows it.
                tokio::task::yield_now().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = connection.wait_closed() => {
                listing.close();
                return;
            }
            () = &mut run_end => ended = true,
            () = live.wake.notified() => {}
            () = retry => {}
            Some(report) = inbox.recv() => send(connection, &report).await,
        }
    }
}

/// The most market data messages a definition subscription holds before
/// the hub drops it (the subscriber policy, 8.3); the edge then subscribes
/// again and sends a fresh snapshot.
const LISTING_CAPACITY: usize = 1 << 16;

/// A session's definition subscription (12.5).
#[derive(Default)]
struct Listings {
    sub: Option<Subscription>,
}

/// A definition subscription: its queue, its `SecurityReqID`, and the
/// specs it has sent with their statuses, for the `f` of a status change.
type Subscription = (
    xynthex_gateway::outbound::Outbound<Arc<xynthex_gateway::feeds::MdMessage>>,
    String,
    std::collections::BTreeMap<
        xynthex_types::InstrumentId,
        (
            xynthex_types::ValidatedSpec,
            xynthex_core::router::InstrumentStatus,
        ),
    >,
);

impl Listings {
    fn close(&mut self) {
        if let Some((queue, ..)) = self.sub.take() {
            queue.close();
        }
    }

    /// Answers the session's `x` requests and writes what its subscription
    /// released: a `y` for each new instrument, an `f` for each status
    /// change. A subscription the hub dropped for falling behind is
    /// renewed with a fresh snapshot, which carries every status.
    async fn serve(&mut self, app: &FixApp, connection: &Connection, live: &Live) {
        loop {
            let ask = live
                .lists
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front();
            let Some(req) = ask else {
                break;
            };
            if req.updates {
                self.close();
                self.subscribe(app, connection, live, req.req_id).await;
            } else {
                let answer = app.definitions(live).await;
                send(
                    connection,
                    &list_answer(&req.req_id, live.next_response(), &answer),
                )
                .await;
            }
            let _ = live
                .list_asks
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
        }
        let dropped = self
            .sub
            .as_ref()
            .is_some_and(|(q, ..)| q.state() == xynthex_gateway::outbound::OutboundState::Dropped);
        if dropped && let Some((_, req, _)) = self.sub.take() {
            self.subscribe(app, connection, live, req).await;
        }
        let Some((queue, req, specs)) = &mut self.sub else {
            return;
        };
        let mut reports = Vec::new();
        while let Some(m) = queue.pop() {
            match &*m {
                xynthex_gateway::feeds::MdMessage::Definition { spec, .. } => {
                    let s = spec.spec();
                    live.catalog
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(s.id, crate::app::listed_of(s));
                    // A new instrument is active (13.2).
                    let status = xynthex_core::router::InstrumentStatus::Active;
                    specs.insert(s.id, (spec.clone(), status));
                    reports.push(security_list(req, live.next_response(), [(s, status)]));
                }
                xynthex_gateway::feeds::MdMessage::Status {
                    instrument, status, ..
                } => {
                    if let Some((spec, known)) = specs.get_mut(instrument) {
                        *known = *status;
                        reports.push(security_status(req, spec.spec(), *status));
                    }
                }
                _ => {}
            }
        }
        for report in &reports {
            send(connection, report).await;
        }
    }

    async fn subscribe(&mut self, app: &FixApp, connection: &Connection, live: &Live, req: String) {
        let wake = Arc::clone(&live.wake);
        let queue = xynthex_gateway::outbound::Outbound::new(
            xynthex_gateway::outbound::ConnectionKind::Subscriber,
            LISTING_CAPACITY,
            move || wake.notify_one(),
        );
        let answer = app.subscribe(live, queue.clone()).await;
        send(
            connection,
            &list_answer(&req, live.next_response(), &answer),
        )
        .await;
        match answer {
            crate::app::Definitions::Released(defs) => {
                let specs = defs
                    .into_iter()
                    .map(|(s, status)| (s.spec().id, (s, status)))
                    .collect();
                self.sub = Some((queue, req, specs));
            }
            _ => queue.close(),
        }
    }
}

/// The `y` of an `x` answer: the instruments with their statuses, an empty
/// list for an account with no feed, or a refusal: `IngressFull` when the
/// hub did not answer, `SessionLimit:subscribers` when the feed has its
/// most subscribers (12.5).
fn list_answer(req: &str, id: u64, answer: &crate::app::Definitions) -> Report {
    match answer {
        crate::app::Definitions::Released(defs) => {
            security_list(req, id, defs.iter().map(|(s, status)| (s.spec(), *status)))
        }
        crate::app::Definitions::UnknownFeed => security_list(req, id, std::iter::empty()),
        crate::app::Definitions::NoAnswer => security_list_refused(req, id, "IngressFull"),
        crate::app::Definitions::Full => security_list_refused(req, id, "SessionLimit:subscribers"),
    }
}

/// Counts a record the renderer refuses for a hub defect: an `AdlClose`
/// without the side of the position before it (S7).
fn count_defects(app: &FixApp, record: &xynthex_gateway::reports::Record) {
    if matches!(record.output, VenueOutput::Core(CoreOutput::AdlClose(_)))
        && record.position_side.is_none()
    {
        app.adl_without_side.fetch_add(1, Ordering::Relaxed);
    }
}

/// The most records in one `U1` answer (S7).
const REPLAY_MAX: usize = 1_000;

/// The records of an answer taken from the store at once.
const REPLAY_SLICE: usize = 64;

/// The `U1` being answered.
struct Replay {
    cursor: ReplayCursor,
    req: String,
    /// Records the answer may still hold.
    left: usize,
}

/// One item the connection task writes.
enum Held {
    /// A record from the session's live queue.
    Live(Arc<xynthex_gateway::reports::Record>),
    /// A record replayed for a `U1`, with its `AccountReportReqID`.
    Replay(Arc<xynthex_gateway::reports::Record>, String),
    /// A `U2` gap marker.
    Marker(Report),
    /// The end `U2` of an answer: once written, the request is done.
    End(Report),
}

impl Held {
    fn record(&self) -> Option<&xynthex_gateway::reports::Record> {
        match self {
            Self::Live(r) | Self::Replay(r, _) => Some(r),
            Self::Marker(_) | Self::End(_) => None,
        }
    }
}

/// How often a session retries the records it holds for an unknown
/// instrument.
const HELD_RETRY: Duration = Duration::from_millis(100);

/// The session's `ClOrdId` map (S5): an own `Accepted` adds the order
/// before its `8` is written, an own `Replaced` the session requested
/// renames it to the replace's `ClOrdID` (strict FIX 4.4 chaining), and a
/// terminal `Done` removes it.
fn note_own_order(live: &Live, record: &xynthex_gateway::reports::Record, me: u32) {
    let mut orders = live
        .orders
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    bind_own_order(&mut orders, record, me);
    // The core answered the session's `D` or `G`: its `ClOrdID` is no
    // longer pending (bound above if accepted). Only that
    // answer: an `F`'s answer never frees a name a pending `G` holds.
    if record.requesting_session.map(|s| s.0) == Some(me)
        && answers_new_or_replace(&record.output)
        && let Some(name) = record
            .request_ref
            .as_ref()
            .and_then(|r| crate::inbound::ids_of(r).0)
            .and_then(|c| crate::numbers::cl_ord_id(&c))
        // A refused trigger cancel names the trigger, not the `F`: it
        // answers no `D`, so it frees nothing.
        && !matches!(
            &record.output,
            VenueOutput::Trigger(xynthex_core::triggers::TriggerEvent::Rejected { cl_ord_id, .. })
                if *cl_ord_id != name
        )
    {
        orders.release(&name);
    }
}

/// Whether `output` is the core's answer to a `New` or a `Replace`: the
/// outputs that end a pending `ClOrdID` (S5).
const fn answers_new_or_replace(output: &VenueOutput) -> bool {
    matches!(
        output,
        VenueOutput::Core(
            CoreOutput::Accepted { .. }
                | CoreOutput::Rejected { .. }
                | CoreOutput::Replaced { .. }
                | CoreOutput::ReplaceRejected { .. }
        ) | VenueOutput::Trigger(
            xynthex_core::triggers::TriggerEvent::Accepted { .. }
                | xynthex_core::triggers::TriggerEvent::Rejected { .. }
        )
    )
}

fn bind_own_order(
    orders: &mut crate::inbound::OwnOrders,
    record: &xynthex_gateway::reports::Record,
    me: u32,
) {
    // The session's triggers (XM8-15b): named from their `Accepted` until
    // they fire or are cancelled.
    if let VenueOutput::Trigger(e) = &record.output {
        use xynthex_core::triggers::TriggerEvent;
        match e {
            TriggerEvent::Accepted { id, trigger }
                if trigger.owner
                    == xynthex_core::orders::Owner::Session(xynthex_types::SessionId(me)) =>
            {
                orders.trigger_accepted(trigger.cl_ord_id, *id);
            }
            TriggerEvent::Fired { id, .. } => orders.trigger_ended(*id),
            TriggerEvent::Cancelled { id, .. } => orders.trigger_cancelled(*id),
            _ => {}
        }
        return;
    }
    let Some(a) = record.as_of.as_ref() else {
        return;
    };
    if a.owner_session != me {
        return;
    }
    match &record.output {
        VenueOutput::Core(CoreOutput::Accepted { .. }) => {
            orders.accepted(
                a.cl_ord_id,
                OwnOrder {
                    order: a.order,
                    instrument: a.instrument,
                    side: a.side,
                    leg: a.leg,
                },
            );
        }
        VenueOutput::Core(CoreOutput::Replaced { .. })
            if record.requesting_session.map(|s| s.0) == Some(me) =>
        {
            let new = record
                .request_ref
                .as_ref()
                .and_then(|r| crate::inbound::ids_of(r).0)
                .and_then(|c| crate::numbers::cl_ord_id(&c));
            if let Some(new) = new {
                orders.replaced(a.order, new);
            }
        }
        VenueOutput::Core(CoreOutput::Done { .. }) => orders.done(a.order),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_accept_errors_use_the_target_errno_values() {
        for code in [libc::ENFILE, libc::EMFILE, libc::ENOBUFS, libc::ENOMEM] {
            assert!(
                transient(&std::io::Error::from_raw_os_error(code)),
                "{code}"
            );
        }
        assert!(transient(&std::io::Error::from(
            std::io::ErrorKind::ConnectionAborted
        )));
        assert!(!transient(&std::io::Error::from_raw_os_error(libc::EBADF)));
        assert!(!transient(&std::io::Error::other("listener gone")));
    }
}
