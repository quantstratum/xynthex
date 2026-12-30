//! SBE order entry over FIXP (`docs/design/gateway.md` 13.6; XM4-13b):
//! the IronFix `FixpAcceptor` (`ironfix-engine` 0.5.2, feature `fixp`)
//! behind this crate's own accept loop.
//!
//! - **Negotiate** checks the `Credentials` (100) payload: a declared
//!   external account with an `sbe_secret`, compared in constant time by
//!   `xynthex_gateway::Credentials`; the client flow `Idempotent` or
//!   `Unsequenced`. Nothing is pushed. Credentials are never logged.
//! - **Establish** names the same account, takes the registry's logon
//!   (the account's `max_sessions`, `SessionOpen` with the client's `cod`)
//!   and waits for the core's answer: `Accept`, or EstablishmentReject
//!   `Unspecified` with the S1 name. One FIXP connection is one session.
//! - **Messages** become one ingress item each ([`crate::orders`]), or an
//!   `EdgeReject`; a `ReportReplayRequest` reads the account's store a
//!   bounded step at a time while the live queue is below half (S7).
//! - **The close** (13.6.5): a peer Terminate waits for the session's
//!   commands to dispatch (or `close_drain`), then `Logout`, so the acks of
//!   orders sent just before it reach the session (S6); a keepalive lapse
//!   is `HeartbeatTimeout`, a protocol violation or a lost transport
//!   `Disconnect`, a dropped report queue `SlowConsumer` (the edge then
//!   terminates). At the seal: `RunEnded` (124), then Terminate.
//! - **Limits** as WS: a connection cap at accept, the handshake within
//!   `auth_timeout` of accept, `fixp_max_message` as the SOFH ceiling
//!   (before Negotiate), and a write deadline.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use ironfix_engine::fixp::{
    EstablishRequest, EstablishmentDecision, FixpAcceptor, FixpApplication, FixpConnection,
    FixpInbound, NegotiateRequest, NegotiationDecision,
};
use ironfix_fixp::{
    EstablishmentRejectCode, Event, FixpConfig, FlowType, NegotiationRejectCode,
    SessionId as FixpId, TerminatedBy,
};
use ironsbe_core::decoder::SbeDecoder;
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc, oneshot};
use xynthex_core::sessions::CloseReason;
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::auth::{RevocationWatch, SignedTokenVerifier, TokenGrant, now_unix_secs};
use xynthex_gateway::edge_limits::RateLimiter;
use xynthex_gateway::outbound::OutboundState;
use xynthex_gateway::registry::{GatewaySession, LogonOutcome, LogonRefused, Registry};
use xynthex_gateway::reports::{Record, ReplayCursor};
use xynthex_gateway::s1::S1;
use xynthex_gateway::{Authenticated, Credentials};
use xynthex_types::{AccountId, Decimal, InstrumentId};

use crate::codec;
use crate::orders::{self, OrderBookOfSession, Request};
use crate::render;
use crate::unused::{first_byte, reset_on_close};

/// The reason of the Terminate of a session another logon of its account
/// took over (gateway.md 5.2 step 2a), as the FIX `Text`.
const SESSION_TAKEN_OVER: &str = "SessionTakenOver";

/// The edge's settings (gateway configuration, 7.2 and 13).
#[derive(Debug, Clone)]
pub struct FixpEdgeConfig {
    /// Where to listen: loopback by default.
    pub listen: SocketAddr,
    /// Connections over it are closed at accept.
    pub max_connections: usize,
    /// From accept: Negotiate and Establish (with the core's answer) by
    /// then, or the connection is closed (`handshake_timeout`).
    pub auth_timeout: Duration,
    /// The SOFH frame ceiling (default 4 KiB, 13).
    pub fixp_max_message: u32,
    /// A frame not written by then ends the transport.
    pub write_timeout: Duration,
    /// A client Terminate waits at most this long for in-flight commands.
    pub close_drain: Duration,
    /// The server's keepalive interval.
    pub keepalive: Duration,
    /// The run's rate limiter (issue #27), shared with the other edges:
    /// every order entry message (not a `ReportReplayRequest`) takes a
    /// token from its account's and its client address's buckets; over a
    /// limit it is an `EdgeReject` with reason 6 `RateLimited`. Disabled
    /// by default.
    pub rate_limiter: RateLimiter,
}

impl Default for FixpEdgeConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            max_connections: 256,
            auth_timeout: Duration::from_secs(10),
            fixp_max_message: 4 * 1024,
            write_timeout: Duration::from_secs(5),
            close_drain: Duration::from_secs(2),
            keepalive: Duration::from_secs(1),
            rate_limiter: RateLimiter::default(),
        }
    }
}

/// The run constants `SessionInfo` (110) carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderRunInfo {
    /// `c_q = 10^-cashDecimals` USDC.
    pub cash_decimals: u32,
    /// The base quantum of `xyz`.
    pub xyz_quantum: Decimal,
}

/// `k_cash` per instrument, for `cumCash` in quanta.
pub type Scale = Arc<dyn Fn(InstrumentId) -> Option<u128> + Send + Sync>;

/// What a connection task hears from the callbacks.
enum ToConn {
    Message(FixpInbound),
    /// The peer terminated: drain, then `Logout`.
    PeerTerminated,
    /// Close at once with this reason.
    CloseNow(CloseReason),
    /// The transport is gone.
    Closed,
}

/// A connection between its Negotiate and its close.
struct Conn {
    account: AccountId,
    cod: u8,
    session: Option<GatewaySession>,
    wake: Arc<Notify>,
    tx: Option<mpsc::Sender<ToConn>>,
    /// The Establish's signed token, watched: its revocation wakes the
    /// connection task, which terminates the session (issue #26).
    revocation: Option<RevocationWatch>,
}

struct App {
    registry: Arc<Registry>,
    credentials: Arc<Credentials>,
    signed_verifier: Option<SignedTokenVerifier>,
    cfg: FixpEdgeConfig,
    run: OrderRunInfo,
    scale: Scale,
    unscaled: Arc<AtomicU64>,
    conns: Mutex<HashMap<FixpId, Conn>>,
    /// The client address of each established session, when known (the
    /// accept loop learns it once the session is established).
    peers: Peers,
}

/// Client addresses by session, for the order entry limits.
type Peers = Arc<Mutex<HashMap<FixpId, IpAddr>>>;

/// The `Credentials` (100) of a Negotiate or Establish: the account, the
/// `cod` byte, and the secret's check.
fn credentials(c: Option<&ironfix_fixp::Credentials>) -> Option<(AccountId, u8, Vec<u8>)> {
    let d = codec::CredentialsDecoder::decode(c?.expose()).ok()?;
    let secret = d.secret().ok()?.to_vec();
    Some((AccountId(d.account()), d.cod(), secret))
}

impl App {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<FixpId, Conn>> {
        self.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn authenticate(&self, account: AccountId, secret: &[u8]) -> Option<Authenticated> {
        self.authenticate_grant(account, secret)
            .map(|(auth, _)| auth)
    }

    /// As [`Self::authenticate`], with the signed token's grant for the
    /// session's revocation watch (issue #26).
    fn authenticate_grant(
        &self,
        account: AccountId,
        secret: &[u8],
    ) -> Option<(Authenticated, Option<TokenGrant>)> {
        // A declared or dynamically registered external account only.
        self.registry.account(account)?;
        if let Some(verifier) = &self.signed_verifier
            && let Ok(token) = std::str::from_utf8(secret)
            && let Some((auth, grant)) =
                verifier.authenticate_grant(account, token, now_unix_secs())
        {
            return Some((auth, Some(grant)));
        }
        self.credentials
            .authenticate(account, secret)
            .map(|auth| (auth, None))
    }

    fn send_to(&self, id: FixpId, m: ToConn) {
        let tx = self.lock().get(&id).and_then(|c| c.tx.clone());
        if let Some(tx) = tx {
            let _ = tx.try_send(m);
        }
    }
}

#[async_trait]
impl FixpApplication for App {
    async fn on_negotiate(&self, request: &NegotiateRequest) -> NegotiationDecision {
        let reject = |code| NegotiationDecision::Reject {
            code,
            reason: String::new(),
        };
        let Some((account, cod, secret)) = credentials(request.credentials.as_ref()) else {
            return reject(NegotiationRejectCode::Credentials);
        };
        if orders::cod(cod).is_none() || self.authenticate(account, &secret).is_none() {
            return reject(NegotiationRejectCode::Credentials);
        }
        if !matches!(
            request.client_flow,
            FlowType::Idempotent | FlowType::Unsequenced
        ) {
            return reject(NegotiationRejectCode::FlowTypeNotSupported);
        }
        self.lock().insert(
            request.session_id,
            Conn {
                account,
                cod,
                session: None,
                wake: Arc::new(Notify::new()),
                tx: None,
                revocation: None,
            },
        );
        NegotiationDecision::Accept {
            server_flow: FlowType::Recoverable,
            credentials: None,
        }
    }

    async fn on_establish(&self, request: &EstablishRequest) -> EstablishmentDecision {
        let reject = |code, reason: &str| EstablishmentDecision::Reject {
            code,
            reason: reason.to_owned(),
        };
        let negotiated = self
            .lock()
            .get(&request.session_id)
            .map(|c| (c.account, Arc::clone(&c.wake)));
        let Some((account, wake)) = negotiated else {
            return reject(EstablishmentRejectCode::Unnegotiated, "");
        };
        let Some((named, cod, secret)) = credentials(request.credentials.as_ref()) else {
            return reject(EstablishmentRejectCode::Credentials, "");
        };
        if named != account {
            return reject(EstablishmentRejectCode::Credentials, "");
        }
        let Some((auth, grant)) = self.authenticate_grant(account, &secret) else {
            return reject(EstablishmentRejectCode::Credentials, "");
        };
        let Some(flag) = orders::cod(cod) else {
            return reject(EstablishmentRejectCode::Credentials, "");
        };
        let pending = match self
            .registry
            .logon_with(auth, flag, move || wake.notify_one())
        {
            Ok(p) => p,
            Err(r) => {
                let name = match r {
                    LogonRefused::SessionLimit => S1::SessionLimit,
                    LogonRefused::IngressFull => S1::IngressFull,
                    LogonRefused::Closed => S1::RunEnded,
                };
                return reject(EstablishmentRejectCode::Unspecified, name.name());
            }
        };
        // The core's answer, within the handshake budget; a pending logon
        // dropped on expiry is closed by its guard if the core opens it.
        let wait = self.cfg.auth_timeout;
        let outcome = tokio::task::spawn_blocking(move || pending.wait_timeout(wait).ok())
            .await
            .ok()
            .flatten();
        match outcome {
            Some(LogonOutcome::Opened(s)) => {
                if let Some(c) = self.lock().get_mut(&request.session_id) {
                    c.cod = cod;
                    c.session = Some(s);
                    c.revocation = self.signed_verifier.as_ref().zip(grant).map(|(v, g)| {
                        let wake = Arc::clone(&c.wake);
                        v.watch(g, move || wake.notify_one())
                    });
                }
                EstablishmentDecision::Accept
            }
            Some(LogonOutcome::Rejected(r)) => reject(
                EstablishmentRejectCode::Unspecified,
                xynthex_gateway::s1::Reason::from(r).name.name(),
            ),
            Some(LogonOutcome::RunEnded) => {
                reject(EstablishmentRejectCode::Unspecified, S1::RunEnded.name())
            }
            // No answer within the bound: the name FIX uses for an open
            // that times out (12.3), so the clients see one rule.
            None => reject(
                EstablishmentRejectCode::Unspecified,
                S1::SessionLimit.name(),
            ),
        }
    }

    async fn on_established(&self, connection: FixpConnection) {
        let id = connection.session_id();
        let (tx, rx) = mpsc::channel(1024);
        let parts = {
            let mut conns = self.lock();
            conns.get_mut(&id).and_then(|c| {
                c.tx = Some(tx);
                let revocation = c.revocation.take();
                c.session
                    .clone()
                    .map(|s| (s, c.cod, Arc::clone(&c.wake), revocation))
            })
        };
        let Some((session, cod, wake, revocation)) = parts else {
            let _ = connection.terminate("no session").await;
            return;
        };
        let task = ConnTask {
            peers: Arc::clone(&self.peers),
            conn: connection,
            session,
            cod,
            wake,
            revocation,
            rx,
            registry: Arc::clone(&self.registry),
            cfg: self.cfg.clone(),
            run: self.run.clone(),
            scale: Arc::clone(&self.scale),
            unscaled: Arc::clone(&self.unscaled),
        };
        tokio::spawn(task.run());
    }

    async fn on_message(&self, session_id: FixpId, message: FixpInbound) {
        let tx = self.lock().get(&session_id).and_then(|c| c.tx.clone());
        if let Some(tx) = tx {
            // Bounded: a client that floods waits for the task.
            let _ = tx.send(ToConn::Message(message)).await;
        }
    }

    async fn on_event(&self, session_id: Option<FixpId>, event: &Event) {
        let Some(id) = session_id else { return };
        let m = match event {
            Event::Terminated {
                by: TerminatedBy::Peer,
                ..
            } => ToConn::PeerTerminated,
            Event::KeepaliveLapsed => ToConn::CloseNow(CloseReason::HeartbeatTimeout),
            Event::ProtocolViolation { .. } => ToConn::CloseNow(CloseReason::Disconnect),
            _ => return,
        };
        self.send_to(id, m);
    }

    async fn on_closed(&self, session_id: Option<FixpId>) {
        let Some(id) = session_id else { return };
        let conn = self.lock().remove(&id);
        match conn {
            Some(Conn { tx: Some(tx), .. }) => {
                let _ = tx.send(ToConn::Closed).await;
            }
            // Established but never handed to a task, or not established:
            // a session the registry opened is closed by its guard on drop.
            Some(Conn {
                session: Some(s), ..
            }) => {
                let _ = s.try_close(CloseReason::Disconnect);
            }
            _ => {}
        }
    }
}

/// One established connection's task: reports out, requests in, the
/// recovery and the close.
struct ConnTask {
    peers: Peers,
    conn: FixpConnection,
    session: GatewaySession,
    cod: u8,
    wake: Arc<Notify>,
    /// The token's revocation watch (issue #26), if a signed token.
    revocation: Option<RevocationWatch>,
    rx: mpsc::Receiver<ToConn>,
    registry: Arc<Registry>,
    cfg: FixpEdgeConfig,
    run: OrderRunInfo,
    scale: Scale,
    unscaled: Arc<AtomicU64>,
}

impl ConnTask {
    async fn send(&self, frame: Vec<u8>) -> bool {
        self.conn.send(frame).await.is_ok()
    }

    /// A command or trigger push: counted when it went in, else answered
    /// with an `EdgeReject` naming why.
    async fn pushed<T>(
        &self,
        pushed: Result<T, xynthex_driver::scheduler::PushError>,
        outstanding: &mut Unanswered,
        payload: &[u8],
        req_ref: u64,
    ) {
        let Err(e) = pushed else {
            outstanding.pushed();
            return;
        };
        let reason = match e {
            xynthex_driver::scheduler::PushError::Closed => S1::RunEnded,
            xynthex_driver::scheduler::PushError::Full => S1::IngressFull,
            _ => S1::SessionNotOpen,
        };
        let r = orders::refusal(payload, req_ref, reason);
        if let Ok(f) = render::edge_reject(&r) {
            let _ = self.send(f).await;
        }
    }

    /// The order entry limits (issue #27): every order entry message counts,
    /// valid or not, before it is decoded; a `ReportReplayRequest` does not.
    /// Over a limit, the `EdgeReject` (6 `RateLimited`) to send.
    fn over_limit(
        &self,
        payload: &[u8],
        req_ref: u64,
        account: AccountId,
    ) -> Option<orders::EdgeRefusal> {
        let limiter = &self.cfg.rate_limiter;
        if !limiter.is_enabled() {
            return None;
        }
        let template = if payload.len() >= ironsbe_core::header::MessageHeader::ENCODED_LENGTH {
            ironsbe_core::header::MessageHeader::wrap(payload, 0).template_id
        } else {
            0
        };
        if template == codec::ReportReplayRequestDecoder::TEMPLATE_ID {
            return None;
        }
        let client = self
            .peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&self.conn.session_id())
            .copied();
        limiter
            .order_entry(account, client)
            .err()
            .map(|_| orders::refusal(payload, req_ref, S1::RateLimited))
    }

    /// The frame of `r`; a report refused for an unknown scale is counted
    /// (never sent with a made-up `cumCash`).
    fn render(&self, r: &Record, replayed: bool, k: &dyn render::CashScale) -> Option<Vec<u8>> {
        match render::record(r, replayed, k) {
            Ok(f) => f,
            Err(render::RenderError::UnknownScale(_)) => {
                self.unscaled.fetch_add(1, Ordering::Relaxed);
                None
            }
            Err(render::RenderError::Encode(_)) => None,
        }
    }

    #[allow(clippy::too_many_lines)] // the one connection loop
    async fn run(mut self) {
        let s = self.session.clone();
        let sid = s.id();
        let account = s.account();
        if let Ok(info) = render::session_info(
            sid.0,
            account.0,
            self.cod,
            self.run.cash_decimals,
            self.run.xyz_quantum,
        ) && !self.send(info).await
        {
            let _ = s.try_close(CloseReason::Disconnect);
            return;
        }
        let mut book = OrderBookOfSession::default();
        let mut replay: Option<ReplayCursor> = None;
        let mut closing: Option<(CloseReason, tokio::time::Instant)> = None;
        let mut transport_gone = false;
        // Commands pushed and not yet answered by a report: a command leaves
        // `in_flight` at its dispatch, but its outputs are routed at its
        // commit, so the close waits for the answers themselves. A count,
        // not a set of `reqRef`s: on an Unsequenced flow every `reqRef` is 0.
        let mut outstanding = Unanswered::default();
        let mut tick = tokio::time::interval(Duration::from_millis(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // A pending close is taken once nothing is in flight, or at its
            // deadline (S6).
            if let Some((reason, deadline)) = closing
                && ((s.in_flight() == 0 && outstanding.none())
                    || tokio::time::Instant::now() >= deadline)
            {
                // The acks of commands dispatched before it.
                self.drain(&mut book, &mut outstanding).await;
                let _ = s.try_close(reason);
                if !transport_gone {
                    let _ = self.conn.terminate("logout").await;
                }
                return;
            }
            if transport_gone && closing.is_none() {
                let _ = s.try_close(CloseReason::Disconnect);
                return;
            }
            tokio::select! {
                biased;
                // Once the transport is gone the channel is closed: stop
                // polling it, so the queue is still drained for the close.
                m = self.rx.recv(), if !transport_gone => match m {
                    Some(ToConn::Message(msg)) => {
                        let req_ref = msg.seq.map_or(0, |q| q.value());
                        if closing.is_some() {
                            continue;
                        }
                        if let Some(refused) = self.over_limit(&msg.payload, req_ref, account) {
                            if let Ok(f) = render::edge_reject(&refused) {
                                let _ = self.send(f).await;
                            }
                            continue;
                        }
                        match orders::request(&msg.payload, req_ref, sid, account, &book) {
                            Ok(Request::Command(cmd, ctx)) => {
                                let pushed = s.command(cmd, ctx);
                                self.pushed(pushed, &mut outstanding, &msg.payload, req_ref).await;
                            }
                            Ok(Request::Trigger(cmd, ctx)) => {
                                let pushed = s.trigger(cmd, ctx);
                                self.pushed(pushed, &mut outstanding, &msg.payload, req_ref).await;
                            }
                            Ok(Request::Replay { from }) => {
                                replay = s.store().map(|store| ReplayCursor::new(store, from));
                            }
                            Err(r) => {
                                if let Ok(f) = render::edge_reject(&r) {
                                    let _ = self.send(f).await;
                                }
                            }
                        }
                    }
                    Some(ToConn::PeerTerminated) => {
                        closing.get_or_insert((CloseReason::Logout, tokio::time::Instant::now() + self.cfg.close_drain));
                    }
                    Some(ToConn::CloseNow(reason)) => {
                        let _ = s.try_close(reason);
                        return;
                    }
                    Some(ToConn::Closed) | None => transport_gone = true,
                },
                () = self.wake.notified() => {
                    // The token was revoked (issue #26) or expired: closed
                    // `Operator`, terminated with the reason.
                    if let Some(reason) = self.revocation.as_ref().and_then(RevocationWatch::ended) {
                        let _ = s.try_close(CloseReason::Operator);
                        let _ = self.conn.terminate(reason).await;
                        return;
                    }
                    if s.reports().state() == OutboundState::Dropped {
                        let _ = s.try_close(CloseReason::SlowConsumer);
                        let _ = self.conn.terminate("slow consumer").await;
                        return;
                    }
                    if !self.drain(&mut book, &mut outstanding).await {
                        transport_gone = true;
                    }
                    // Another logon of the account took the session over
                    // (5.2 step 2a): its `SessionClosed` says `Logout`, so
                    // the Terminate says why (QA P47).
                    if outstanding.closed && s.taken_over() {
                        let _ = self.conn.terminate(SESSION_TAKEN_OVER).await;
                        return;
                    }
                }
                _ = tick.tick() => {
                    if self.registry.is_ended() {
                        // Nothing is dispatched after the stop (5.5).
                        if let Ok(f) = render::run_ended(0) {
                            let _ = self.send(f).await;
                        }
                        let _ = self.conn.terminate("run ended").await;
                        return;
                    }
                    if self.conn.is_closed() {
                        transport_gone = true;
                    }
                    if let Some(cursor) = replay.as_mut()
                        && let Some(answer) = cursor.step(s.reports(), 1_000)
                    {
                        let scale = Arc::clone(&self.scale);
                        let k = move |i| scale(i);
                        if let Some(oldest) = answer.gap
                            && let Ok(f) = render::replay_gap(oldest)
                        {
                            let _ = self.send(f).await;
                        }
                        for r in &answer.records {
                            if let Some(f) = self.render(r, true, &k) {
                                let _ = self.send(f).await;
                            }
                        }
                        if cursor.done() || answer.records.is_empty() {
                            if let Ok(f) = render::replay_complete(answer.through, answer.latest) {
                                let _ = self.send(f).await;
                            }
                            replay = None;
                        }
                    }
                }
            }
        }
    }

    /// Sends every report waiting; false when the transport failed.
    async fn drain(&self, book: &mut OrderBookOfSession, outstanding: &mut Unanswered) -> bool {
        let s = &self.session;
        let scale = Arc::clone(&self.scale);
        let k = move |i| scale(i);
        let mut ok = !self.conn.is_closed();
        for r in s.reports().drain() {
            book.learn(s.id(), &r);
            if r.requesting_session == Some(s.id()) {
                outstanding.answered(r.seq);
            }
            outstanding.closed |= matches!(&r.output, VenueOutput::SessionClosed { session, .. } if *session == s.id());
            // After a failed send the records are still read (the close
            // waits on their answers), just not sent.
            if ok
                && let Some(f) = self.render(&r, false, &k)
                && !self.send(f).await
            {
                ok = false;
            }
        }
        ok
    }
}

/// The commands a session pushed and has not had answered yet. Each
/// command is one ingress item, so one core input: its records share a
/// `seq` and come together, and the first of a new `seq` answers one
/// command.
#[derive(Debug, Default)]
struct Unanswered {
    count: u64,
    last: Option<u64>,
    /// The session's own `SessionClosed` came: nothing more is answered.
    closed: bool,
}

impl Unanswered {
    fn pushed(&mut self) {
        self.count += 1;
    }

    /// A record of input `seq` that this session's command produced.
    fn answered(&mut self, seq: u64) {
        if self.last != Some(seq) {
            self.last = Some(seq);
            self.count = self.count.saturating_sub(1);
        }
    }

    const fn none(&self) -> bool {
        self.count == 0
    }
}

/// A running SBE order entry server.
pub struct FixpEdge {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    unscaled: Arc<AtomicU64>,
    accept_errors: Arc<AtomicU64>,
}

impl std::fmt::Debug for FixpEdge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixpEdge")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// Counts a connection out when it ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FixpEdge {
    /// Starts the server on its own thread and runtime.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be built or the address cannot be bound.
    pub fn start(
        cfg: FixpEdgeConfig,
        run: OrderRunInfo,
        registry: Arc<Registry>,
        credentials: Arc<Credentials>,
        scale: Scale,
    ) -> std::io::Result<Self> {
        Self::start_with_verifier(cfg, run, registry, credentials, None, scale)
    }

    /// Starts the server with an optional Ed25519 [`SignedTokenVerifier`] for
    /// public account tokens (ADR 0019).
    ///
    /// # Errors
    ///
    /// When the runtime cannot be built or the address cannot be bound.
    pub fn start_with_verifier(
        cfg: FixpEdgeConfig,
        run: OrderRunInfo,
        registry: Arc<Registry>,
        credentials: Arc<Credentials>,
        signed_verifier: Option<SignedTokenVerifier>,
        scale: Scale,
    ) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("xynthex-sbe-fixp")
            .build()?;
        let listener = rt.block_on(TcpListener::bind(cfg.listen))?;
        let addr = listener.local_addr()?;
        let config = FixpConfig::builder()
            .handshake_timeout(cfg.auth_timeout)
            .keepalive_interval(cfg.keepalive)
            .build()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let max = cfg.max_connections;
        let wait = cfg.auth_timeout;
        let peers: Peers = Arc::default();
        let limits = (cfg.rate_limiter.clone(), Arc::clone(&peers));
        let unscaled = Arc::new(AtomicU64::new(0));
        let accept_errors = Arc::new(AtomicU64::new(0));
        let app = App {
            registry,
            credentials,
            signed_verifier,
            cfg: cfg.clone(),
            run,
            scale,
            unscaled: Arc::clone(&unscaled),
            conns: Mutex::new(HashMap::new()),
            peers: Arc::clone(&peers),
        };
        let acceptor = FixpAcceptor::new(app, config)
            .with_max_message_size(cfg.fixp_max_message)
            .with_write_timeout(cfg.write_timeout);
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("xynthex-sbe-fixp".to_owned())
            .spawn({
                let errors = Arc::clone(&accept_errors);
                move || {
                    rt.block_on(accept_loop(
                        listener,
                        acceptor,
                        (max, wait),
                        stop_rx,
                        errors,
                        limits,
                    ))
                }
            })?;
        Ok(Self {
            addr,
            stop: Some(stop_tx),
            thread: Some(thread),
            unscaled,
            accept_errors,
        })
    }

    /// The bound address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Transient accept errors (the loop sleeps and goes on), for `diag/`
    /// as FIX's `accept_errors`.
    #[must_use]
    pub fn accept_errors(&self) -> u64 {
        self.accept_errors.load(Ordering::Relaxed)
    }

    /// Reports refused because their instrument's `k_cash` was not known
    /// (never sent with a made-up `cumCash`).
    #[must_use]
    pub fn unscaled_reports(&self) -> u64 {
        self.unscaled.load(Ordering::Relaxed)
    }

    /// True once the server's thread has ended.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// Stops the server and waits for its thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for FixpEdge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn accept_loop(
    listener: TcpListener,
    acceptor: FixpAcceptor<App>,
    (max, wait): (usize, Duration),
    stop: oneshot::Receiver<()>,
    errors: Arc<AtomicU64>,
    (limiter, peers): (RateLimiter, Peers),
) {
    let live = Arc::new(AtomicUsize::new(0));
    let mut conns = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    errors.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                reset_on_close(&stream);
                if live.fetch_add(1, Ordering::SeqCst) >= max {
                    // Over the cap: closed before any read.
                    live.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let slot = Slot(Arc::clone(&live));
                let at = tokio::time::Instant::now();
                let _ = stream.set_nodelay(true);
                let acceptor = acceptor.clone();
                // The client address for the order entry limits: the peer,
                // when it is a client and not a proxy.
                let client = limiter.client_ip(peer.ip(), None);
                let peers = Arc::clone(&peers);
                conns.spawn(async move {
                    let _slot = slot;
                    if !first_byte(&stream, at + wait).await {
                        return;
                    }
                    // The engine's own handshake timeout bounds this.
                    if let Ok(c) = acceptor.accept_stream(stream).await {
                        let id = c.session_id();
                        if let Some(ip) = client {
                            peers.lock().unwrap_or_else(PoisonError::into_inner).insert(id, ip);
                        }
                        c.wait_closed().await;
                        peers.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                    }
                });
            }
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
    conns.abort_all();
}

#[cfg(test)]
mod unanswered_tests {
    use super::Unanswered;

    /// Three commands pushed on an Unsequenced flow
    /// (every `reqRef` 0) are three unanswered until each has its answer;
    /// several records of one input answer one command. A set of `reqRef`s
    /// would have been empty after the first answer.
    #[test]
    fn a_close_waits_for_every_pushed_command() {
        let mut u = Unanswered::default();
        for _ in 0..3 {
            u.pushed();
        }
        u.answered(10);
        u.answered(10); // a fill of the same input
        assert!(!u.none(), "two still unanswered");
        u.answered(11);
        assert!(!u.none(), "one still unanswered");
        u.answered(12);
        assert!(u.none(), "all answered");
    }
}
