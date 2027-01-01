//! The WS and REST server (`docs/design/gateway.md` 13.8; XM4-14) on its
//! own tokio runtime: the gateway crate stays runtime free.
//!
//! - **Accept loop** with a connection cap: a connection over
//!   `max_connections` is closed at accept, before any read (13).
//! - **Authentication deadline:** no hello within `auth_timeout`, closed.
//! - **One hub subscription per connection,** through the hub's request
//!   inbox, answered between two notices with the released view (I19); the
//!   hub pushes into the connection's bounded [`Outbound`] queue and never
//!   waits: a full queue drops the subscriber and the connection is
//!   closed (8.3); the client resyncs by subscribing again.
//! - **REST** reads one mirror per feed, updated a whole release at a time
//!   under a lock, so every answer is the released view at a boundary.
//!
//! Nothing read from a client reaches ingress, a record or a hash: a
//! subscription and a query are edge state (D6), and no core input is
//! pushed from here.

use std::collections::BTreeMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, PoisonError, RwLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use xynthex_gateway::candles::{
    CANDLES_PER_PAGE, CandlePage, CandleQuery, CandleStore, Cut, QueryError,
};
use xynthex_gateway::feeds::{MdMessage, SubscribeRefused, ViewState};
use xynthex_gateway::hub::{HubRequest, RequestRefused, RequestSender, Subscription};
use xynthex_gateway::outbound::{ConnectionKind, Outbound, OutboundState};
use xynthex_gateway::s1::{self, S1};
use xynthex_types::InstrumentId;

use xynthex_core::sessions::CloseReason;
use xynthex_driver::scheduler::Speed;
use xynthex_gateway::auth::{AccountProof, Credentials, RevocationWatch};
use xynthex_gateway::feeds::HeldCollateral;
use xynthex_gateway::registry::{LogonOutcome, LogonRefused, Registry};
use xynthex_gateway::reports::{AccountSnapshot, Record, SnapshotRefused};

use crate::config::{Role, WsConfig, feed_of};
use crate::openapi::shapes;
use crate::order_conn::{OrderAction, OrderConn};
use crate::session::{Action, PUMP_FRAMES, RunInfo, Session, SessionConfig};
use crate::status::{Phase, RunView, unix_now};
use crate::view::{Mirror, RestView, side_name, status_name, t};
use crate::wire::Client;
use crate::wire::{Digits, Digits128, Published, Server as Frame};
use crate::wire_orders::OrderClient;

pub(crate) mod rest_orders;
pub(crate) mod rest_positions;

/// What the hub gives the edge: requests through its inbox.
pub trait HubPort: Send + Sync + 'static {
    /// Queue a request; refused at once when the queue is full.
    ///
    /// # Errors
    ///
    /// When the request queue is full or the hub is gone.
    fn request(&self, r: HubRequest) -> Result<(), RequestRefused>;
}

impl<O: Send + 'static> HubPort for RequestSender<O> {
    fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
        self.try_send(r)
    }
}

/// The operator's run control (XM4-16, gateway.md 13.2): `serve`
/// implements it and forwards to its control loop; the edge never holds
/// the operator handle.
pub trait RunControl: Send + Sync + 'static {
    /// Queue a speed change to `k` (validated by [`Speed::new`]).
    ///
    /// # Errors
    ///
    /// [`RunControlRefused`] when it cannot be queued.
    fn speed(&self, k: Speed) -> Result<(), RunControlRefused>;

    /// Queue the operator's stop.
    ///
    /// # Errors
    ///
    /// [`RunControlRefused`] when it cannot be queued.
    fn stop(&self) -> Result<(), RunControlRefused>;

    /// Queue a dynamic external account opening (ADR 0019).
    ///
    /// # Errors
    ///
    /// [`RunControlRefused`] when it cannot be queued.
    fn open_account(
        &self,
        _open: xynthex_core::venue::AccountOpen,
    ) -> Result<(), RunControlRefused> {
        Err(RunControlRefused::RunEnded)
    }

    /// Queue a mid-run account balance adjustment / deposit (ADR 0019).
    ///
    /// # Errors
    ///
    /// [`RunControlRefused`] when it cannot be queued.
    fn adjust_account(
        &self,
        _adjust: xynthex_core::venue::AccountAdjust,
    ) -> Result<(), RunControlRefused> {
        Err(RunControlRefused::RunEnded)
    }

    /// An account `admin/account/open` queued (ADR 0019), or one asked for
    /// when the run was over already (QA N86), with its session
    /// terms (`max_sessions` is its interactive sessions: each run adds the
    /// REST slot, ADR 0022) and feed: kept for the runs after this one, which declare it
    /// from their start, so a client that reconnects to the next run with
    /// the token it holds finds its account there. The default keeps none.
    fn keep_account(&self, _account: &xynthex_gateway::registry::ExternalAccount) {}

    /// A retired account (`admin/revoke` naming it): no later run declares
    /// it. The default keeps none.
    fn forget_account(&self, _account: xynthex_types::AccountId) {}

    /// A revocation (`admin/revoke`: a key's `jti`, or a deleted guest's
    /// account) that later runs keep until `until` (Unix seconds, when
    /// every token it names has expired), so a revoked key cannot log on
    /// again after the run restarts (issue #26). The default keeps none.
    fn keep_revocation(
        &self,
        _jti: Option<&str>,
        _account: Option<xynthex_types::AccountId>,
        _until: Option<u64>,
    ) {
    }

    /// The roster of actors of the next run (ADR 0033 section 3), the one
    /// of the build and which one this run has; `None` when the run's
    /// population is not one a roster replaces.
    fn roster(&self) -> Option<Value> {
        None
    }

    /// Why no run uses the stored roster until another one is kept: the runs
    /// have the roster of the build meanwhile. `None` when there is no such
    /// problem. It is asked with every reading of the state of the venue.
    fn roster_problem(&self) -> Option<Value> {
        None
    }

    /// The actors, by account, that were stopped in this run and have neither
    /// orders nor positions left. Asked with every reading too.
    fn off_actors(&self) -> Vec<u32> {
        Vec::new()
    }

    /// Keeps `actors` for the next runs, or the roster of the build for
    /// `None`, when `revision` is still the one kept. Returns the roster as
    /// [`RunControl::roster`] does. It needs no live run.
    ///
    /// The actors whose ids `now` names change in this run as well (ADR 0033
    /// section 4). What of it cannot be taken now waits for the next run,
    /// and the roster returned says so and why: it is no refusal.
    ///
    /// # Errors
    ///
    /// [`RosterRefused`].
    fn set_roster(
        &self,
        _revision: u64,
        _actors: Option<Value>,
        _now: Vec<String>,
    ) -> Result<Value, RosterRefused> {
        Err(RosterRefused::Unsupported)
    }

    /// Closes at once what is left of the position of `actor`, which is
    /// being closed little by little. Returns the roster.
    ///
    /// # Errors
    ///
    /// [`RosterRefused`]: another revision, or an actor that is not closing.
    fn close_actor(&self, _revision: u64, _actor: &str) -> Result<Value, RosterRefused> {
        Err(RosterRefused::Unsupported)
    }
}

/// Why a roster was not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RosterRefused {
    /// This run has no roster (HTTP 404).
    Unsupported,
    /// Another change came first (HTTP 409).
    Stale,
    /// The venue cannot run it (HTTP 400).
    Invalid {
        /// The id of the actor at fault, when it is one.
        actor: Option<String>,
        /// What is wrong.
        reason: String,
    },
    /// The file was not written (HTTP 500).
    NotSaved,
}

/// Why a run control was not queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RunControlRefused {
    /// The run is sealed (HTTP 409).
    RunEnded,
    /// The control cannot be queued now (HTTP 503).
    IngressFull,
    /// The run holds in `starting` for a past run's verification (the
    /// backlog cap): there is no run to control yet (HTTP 503).
    WaitingForVerification,
}

/// A running server.
pub struct WsServer {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Why the server's thread ended on its own, if it did.
    ended: Arc<std::sync::Mutex<Option<String>>>,
    /// A stop was asked for: an end after it is not "on its own".
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

/// Records why the server's thread ended when it ends without a stop: a
/// panic, or the serve loop returning (XM4-16's dead listener rule).
struct EndGuard {
    ended: Arc<std::sync::Mutex<Option<String>>>,
    stopping: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for EndGuard {
    fn drop(&mut self) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        let why = if std::thread::panicking() {
            "the server thread panicked"
        } else {
            "the serve loop ended"
        };
        *self.ended.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.to_owned());
    }
}

impl std::fmt::Debug for WsServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// Why the server did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The runtime or the listener failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// A history store needs the run's clock: its start is where the
    /// store's part of an answer ends (XM9-M1b).
    #[error("history: the run's clock is not known")]
    HistoryWithoutClock,
    /// The REST order routes' rate limit has a zero parameter.
    #[error("rest_orders.rate_limit: {0}")]
    RestRateLimit(String),
}

/// Order entry for the WS edge (XM4-15): the gateway's registry, where
/// sessions open, and the per-account secrets the tokens are checked
/// against (gateway.md 5.2, 7.2).
#[derive(Debug, Clone)]
pub struct OrderPort {
    /// The session registry.
    pub registry: Arc<Registry>,
    /// The per-account secrets: an account token is its account's secret.
    pub credentials: Arc<Credentials>,
}

struct Shared {
    cfg: WsConfig,
    run: RunInfo,
    hub: Arc<dyn HubPort>,
    orders: Option<OrderPort>,
    control: Option<Arc<dyn RunControl>>,
    rest: BTreeMap<u32, Arc<RwLock<Option<RestView>>>>,
    sealed: RwLock<bool>,
    /// The run's view at the last status poll (XM8-BE1): what `runStatus`,
    /// `/api/v1/run` and `/api/v1/status` show.
    status: tokio::sync::watch::Sender<RunView>,
    /// The hub's last status answer, for the REST views.
    hub_status: RwLock<Option<xynthex_gateway::hub::HubStatus>>,
    /// REST order entry's accounts (issue #24), each with its REST session.
    rest_accounts:
        std::sync::Mutex<BTreeMap<xynthex_types::AccountId, Arc<rest_orders::RestAccount>>>,
    /// The REST order routes' own per account limiter.
    rest_limiter: std::sync::Mutex<xynthex_gateway::rate_limit::AccountRateLimiter>,
    /// The limiter's clock.
    rest_clock: std::time::Instant,
}

impl Shared {
    fn new(
        cfg: WsConfig,
        run: RunInfo,
        hub: Arc<dyn HubPort>,
        orders: Option<OrderPort>,
        control: Option<Arc<dyn RunControl>>,
        rest: BTreeMap<u32, Arc<RwLock<Option<RestView>>>>,
    ) -> Self {
        let view = RunView::of(None, run.clock.as_ref(), false, unix_now());
        // A policy the limiter refuses is refused at start (StartError).
        let limiter =
            xynthex_gateway::rate_limit::AccountRateLimiter::new(cfg.rest_orders.rate_limit)
                .unwrap_or_default();
        Self {
            cfg,
            run,
            hub,
            orders,
            control,
            rest,
            sealed: RwLock::new(false),
            status: tokio::sync::watch::channel(view).0,
            hub_status: RwLock::new(None),
            rest_accounts: std::sync::Mutex::new(BTreeMap::new()),
            rest_limiter: std::sync::Mutex::new(limiter),
            rest_clock: std::time::Instant::now(),
        }
    }

    /// The reason a connection or subscribe is refused once the run is
    /// over (gateway.md 13.8.2): `RunEnded:sealing` while the run's files
    /// are written, `RunEnded` after; `None` while the run takes inputs.
    fn run_over(&self) -> Option<&'static str> {
        let phase = self.run.clock.as_ref().map(|c| c.state.phase());
        if let Some(reason) = phase.and_then(Phase::refusal) {
            return Some(reason);
        }
        // A hub gone without a seal (a panicked hub) is not the run's end:
        // only a seal seen at the edge or in the hub's last status is.
        let sealed = *self.sealed.read().unwrap_or_else(PoisonError::into_inner)
            || self
                .hub_status
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some_and(|h| h.sealed.is_some());
        sealed.then_some(match phase {
            Some(_) => crate::status::RUN_ENDED_SEALING,
            None => crate::status::RUN_ENDED,
        })
    }

    /// The run's view now: the last hub status with the phase and the
    /// wall clock read now.
    fn view_now(&self) -> RunView {
        let hub = *self
            .hub_status
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let sealed = *self.sealed.read().unwrap_or_else(PoisonError::into_inner);
        RunView::of(hub.as_ref(), self.run.clock.as_ref(), sealed, unix_now())
    }

    /// A refused or unanswered hub request: the run's end if it is over
    /// (from `Sealing` on, or once a seal is seen), else `IngressFull:hub`.
    /// A hub gone mid run (it panicked) stays `IngressFull:hub`.
    fn hub_refusal(&self) -> String {
        self.run_over()
            .map_or_else(|| hub_unavailable().text(), str::to_owned)
    }
}

impl WsServer {
    /// Starts the server on its own thread and runtime.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be built or the address cannot be bound.
    pub fn start(cfg: WsConfig, run: RunInfo, hub: Arc<dyn HubPort>) -> Result<Self, StartError> {
        Self::start_with_orders(cfg, run, hub, None)
    }

    /// As [`Self::start`], with order entry and account views (XM4-15).
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    pub fn start_with_orders(
        cfg: WsConfig,
        run: RunInfo,
        hub: Arc<dyn HubPort>,
        orders: Option<OrderPort>,
    ) -> Result<Self, StartError> {
        Self::start_with_control(cfg, run, hub, orders, None)
    }

    /// As [`Self::start_with_orders`], with the operator's run control for
    /// `POST /api/v1/run/speed` and `/stop` (XM4-16); without it both
    /// answer 404.
    ///
    /// # Errors
    ///
    /// As [`Self::start`].
    pub fn start_with_control(
        cfg: WsConfig,
        run: RunInfo,
        hub: Arc<dyn HubPort>,
        orders: Option<OrderPort>,
        control: Option<Arc<dyn RunControl>>,
    ) -> Result<Self, StartError> {
        if cfg.history.is_some() && run.clock.is_none() {
            return Err(StartError::HistoryWithoutClock);
        }
        xynthex_gateway::rate_limit::AccountRateLimiter::new(cfg.rest_orders.rate_limit)
            .map_err(|e| StartError::RestRateLimit(e.to_string()))?;
        // REST order entry keeps each account's REST slot apart from its
        // interactive ones (ADR 0022).
        if cfg.rest_orders.enabled
            && let Some(o) = &orders
        {
            o.registry.set_rest_slot(true);
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_io()
            .enable_time()
            .thread_name("xynthex-ws")
            .build()?;
        let listener = rt.block_on(TcpListener::bind(cfg.listen))?;
        let addr = listener.local_addr()?;
        let rest = cfg
            .feeds
            .iter()
            .map(|f| (*f, Arc::new(RwLock::new(None))))
            .collect();
        let shared = Arc::new(Shared::new(cfg, run, hub, orders, control, rest));
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let ended = Arc::new(std::sync::Mutex::new(None));
        let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = EndGuard {
            ended: Arc::clone(&ended),
            stopping: Arc::clone(&stopping),
        };
        let thread = std::thread::Builder::new()
            .name("xynthex-ws".to_owned())
            .spawn(move || {
                let _guard = guard;
                rt.block_on(async move {
                    for (feed, slot) in &shared.rest {
                        tokio::spawn(rest_mirror(Arc::clone(&shared), *feed, Arc::clone(slot)));
                    }
                    tokio::spawn(status_poll(Arc::clone(&shared)));
                    // REST order entry also takes the order entry tokens
                    // every protocol shares (issue #27); its reads do not.
                    let entry = axum::middleware::from_fn_with_state(
                        crate::limits::LimitGate::of(&shared.cfg),
                        crate::limits::order_entry_limit,
                    );
                    let app = Router::new()
                        .route("/ws", get(ws_upgrade))
                        .route("/api/v1/instruments", get(rest_instruments))
                        .route("/api/v1/instruments/{id}", get(rest_instrument))
                        .route("/api/v1/book/{id}", get(rest_book))
                        .route("/api/v1/trades/{id}", get(rest_trades))
                        .route("/api/v1/candles/{key}", get(rest_candles))
                        .route("/api/v1/reference", get(rest_reference))
                        .route("/api/v1/marks", get(rest_marks))
                        .route("/api/v1/index", get(rest_index))
                        .route("/api/v1/funding/{id}", get(rest_funding))
                        .route(
                            "/api/v1/triggers",
                            get(rest_triggers).merge(
                                axum::routing::post(rest_orders::rest_place_trigger)
                                    .route_layer(entry.clone()),
                            ),
                        )
                        .route(
                            "/api/v1/triggers/{clOrdId}",
                            axum::routing::delete(rest_orders::rest_cancel_trigger)
                                .route_layer(entry.clone()),
                        )
                        .route(
                            "/api/v1/orders",
                            get(rest_orders::rest_list_orders).merge(
                                axum::routing::post(rest_orders::rest_place_order)
                                    .delete(rest_orders::rest_mass_cancel)
                                    .route_layer(entry.clone()),
                            ),
                        )
                        .route(
                            "/api/v1/orders/{orderId}",
                            get(rest_orders::rest_get_order).merge(
                                axum::routing::put(rest_orders::rest_replace_order)
                                    .delete(rest_orders::rest_cancel_order)
                                    .route_layer(entry.clone()),
                            ),
                        )
                        .route(
                            "/api/v1/client-orders/{clOrdId}",
                            get(rest_orders::rest_get_client_order).merge(
                                axum::routing::put(rest_orders::rest_replace_client_order)
                                    .delete(rest_orders::rest_cancel_client_order)
                                    .route_layer(entry.clone()),
                            ),
                        )
                        .route("/api/v1/fills", get(rest_orders::rest_fills))
                        .route("/api/v1/runs", get(rest_orders::rest_runs))
                        .route(
                            "/api/v1/session",
                            get(rest_orders::rest_session).delete(rest_orders::rest_close_session),
                        )
                        .route("/api/v1/equity", get(rest_equity))
                        .route("/api/v1/account", get(rest_account))
                        .route(
                            "/api/v1/account/position-mode",
                            get(rest_orders::rest_position_mode).merge(
                                axum::routing::put(rest_orders::rest_set_position_mode)
                                    .route_layer(entry),
                            ),
                        )
                        .route("/api/v1/positions", get(rest_positions::rest_positions))
                        .route(
                            "/api/v1/positions/{positionId}",
                            get(rest_positions::rest_position),
                        )
                        .route("/api/v1/run", get(rest_run))
                        .route("/api/v1/status", get(rest_status))
                        .route("/api/v1/openapi.json", get(rest_openapi))
                        .route("/api/v1/run/speed", axum::routing::post(rest_speed))
                        .route("/api/v1/run/stop", axum::routing::post(rest_stop))
                        .route("/api/v1/admin/state", get(rest_admin_state))
                        .route("/api/v1/admin/accounts/{id}", get(rest_admin_account))
                        .route(
                            "/api/v1/admin/roster",
                            get(rest_admin_roster)
                                .put(rest_admin_set_roster)
                                .layer(axum::extract::DefaultBodyLimit::max(1 << 20)),
                        )
                        .route(
                            "/api/v1/admin/roster/close",
                            axum::routing::post(rest_admin_close_actor),
                        )
                        .route(
                            "/api/v1/admin/account/open",
                            axum::routing::post(rest_admin_account_open),
                        )
                        .route(
                            "/api/v1/admin/account/adjust",
                            axum::routing::post(rest_admin_account_adjust),
                        )
                        .route(
                            "/api/v1/admin/revoke",
                            axum::routing::post(rest_admin_revoke),
                        )
                        .layer(axum::middleware::from_fn(json_refusals))
                        // Every request (the WS upgrade included) through the
                        // REST limits; CORS outside them, so a preflight is
                        // never counted and a 429 carries its headers.
                        .layer(axum::middleware::from_fn_with_state(
                            crate::limits::LimitGate::of(&shared.cfg),
                            crate::limits::rest_limit,
                        ))
                        .layer(axum::middleware::from_fn_with_state(
                            Arc::clone(&shared),
                            cors_middleware,
                        ))
                        .with_state(Arc::clone(&shared));
                    let capped = Capped::new(
                        listener,
                        shared.cfg.max_connections,
                        shared.cfg.write_timeout,
                    );
                    serve(capped, app, shared.cfg.auth_timeout, stop_rx).await;
                });
            })?;
        Ok(Self {
            addr,
            stop: Some(stop_tx),
            thread: Some(thread),
            ended,
            stopping,
        })
    }

    /// True once the server's thread has ended (on its own, or after
    /// [`Self::stop`]): `serve` stops the run when an edge ends before the
    /// seal (XM4-16).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
    }

    /// Why the server ended on its own (a panic, or the serve loop
    /// returning), `None` while it runs or after a stop.
    #[must_use]
    pub fn ended(&self) -> Option<String> {
        self.ended
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The bound address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stops the server and waits for its thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WsServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ----- the capped accept loop -----

struct Capped {
    inner: TcpListener,
    live: Arc<AtomicUsize>,
    max: usize,
    write_timeout: Duration,
}

impl Capped {
    fn new(inner: TcpListener, max: usize, write_timeout: Duration) -> Self {
        Self {
            inner,
            live: Arc::new(AtomicUsize::new(0)),
            max,
            write_timeout,
        }
    }
}

/// A connection that counts itself out when dropped, and whose writes
/// fail once one stays blocked for `write_timeout`: a REST or WS client
/// that stops reading frees its slot (the WS frame
/// writes have their own deadline too).
struct Counted<IO = TcpStream> {
    io: IO,
    live: Arc<AtomicUsize>,
    write_timeout: Duration,
    blocked: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<IO> Counted<IO> {
    /// `Ready(Err)` once a write blocked for the deadline, else `Pending`.
    fn deadline(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Error> {
        let d = self.write_timeout;
        let sleep = self
            .blocked
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(d)));
        match sleep.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "write deadline",
            )),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<IO> Drop for Counted<IO> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<IO: AsyncRead + Unpin> AsyncRead for Counted<IO> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for Counted<IO> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let me = self.get_mut();
        match Pin::new(&mut me.io).poll_write(cx, buf) {
            Poll::Pending => me.deadline(cx).map(Err),
            done => {
                me.blocked = None;
                done
            }
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let me = self.get_mut();
        match Pin::new(&mut me.io).poll_flush(cx) {
            Poll::Pending => me.deadline(cx).map(Err),
            done => {
                me.blocked = None;
                done
            }
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

impl Capped {
    async fn accept(&mut self) -> (Counted, SocketAddr) {
        loop {
            let Ok((io, addr)) = self.inner.accept().await else {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            };
            if self.live.fetch_add(1, Ordering::SeqCst) >= self.max {
                // Over the cap: closed before any read.
                self.live.fetch_sub(1, Ordering::SeqCst);
                drop(io);
                continue;
            }
            return (
                Counted {
                    io,
                    live: Arc::clone(&self.live),
                    write_timeout: self.write_timeout,
                    blocked: None,
                },
                addr,
            );
        }
    }
}

/// When the connection was accepted: the hello deadline counts from it.
#[derive(Debug, Clone, Copy)]
struct Accepted(tokio::time::Instant);

/// The HTTP loop: each accepted connection is served by hyper with a
/// header read deadline of `auth_timeout`. The deadline runs
/// from accept to the request's headers, and again from each response to
/// the next request's headers, so a silent socket and an idle keep-alive
/// connection both close and free their slot.
async fn serve(mut capped: Capped, app: Router, deadline: Duration, stop: oneshot::Receiver<()>) {
    let mut conns = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            (io, peer) = capped.accept() => {
                let accepted = Accepted(tokio::time::Instant::now());
                let svc = hyper_util::service::TowerToHyperService::new(
                    app.clone()
                        .layer(axum::Extension(accepted))
                        .layer(axum::Extension(crate::limits::Peer(peer))),
                );
                conns.spawn(async move {
                    let conn = hyper::server::conn::http1::Builder::new()
                        .timer(hyper_util::rt::TokioTimer::new())
                        .header_read_timeout(deadline)
                        .keep_alive(true)
                        .serve_connection(hyper_util::rt::TokioIo::new(io), svc)
                        .with_upgrades();
                    let _ = conn.await;
                });
            }
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
    conns.abort_all();
}

// ----- hub requests -----

/// Ask the hub, then wait for its answer off the runtime's threads.
async fn ask<T: Send + 'static>(rx: Receiver<T>, deadline: Duration) -> Option<T> {
    tokio::task::spawn_blocking(move || rx.recv_timeout(deadline).ok())
        .await
        .ok()
        .flatten()
}

async fn subscribe(
    shared: &Shared,
    feed: u32,
    queue: Outbound<Arc<MdMessage>>,
) -> Result<ViewState, String> {
    let (tx, rx) = sync_channel(1);
    shared
        .hub
        .request(HubRequest::Subscribe {
            feed,
            queue: queue.clone(),
            reply: tx,
        })
        .map_err(|_| shared.hub_refusal())?;
    match ask(rx, shared.cfg.hub_answer_timeout).await {
        // One shared snapshot per release (09e). The mirror applies the
        // releases after it, so it owns its copy; the copy is made only if
        // the hub still shares the snapshot.
        Some(Ok(view)) => Ok(Arc::unwrap_or_clone(view)),
        Some(Err(r)) => Err(subscribe_refusal(r).text()),
        None => {
            // No answer in time: the hub may still register the queue, so
            // end it anyway.
            unsubscribe(shared, Some(feed), &queue);
            Err(shared.hub_refusal())
        }
    }
}

/// The hub's request queue is full, or it did not answer in time: on WS
/// `IngressFull:hub` then close, on REST HTTP 503 with the same reason
/// (there is no HTTP status after the upgrade).
#[must_use]
pub fn hub_unavailable() -> s1::Reason {
    s1::Reason {
        name: S1::IngressFull,
        suffix: Some("hub".to_owned()),
    }
}

/// A hub refusal of a subscribe as an S1 reason in the `name:suffix` form
/// (gateway.md 13.8.2), the same for every edge's market data: a full feed
/// is `SessionLimit:subscribers`, told apart from the account's session
/// limit; an unknown feed is `Unsupported:feed` (the feed is the server's
/// own, so the client cannot fix it).
#[must_use]
pub fn subscribe_refusal(r: SubscribeRefused) -> s1::Reason {
    let (name, suffix) = match r {
        SubscribeRefused::Full => (S1::SessionLimit, "subscribers"),
        SubscribeRefused::UnknownFeed => (S1::Unsupported, "feed"),
    };
    s1::Reason {
        name,
        suffix: Some(suffix.to_owned()),
    }
}

/// Ends a subscription: the hub stops pushing and forgets the queue, which
/// is closed. Best effort: a hub that is gone has nothing to forget.
fn unsubscribe(shared: &Shared, feed: Option<u32>, queue: &Outbound<Arc<MdMessage>>) {
    if let Some(feed) = feed {
        let _ = shared
            .hub
            .request(HubRequest::Unsubscribe(Subscription::Feed {
                feed,
                queue: queue.clone(),
            }));
    }
    queue.close();
}

// ----- the run's status (XM8-BE1) -----

/// Reads the hub's status every `status_poll` and publishes the run's
/// view to the connections and REST: at once when `k`, `sealed` or the
/// phase changes, else every `status_period` (WsConfig). A request the hub cannot
/// take now keeps the last view.
async fn status_poll(shared: Arc<Shared>) {
    let mut sent = tokio::time::Instant::now();
    loop {
        let (tx, rx) = sync_channel(1);
        if shared.hub.request(HubRequest::Status { reply: tx }).is_ok()
            && let Some(h) = ask(rx, shared.cfg.hub_answer_timeout).await
        {
            *shared
                .hub_status
                .write()
                .unwrap_or_else(PoisonError::into_inner) = Some(h);
        }
        let view = shared.view_now();
        let changed = view.changed_from(&shared.status.borrow());
        if changed || sent.elapsed() >= shared.cfg.status_period {
            shared.status.send_replace(view);
            sent = tokio::time::Instant::now();
        }
        tokio::time::sleep(shared.cfg.status_poll).await;
    }
}

/// The run's times and status fields of `/api/v1/run` and
/// `/api/v1/status`: digit strings, absent when unknown.
fn view_json(v: &RunView) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    m.insert("phase".into(), json!(v.phase.name()));
    m.insert("sealed".into(), json!(v.sealed));
    if let Some(k) = &v.k {
        m.insert("k".into(), json!(k));
    }
    for (name, value) in [
        ("t", v.t),
        ("startT", v.start_t),
        ("endT", v.end_t),
        ("startWall", v.start_wall),
        ("endWall", v.end_wall),
    ] {
        if let Some(value) = value {
            m.insert(name.into(), json!(Digits(value)));
        }
    }
    if let Some(p) = &v.previous {
        let mut prev = serde_json::Map::new();
        prev.insert("runId".into(), json!(p.run_id));
        prev.insert("verification".into(), json!(p.verification.name()));
        if let Some(h) = &p.output_hash {
            prev.insert("outputHash".into(), json!(h));
        }
        if let Some(r) = &p.reason {
            prev.insert("reason".into(), json!(r));
        }
        m.insert("previous".into(), Value::Object(prev));
    }
    if let Some(n) = v.verify_mismatch {
        m.insert("verifyMismatch".into(), json!(n));
    }
    if let Some(n) = v.verify_unverifiable {
        m.insert("verifyUnverifiable".into(), json!(n));
    }
    if let Some(w) = v.waiting_for {
        m.insert("waitingFor".into(), json!(w));
    }
    if let Some(id) = &v.waiting_on {
        m.insert("waitingOn".into(), json!(id));
    }
    m
}

/// `GET /api/v1/status`, with no token (XM8-BE1): the phase, the run id
/// and its times, for a login screen. It names no account and reads no
/// feed.
#[utoipa::path(
    get,
    path = "/api/v1/status",
    tag = "Run",
    operation_id = "getStatus",
    summary = "The run's phase, id and times",
    description = "Public: no token, no account, no feed. For a login screen, a health check, or to wait for the next run after `RunEnded`. Fields whose value is unknown are left out; wall fields are server clock readings for display.",
    responses(
        (status = 200, description = "The run's status; always answered.", body = shapes::StatusAnswer),
    ),
)]
async fn rest_status(State(s): State<Arc<Shared>>) -> Response {
    let mut m = view_json(&s.view_now());
    m.insert("runId".into(), json!(s.run.run_id));
    if let Some((started, executed)) = s.run.clock.as_ref().and_then(|c| c.state.packages()) {
        m.insert(
            "arbitrage".into(),
            json!({ "started": Digits(started), "executed": Digits(executed) }),
        );
    }
    if let Some(h) = &s.cfg.history {
        m.insert("history".into(), history_status(h.sender.status()));
    }
    axum::Json(Value::Object(m)).into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    tag = "Meta",
    operation_id = "getOpenApi",
    summary = "This OpenAPI document",
    description = "The OpenAPI 3.1 description of this API, generated from the code. No token.",
    responses(
        (status = 200, description = "The document.", body = Object),
    ),
)]
async fn rest_openapi() -> Response {
    // Generated once: the document is a constant of the build.
    static DOC: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    match DOC.get_or_init(|| crate::openapi::document_json().ok()) {
        Some(text) => (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            text.clone(),
        )
            .into_response(),
        None => error(StatusCode::INTERNAL_SERVER_ERROR, "Unsupported"),
    }
}

/// The history writer's state for `/api/v1/status` (XM9-M1b): `ok`,
/// `warning` (time went back `restartWarn` runs in a row) or `failed`.
fn history_status(st: &xynthex_history::Status) -> Value {
    use std::sync::atomic::Ordering::Relaxed;
    json!({
        "state": st.state(),
        "written": Digits(st.written.load(Relaxed)),
        "dropped": Digits(st.dropped.load(Relaxed)),
        "skipped": Digits(st.skipped.load(Relaxed)),
        "restartStreak": Digits(st.restart_streak.load(Relaxed)),
        "accountDropped": Digits(st.account_dropped.load(Relaxed)),
        "failed": st.failure(),
    })
}

// ----- WS -----

async fn ws_upgrade(
    State(shared): State<Arc<Shared>>,
    axum::Extension(Accepted(accepted)): axum::Extension<Accepted>,
    client: Option<axum::Extension<crate::limits::ClientIp>>,
    ws: WebSocketUpgrade,
) -> Response {
    let max = shared.cfg.ws_max_message;
    // The client address for the order entry limits (issue #27).
    let client = client.map(|axum::Extension(c)| c.0).unwrap_or_default();
    ws.max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| connection(shared, socket, accepted, client))
}

/// Writes one frame within the write deadline; `false` when
/// it failed or timed out: the caller closes and frees the slot.
async fn write<S>(tx: &mut S, text: String, deadline: Duration) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(deadline, tx.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

/// The close frame that tells a client why its frame ended the connection
/// (RFC 6455, 7.4.1): 1009 over `ws_max_message`, 1007 for a text that is not
/// UTF-8, 1002 for a frame against the protocol. `None` when the socket
/// itself failed: nobody is left to tell.
fn read_close(e: axum::Error, max: usize) -> Option<CloseFrame> {
    use tungstenite::error::{Error, ProtocolError};
    let (code, reason) = match *e.into_inner().downcast::<Error>().ok()? {
        Error::Capacity(_) => (
            close_code::SIZE,
            format!("message over the limit of {max} bytes"),
        ),
        Error::Utf8(_) => (close_code::INVALID, "text is not UTF-8".to_owned()),
        Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => return None,
        Error::Protocol(_) => (close_code::PROTOCOL, "invalid WebSocket frame".to_owned()),
        _ => return None,
    };
    Some(CloseFrame {
        code,
        reason: reason.into(),
    })
}

/// Sends a close frame within the write deadline; the connection ends
/// whether or not it could be written.
async fn send_close<S>(tx: &mut S, frame: CloseFrame, deadline: Duration)
where
    S: futures_util::Sink<Message> + Unpin,
{
    let _ = tokio::time::timeout(deadline, tx.send(Message::Close(Some(frame)))).await;
}

/// The close code of a client that stopped answering pings (13.8.4).
const HEARTBEAT_CLOSE_CODE: u16 = 4008;
/// The close code of a client that does not read as fast as it is sent to
/// (8.3, 13.8.4).
const SLOW_CLOSE_CODE: u16 = 4009;

/// How a connection's loop ended, for the order session's close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The client closed cleanly (a close frame): a pending order session
    /// drains its in-flight commands first (S6).
    Clean,
    /// The socket dropped, a write failed or the server closed it: at once.
    Abrupt,
    /// The client stopped answering pings (13.8.4).
    HeartbeatTimeout,
    /// A queue of the connection was dropped as slow: market data, the
    /// session's reports, the account records or views (8.3).
    SlowConsumer,
    /// The hello's token was revoked (issue #26): the session closes
    /// `Operator`.
    Revoked,
}

/// Nothing heard for more than `intervals` heartbeats (13.8.4); never
/// with the check off.
fn lapsed(silent: Duration, hb: Duration, intervals: Option<u32>) -> bool {
    intervals.is_some_and(|n| silent > hb * n)
}

/// Hub wakes served in a row before the connection's select gives the
/// tick and the snapshot or recovery steps a turn.
const FAIR_WAKES: usize = 64;

/// The connection's fairness bound: hub wakes in a row, and whether the
/// wake branch may run this turn.
#[derive(Debug, Default)]
struct Fairness {
    in_row: usize,
}

impl Fairness {
    /// The wake branch may run: fewer than `FAIR_WAKES` in a row.
    const fn wake_allowed(&self) -> bool {
        self.in_row < FAIR_WAKES
    }

    /// A hub wake was served.
    const fn on_wake(&mut self) {
        self.in_row += 1;
    }

    /// Any other branch ran: the count starts again.
    const fn on_other(&mut self) {
        self.in_row = 0;
    }
}

/// An edge-side wait, polled inside the connection's select so frames are
/// read and pings sent meanwhile.
#[allow(clippy::large_enum_variant)] // one per connection, short lived
enum Waited {
    /// The open's answer (`None`: no answer within `open_wait`).
    Opened {
        id: u32,
        outcome: Option<LogonOutcome>,
    },
    /// The account snapshot's answer and its queues.
    Snapshot {
        id: u32,
        proof: AccountProof,
        answer: Option<Result<AccountSnapshot, SnapshotRefused>>,
        records: Outbound<Arc<Record>>,
        views: Outbound<Arc<HeldCollateral>>,
    },
    /// Nothing to wait for: these frames now.
    Now(Vec<String>),
}

type Wait = std::pin::Pin<Box<dyn std::future::Future<Output = Waited> + Send>>;

/// A connection's edge waits, one slot per kind: the open of its one
/// order session and its account view's snapshot can be pending together,
/// as a client sends `subscribe {scope:"account"}` and `openSession`
/// back to back (gateway.md 13.8.4). A second request of a kind whose
/// wait is pending is refused as it would be after the answer: a second
/// open is `SessionLimit`, a second account subscribe `Unsupported`.
#[derive(Default)]
struct Waits {
    /// The open's answer.
    open: Option<Wait>,
    /// The account snapshot's answer.
    snapshot: Option<Wait>,
}

async fn connection(
    shared: Arc<Shared>,
    socket: WebSocket,
    accepted: tokio::time::Instant,
    client: Option<std::net::IpAddr>,
) {
    let (tx, rx) = socket.split();
    connection_io(shared, tx, rx, accepted, client).await;
}

/// Serves one connection accepted at `accepted` over any sink and stream of
/// WS messages: what the server does with a socket, for tests with no
/// socket (a paced clock, a client the test gates). Not part of the edge's
/// API.
#[doc(hidden)]
pub async fn serve_socketless<S, R>(
    cfg: WsConfig,
    run: RunInfo,
    hub: Arc<dyn HubPort>,
    tx: S,
    rx: R,
    accepted: tokio::time::Instant,
) where
    S: futures_util::Sink<Message> + Unpin,
    R: futures_util::Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let shared = Arc::new(Shared::new(cfg, run, hub, None, None, BTreeMap::new()));
    connection_io(shared, tx, rx, accepted, None).await;
}

async fn connection_io<S, R>(
    shared: Arc<Shared>,
    mut tx: S,
    mut rx: R,
    accepted: tokio::time::Instant,
    client: Option<std::net::IpAddr>,
) where
    S: futures_util::Sink<Message> + Unpin,
    R: futures_util::Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let cfg = &shared.cfg;
    let mut session = Session::new(
        SessionConfig {
            heartbeat_ms: cfg.heartbeat_ms,
            snapshot_part_levels: cfg.snapshot_part_levels,
            trades_kept: cfg.trades_kept,
            run: shared.run.clone(),
        },
        Arc::new(cfg.tokens.clone()),
    );
    // The hello, within the deadline counted from accept.
    let first = tokio::time::timeout_at(accepted + cfg.auth_timeout, rx.next()).await;
    let text = match first {
        Ok(Some(Ok(Message::Text(text)))) => text,
        other => {
            let frame = match other {
                Ok(Some(Ok(Message::Binary(_)))) => Some(CloseFrame {
                    code: close_code::UNSUPPORTED,
                    reason: "the hello is a text frame".into(),
                }),
                Ok(Some(Err(e))) => read_close(e, cfg.ws_max_message),
                _ => None,
            };
            if let Some(frame) = frame {
                send_close(&mut tx, frame, cfg.write_timeout).await;
            }
            let _ = tx.close().await;
            return;
        }
    };
    let wake = Arc::new(Notify::new());
    let notify = {
        let wake = Arc::clone(&wake);
        move || wake.notify_one()
    };
    let queue = Outbound::new(
        ConnectionKind::Subscriber,
        cfg.outbound_capacity,
        notify.clone(),
    );
    let actions = session.on_client(text.as_str());
    // The token's account proves itself once, for its one order session
    // and its account view (gateway.md 5.2, 13.8.4).
    let auth = match (
        &shared.orders,
        session.account(),
        serde_json::from_str::<Client>(&text),
    ) {
        (Some(o), Some(account), Ok(Client::Hello { token, .. })) => shared
            .cfg
            .tokens
            .signed_verifier()
            .and_then(|v| {
                v.authenticate_for_account(account, &token, xynthex_gateway::auth::now_unix_secs())
            })
            .or_else(|| o.credentials.authenticate(account, token.as_bytes())),
        _ => None,
    };
    let mut orders = OrderConn::new(auth).with_rate_limit(cfg.rate_limiter.clone(), client);
    // The hello's signed token, watched while the connection lives: its
    // revocation (the key, or the account of a deleted guest) closes the
    // connection, its order session and its views (issue #26).
    let revoked = Arc::new(Notify::new());
    let watch = match (
        shared.cfg.tokens.signed_verifier(),
        serde_json::from_str::<Client>(&text),
    ) {
        (Some(v), Ok(Client::Hello { token, .. })) => v
            .grant(&token, xynthex_gateway::auth::now_unix_secs())
            .map(|g| {
                let revoked = Arc::clone(&revoked);
                v.watch(g, move || revoked.notify_one())
            }),
        _ => None,
    };
    let mut subscribed: Option<u32> = None;
    let mut waits = Waits::default();
    let end = run_connection(
        &shared,
        &mut session,
        &mut orders,
        &queue,
        &wake,
        notify,
        actions,
        &mut tx,
        rx,
        &mut subscribed,
        &mut waits,
        (&revoked, watch.as_ref()),
    )
    .await;
    drop(watch);
    // An edge wait still pending when the connection ended: an open is
    // finished and its session closed with the end's reason, so a slow
    // consumer during a pending open closes as `SlowConsumer`, not as the
    // guard's `Disconnect`; an account snapshot's queues are unsubscribed.
    for w in [waits.open.take(), waits.snapshot.take()]
        .into_iter()
        .flatten()
    {
        finish_after_end(&shared, end, w.await);
    }
    unsubscribe(&shared, subscribed, &queue);
    let (records, views) = orders.account_queues();
    if let (Some(account), Some(q)) = (orders.account(), records) {
        let _ = shared
            .hub
            .request(HubRequest::Unsubscribe(Subscription::AccountRecords {
                account,
                queue: q.clone(),
            }));
    }
    if let (Some(account), Some(q)) = (orders.account(), views) {
        let _ = shared
            .hub
            .request(HubRequest::Unsubscribe(Subscription::AccountViews {
                account,
                queue: q.clone(),
            }));
    }
    let now = tokio::time::Instant::now();
    match end {
        End::Clean => {
            // Wait for the session's commands to dispatch, at most
            // `close_drain`, then `Disconnect`.
            orders.end(true, now, cfg.close_drain);
            while orders.close_deadline().is_some()
                && !orders.try_take_close(tokio::time::Instant::now())
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        End::HeartbeatTimeout => {
            if let Some(s) = orders.session() {
                let _ = s.try_close(CloseReason::HeartbeatTimeout);
            }
        }
        End::SlowConsumer => {
            if let Some(s) = orders.session() {
                let _ = s.try_close(CloseReason::SlowConsumer);
            }
        }
        End::Revoked => {
            if let Some(s) = orders.session() {
                let _ = s.try_close(CloseReason::Operator);
            }
        }
        End::Abrupt => orders.end(false, now, cfg.close_drain),
    }
    if let Some(frame) = end_close(end) {
        send_close(&mut tx, frame, shared.cfg.write_timeout).await;
    }
    let _ = tx.close().await;
}

/// The close frame of an end that no frame told the client of before (QA
/// P29); `None` for one it asked for, was told of or cannot be told.
fn end_close(end: End) -> Option<CloseFrame> {
    let (code, reason) = match end {
        End::HeartbeatTimeout => (HEARTBEAT_CLOSE_CODE, "HeartbeatTimeout"),
        End::SlowConsumer => (SLOW_CLOSE_CODE, "SlowConsumer"),
        End::Clean | End::Abrupt | End::Revoked => return None,
    };
    Some(CloseFrame {
        code,
        reason: reason.into(),
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // the one connection loop
async fn run_connection<S, R>(
    shared: &Arc<Shared>,
    session: &mut Session,
    orders: &mut OrderConn,
    queue: &Outbound<Arc<MdMessage>>,
    wake: &Arc<Notify>,
    notify: impl Fn() + Clone + Send + Sync + 'static,
    mut actions: Vec<Action>,
    tx: &mut S,
    mut rx: R,
    subscribed: &mut Option<u32>,
    waits: &mut Waits,
    (revoked, watch): (&Notify, Option<&RevocationWatch>),
) -> End
where
    S: futures_util::Sink<Message> + Unpin,
    R: futures_util::Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let cfg = &shared.cfg;
    // One slot per kind of edge wait, polled in the select below.
    let Waits {
        open: opening,
        snapshot: snapping,
    } = waits;
    let hb = Duration::from_millis(u64::from(cfg.heartbeat_ms.max(1)));
    let mut tick = tokio::time::interval(hb);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    let mut heard = tokio::time::Instant::now();
    let mut out: Vec<String> = Vec::new();
    let mut fair = Fairness::default();
    // `runStatus` (13.4, 13.8.2): the current view once the session is
    // ready, then every change the poll publishes.
    let mut status = shared.status.subscribe();
    status.mark_changed();
    loop {
        // Perform what the session asked for.
        for a in std::mem::take(&mut actions) {
            match a {
                Action::Send(frame) => out.push(frame.to_json()),
                Action::SubscribeHub { feed } => {
                    // What the session sent before (the welcome) goes first.
                    for f in out.drain(..) {
                        if !write(tx, f, cfg.write_timeout).await {
                            return End::Abrupt;
                        }
                    }
                    match subscribe(shared, feed, queue.clone()).await {
                        Ok(snapshot) => {
                            *subscribed = Some(feed);
                            actions.extend(session.on_snapshot(snapshot));
                        }
                        Err(reason) => {
                            // A run that is sealing or sealed: the session
                            // still learns the run's status (phase, k, t,
                            // the walls) before the refusal, as a page
                            // reloaded during the seal needs it.
                            if shared.run_over().is_some()
                                && let Some(status) = shared.view_now().frame()
                            {
                                let _ = write(tx, status.to_json(), cfg.write_timeout).await;
                            }
                            let frame = Frame::Error {
                                reason,
                                id: None,
                                instrument: None,
                                req_id: None,
                                cl_ord_id: None,
                            };
                            let _ = write(tx, frame.to_json(), cfg.write_timeout).await;
                            return End::Abrupt;
                        }
                    }
                }
                Action::Close => {
                    for f in out.drain(..) {
                        let _ = write(tx, f, cfg.write_timeout).await;
                    }
                    return End::Abrupt;
                }
                Action::CloseRunOver => {
                    for f in out.drain(..) {
                        let _ = write(tx, f, cfg.write_timeout).await;
                    }
                    let frame = CloseFrame {
                        code: close_code::AWAY,
                        reason: "the run is over".into(),
                    };
                    send_close(tx, frame, cfg.write_timeout).await;
                    return End::Abrupt;
                }
            }
        }
        for f in out.drain(..) {
            if !write(tx, f, cfg.write_timeout).await {
                return End::Abrupt;
            }
        }
        if !actions.is_empty() {
            continue;
        }
        // A client close waits for the session's commands to dispatch.
        let _ = orders.try_take_close(tokio::time::Instant::now());
        let busy = session.busy();
        let replaying = orders.replaying();
        let poll = orders.close_deadline().is_some() || replaying;
        // Biased: client frames (pongs included), hub wakes and ticks go
        // before a snapshot step or a recovery step, so a long snapshot or
        // recovery never starves the heartbeat.
        tokio::select! {
            biased;
            incoming = rx.next() => {
                heard = tokio::time::Instant::now();
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let text = text.as_str();
                        let market = serde_json::from_str::<Client>(text).is_ok();
                        match serde_json::from_str::<OrderClient>(text) {
                            Ok(req) if !market && session.ready() => {
                                match orders.on_client(req, tokio::time::Instant::now(), cfg.close_drain) {
                                    OrderAction::Send(frames) => out = frames,
                                    // One wait per kind: an open and an account
                                    // subscribe may be pending together; a second
                                    // of a kind meanwhile is refused as after its
                                    // answer (`OrderConn` already refuses a second
                                    // open once the first took the token's proof).
                                    OrderAction::Open { id, .. } if opening.is_some() => {
                                        out = vec![wait_refused(id, S1::SessionLimit.name())];
                                    }
                                    OrderAction::Snapshot { id, .. } if snapping.is_some() => {
                                        out = vec![wait_refused(id, S1::Unsupported.name())];
                                    }
                                    OrderAction::Open { id, cod, takeover } => {
                                        *opening = Some(open_session(shared, orders, (id, cod, takeover), notify.clone()));
                                    }
                                    OrderAction::Snapshot { id, proof, greeks } => {
                                        orders.set_greeks(greeks);
                                        *snapping = Some(account_snapshot(shared, id, proof, notify.clone()));
                                    }
                                }
                            }
                            _ => actions = session.on_client(text),
                        }
                    }
                    Some(Ok(Message::Close(_))) => return End::Clean,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    // The protocol is JSON in text frames: a binary one is
                    // refused unread, as a text the server cannot read.
                    Some(Ok(Message::Binary(_))) => actions = session.on_client(""),
                    Some(Err(e)) => {
                        if let Some(frame) = read_close(e, cfg.ws_max_message) {
                            send_close(tx, frame, cfg.write_timeout).await;
                        }
                        return End::Abrupt;
                    }
                    None => return End::Abrupt,
                }
            },
            // While a snapshot is written (or messages are still held from
            // it) the hub's messages stay in the bounded queue: releases keep
            // their order (I17) and a slow snapshot meets the slow consumer
            // rule (8.3), as on SBE.
            // The token was revoked (issue #26) or its key expired: a close frame with the
            // reason, then the session's close (`Operator`).
            () = revoked.notified(), if watch.is_some() => {
                if let Some(reason) = watch.and_then(RevocationWatch::ended) {
                    let frame = CloseFrame {
                        code: xynthex_gateway::auth::REVOKED_CLOSE_CODE,
                        reason: reason.into(),
                    };
                    send_close(tx, frame, cfg.write_timeout).await;
                    return End::Revoked;
                }
            }
            () = wake.notified(), if !busy && fair.wake_allowed() => {
                fair.on_wake();
                if queue.state() == OutboundState::Dropped {
                    // The hub dropped a slow subscriber (8.3): close; the
                    // client resyncs by subscribing again.
                    return End::SlowConsumer;
                }
                for m in queue.drain() {
                    actions.extend(session.on_hub(m));
                }
                let (frames, close) = orders.drain(session.mirror().map(Mirror::state));
                out = frames;
                if close {
                    for f in out.drain(..) {
                        let _ = write(tx, f, cfg.write_timeout).await;
                    }
                    return End::SlowConsumer;
                }
            }
            Ok(()) = status.changed(), if session.ready() => {
                fair.on_other();
                if let Some(frame) = status.borrow_and_update().frame() {
                    // Not a message for the heartbeat (13.8.2): it carries
                    // no release point, which a quiet subscription learns
                    // from the heartbeat only.
                    out.push(frame.to_json());
                }
            }
            done = async { opening.as_mut().expect("a wait").await }, if opening.is_some() => {
                *opening = None;
                out = finish_wait(shared, orders, done);
            }
            done = async { snapping.as_mut().expect("a wait").await }, if snapping.is_some() => {
                *snapping = None;
                out = finish_wait(shared, orders, done);
            }
            _ = tick.tick() => {
                fair.on_other();
                if orders.session().is_some() && lapsed(heard.elapsed(), hb, cfg.heartbeat_timeout) {
                    return End::HeartbeatTimeout;
                }
                actions = session.on_tick();
                if orders.session().is_some()
                    && tokio::time::timeout(cfg.write_timeout, tx.send(Message::Ping(Vec::new().into())))
                        .await
                        .map_or(true, |r| r.is_err())
                {
                    return End::Abrupt;
                }
            }
            () = std::future::ready(()), if busy => {
                fair.on_other();
                // A snapshot is written as it is rendered, a bounded step
                // at a time; hub messages wait in the bounded queue (W1).
                actions = session.pump(PUMP_FRAMES);
            }
            () = std::future::ready(()), if replaying && !busy => {
                fair.on_other();
                out = orders.replay_step(session.mirror().map(Mirror::state));
                if out.is_empty() {
                    // The live queue is above half: wait a little.
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            () = tokio::time::sleep(Duration::from_millis(5)), if poll => {
                fair.on_other();
            }
            // After FAIR_WAKES hub wakes in a row the wake branch sits out
            // one turn, so a tick or a step runs; with
            // nothing else ready this branch ends the turn at once.
            () = std::future::ready(()), if !fair.wake_allowed() => {
                fair.on_other();
            }
        }
    }
}

/// Pushes the logon (`id`, the cancel on disconnect choice, and whether it
/// takes the account's session over, gateway.md 5.2 step 2a); the wait for
/// its answer (at most `open_wait`) is a future the connection polls in its
/// select.
fn open_session(
    shared: &Arc<Shared>,
    orders: &mut OrderConn,
    (id, cod, takeover): (u32, Option<bool>, bool),
    notify: impl Fn() + Send + Sync + 'static,
) -> Wait {
    let (Some(port), Some(auth)) = (&shared.orders, orders.take_auth()) else {
        let frames = orders.refused(id, LogonRefused::SessionLimit);
        return Box::pin(async move { Waited::Now(frames) });
    };
    let logon = if takeover {
        port.registry.logon_takeover(auth, cod, notify)
    } else {
        port.registry.logon_with(auth, cod, notify)
    };
    let pending = match logon {
        Ok(p) => p,
        Err(r) => {
            let frames = orders.refused(id, r);
            return Box::pin(async move { Waited::Now(frames) });
        }
    };
    let wait = shared.cfg.open_wait;
    Box::pin(async move {
        let outcome = tokio::task::spawn_blocking(move || pending.wait_timeout(wait).ok())
            .await
            .ok()
            .flatten();
        Waited::Opened { id, outcome }
    })
}

/// Registers the account view and asks for its snapshot in one hub step;
/// the wait for the answer is a future polled in the select.
fn account_snapshot(
    shared: &Arc<Shared>,
    id: u32,
    proof: AccountProof,
    notify: impl Fn() + Clone + Send + Sync + 'static,
) -> Wait {
    let cap = shared.cfg.outbound_capacity;
    let records = Outbound::new(ConnectionKind::Subscriber, cap, notify.clone());
    let views = Outbound::new(ConnectionKind::Subscriber, cap, notify);
    let (tx, rx) = sync_channel(1);
    let pushed = shared.hub.request(HubRequest::AccountSnapshot {
        proof,
        queue: records.clone(),
        views: Some(views.clone()),
        reply: tx,
    });
    let deadline = shared.cfg.hub_answer_timeout;
    Box::pin(async move {
        let answer = match pushed {
            Ok(()) => ask(rx, deadline).await,
            Err(_) => None,
        };
        Waited::Snapshot {
            id,
            proof,
            answer,
            records,
            views,
        }
    })
}

fn wait_refused(id: u32, reason: &str) -> String {
    Frame::Error {
        reason: reason.to_owned(),
        id: Some(id),
        instrument: None,
        req_id: None,
        cl_ord_id: None,
    }
    .to_json()
}

/// The `SessionClose` reason of a connection's end (13.8.4: a WS close
/// frame or a lost socket is `Disconnect`).
const fn close_reason(end: End) -> CloseReason {
    match end {
        End::Clean | End::Abrupt => CloseReason::Disconnect,
        End::HeartbeatTimeout => CloseReason::HeartbeatTimeout,
        End::SlowConsumer => CloseReason::SlowConsumer,
        End::Revoked => CloseReason::Operator,
    }
}

/// An edge wait that finished after its connection ended: an opened
/// session is closed with the end's reason; an account view's queues are
/// unsubscribed.
fn finish_after_end(shared: &Arc<Shared>, end: End, done: Waited) {
    match done {
        Waited::Opened {
            outcome: Some(LogonOutcome::Opened(s)),
            ..
        } => {
            let _ = s.try_close(close_reason(end));
        }
        Waited::Snapshot {
            proof,
            records,
            views,
            ..
        } => {
            let account = proof.account();
            let _ = shared
                .hub
                .request(HubRequest::Unsubscribe(Subscription::AccountRecords {
                    account,
                    queue: records,
                }));
            let _ = shared
                .hub
                .request(HubRequest::Unsubscribe(Subscription::AccountViews {
                    account,
                    queue: views,
                }));
        }
        _ => {}
    }
}

/// The end of an edge-side wait: its frames.
fn finish_wait(shared: &Arc<Shared>, orders: &mut OrderConn, done: Waited) -> Vec<String> {
    match done {
        Waited::Now(frames) => frames,
        Waited::Opened { id, outcome } => {
            let unanswered = if outcome.is_none() {
                shared.hub_refusal()
            } else {
                String::new()
            };
            orders.opened(
                id,
                outcome,
                shared.run.cash_decimals,
                shared.run.xyz_quantum.clone(),
                unanswered,
            )
        }
        Waited::Snapshot {
            id,
            proof,
            answer,
            records,
            views,
        } => {
            let unanswered = if answer.is_none() {
                shared.hub_refusal()
            } else {
                String::new()
            };
            match orders.snapshot(id, answer, records.clone(), views.clone(), unanswered) {
                Ok(frames) => frames,
                Err(frames) => {
                    let account = proof.account();
                    let _ =
                        shared
                            .hub
                            .request(HubRequest::Unsubscribe(Subscription::AccountRecords {
                                account,
                                queue: records,
                            }));
                    let _ =
                        shared
                            .hub
                            .request(HubRequest::Unsubscribe(Subscription::AccountViews {
                                account,
                                queue: views,
                            }));
                    frames
                }
            }
        }
    }
}

// ----- REST -----

/// Consecutive failed subscriptions after which REST gives up on a feed
/// and answers 503 for good.
const REST_RETRIES: u32 = 10;

/// One view per feed for REST, applied a release at a time. A dropped or
/// closed queue resubscribes from a fresh snapshot; meanwhile, and after
/// `REST_RETRIES` failures in a row, REST answers 503. After
/// the seal the last view stays, for queries after the run.
async fn rest_mirror(shared: Arc<Shared>, feed: u32, slot: Arc<RwLock<Option<RestView>>>) {
    let mut failures = 0u32;
    // The candle history outlives a resubscribe: the snapshot carries no
    // trades (XM8-24).
    let mut candles = CandleStore::new(shared.cfg.candle_history_s);
    let mut applied_t = 0;
    // The last release the previous view applied, after a resubscribe.
    let mut lost_from: Option<u64> = None;
    loop {
        let wake = Arc::new(Notify::new());
        let queue = {
            let wake = Arc::clone(&wake);
            // Large: the REST view should not be dropped as a slow consumer.
            Outbound::new(ConnectionKind::Subscriber, 1 << 20, move || {
                wake.notify_one();
            })
        };
        let snapshot = match subscribe(&shared, feed, queue.clone()).await {
            Ok(s) => s,
            Err(_) => {
                failures += 1;
                if failures >= REST_RETRIES {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100 << failures.min(4))).await;
                continue;
            }
        };
        failures = 0;
        let mut view = RestView::with_candles(
            snapshot,
            shared.cfg.trades_kept,
            std::mem::take(&mut candles),
        )
        .with_applied_t(applied_t);
        // The history feed's view writes the store (XM9-M1b).
        if let Some(h) = shared.cfg.history.as_ref().filter(|h| h.feed == feed) {
            view = view.with_history(crate::view::HistoryOut {
                sender: h.sender.clone(),
                run_id: shared.run.run_id.clone(),
                run_start: run_start(&shared),
                wait: false,
            });
            // What the outage lost, as a gap, and the listings again.
            if let Some(from) = lost_from.take() {
                view.resync(from);
            }
        }
        *slot.write().unwrap_or_else(PoisonError::into_inner) = Some(view);
        let mut sealed = false;
        loop {
            wake.notified().await;
            let messages = queue.drain();
            if !messages.is_empty() {
                let mut guard = slot.write().unwrap_or_else(PoisonError::into_inner);
                for m in messages {
                    if matches!(*m, MdMessage::Sealed { .. }) {
                        sealed = true;
                        // Every release of the run reached the history
                        // writer (XM9-M1b).
                        if let Some(h) = shared.cfg.history.as_ref().filter(|h| h.feed == feed) {
                            h.sender.mark_sealed();
                        }
                        *shared
                            .sealed
                            .write()
                            .unwrap_or_else(PoisonError::into_inner) = true;
                        continue;
                    }
                    if let Some(view) = guard.as_mut() {
                        view.push(m);
                    }
                }
            }
            if sealed {
                unsubscribe(&shared, Some(feed), &queue);
                return;
            }
            if queue.state() != OutboundState::Open {
                break;
            }
        }
        // Dropped or closed: unavailable until the next snapshot. The
        // trades of the dropped messages are missing from the history.
        if let Some(view) = slot.write().unwrap_or_else(PoisonError::into_inner).take() {
            applied_t = view.applied_t();
            lost_from = Some(view.mirror().state().release_t.map_or(0, |x| x.0));
            candles = view.into_candles();
            candles.mark_gap();
        }
        unsubscribe(&shared, Some(feed), &queue);
    }
}

/// An error answer, boxed in a `Result` (it is large).
type Rejection = Box<Response>;

fn error(code: StatusCode, reason: &str) -> Response {
    (code, axum::Json(json!({ "reason": reason }))).into_response()
}

/// A query or path parameter that is not valid: its name and what it
/// takes (QA 35 N5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BadParam {
    /// The parameter, as the client wrote it (`limit`, `positionId`).
    pub(crate) param: &'static str,
    /// What it takes, or why it was refused.
    pub(crate) detail: &'static str,
}

impl BadParam {
    pub(crate) const fn new(param: &'static str, detail: &'static str) -> Self {
        Self { param, detail }
    }

    /// The 400 answer: `reason` stays `Unsupported` (clients match on it);
    /// `param` and `detail` say which parameter failed and why.
    fn response(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({
                "reason": S1::Unsupported.name(),
                "param": self.param,
                "detail": self.detail,
            })),
        )
            .into_response()
    }
}

/// The query parameters that a read takes once.
const ONCE: [&str; 10] = [
    "adl", "before", "from", "limit", "orders", "runId", "segment", "status", "tf", "to",
];

/// The query of a read whose parameters are each given once: one given
/// again is a 400 that names it, never the last value taken unsaid (QA
/// N154). A parameter that no such route takes is ignored.
pub(crate) struct Params(pub(crate) BTreeMap<String, String>);

impl Params {
    fn of(pairs: Vec<(String, String)>) -> Result<Self, BadParam> {
        let mut params = BTreeMap::new();
        for (k, v) in pairs {
            let once = ONCE.into_iter().find(|n| *n == k);
            if params.insert(k, v).is_some()
                && let Some(name) = once
            {
                return Err(BadParam::new(name, "given more than once"));
            }
        }
        Ok(Self(params))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Params {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Query(pairs) = Query::<Vec<(String, String)>>::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        Self::of(pairs).map_err(BadParam::response)
    }
}

fn role(shared: &Shared, headers: &HeaderMap) -> Result<Role, Rejection> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(xynthex_gateway::auth::bearer);
    match token.map(|t| shared.cfg.tokens.role_or_refusal(t)) {
        Some(Ok(role)) => Ok(role),
        // A valid API key without the `trade` scope (QA 92): known, but
        // not for these routes.
        Some(Err(crate::config::TokenRefusal::MissingScope)) => {
            Err(Box::new(error(StatusCode::FORBIDDEN, MISSING_SCOPE)))
        }
        // A 401 names its scheme (RFC 9110 15.5.2; QA P14).
        _ => {
            let mut r = error(StatusCode::UNAUTHORIZED, "NotAuthorized");
            r.headers_mut().insert(
                axum::http::header::WWW_AUTHENTICATE,
                axum::http::HeaderValue::from_static("Bearer"),
            );
            Err(Box::new(r))
        }
    }
}

/// The reason of a valid API key without the `trade` scope on a
/// `/api/v1` route (QA 92): 403, apart from 401 `NotAuthorized`.
pub const MISSING_SCOPE: &str = "MissingScope";

/// Runs `f` on the token's feed mirror at a release boundary.
fn with_view(
    shared: &Shared,
    headers: &HeaderMap,
    f: impl FnOnce(&Mirror) -> Result<Value, Rejection>,
) -> Response {
    let role = match role(shared, headers) {
        Ok(r) => r,
        Err(e) => return *e,
    };
    let Some(slot) = shared.rest.get(&feed_of(role)) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:feed");
    };
    let guard = slot.read().unwrap_or_else(PoisonError::into_inner);
    let Some(mirror) = guard.as_ref().map(RestView::mirror) else {
        // No view of the feed now: the hub's queue was full, it did not
        // answer, or the view is being resubscribed.
        return error(StatusCode::SERVICE_UNAVAILABLE, &shared.hub_refusal());
    };
    let (feed_seq, release_t) = mirror.release();
    match f(mirror) {
        Ok(mut v) => {
            if let Value::Object(map) = &mut v {
                map.insert("feedSeq".to_owned(), json!(feed_seq));
                map.insert("releaseT".to_owned(), json!(release_t));
            }
            axum::Json(v).into_response()
        }
        Err(e) => *e,
    }
}

/// The instrument id of a path (QA P4).
fn instrument_path(raw: &str) -> Result<u32, Rejection> {
    raw.parse::<u32>().map_err(|_| -> Rejection {
        Box::new(
            BadParam::new("id", "an instrument id, a decimal integer 0 to 4294967295").response(),
        )
    })
}

fn instrument_or_404(m: &Mirror, id: u32) -> Result<InstrumentId, Rejection> {
    let id = InstrumentId(id);
    if m.state().instruments.contains_key(&id) {
        Ok(id)
    } else if !m.released() {
        // The first seconds of a run: the feed has released nothing, so the
        // instrument is not known to be missing (QA P49).
        Err(Box::new(error(
            StatusCode::SERVICE_UNAVAILABLE,
            &hub_unavailable().text(),
        )))
    } else {
        Err(Box::new(error(StatusCode::NOT_FOUND, "UnknownInstrument")))
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/instruments",
    tag = "Instruments",
    operation_id = "listInstruments",
    summary = "Every instrument definition of your feed",
    description = "In id order. Expired instruments stay listed with status `Expired` for the rest of the run. Ids are given in listing order at each run, so the same id can name another instrument in another run: `runId` says which run these ids are of; match instruments by `symbol` across runs.",
    params(shapes::InstrumentsQuery),
    responses(
        (status = 200, description = "The definitions.", body = shapes::InstrumentsAnswer),
        (status = 400, description = "`status` is given more than once: `Unsupported`, with `param` and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "status", "detail": "given more than once"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 503, description = "`Unsupported:history`: `status=all` and the history store is unavailable. Or your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_instruments(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Params(q): Params,
) -> Response {
    let all = q.get("status").is_some_and(|v| v == "all");
    let Some(h) = store(&s).filter(|_| all) else {
        if all && s.cfg.history.is_some() {
            // The store did not open (XM9-M1b section 6).
            return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
        }
        return with_view(&s, &headers, |m| Ok(instruments_json(m, &q, &s.run.run_id)));
    };
    // `status=all` (XM9-M1b): the stored instruments of earlier runs too,
    // those the run does not list, read outside the view's lock on the
    // blocking pool.
    let role = match role(&s, &headers) {
        Ok(r) => r,
        Err(e) => return *e,
    };
    let Some(slot) = s.rest.get(&feed_of(role)) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:feed");
    };
    let held = {
        let guard = slot.read().unwrap_or_else(PoisonError::into_inner);
        guard.as_ref().map(|view| {
            let m = view.mirror();
            let listed: std::collections::BTreeSet<String> = m
                .state()
                .instruments
                .values()
                .map(|v| v.spec.spec().symbol.clone())
                .collect();
            let (feed_seq, release_t) = m.release();
            (
                instruments_json(m, &q, &s.run.run_id),
                listed,
                view.applied_t(),
                feed_seq,
                release_t,
            )
        })
    };
    let Some((mut answer, listed, applied_t, feed_seq, release_t)) = held else {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    };
    let reader = Arc::clone(&h.reader);
    let Ok(Ok(rows)) = tokio::task::spawn_blocking(move || reader.instruments()).await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    let start = run_start(&s);
    // A listing or a status change of this run that this feed has not
    // released is not shown (the history feed may be the faster).
    let past: Vec<Value> = rows
        .iter()
        .filter(|r| !listed.contains(&r.listing.symbol))
        .filter(|r| r.listing.t < start || r.listing.t <= applied_t)
        .map(|r| {
            let mut v = past_json(r);
            if r.status_t >= start
                && r.status_t > applied_t
                && let Value::Object(o) = &mut v
            {
                o.insert("status".into(), Value::Null);
                o.insert("statusT".into(), Value::Null);
            }
            v
        })
        .collect();
    if let Value::Object(o) = &mut answer {
        o.insert("past".into(), Value::Array(past));
        o.insert("feedSeq".into(), json!(feed_seq));
        o.insert("releaseT".into(), json!(release_t));
    }
    axum::Json(answer).into_response()
}

/// The run's instruments (`status=active` only the active ones), with the
/// run's id: ids are per run (ADR 0026).
fn instruments_json(m: &Mirror, q: &BTreeMap<String, String>, run_id: &str) -> Value {
    let active = q.get("status").is_some_and(|v| v == "active");
    let list: Vec<Frame> = m
        .definitions()
        .into_iter()
        .filter(|d| {
            !active || matches!(d, Frame::InstrumentDefinition { status, .. } if status == "Active")
        })
        .collect();
    json!({ "runId": run_id, "defSeq": Digits(m.state().def_seq), "instruments": list })
}

/// The history store, when it opened (XM9-M1b): its routes answer 503
/// otherwise.
fn store(s: &Shared) -> Option<&crate::config::HistoryConfig> {
    s.cfg.history.as_ref().filter(|h| h.sender.opened())
}

/// A stored instrument of an earlier run.
fn past_json(r: &xynthex_history::InstrumentRow) -> Value {
    let l = &r.listing;
    json!({
        "symbol": l.symbol,
        "kind": l.kind,
        "underlying": l.underlying,
        "quote": l.quote,
        "settlement": l.settlement,
        "expiry": Digits(l.expiry),
        "strike": l.strike.map_or_else(|| "0".to_owned(), |d| d.to_string()),
        "putCall": l.put_call,
        "tick": l.tick,
        "lot": l.lot,
        "contractSize": l.contract_size,
        "status": r.status,
        "statusT": Digits(r.status_t),
        "lastInstrument": l.id,
    })
}

/// `GET /api/v1/index` (XM9-M1b): the index's candles from the history
/// store, `tf`, `from`, `to` and `limit` as for candles; 503 without a
/// store.
#[utoipa::path(
    get,
    path = "/api/v1/index",
    tag = "Candles",
    operation_id = "getIndexCandles",
    summary = "Candles of the XYZ index",
    description = "From the history store, up to the latest index value your feed has released (whole buckets only).",
    params(shapes::CandlesQuery),
    responses(
        (status = 200, description = "The index candles.", body = shapes::IndexAnswer),
        (status = 400, description = "Invalid `tf`, `from`, `to`, `limit` or `segment`, or one given more than once: `Unsupported`, with `param` the parameter and `detail` what it takes (for `tf` the supported timeframes).", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "tf", "detail": "1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 503, description = "No history store, or it could not be read (`Unsupported:history`); or your feed's view is not available (`IngressFull:hub`, `RunEnded:sealing`, `RunEnded`).", body = shapes::ErrorBody, example = json!({"reason": "Unsupported:history"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_index(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Params(q): Params,
) -> Response {
    let role = match role(&s, &headers) {
        Ok(r) => r,
        Err(e) => return *e,
    };
    let mut query = match candle_query(&q) {
        Ok(query) => query,
        Err(bad) => return bad.response(),
    };
    let Some(h) = store(&s) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    // Up to the latest event this feed released, whole buckets: a slower
    // feed learns no later value.
    let applied = s.rest.get(&feed_of(role)).and_then(|slot| {
        slot.read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(RestView::applied_t)
    });
    let Some(applied_t) = applied else {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    };
    let tf = query.tf_s.saturating_mul(xynthex_history::NS);
    let seg = q.get("segment").cloned();
    if seg.is_none() {
        query.to = query.to.min(applied_t - applied_t % tf);
    }
    let reader = Arc::clone(&h.reader);
    let got = tokio::task::spawn_blocking(move || {
        // An earlier segment: released in earlier runs, no cut.
        let reader = match &seg {
            None => reader,
            Some(g) => match earlier_segment(&reader, g)? {
                Some(r) => Arc::new(r),
                None => return Ok(None),
            },
        };
        let (bars, older) = reader.index(query.tf_s, query.from, query.to, query.limit)?;
        let gaps = match (bars.first(), bars.last()) {
            (Some(a), Some(b)) => reader.gaps(
                a.t,
                b.t.saturating_add(query.tf_s.saturating_mul(xynthex_history::NS)),
            )?,
            _ => Vec::new(),
        };
        Ok::<_, xynthex_history::HistoryError>(Some((bars, older, gaps)))
    })
    .await;
    let (bars, older, gaps) = match got {
        Ok(Ok(Some(v))) => v,
        Ok(Ok(None)) => return BadParam::new("segment", SEGMENT_DETAIL).response(),
        _ => return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history"),
    };
    let bars: Vec<Value> = bars
        .iter()
        .map(|b| {
            json!({
                "t": Digits(b.t),
                "open": b.open.to_string(),
                "high": b.high.to_string(),
                "low": b.low.to_string(),
                "close": b.close.to_string(),
            })
        })
        .collect();
    axum::Json(json!({
        "tf": q.get("tf").map_or("1s", String::as_str),
        "bars": bars,
        "older": older,
        "gaps": gaps_json(&gaps),
    }))
    .into_response()
}

#[utoipa::path(
    get,
    path = "/api/v1/instruments/{id}",
    tag = "Instruments",
    operation_id = "getInstrument",
    summary = "One instrument definition",
    description = "The definition of one instrument of your feed.",
    params(shapes::InstrumentPath),
    responses(
        (status = 200, description = "The definition.", body = shapes::InstrumentAnswer),
        (status = 400, description = "The id is not a `u32`: `Unsupported`, with `param` `id` and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "id", "detail": "an instrument id, a decimal integer 0 to 4294967295"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 404, description = "No instrument with this id in your feed: `UnknownInstrument`.", body = shapes::ErrorBody, example = json!({"reason": "UnknownInstrument"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_instrument(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    with_view(&s, &headers, |m| {
        let id = instrument_or_404(m, instrument_path(&id)?)?;
        Ok(json!({ "instrument": m.definition(id) }))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/book/{id}",
    tag = "Market data",
    operation_id = "getBook",
    summary = "A full depth order book snapshot",
    description = "Every level of one instrument in one answer, aggregated by price, at the last release of your feed. With `orders=true` each level carries its orders too, first to trade first. To keep a live book, subscribe on the WebSocket instead.",
    params(shapes::InstrumentPath, shapes::BookQuery),
    responses(
        (status = 200, description = "The book.", body = shapes::BookAnswer),
        (status = 400, description = "The id is not a `u32`, or `orders` is not `true` or `false` or is given more than once: `Unsupported`, with `param` and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "id", "detail": "an instrument id, a decimal integer 0 to 4294967295"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 404, description = "No instrument with this id in your feed: `UnknownInstrument`.", body = shapes::ErrorBody, example = json!({"reason": "UnknownInstrument"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_book(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Params(q): Params,
) -> Response {
    with_view(&s, &headers, |m| {
        let id = instrument_or_404(m, instrument_path(&id)?)?;
        let orders = match q.get("orders").map(String::as_str) {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => {
                return Err(Box::new(
                    BadParam::new("orders", "true or false").response(),
                ));
            }
        };
        // One part: REST answers the whole book at once.
        let parts = m.book(id, usize::MAX, orders).unwrap_or_default();
        Ok(json!({ "book": parts.into_iter().next() }))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/trades/{id}",
    tag = "Market data",
    operation_id = "listTrades",
    summary = "The most recent trades of an instrument",
    description = "Newest first, from the trades your feed's view keeps (the last 1,000 per instrument by default). REST trades carry no time and no `instSeq`; deduplicate by `tradeId` against the WebSocket stream.",
    params(shapes::InstrumentPath, shapes::TradesQuery),
    responses(
        (status = 200, description = "The trades.", body = shapes::TradesAnswer),
        (status = 400, description = "`limit` is not an integer from 0 to the trades kept, or is given more than once, or the id is not a `u32`: `Unsupported`, with `param` (`limit` or `id`) and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "limit", "detail": "0 to the trades kept per instrument (1000 by default)"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 404, description = "No instrument with this id in your feed: `UnknownInstrument`.", body = shapes::ErrorBody, example = json!({"reason": "UnknownInstrument"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_trades(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Params(q): Params,
) -> Response {
    let kept = s.cfg.trades_kept;
    with_view(&s, &headers, |m| {
        let id = instrument_or_404(m, instrument_path(&id)?)?;
        let limit = match q.get("limit").map(|v| v.parse::<usize>()) {
            None => kept,
            Some(Ok(n)) if n <= kept => n,
            Some(_) => {
                return Err(Box::new(
                    BadParam::new(
                        "limit",
                        "0 to the trades kept per instrument (1000 by default)",
                    )
                    .response(),
                ));
            }
        };
        let trades: Vec<Value> = m.state().instruments[&id]
            .trades
            .iter()
            .rev()
            .take(limit)
            .map(|tr| {
                json!({
                    "tradeId": Digits(tr.id.0),
                    "price": Digits128(tr.price.0),
                    "qty": Digits(tr.qty.0),
                    "takerSide": side_name(tr.taker_side),
                })
            })
            .collect();
        Ok(json!({ "instrument": id.0, "trades": trades }))
    })
}

/// What a candle query's `tf` takes: the supported timeframes.
const TF_DETAIL: &str = "1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d";
/// What a candle query's `from` and `to` take.
const NS_DETAIL: &str = "simulated ns, a decimal integer";
/// What a candle query's `segment` takes.
const SEGMENT_DETAIL: &str = "a segment before the current one, a decimal integer";
/// What a candle query's `limit` takes.
const LIMIT_DETAIL: &str = "1 to 2000";

/// A candle query's parameters (XM8-24): `tf` one of `1s`, `5s`, `15s`,
/// `1m`, `5m`, `15m`, and with the history store (XM9-M1b) `1h`, `4h`,
/// `1d` (default `1s`); `from` and `to` simulated ns (default the whole
/// series); `limit` 1 to 2,000 (default 2,000). The first one that is not
/// valid is named, with what it takes (a 400 `Unsupported` with `param`
/// and `detail`, as the other routes' parameters).
fn candle_query(q: &BTreeMap<String, String>) -> Result<CandleQuery, BadParam> {
    let tf_s = match q.get("tf").map(String::as_str) {
        None | Some("1s") => 1,
        Some("5s") => 5,
        Some("15s") => 15,
        Some("1m") => 60,
        Some("5m") => 300,
        Some("15m") => 900,
        Some("1h") => 3_600,
        Some("4h") => 14_400,
        Some("1d") => 86_400,
        Some(_) => return Err(BadParam::new("tf", TF_DETAIL)),
    };
    let num = |k: &'static str, default: u64, detail: &'static str| match q.get(k) {
        None => Ok(default),
        Some(v) => v.parse::<u64>().map_err(|_| BadParam::new(k, detail)),
    };
    let query = CandleQuery {
        tf_s,
        from: num("from", 0, NS_DETAIL)?,
        to: num("to", u64::MAX, NS_DETAIL)?,
        limit: usize::try_from(num("limit", CANDLES_PER_PAGE as u64, LIMIT_DETAIL)?)
            .map_err(|_| BadParam::new("limit", LIMIT_DETAIL))?,
    };
    query.check().map(|()| query).map_err(|e| match e {
        QueryError::Timeframe => BadParam::new("tf", TF_DETAIL),
        QueryError::Limit => BadParam::new("limit", LIMIT_DETAIL),
        QueryError::Range => BadParam::new("from", "below `to`, simulated ns"),
    })
}

/// `GET /api/v1/candles/{symbol|id}` (XM8-24,
/// `docs/design/candle-history.md`): the token's feed's candle history of
/// the instrument, by its symbol or its id, at the REST view's last
/// release, which outlives the seal. 400 `Unsupported` for a query out of
/// bounds, 404 `UnknownInstrument`.
#[utoipa::path(
    get,
    path = "/api/v1/candles/{key}",
    tag = "Candles",
    operation_id = "getCandles",
    summary = "OHLCV candles of an instrument",
    description = "Built from the released trades of your feed: one second bars of the current run, completed with the persistent history store for earlier runs. Page back with `to` set to the first bar's `t` while `older` is `true`. To join the live stream, apply only WebSocket trades whose `instSeq` is above the answer's `instSeq`.",
    params(shapes::CandlesPath, shapes::CandlesQuery),
    responses(
        (status = 200, description = "The candles.", body = shapes::CandlesAnswer),
        (status = 400, description = "A parameter out of bounds, not a number or given more than once, a `tf` that is not a supported timeframe, `from` not below `to`, or a `segment` that is not earlier than the current one: `Unsupported`. `param` names the parameter and `detail` says what it takes (for `tf` the supported timeframes: `1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d`).", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "tf", "detail": "1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 404, description = "An id not in your feed, or a symbol neither the run nor the history store knows: `UnknownInstrument`.", body = shapes::ErrorBody, example = json!({"reason": "UnknownInstrument"})),
        (status = 503, description = "`Unsupported:history`: the history store could not be read. Or your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_candles(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(key): Path<String>,
    Params(q): Params,
) -> Response {
    let role = match role(&s, &headers) {
        Ok(r) => r,
        Err(e) => return *e,
    };
    let query = match candle_query(&q) {
        Ok(query) => query,
        Err(bad) => return bad.response(),
    };
    if let Some(seg) = q.get("segment") {
        return segment_candles(&s, key, query, seg).await;
    }
    let Some(slot) = s.rest.get(&feed_of(role)) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:feed");
    };
    let held = (|| {
        let guard = slot.read().unwrap_or_else(PoisonError::into_inner);
        let Some(view) = guard.as_ref() else {
            return Err(Box::new(error(
                StatusCode::SERVICE_UNAVAILABLE,
                &s.hub_refusal(),
            )));
        };
        let instruments = &view.mirror().state().instruments;
        let found = key
            .parse::<u32>()
            .ok()
            .map(InstrumentId)
            .filter(|id| instruments.contains_key(id))
            .or_else(|| {
                instruments
                    .iter()
                    .find(|(_, v)| v.spec.spec().symbol == key)
                    .map(|(id, _)| *id)
            });
        let (feed_seq, release_t) = view.mirror().release();
        let Some(instrument) = found else {
            // A symbol the run does not list (XM9-M1b): the store's bars
            // alone, up to the latest event this feed released.
            if s.cfg.history.is_some() && key.parse::<u32>().is_err() {
                let mut extra = serde_json::Map::new();
                extra.insert("instrument".into(), Value::Null);
                extra.insert("symbol".into(), json!(key));
                extra.insert("runId".into(), json!(s.run.run_id));
                extra.insert("feedSeq".into(), json!(feed_seq));
                extra.insert("releaseT".into(), json!(release_t));
                let page = CandlePage {
                    bars: Vec::new(),
                    older: false,
                    cut: Cut::default(),
                };
                return Ok((None, key.clone(), page, extra, view.applied_t(), 0));
            }
            if !view.mirror().released() {
                return Err(Box::new(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    &s.hub_refusal(),
                )));
            }
            return Err(Box::new(error(StatusCode::NOT_FOUND, "UnknownInstrument")));
        };
        let symbol = instruments
            .get(&instrument)
            .map(|v| v.spec.spec().symbol.clone())
            .unwrap_or_default();
        let page = view
            .candles()
            .query(instrument, &query)
            .unwrap_or(CandlePage {
                bars: Vec::new(),
                older: false,
                cut: Cut::default(),
            });
        let (feed_seq, release_t) = view.mirror().release();
        let mut extra = serde_json::Map::new();
        extra.insert("feedSeq".into(), json!(feed_seq));
        extra.insert("releaseT".into(), json!(release_t));
        // The view's own `instSeq` of the instrument: a client whose snapshot
        // is ahead of it asks again (the view has not applied that release).
        let view_seq = instruments.get(&instrument).map_or(0, |v| v.inst_seq);
        extra.insert("viewSeq".into(), json!(Digits(view_seq)));
        extra.insert("complete".into(), json!(view.candles().complete()));
        extra.insert("dropped".into(), json!(Digits(view.candles().dropped())));
        extra.insert("runId".into(), json!(s.run.run_id));
        // The first bucket the view answers: later than the run's when its
        // window trimmed the oldest seconds; the store answers before it.
        let view_from = view.candles().answered_from(instrument, query.tf_s);
        Ok((
            Some(instrument),
            symbol,
            page,
            extra,
            run_start(&s),
            view_from,
        ))
    })();
    let (instrument, symbol, page, mut extra, start, view_from) = match held {
        Ok(v) => v,
        Err(e) => return *e,
    };
    // Before the run's first second, the bars come from the history store
    // (XM9-M1b, `docs/design/history-store.md` section 6).
    let (page, gaps) = match (&s.cfg.history, store(&s)) {
        (None, _) => (page, Vec::new()),
        (Some(_), None) => return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history"),
        (Some(_), Some(h)) => {
            let reader = Arc::clone(&h.reader);
            let q = query;
            let store_only = instrument.is_none();
            let got = tokio::task::spawn_blocking(move || {
                let (page, gaps) = with_history(&reader, &symbol, &q, start, view_from, page)?;
                // A symbol neither the run nor the store knows.
                let known = !store_only || !page.bars.is_empty() || reader.knows(&symbol)?;
                Ok::<_, xynthex_history::HistoryError>((page, gaps, known))
            })
            .await;
            match got {
                Ok(Ok((_, _, false))) => {
                    return error(StatusCode::NOT_FOUND, "UnknownInstrument");
                }
                Ok(Ok((page, gaps, true))) => (page, gaps),
                _ => return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history"),
            }
        }
    };
    if instrument.is_some() {
        extra.insert("runStart".into(), json!(Digits(run_start(&s))));
    }
    extra.insert("gaps".into(), gaps_json(&gaps));
    let mut answer = candles_json(instrument.unwrap_or(InstrumentId(0)), query.tf_s, &page);
    if let Value::Object(m) = &mut answer {
        m.extend(extra);
    }
    axum::Json(answer).into_response()
}

/// `?segment=<n>`: the rows of an earlier segment of the history store
/// as written, an abandoned timeline's included
/// (`docs/design/history-store.md` section 3.4). Only a segment before
/// the current one: every row of it was released in an earlier run.
fn earlier_segment(
    reader: &xynthex_history::Reader,
    seg: &str,
) -> Result<Option<xynthex_history::Reader>, xynthex_history::HistoryError> {
    let Ok(g) = seg.parse::<u64>() else {
        return Ok(None);
    };
    Ok((g < reader.segment()?).then(|| reader.seeing(xynthex_history::Sel::Segment(g))))
}

/// `GET /api/v1/candles/{symbol}?segment=<n>`: a symbol's bars in an
/// earlier segment; 400 `Unsupported` for a segment that is not earlier.
async fn segment_candles(s: &Shared, key: String, query: CandleQuery, seg: &str) -> Response {
    let Some(h) = store(s) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    let reader = Arc::clone(&h.reader);
    let seg = seg.to_owned();
    let sym = key.clone();
    let got = tokio::task::spawn_blocking(move || {
        let Some(r) = earlier_segment(&reader, &seg)? else {
            return Ok(None);
        };
        let c = r.candles(&sym, query.tf_s, query.from, query.to, query.limit)?;
        if c.bars.is_empty() && !r.knows(&sym)? {
            return Ok(Some(None));
        }
        let gaps = match (c.bars.first(), c.bars.last()) {
            (Some(a), Some(b)) => {
                r.gaps(a.t, b.t.saturating_add(query.tf_s.saturating_mul(NS_PER_S)))?
            }
            _ => Vec::new(),
        };
        Ok::<_, xynthex_history::HistoryError>(Some(Some((c, gaps, seg))))
    })
    .await;
    let (c, gaps, seg) = match got {
        Ok(Ok(Some(Some(v)))) => v,
        // A symbol the segment does not hold.
        Ok(Ok(Some(None))) => return error(StatusCode::NOT_FOUND, "UnknownInstrument"),
        Ok(Ok(None)) => return BadParam::new("segment", SEGMENT_DETAIL).response(),
        _ => return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history"),
    };
    let page = CandlePage {
        bars: c.bars.iter().map(bar_of).collect(),
        older: c.older,
        cut: Cut::default(),
    };
    let mut answer = candles_json(InstrumentId(0), query.tf_s, &page);
    if let Value::Object(m) = &mut answer {
        m.insert("instrument".into(), Value::Null);
        m.insert("symbol".into(), json!(key));
        m.insert("segment".into(), json!(seg));
        m.insert("gaps".into(), gaps_json(&gaps));
    }
    axum::Json(answer).into_response()
}

/// Simulated ns in a second.
const NS_PER_S: u64 = xynthex_history::NS;

/// The run's first instant, simulated ns: before it the history store
/// answers, from it the REST view (0 when the clock is not known).
fn run_start(s: &Shared) -> u64 {
    s.run.clock.as_ref().map_or(0, |c| c.start_t.0)
}

/// Gaps as JSON.
fn gaps_json(gaps: &[xynthex_history::Gap]) -> Value {
    Value::Array(
        gaps.iter()
            .map(|g| {
                json!({
                    "from": Digits(g.from),
                    "to": Digits(g.to),
                    "reason": g.reason,
                    "releases": Digits(g.releases),
                })
            })
            .collect(),
    )
}

/// A stored bar as a REST bar.
fn bar_of(b: &xynthex_history::Bar) -> xynthex_gateway::candles::Bar {
    xynthex_gateway::candles::Bar {
        t: b.t,
        open: u128::from(b.open),
        high: u128::from(b.high),
        low: u128::from(b.low),
        close: u128::from(b.close),
        volume: b.volume,
        pq: b.pq,
        trades: u32::try_from(b.trades).unwrap_or(u32::MAX),
    }
}

/// The view's page completed with the stored bars before `start`: the
/// bucket that holds `start` takes the stored trades of its first part,
/// and older buckets come whole from the store. When the view's window
/// trimmed the run's first seconds (`view_from`, its first whole bucket,
/// after `start`), the store answers every bucket before `view_from`,
/// the run's own included: they are older than any bar the view holds,
/// so every feed has released them.
fn with_history(
    reader: &xynthex_history::Reader,
    symbol: &str,
    q: &xynthex_gateway::candles::CandleQuery,
    start: u64,
    view_from: u64,
    mut page: CandlePage,
) -> Result<(CandlePage, Vec<xynthex_history::Gap>), xynthex_history::HistoryError> {
    let tf = q.tf_s.saturating_mul(xynthex_history::NS);
    let trimmed = view_from > start;
    let straddle = if trimmed {
        view_from
    } else {
        start - start % tf.max(1)
    };
    // The view's own bars start at `start`: its bucket is partial when
    // `start` is not aligned.
    if !trimmed
        && start > straddle
        && straddle >= q.from
        && straddle < q.to
        && let Some(stored) = reader.partial(symbol, q.tf_s, straddle, start)?
    {
        {
            let early = bar_of(&stored);
            let room = page.bars.len() < q.limit && !page.older;
            match page.bars.first_mut() {
                Some(first) if first.t == straddle => *first = merge_bars(early, *first),
                _ if room => page.bars.insert(0, early),
                _ => {}
            }
        }
    }
    // Older buckets, when the view's page did not fill and does not go on.
    let mut gaps = Vec::new();
    if !page.older && page.bars.len() < q.limit {
        let to =
            q.to.min(straddle)
                .min(page.bars.first().map_or(u64::MAX, |b| b.t));
        if q.from < to {
            let left = q.limit - page.bars.len();
            let got = reader.candles(symbol, q.tf_s, q.from, to, left)?;
            page.older = got.older;
            let mut bars: Vec<_> = got.bars.iter().map(bar_of).collect();
            bars.append(&mut page.bars);
            page.bars = bars;
        }
    }
    if let (Some(a), Some(b)) = (page.bars.first(), page.bars.last()) {
        gaps = reader.gaps(a.t, b.t.saturating_add(tf))?;
    }
    Ok((page, gaps))
}

/// `a` then `b`, the same bucket.
const fn merge_bars(
    a: xynthex_gateway::candles::Bar,
    b: xynthex_gateway::candles::Bar,
) -> xynthex_gateway::candles::Bar {
    xynthex_gateway::candles::Bar {
        t: a.t,
        open: a.open,
        high: if a.high > b.high { a.high } else { b.high },
        low: if a.low < b.low { a.low } else { b.low },
        close: b.close,
        volume: a.volume.saturating_add(b.volume),
        pq: a.pq.saturating_add(b.pq),
        trades: a.trades.saturating_add(b.trades),
    }
}

/// A candle page as JSON: figures as decimal strings.
fn candles_json(instrument: InstrumentId, tf_s: u64, page: &CandlePage) -> Value {
    let tf = match tf_s {
        1 => "1s",
        5 => "5s",
        15 => "15s",
        60 => "1m",
        300 => "5m",
        900 => "15m",
        3_600 => "1h",
        14_400 => "4h",
        _ => "1d",
    };
    let bars: Vec<Value> = page
        .bars
        .iter()
        .map(|b| {
            json!({
                "t": Digits(b.t),
                "open": Digits128(b.open),
                "high": Digits128(b.high),
                "low": Digits128(b.low),
                "close": Digits128(b.close),
                "volume": Digits(b.volume),
                "pq": Digits128(b.pq),
                "trades": b.trades,
            })
        })
        .collect();
    let c = page.cut;
    json!({
        "instrument": instrument.0,
        "tf": tf,
        "bars": bars,
        "older": page.older,
        "instSeq": Digits(c.inst_seq),
        "tradeId": Digits(c.trade_id),
        "sinceT": Digits(c.since_t),
        "totalVolume": Digits(c.total_volume),
        "totalPq": Digits128(c.total_pq),
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/reference",
    tag = "Reference data",
    operation_id = "getReference",
    summary = "Index, forwards, open fixings and settlements",
    description = "The index, the forward of each live option expiry, the fixings of open settlement windows, and the settlement price of every settled expiry.",
    responses(
        (status = 200, description = "The reference snapshot.", body = shapes::ReferenceAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_reference(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    with_view(&s, &headers, |m| {
        let settlements: Vec<Value> = m
            .state()
            .settlements
            .iter()
            .map(|(e, p)| json!({ "expiry": t(*e), "price": Published::from(*p) }))
            .collect();
        Ok(json!({ "reference": m.reference(), "settlements": settlements }))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/marks",
    tag = "Reference data",
    operation_id = "listMarks",
    summary = "The last mark of every instrument",
    description = "The last mark and open interest of every instrument that has a mark, in id order. With `includeGreeks=true` each option's row carries its Greeks per unit at that mark, as the WebSocket `mark` of a subscription with `greeks`; they are priced only then. Unknown query parameters are ignored.",
    params(shapes::MarksQuery),
    responses(
        (status = 200, description = "The marks.", body = shapes::MarksAnswer),
        (status = 400, description = "`includeGreeks` is not `true` or `false`, or is given twice: `Unsupported`, with `param` and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "includeGreeks", "detail": "true or false"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_marks(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    with_view(&s, &headers, |m| {
        let greeks = rest_positions::include_greeks(&q)
            .map_err(|bad| -> Rejection { Box::new(bad.response()) })?;
        let marks: Vec<Value> = m
            .state()
            .instruments
            .iter()
            .filter_map(|(id, i)| {
                i.mark.map(|mk| {
                    let mut row = json!({
                        "instrument": id.0,
                        "instSeq": Digits(i.inst_seq),
                        "value": Published::from(mk.value),
                        "openInterest": i.open_interest.map(Digits),
                        "status": status_name(i.status),
                    });
                    if greeks && let Some(g) = crate::greeks::mark(&i.spec, &mk) {
                        row["greeks"] = json!(g);
                    }
                    row
                })
            })
            .collect();
        Ok(json!({ "marks": marks }))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/funding/{id}",
    tag = "Reference data",
    operation_id = "getFunding",
    summary = "The last funding record and the predicted funding of a perpetual",
    description = "`funding` is the last published funding record: `null` for an instrument that is not a perpetual, and before the first funding. `predicted` is the rate the next funding event would publish if the premium of the view at `releaseT` held until then, with the next funding instant `nextFundingT`, as the WS `mark` of a perpetual carries it (`predictedFunding`): an estimate, never a record; `null` for an instrument that is not a perpetual, or from a server that runs without the run's funding terms (outside `serve`). In the public venue (the `seconds` and `short` presets) funding instants are on a fixed grid of the simulated clock, 00:00, 08:00 and 16:00 UTC for the default 8 h interval, and the clock runs on from run to run, so the countdown goes on across runs. Each instant is paid once: by the run that holds it, or, when a run ends on it, one second into the next run, which starts there (`nextFundingT` is then that instant plus one second).",
    params(shapes::InstrumentPath),
    responses(
        (status = 200, description = "The last funding record and the prediction.", body = shapes::FundingAnswer),
        (status = 400, description = "The id is not a `u32`: `Unsupported`, with `param` `id` and `detail`.", body = shapes::ErrorBody, example = json!({"reason": "Unsupported", "param": "id", "detail": "an instrument id, a decimal integer 0 to 4294967295"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 404, description = "No instrument with this id in your feed: `UnknownInstrument`.", body = shapes::ErrorBody, example = json!({"reason": "UnknownInstrument"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_funding(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    with_view(&s, &headers, |m| {
        let id = instrument_or_404(m, instrument_path(&id)?)?;
        let st = m.state();
        let view = &st.instruments[&id];
        let f = view.funding.clone();
        // The prediction the WS `mark` carries (13.8.2; QA item 58), at the
        // release the answer is current to.
        let (_, release_t) = m.release();
        let predicted = s.run.funding.as_ref().and_then(|terms| {
            terms.predict(
                view,
                st.index.map(|i| i.value),
                xynthex_types::SimTime(release_t.0),
            )
        });
        Ok(json!({
            "instrument": id.0,
            "predicted": predicted,
            "funding": f.map(|f| json!({
                "t": t(f.t),
                "rate": Published::from(f.rate),
                "premium": Published::from(f.premium),
                "interest": Published::from(f.interest),
                "mark": Published::from(f.mark),
            })),
        }))
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/run",
    tag = "Run",
    operation_id = "getRun",
    summary = "The run's constants, speed and status",
    description = "Every field of `/api/v1/status` but `history`, plus the run constants a trading client needs: the cash scale, the XYZ quantum, the fee schedules and the margin parameters. Any valid token.",
    responses(
        (status = 200, description = "The run.", body = shapes::RunAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "MissingScope"})),
        (status = 503, description = "Your feed's view is not available: `IngressFull:hub` (the server could not read it in time, or it is being rebuilt; retry with backoff), `RunEnded:sealing` or `RunEnded` (the run is over; poll `/api/v1/status` for the next one), `Unsupported:feed` (the token's feed is not served over REST).", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_run(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let run = s.run.clone();
    let view = s.view_now();
    with_view(&s, &headers, |_| {
        let mut m = view_json(&view);
        m.insert("runId".into(), json!(run.run_id));
        m.insert("cashDecimals".into(), json!(run.cash_decimals));
        m.insert("xyzQuantum".into(), json!(run.xyz_quantum));
        if let Some(e) = &run.economics {
            m.insert("economics".into(), json!(e));
        }
        m.insert("lagNs".into(), json!(Digits(view.lag_ns)));
        m.insert("lateCount".into(), json!(Digits(view.late_count)));
        Ok(Value::Object(m))
    })
}

/// The operator token's run control, or the refusal (13.2): 401 without
/// a valid token, 403 for an account token, 404 with no control.
fn operator_control(s: &Shared, headers: &HeaderMap) -> Result<Arc<dyn RunControl>, Rejection> {
    match role(s, headers)? {
        Role::Operator { .. } => {}
        Role::Account { .. } => {
            return Err(Box::new(error(
                StatusCode::FORBIDDEN,
                S1::NotAuthorized.name(),
            )));
        }
    }
    s.control
        .clone()
        .ok_or_else(|| Box::new(error(StatusCode::NOT_FOUND, S1::Unsupported.name())))
}

fn control_answer(s: &Shared, r: Result<(), RunControlRefused>) -> Response {
    match r {
        // Queued for ingress, not applied: the speed change is taped and
        // applied when dispatched; the stop shows as `sealed`.
        Ok(()) => (
            StatusCode::ACCEPTED,
            axum::Json(json!({ "accepted": true })),
        )
            .into_response(),
        Err(RunControlRefused::RunEnded) => error(StatusCode::CONFLICT, S1::RunEnded.name()),
        Err(RunControlRefused::IngressFull) => {
            error(StatusCode::SERVICE_UNAVAILABLE, S1::IngressFull.name())
        }
        Err(RunControlRefused::WaitingForVerification) => {
            let reason = s.view_now().waiting_on.map_or_else(
                || "waiting for verification".to_owned(),
                |id| format!("waiting for verification of run {id}"),
            );
            error(StatusCode::SERVICE_UNAVAILABLE, &reason)
        }
    }
}

/// `POST /api/v1/run/speed {"k":"2.5"}`: `k` a published decimal string
/// that [`Speed::new`] accepts, else 400 `Unsupported`, never queued.
async fn rest_speed(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match operator_control(&s, &headers) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let k = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("k").and_then(Value::as_str).map(str::to_owned))
        .and_then(|k| k.parse::<xynthex_types::Decimal>().ok())
        .and_then(|k| Speed::new(k).ok());
    let Some(k) = k else {
        return error(StatusCode::BAD_REQUEST, S1::Unsupported.name());
    };
    control_answer(&s, control.speed(k))
}

/// `GET /api/v1/triggers` with an account token (XM8-15b): the open
/// triggers of the account's sessions as the hub holds them, by trigger
/// id, in the rows of the account snapshot. 403 `NotExternal` for the
/// operator token or an account with no store; 503 when the hub does
/// not answer.
#[utoipa::path(
    get,
    path = "/api/v1/triggers",
    tag = "Account",
    operation_id = "listTriggers",
    summary = "The account's open trigger orders",
    description = "The open stop and take profit orders of the token's account's sessions, as the venue holds them now, in trigger id order. There is no account parameter.",
    responses(
        (status = 200, description = "The open triggers.", body = shapes::TriggersAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no report store: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_triggers(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let account = match role(&s, &headers) {
        Ok(Role::Account { account, .. }) => account,
        Ok(Role::Operator { .. }) => {
            return error(StatusCode::FORBIDDEN, S1::NotExternal.name());
        }
        Err(e) => return *e,
    };
    let (tx, rx) = sync_channel(1);
    if s.hub
        .request(HubRequest::Triggers { account, reply: tx })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(triggers)) => {
            let rows: Vec<_> = triggers
                .iter()
                .map(|t| crate::render::trigger_row(t.id, t.owner_session, &t.trigger))
                .collect();
            axum::Json(json!({ "triggers": rows })).into_response()
        }
        Some(None) => error(StatusCode::FORBIDDEN, S1::NotExternal.name()),
        None => error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()),
    }
}

/// `GET /api/v1/equity` (XM8-16): the token's account's equity curve
/// since the run started, oldest first, one point per simulated second.
#[utoipa::path(
    get,
    path = "/api/v1/equity",
    tag = "Account",
    operation_id = "getEquity",
    summary = "The account's equity curve",
    description = "The token's account's equity since the run started, oldest first, one point per simulated second (the last collateral view of that second).",
    responses(
        (status = 200, description = "The equity curve.", body = shapes::EquityAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no collateral views: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_equity(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let account = match role(&s, &headers) {
        Ok(Role::Account { account, .. }) => account,
        Ok(Role::Operator { .. }) => {
            return error(StatusCode::FORBIDDEN, S1::NotExternal.name());
        }
        Err(e) => return *e,
    };
    let (tx, rx) = sync_channel(1);
    if s.hub
        .request(HubRequest::Equity { account, reply: tx })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(points)) => {
            let rows: Vec<_> = points
                .iter()
                .map(|p| crate::wire_orders::EquityPoint {
                    t: Digits(p.t.0),
                    equity: crate::wire_orders::Signed(p.equity),
                })
                .collect();
            axum::Json(json!({ "equity": rows })).into_response()
        }
        Some(None) => error(StatusCode::FORBIDDEN, S1::NotExternal.name()),
        None => error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()),
    }
}

/// `GET /api/v1/account` (ADR 0024): the token's account's totals in one
/// answer, from the same hub snapshot and conversion as the WS
/// `accountSnapshot`, at one `seq`.
#[utoipa::path(
    get,
    path = "/api/v1/account",
    tag = "Account",
    operation_id = "getAccount",
    summary = "The account view: balances, collateral and margin, liquidation, settlements",
    description = "The token's account in one consistent answer at one `seq`: the totals of its last released collateral view (cash, XYZ, equity, collateral, `im`, `mm`), its last liquidation record, its last settlements at expiry and the number of its open positions. The same state as the WebSocket `accountSnapshot` at that `seq`; the positions themselves are `GET /api/v1/positions`, the orders and triggers `GET /api/v1/orders` and `/triggers`, the equity curve `GET /api/v1/equity`. Two `seq`s: the answer's `seq` is that of the account's last record in its report store (an order or trigger report, a fill, an ADL close, a liquidation record, a settlement), the WebSocket `accountSnapshot`'s `seq`; it does not move with the marks. `collateral.seq` is the collateral view's, the input it was computed at, which moves with the marks: the WebSocket `collateral` message's `seq` and the `seq` of `GET /api/v1/positions`. The view is released once your feed has released that input's marks, so `collateral.seq` may be older or newer than the answer's `seq`; it includes a fill once it is greater than the `fill` report's `seq`, up to about a simulated second after it. Amounts are cash quanta (`10^-cashDecimals` USDC, `GET /api/v1/run`), `xyz` quanta of `xyzQuantum`; `settled` prices are decimal USDC per unit and its `cash` cash quanta. Follow `equity` against `mm` to watch your liquidation risk. There is no account parameter.",
    responses(
        (status = 200, description = "The account view.", body = crate::wire_orders::AccountAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = shapes::ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no report store: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = shapes::ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = shapes::ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
async fn rest_account(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let account = match role(&s, &headers) {
        Ok(Role::Account { account, .. }) => account,
        Ok(Role::Operator { .. }) => {
            return error(StatusCode::FORBIDDEN, S1::NotExternal.name());
        }
        Err(e) => return *e,
    };
    let (tx, rx) = sync_channel(1);
    if s.hub
        .request(HubRequest::AccountView { account, reply: tx })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(snap)) => {
            let mut answer = crate::account::AccountView::of_snapshot(&snap).answer();
            answer.previous_run = s.cfg.previous_run.get(&account).cloned();
            axum::Json(answer).into_response()
        }
        Some(None) => error(StatusCode::FORBIDDEN, S1::NotExternal.name()),
        None => error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()),
    }
}

/// `POST /api/v1/run/stop`: the operator's stop.
async fn rest_stop(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    match operator_control(&s, &headers) {
        Ok(c) => control_answer(&s, c.stop()),
        Err(e) => *e,
    }
}

#[derive(serde::Deserialize)]
struct AdminAccountOpenBody {
    account_id: u32,
    cash: i128,
    base: i128,
    #[serde(default)]
    max_sessions: Option<u32>,
    #[serde(default)]
    cancel_on_disconnect: Option<bool>,
    #[serde(default)]
    feed: Option<u32>,
}

/// Only the operator token passes; else the refusal.
fn operator_only(s: &Shared, headers: &HeaderMap) -> Result<(), Rejection> {
    match role(s, headers)? {
        Role::Operator { .. } => Ok(()),
        Role::Account { .. } => Err(Box::new(error(
            StatusCode::FORBIDDEN,
            S1::NotAuthorized.name(),
        ))),
    }
}

/// `GET /api/v1/admin/state`: what the operator sees of the venue (ADR
/// 0033 section 6): the actors as configured and, as of the last simulated
/// second, the books and every account. `t` and what follows it are left
/// out before the first second.
async fn rest_admin_state(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if let Err(e) = operator_only(&s, &headers) {
        return *e;
    }
    let Some(venue) = s.run.clock.as_ref().and_then(|c| c.state.venue()) else {
        return error(StatusCode::NOT_FOUND, S1::Unsupported.name());
    };
    let mut m = serde_json::Map::new();
    m.insert("runId".into(), json!(s.run.run_id));
    m.insert("actors".into(), json!(*venue.actors()));
    // With the state, so the panel reads the whole roster in its page only.
    if let Some(why) = s.control.as_ref().and_then(|c| c.roster_problem()) {
        m.insert("rosterProblem".into(), why);
    }
    let off = s.control.as_ref().map_or_else(Vec::new, |c| c.off_actors());
    if !off.is_empty() {
        m.insert("off".into(), json!(off));
    }
    if let Some(now) = venue.now() {
        m.insert("t".into(), json!(Digits(now.t.0)));
        m.insert("index".into(), json!(Published::from(now.index)));
        m.insert("liquidations".into(), json!(Digits(now.liquidations)));
        m.insert("books".into(), json!(now.books));
        m.insert("accounts".into(), json!(now.accounts));
    }
    axum::Json(Value::Object(m)).into_response()
}

/// `GET /api/v1/admin/accounts/{id}`: one account of the state, with its
/// positions.
async fn rest_admin_account(
    State(s): State<Arc<Shared>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = operator_only(&s, &headers) {
        return *e;
    }
    let now = s
        .run
        .clock
        .as_ref()
        .and_then(|c| c.state.venue())
        .and_then(crate::venue_state::VenueState::now);
    let line = id
        .parse::<u32>()
        .ok()
        .and_then(|id| now.as_ref()?.accounts.iter().find(|a| a.id == id));
    line.map_or_else(
        || error(StatusCode::NOT_FOUND, S1::Unsupported.name()),
        |a| axum::Json(json!({ "account": a, "positions": a.lines })).into_response(),
    )
}

/// `GET /api/v1/admin/roster`: the roster of actors of the next run (ADR
/// 0033 section 3).
async fn rest_admin_roster(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    match operator_control(&s, &headers) {
        Ok(c) => c.roster().map_or_else(
            || error(StatusCode::NOT_FOUND, S1::Unsupported.name()),
            |r| axum::Json(r).into_response(),
        ),
        Err(e) => *e,
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RosterBody {
    revision: String,
    /// The key is required: without it a body cut short would go back to
    /// the roster of the build.
    #[serde(deserialize_with = "serde::Deserialize::deserialize")]
    actors: Option<Value>,
    /// The ids of those to change in this run as well.
    #[serde(default)]
    now: Vec<String>,
}

/// An answer of the roster, or its refusal.
fn roster_answer(kept: Result<Value, RosterRefused>) -> Response {
    match kept {
        Ok(r) => axum::Json(r).into_response(),
        Err(RosterRefused::Unsupported) => error(StatusCode::NOT_FOUND, S1::Unsupported.name()),
        Err(RosterRefused::Stale) => roster_refused(
            StatusCode::CONFLICT,
            "the roster changed since it was read",
            None,
        ),
        Err(RosterRefused::Invalid { actor, reason }) => {
            roster_refused(StatusCode::BAD_REQUEST, &reason, actor)
        }
        Err(RosterRefused::NotSaved) => roster_refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the roster was not saved",
            None,
        ),
    }
}

fn roster_refused(status: StatusCode, reason: &str, actor: Option<String>) -> Response {
    (
        status,
        axum::Json(json!({ "error": reason, "actor": actor })),
    )
        .into_response()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseBody {
    revision: String,
    actor: String,
}

/// `POST /api/v1/admin/roster/close`: closes at once the rest of the
/// position of an actor that is closing it little by little.
async fn rest_admin_close_actor(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match operator_control(&s, &headers) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let req = serde_json::from_slice::<CloseBody>(&body).ok();
    let Some((revision, actor)) = req.and_then(|r| Some((r.revision.parse().ok()?, r.actor)))
    else {
        return roster_refused(StatusCode::BAD_REQUEST, "a revision and an actor", None);
    };
    roster_answer(control.close_actor(revision, &actor))
}

/// `PUT /api/v1/admin/roster`: keeps it for the next runs, and changes those
/// `now` names in this one; `actors` null goes back to the roster of the
/// build.
async fn rest_admin_set_roster(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match operator_control(&s, &headers) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let Ok(req) = serde_json::from_slice::<RosterBody>(&body) else {
        return roster_refused(StatusCode::BAD_REQUEST, "a revision and its actors", None);
    };
    let Ok(revision) = req.revision.parse::<u64>() else {
        return roster_refused(StatusCode::BAD_REQUEST, "revision", None);
    };
    // The check of the population and the write take a moment.
    let kept =
        tokio::task::spawn_blocking(move || control.set_roster(revision, req.actors, req.now))
            .await;
    roster_answer(kept.unwrap_or(Err(RosterRefused::NotSaved)))
}

/// `POST /api/v1/admin/account/open`: operator-authenticated dynamic account
/// creation (ADR 0019).
async fn rest_admin_account_open(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match operator_control(&s, &headers) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let Ok(req) = serde_json::from_slice::<AdminAccountOpenBody>(&body) else {
        return error(StatusCode::BAD_REQUEST, S1::Unsupported.name());
    };
    let account = xynthex_types::AccountId(req.account_id);
    // With REST order entry on, the account gets one more session: the
    // registry keeps the last one for its REST session (ADR 0022), so the
    // asked number stays the interactive one, which is what the next runs
    // keep (they add the REST slot themselves).
    let interactive = req.max_sessions.unwrap_or(2).max(1);
    let max_sessions = interactive.saturating_add(rest_orders::extra_slot(&s));
    let open = xynthex_core::venue::AccountOpen {
        account,
        max_sessions,
        cash: req.cash,
        base: req.base,
    };
    let ext = xynthex_gateway::registry::ExternalAccount {
        account,
        cash: xynthex_types::CashQ(req.cash),
        base: xynthex_types::BaseQ(req.base),
        inbound_latency_ns: 0,
        max_sessions,
        cancel_on_disconnect: req.cancel_on_disconnect.unwrap_or(true),
        feed: xynthex_types::FeedId(
            req.feed
                .unwrap_or_else(|| s.cfg.feeds.first().copied().unwrap_or(0)),
        ),
    };
    // Registered before the open is pushed: the hub reads the account's
    // feed from the registry at its `AccountOpened` (collateral views).
    if let Some(orders) = &s.orders {
        orders.registry.register_account(ext);
    }
    let answer = control.open_account(open);
    // Kept too when this run is over: it takes no account any more, and the
    // next run declares it from its start. Not kept, who signed up while a
    // run sealed had no account in the next one (QA N86).
    if matches!(answer, Ok(()) | Err(RunControlRefused::RunEnded)) {
        control.keep_account(&xynthex_gateway::registry::ExternalAccount {
            max_sessions: interactive,
            ..ext
        });
    }
    control_answer(&s, answer)
}

#[derive(serde::Deserialize)]
struct AdminAccountAdjustBody {
    account_id: u32,
    cash: i128,
    base: i128,
}

/// `POST /api/v1/admin/account/adjust`: operator-authenticated mid-run balance
/// adjustment / deposit (ADR 0019).
async fn rest_admin_account_adjust(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let control = match operator_control(&s, &headers) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let Ok(req) = serde_json::from_slice::<AdminAccountAdjustBody>(&body) else {
        return error(StatusCode::BAD_REQUEST, S1::Unsupported.name());
    };
    let account = xynthex_types::AccountId(req.account_id);
    // The next run holds each balance within the bound: what is above it
    // would be lost at the run change (QA P16). An account with no view yet
    // is checked by the amounts alone.
    let (tx, rx) = sync_channel(1);
    if s.hub
        .request(HubRequest::AccountView { account, reply: tx })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    }
    let (cash, xyz) = match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(snap) => snap
            .and_then(|a| a.collateral)
            .map_or((0, 0), |c| (c.view.cash_usdc, c.view.xyz)),
        None => return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()),
    };
    if above_endowment(cash, req.cash) || above_endowment(xyz, req.base) {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "BalanceLimit");
    }
    let adjust = xynthex_core::venue::AccountAdjust {
        account,
        cash: req.cash,
        base: req.base,
    };
    control_answer(&s, control.adjust_account(adjust))
}

/// Whether adding `amount` takes `balance` above what a run declares an
/// account with. Nothing added is never refused.
fn above_endowment(balance: i128, amount: i128) -> bool {
    amount > 0 && balance.saturating_add(amount) > xynthex_core::sessions::MAX_EXTERNAL_ENDOWMENT
}

#[derive(serde::Deserialize)]
struct AdminRevokeBody {
    #[serde(default)]
    jti: Option<String>,
    #[serde(default)]
    account_id: Option<u32>,
    /// When every token the revocation names has expired (Unix seconds):
    /// how long later runs keep it.
    #[serde(default)]
    expires_at: Option<u64>,
}

/// `POST /api/v1/admin/revoke`: operator-authenticated immediate revocation of
/// a signed token `jti` or an account's prior tokens across all edges. The
/// open WS, FIX and SBE sessions of the token or the account close at once
/// with `NotAuthorized:revoked` (issue #26: the verifier calls their
/// watches), and later runs keep the revocation (`RunControl::keep_revocation`).
async fn rest_admin_revoke(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    match role(&s, &headers) {
        Ok(Role::Operator { .. }) => {}
        Ok(Role::Account { .. }) => {
            return error(StatusCode::FORBIDDEN, S1::NotAuthorized.name());
        }
        Err(e) => return *e,
    }
    let Ok(req) = serde_json::from_slice::<AdminRevokeBody>(&body) else {
        return error(StatusCode::BAD_REQUEST, S1::Unsupported.name());
    };
    if let Some(control) = &s.control {
        control.keep_revocation(
            req.jti.as_deref(),
            req.account_id.map(xynthex_types::AccountId),
            req.expires_at,
        );
    }
    if let Some(verifier) = s.cfg.tokens.signed_verifier() {
        if let Some(jti) = req.jti {
            verifier.revoke_jti(jti);
        }
        if let Some(account_id) = req.account_id {
            verifier.revoke_account(xynthex_types::AccountId(account_id));
        }
    }
    // A retired account (a guest's logout or expiry) is not declared by
    // the next runs.
    if let (Some(account_id), Some(control)) = (req.account_id, &s.control) {
        control.forget_account(xynthex_types::AccountId(account_id));
    }
    (StatusCode::OK, axum::Json(json!({ "revoked": true }))).into_response()
}

/// What a request body takes, for people: axum's default limit.
const BODY_DETAIL: &str = "at most 2 MB";

/// A plain text refusal of axum's extractors on a `/api/v1` route as the
/// JSON error of every other one (QA P41): a body over the limit (413), a
/// path that is not UTF-8 or a body that could not be read (400).
async fn json_refusals(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let api = req.uri().path().starts_with("/api/v1/");
    let resp = next.run(req).await;
    let plain = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/plain"));
    if !api || !plain {
        return resp;
    }
    match resp.status() {
        code @ StatusCode::PAYLOAD_TOO_LARGE => (
            code,
            axum::Json(json!({
                "reason": S1::Unsupported.name(),
                "param": "body",
                "detail": BODY_DETAIL,
            })),
        )
            .into_response(),
        StatusCode::BAD_REQUEST => error(StatusCode::BAD_REQUEST, S1::Unsupported.name()),
        _ => resp,
    }
}

/// Optional CORS middleware when `WsConfig::cors_origin` is set (ADR 0019).
async fn cors_middleware(
    State(s): State<Arc<Shared>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(origin) = s.cfg.cors_origin.as_deref() else {
        return next.run(req).await;
    };
    let mut resp = if req.method() == axum::http::Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    if let Ok(val) = axum::http::HeaderValue::from_str(origin) {
        let h = resp.headers_mut();
        h.insert(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
        h.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
            // Every method a route takes: the order writes use PUT and
            // DELETE (QA). The origin stays the one configured.
            axum::http::HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
        );
        h.insert(
            axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
            axum::http::HeaderValue::from_static("Authorization, Content-Type"),
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QA P41: what axum refuses before a handler is the API's JSON error.
    #[tokio::test]
    async fn a_refusal_before_the_handler_is_json() {
        async fn call(addr: SocketAddr, path: &str, len: usize) -> (u16, String) {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut s = TcpStream::connect(addr).await.expect("connect");
            let head = format!(
                "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            s.write_all(head.as_bytes()).await.expect("write");
            s.write_all(&vec![b'x'; len]).await.expect("write");
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).await.expect("read");
            let text = String::from_utf8_lossy(&buf).into_owned();
            let code = text[9..12].parse().expect("status");
            let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
            (code, body.to_owned())
        }
        let echo = || {
            axum::routing::post(|Path(_): Path<String>, b: axum::body::Bytes| async move {
                b.len().to_string()
            })
        };
        let app = Router::new()
            .route("/api/v1/x/{id}", echo())
            .route("/other/{id}", echo())
            .layer(axum::middleware::from_fn(json_refusals));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let limit = 2 * 1024 * 1024;
        // An answer of the handler is left as it is, plain text too.
        assert_eq!(
            call(addr, "/api/v1/x/1", limit).await,
            (200, limit.to_string())
        );
        let (code, body) = call(addr, "/api/v1/x/1", limit + 1).await;
        assert_eq!(code, 413);
        assert_eq!(
            serde_json::from_str::<Value>(&body).expect("json"),
            json!({"reason": "Unsupported", "param": "body", "detail": BODY_DETAIL})
        );
        let (code, body) = call(addr, "/api/v1/x/%FF", 0).await;
        assert_eq!(code, 400);
        assert_eq!(
            serde_json::from_str::<Value>(&body).expect("json"),
            json!({"reason": "Unsupported"})
        );
        // Only the API's routes.
        let (code, body) = call(addr, "/other/%FF", 0).await;
        assert_eq!(code, 400);
        assert!(serde_json::from_str::<Value>(&body).is_err(), "{body}");
        server.abort();
    }

    /// A candle query's parameter that is not valid is named, with what it
    /// takes: for `tf` the supported timeframes.
    #[test]
    fn a_bad_candle_parameter_is_named() {
        let q = |pairs: &[(&str, &str)]| {
            let q: BTreeMap<String, String> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            candle_query(&q)
                .map(|c| c.tf_s)
                .map_err(|b| (b.param, b.detail))
        };
        assert_eq!(q(&[]), Ok(1));
        assert_eq!(q(&[("tf", "4h")]), Ok(14_400));
        for tf in ["2h", "2m", "", "1H"] {
            assert_eq!(q(&[("tf", tf)]), Err(("tf", TF_DETAIL)), "{tf}");
        }
        assert!(TF_DETAIL.contains("1d"));
        assert_eq!(q(&[("limit", "0")]), Err(("limit", LIMIT_DETAIL)));
        assert_eq!(q(&[("limit", "x")]), Err(("limit", LIMIT_DETAIL)));
        assert_eq!(q(&[("from", "abc")]), Err(("from", NS_DETAIL)));
        assert_eq!(q(&[("to", "-1")]), Err(("to", NS_DETAIL)));
        assert_eq!(
            q(&[("from", "5"), ("to", "5")]).map_err(|e| e.0),
            Err("from")
        );
    }

    /// QA N154: a parameter of a read given twice is named, the same value
    /// too; one that no read takes is ignored.
    #[test]
    fn a_parameter_given_twice_is_named() {
        let of = |pairs: &[(&str, &str)]| {
            let pairs = pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            Params::of(pairs)
                .map(|p| p.0.len())
                .map_err(|b| (b.param, b.detail))
        };
        assert_eq!(of(&[("tf", "1m"), ("limit", "2")]), Ok(2));
        for name in ONCE {
            for second in ["1", "2"] {
                assert_eq!(
                    of(&[(name, "1"), (name, second)]),
                    Err((name, "given more than once"))
                );
            }
        }
        assert_eq!(of(&[("x", "1"), ("x", "2")]), Ok(1));
    }

    /// A sink that never accepts: a client that stopped reading.
    struct Stuck;

    impl futures_util::Sink<Message> for Stuck {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
        fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), ()> {
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn a_write_that_does_not_complete_fails_at_the_deadline() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("rt");
        let done = rt.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(5),
                write(&mut Stuck, "x".to_owned(), Duration::from_millis(50)),
            )
            .await
        });
        assert_eq!(done, Ok(false), "W3: the write gives up, the caller closes");
    }

    #[test]
    fn a_connection_that_is_not_read_fails_its_write_at_the_deadline() {
        use tokio::io::AsyncWriteExt;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("rt");
        let failed = rt.block_on(async {
            // A peer that never reads: the pipe fills after 8 bytes.
            let (io, _peer) = tokio::io::duplex(8);
            let mut c = Counted {
                io,
                live: Arc::new(AtomicUsize::new(1)),
                write_timeout: Duration::from_millis(50),
                blocked: None,
            };
            tokio::time::timeout(Duration::from_secs(5), c.write_all(&[0u8; 64])).await
        });
        let err = failed
            .expect("ends before the outer timeout")
            .expect_err("the write fails");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    /// The close reason of each end, as a pending open
    /// takes it when its wait finishes after the end.
    #[test]
    fn each_end_has_its_close_reason() {
        assert_eq!(close_reason(End::SlowConsumer), CloseReason::SlowConsumer);
        assert_eq!(
            close_reason(End::HeartbeatTimeout),
            CloseReason::HeartbeatTimeout
        );
        assert_eq!(close_reason(End::Abrupt), CloseReason::Disconnect);
        assert_eq!(close_reason(End::Clean), CloseReason::Disconnect);
        assert_eq!(close_reason(End::Revoked), CloseReason::Operator);
        // What the client reads of it (QA P29).
        let told = |end| end_close(end).map(|f| (f.code, f.reason.to_string()));
        assert_eq!(
            told(End::HeartbeatTimeout),
            Some((4008, "HeartbeatTimeout".to_owned()))
        );
        assert_eq!(
            told(End::SlowConsumer),
            Some((4009, "SlowConsumer".to_owned()))
        );
        for end in [End::Clean, End::Abrupt, End::Revoked] {
            assert_eq!(told(end), None);
        }
    }

    /// Issue #26: a WS connection whose hello's signed token is revoked
    /// gets a close frame `4003 NotAuthorized:revoked` and ends; another
    /// key's connection of the same account stays until the account itself
    /// is revoked (a deleted guest).
    #[test]
    fn a_revoked_token_closes_its_connection_with_the_reason() {
        use xynthex_gateway::auth::{
            AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, default_scopes,
            now_unix_secs,
        };
        struct Answering;
        impl HubPort for Answering {
            fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
                if let HubRequest::Subscribe { reply, .. } = r {
                    let _ = reply.try_send(Ok(Arc::new(ViewState::default())));
                }
                Ok(())
            }
        }
        struct Out(tokio::sync::mpsc::UnboundedSender<Message>);
        impl futures_util::Sink<Message> for Out {
            type Error = ();
            fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
            fn start_send(self: Pin<&mut Self>, m: Message) -> Result<(), ()> {
                self.0.send(m).map_err(|_| ())
            }
            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let signer = SignedTokenSigner::from_bytes(&[21_u8; 32]);
            let verifier = signer.verifier().closing_expired().expect("thread");
            let key_for = |jti: &str, secs: u64| {
                signer
                    .sign(&SignedTokenClaims {
                        sub: "u".into(),
                        account_id: 100_000,
                        role: AccountRole::Retail,
                        kind: TokenKind::ApiKey,
                        exp: now_unix_secs() + secs,
                        jti: jti.into(),
                        scopes: default_scopes(),
                    })
                    .expect("sign")
            };
            let key = |jti: &str| key_for(jti, 3_600);
            let cfg = WsConfig {
                tokens: crate::config::Tokens::default().with_signed_verifier(verifier.clone(), 1),
                heartbeat_timeout: None,
                ..WsConfig::default()
            };
            let run = RunInfo {
                run_id: "r".to_owned(),
                cash_decimals: 6,
                xyz_quantum: Published::new("0.001").expect("decimal"),
                clock: None,
                economics: None,
                funding: None,
            };
            // One connection: its hello, then what the server sends.
            let connect = |token: String| {
                let (to_server, from_client) =
                    tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
                let rx = Box::pin(futures_util::stream::unfold(
                    from_client,
                    |mut r| async move { r.recv().await.map(|m| (m, r)) },
                ));
                let hello = format!(r#"{{"type":"hello","protocol":1,"token":"{token}"}}"#);
                to_server
                    .send(Ok(Message::Text(hello.into())))
                    .expect("hello");
                let (out, sent) = tokio::sync::mpsc::unbounded_channel::<Message>();
                let task = tokio::spawn(serve_socketless(
                    cfg.clone(),
                    run.clone(),
                    Arc::new(Answering),
                    Out(out),
                    rx,
                    tokio::time::Instant::now(),
                ));
                (to_server, sent, task)
            };
            // Until the connection is served and watching its token.
            async fn welcomed(sent: &mut tokio::sync::mpsc::UnboundedReceiver<Message>) {
                loop {
                    match sent.recv().await {
                        Some(Message::Text(t)) if t.contains("welcome") => return,
                        Some(_) => {}
                        None => panic!("closed before the welcome"),
                    }
                }
            }
            // The close frame, then the end of the connection.
            async fn closed(
                sent: &mut tokio::sync::mpsc::UnboundedReceiver<Message>,
            ) -> (u16, String) {
                let mut frame = None;
                while let Some(m) = sent.recv().await {
                    if let Message::Close(Some(f)) = m {
                        frame = Some((f.code, f.reason.to_string()));
                    }
                }
                frame.expect("a close frame")
            }
            let (_a_in, mut a, a_task) = connect(key("key-a"));
            let (_b_in, mut b, b_task) = connect(key("key-b"));
            welcomed(&mut a).await;
            welcomed(&mut b).await;
            assert_eq!(verifier.watching(), 2);

            verifier.revoke_jti("key-a");
            let a_end = tokio::time::timeout(Duration::from_secs(5), closed(&mut a))
                .await
                .expect("closed within seconds");
            assert_eq!(
                a_end,
                (
                    xynthex_gateway::auth::REVOKED_CLOSE_CODE,
                    xynthex_gateway::auth::REVOKED_REASON.to_owned()
                )
            );
            tokio::time::timeout(Duration::from_secs(5), a_task)
                .await
                .expect("the task ends")
                .expect("no panic");
            assert!(!b_task.is_finished(), "another key's connection stays");
            assert_eq!(verifier.watching(), 1);

            // A key that expires closes its connection too (QA P8).
            let (_c_in, mut c, c_task) = connect(key_for("key-c", 2));
            welcomed(&mut c).await;
            let c_end = tokio::time::timeout(Duration::from_secs(8), closed(&mut c))
                .await
                .expect("closed within seconds of the expiry");
            assert_eq!(
                c_end,
                (
                    xynthex_gateway::auth::REVOKED_CLOSE_CODE,
                    xynthex_gateway::auth::EXPIRED_REASON.to_owned()
                )
            );
            tokio::time::timeout(Duration::from_secs(5), c_task)
                .await
                .expect("the task ends")
                .expect("no panic");
            assert!(!b_task.is_finished(), "a live key's connection stays");

            verifier.revoke_account(xynthex_types::AccountId(100_000));
            let b_end = tokio::time::timeout(Duration::from_secs(5), closed(&mut b))
                .await
                .expect("closed within seconds");
            assert_eq!(b_end.0, xynthex_gateway::auth::REVOKED_CLOSE_CODE);
            tokio::time::timeout(Duration::from_secs(5), b_task)
                .await
                .expect("the task ends")
                .expect("no panic");
        });
    }

    #[test]
    fn the_heartbeat_lapses_after_its_intervals_and_never_when_off() {
        let hb = Duration::from_millis(100);
        assert!(!lapsed(Duration::from_millis(300), hb, Some(3)));
        assert!(lapsed(Duration::from_millis(301), hb, Some(3)));
        assert!(!lapsed(Duration::from_secs(3_600), hb, None));
    }

    /// Without a clock: while the connection waits for the hub's
    /// account snapshot (held by the test until it sees the answer below),
    /// a market subscribe sent meanwhile is read and answered.
    #[test]
    #[allow(clippy::too_many_lines)] // one scenario
    fn a_frame_is_answered_while_an_edge_wait_is_pending() {
        struct Holding {
            reply: std::sync::Mutex<
                Option<std::sync::mpsc::SyncSender<Result<AccountSnapshot, SnapshotRefused>>>,
            >,
        }
        impl HubPort for Holding {
            fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
                if let HubRequest::AccountSnapshot { reply, .. } = r {
                    *self.reply.lock().expect("lock") = Some(reply);
                }
                Ok(())
            }
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            let tokens = crate::config::Tokens::new([(
                "acct".to_owned(),
                crate::config::Role::Account {
                    account: xynthex_types::AccountId(9),
                    feed: 1,
                },
            )])
            .expect("tokens");
            let hub = Arc::new(Holding {
                reply: std::sync::Mutex::new(None),
            });
            let run = RunInfo {
                run_id: "r".to_owned(),
                cash_decimals: 6,
                xyz_quantum: Published::new("0.001").expect("decimal"),
                clock: None,
                economics: None,
                funding: None,
            };
            let shared = Arc::new(Shared::new(
                WsConfig {
                    tokens: tokens.clone(),
                    hub_answer_timeout: Duration::from_secs(3_600),
                    ..WsConfig::default()
                },
                run.clone(),
                Arc::clone(&hub) as Arc<dyn HubPort>,
                None,
                None,
                BTreeMap::new(),
            ));
            let mut session = Session::new(
                SessionConfig {
                    heartbeat_ms: 1_000,
                    snapshot_part_levels: 16,
                    trades_kept: 10,
                    run,
                },
                Arc::new(tokens),
            );
            let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"acct"}"#);
            let _ = session.on_snapshot(ViewState::default());
            let auth = Credentials::new([(xynthex_types::AccountId(9), b"acct".to_vec())])
                .expect("credentials")
                .authenticate(xynthex_types::AccountId(9), b"acct");
            let mut orders = OrderConn::new(auth);
            let wake = Arc::new(Notify::new());
            let notify = {
                let wake = Arc::clone(&wake);
                move || wake.notify_one()
            };
            let queue = Outbound::new(ConnectionKind::Subscriber, 64, notify.clone());
            let (to_server, from_client) =
                tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
            let rx = Box::pin(futures_util::stream::unfold(
                from_client,
                |mut r| async move { r.recv().await.map(|m| (m, r)) },
            ));
            struct Out(tokio::sync::mpsc::UnboundedSender<Message>);
            impl futures_util::Sink<Message> for Out {
                type Error = ();
                fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
                fn start_send(self: Pin<&mut Self>, m: Message) -> Result<(), ()> {
                    self.0.send(m).map_err(|_| ())
                }
                fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
                fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
            }
            let (out, mut sent) = tokio::sync::mpsc::unbounded_channel::<Message>();
            let conn = tokio::spawn(async move {
                let mut tx = Out(out);
                let mut subscribed = Some(1);
                let _ = run_connection(
                    &shared,
                    &mut session,
                    &mut orders,
                    &queue,
                    &wake,
                    notify,
                    Vec::new(),
                    &mut tx,
                    rx,
                    &mut subscribed,
                    &mut Waits::default(),
                    (&Notify::new(), None),
                )
                .await;
            });
            let text = |t: &str| Ok(Message::Text(t.to_owned().into()));
            to_server
                .send(text(r#"{"type":"subscribe","id":2,"scope":"account"}"#))
                .expect("send");
            // Until the hub holds the snapshot request.
            while hub.reply.lock().expect("lock").is_none() {
                tokio::task::yield_now().await;
            }
            to_server
                .send(text(r#"{"type":"subscribe","id":3,"scope":"reference"}"#))
                .expect("send");
            // Answered while the snapshot wait is still pending (the timeout
            // only turns a hang into a failure; passing never waits on it).
            let answered = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let Some(Message::Text(t)) = sent.recv().await else {
                        return false;
                    };
                    if t.contains(r#""type":"subscribed","id":3"#) {
                        return true;
                    }
                }
            })
            .await
            .unwrap_or(false);
            assert!(answered, "a frame is read during the edge wait");
            assert!(hub.reply.lock().expect("lock").is_some(), "still waiting");
            // Release the wait: the account subscribe is answered too.
            let reply = hub.reply.lock().expect("lock").take().expect("reply");
            let _ = reply.send(Err(SnapshotRefused::NoStore));
            loop {
                let Some(Message::Text(t)) = sent.recv().await else {
                    panic!("the connection ended")
                };
                if t.contains(r#""id":2"#) {
                    break;
                }
            }
            conn.abort();
        });
    }

    /// QA batch 2, bug A: the frontend sends `subscribe {scope:"account"}`
    /// and `openSession` back to back. While the account snapshot waits
    /// for the hub (held by the test), the open is pushed and answered
    /// `sessionInfo`, not refused `SessionLimit`; a second account
    /// subscribe meanwhile is `Unsupported`, as after the answer; the
    /// held snapshot is answered `accountSnapshot` afterwards.
    #[test]
    #[allow(clippy::too_many_lines)] // one scenario
    fn an_open_is_served_while_the_account_snapshot_is_pending() {
        use xynthex_core::venue::VenueOutput;
        use xynthex_driver::scheduler::{HubNotice, IngressLimits};
        use xynthex_gateway::registry::ExternalAccount;
        use xynthex_types::{AccountId, BaseQ, CashQ, FeedId, SessionId, SimTime};
        struct Holding {
            reply: std::sync::Mutex<
                Option<std::sync::mpsc::SyncSender<Result<AccountSnapshot, SnapshotRefused>>>,
            >,
        }
        impl HubPort for Holding {
            fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
                if let HubRequest::AccountSnapshot { reply, .. } = r {
                    *self.reply.lock().expect("lock") = Some(reply);
                }
                Ok(())
            }
        }
        struct Out(tokio::sync::mpsc::UnboundedSender<Message>);
        impl futures_util::Sink<Message> for Out {
            type Error = ();
            fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
            fn start_send(self: Pin<&mut Self>, m: Message) -> Result<(), ()> {
                self.0.send(m).map_err(|_| ())
            }
            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                Poll::Ready(Ok(()))
            }
        }
        const ACCOUNT: AccountId = AccountId(9);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            // A registry with the account declared; the ingress stays alive
            // so the logon is pushed. Its first trace is 1.
            let (_ingress, registry) = Registry::with_ingress(
                IngressLimits::default(),
                SimTime(0),
                (),
                [ExternalAccount {
                    account: ACCOUNT,
                    cash: CashQ(0),
                    base: BaseQ(0),
                    inbound_latency_ns: 0,
                    max_sessions: 1,
                    cancel_on_disconnect: true,
                    feed: FeedId(1),
                }],
            );
            let credentials =
                Arc::new(Credentials::new([(ACCOUNT, b"acct".to_vec())]).expect("credentials"));
            let tokens = crate::config::Tokens::new([(
                "acct".to_owned(),
                crate::config::Role::Account {
                    account: ACCOUNT,
                    feed: 1,
                },
            )])
            .expect("tokens");
            let hub = Arc::new(Holding {
                reply: std::sync::Mutex::new(None),
            });
            let run = RunInfo {
                run_id: "r".to_owned(),
                cash_decimals: 6,
                xyz_quantum: Published::new("0.001").expect("decimal"),
                clock: None,
                economics: None,
                funding: None,
            };
            let shared = Arc::new(Shared::new(
                WsConfig {
                    tokens: tokens.clone(),
                    hub_answer_timeout: Duration::from_secs(3_600),
                    open_wait: Duration::from_secs(3_600),
                    ..WsConfig::default()
                },
                run.clone(),
                Arc::clone(&hub) as Arc<dyn HubPort>,
                Some(OrderPort {
                    registry: Arc::clone(&registry),
                    credentials: Arc::clone(&credentials),
                }),
                None,
                BTreeMap::new(),
            ));
            let mut session = Session::new(
                SessionConfig {
                    heartbeat_ms: 1_000,
                    snapshot_part_levels: 16,
                    trades_kept: 10,
                    run,
                },
                Arc::new(tokens),
            );
            let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"acct"}"#);
            let _ = session.on_snapshot(ViewState::default());
            let mut orders = OrderConn::new(credentials.authenticate(ACCOUNT, b"acct"));
            let wake = Arc::new(Notify::new());
            let notify = {
                let wake = Arc::clone(&wake);
                move || wake.notify_one()
            };
            let queue = Outbound::new(ConnectionKind::Subscriber, 64, notify.clone());
            let (to_server, from_client) =
                tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
            let rx = Box::pin(futures_util::stream::unfold(
                from_client,
                |mut r| async move { r.recv().await.map(|m| (m, r)) },
            ));
            let (out, mut sent) = tokio::sync::mpsc::unbounded_channel::<Message>();
            let conn = tokio::spawn(async move {
                let mut tx = Out(out);
                let mut subscribed = Some(1);
                let _ = run_connection(
                    &shared,
                    &mut session,
                    &mut orders,
                    &queue,
                    &wake,
                    notify,
                    Vec::new(),
                    &mut tx,
                    rx,
                    &mut subscribed,
                    &mut Waits::default(),
                    (&Notify::new(), None),
                )
                .await;
            });
            let text = |t: &str| Ok(Message::Text(t.to_owned().into()));
            // The next frame naming `needle`; the timeout only turns a hang
            // into a failure, passing never waits on it.
            async fn frame(
                sent: &mut tokio::sync::mpsc::UnboundedReceiver<Message>,
                needle: &str,
            ) -> String {
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        match sent.recv().await {
                            Some(Message::Text(t)) if t.contains(needle) => return t.to_string(),
                            Some(_) => {}
                            None => panic!("the connection ended before {needle}"),
                        }
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("no {needle}"))
            }
            // Back to back, as the frontend sends them.
            to_server
                .send(text(r#"{"type":"subscribe","id":2,"scope":"account"}"#))
                .expect("send");
            to_server
                .send(text(r#"{"type":"openSession","id":3,"cod":"off"}"#))
                .expect("send");
            // The open reaches the registry while the snapshot is held.
            let pushed = tokio::time::timeout(Duration::from_secs(30), async {
                while registry.sessions_of(ACCOUNT) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            assert!(pushed.is_ok(), "the open was pushed, not refused");
            while hub.reply.lock().expect("lock").is_none() {
                tokio::task::yield_now().await;
            }
            // A second account subscribe while the first waits.
            to_server
                .send(text(r#"{"type":"subscribe","id":4,"scope":"account"}"#))
                .expect("send");
            let second = frame(&mut sent, r#""id":4"#).await;
            assert!(second.contains(r#""reason":"Unsupported""#), "{second}");
            // The core opens the session: `sessionInfo`, the snapshot still held.
            registry.on_notice(&HubNotice::<VenueOutput>::Dispatched { trace: 1, seq: 1 });
            registry.on_notice(&HubNotice::Committed {
                seq: 1,
                t: SimTime(1),
                outputs: vec![VenueOutput::SessionOpened {
                    session: SessionId(1),
                    account: ACCOUNT,
                }],
            });
            let info = frame(&mut sent, "sessionInfo").await;
            assert!(info.contains(r#""account":9"#), "{info}");
            assert!(hub.reply.lock().expect("lock").is_some(), "still waiting");
            // Release the snapshot: `accountSnapshot` for the first subscribe.
            let reply = hub.reply.lock().expect("lock").take().expect("reply");
            let _ = reply.send(Ok(AccountSnapshot {
                acct_seq: 0,
                seq: 0,
                t: SimTime(0),
                orders: Vec::new(),
                triggers: Vec::new(),
                positions: BTreeMap::new(),
                hedged: false,
                legs: BTreeMap::new(),
                liquidation: None,
                settled: Vec::new(),
                collateral: None,
                equity: Vec::new(),
            }));
            let snap = frame(&mut sent, "accountSnapshot").await;
            assert!(snap.contains(r#""id":2"#), "{snap}");
            conn.abort();
        });
    }

    /// QA P16: a deposit may fill the balance to the bound, not pass it.
    #[test]
    fn a_deposit_stops_at_the_endowment_bound() {
        let max = xynthex_core::sessions::MAX_EXTERNAL_ENDOWMENT;
        assert!(!above_endowment(0, max));
        assert!(!above_endowment(max - 5, 5));
        assert!(above_endowment(max - 5, 6));
        assert!(!above_endowment(-10, max));
        // The other balance of the account is not added to.
        assert!(!above_endowment(max + 1, 0));
    }

    /// The bound itself, deterministically. After
    /// `FAIR_WAKES` wakes in a row the wake branch is not allowed until
    /// another branch (a tick, a snapshot or recovery step) has run.
    #[test]
    fn the_wake_branch_sits_out_a_turn_after_fair_wakes_in_a_row() {
        let mut f = Fairness::default();
        for _ in 0..FAIR_WAKES {
            assert!(f.wake_allowed());
            f.on_wake();
        }
        assert!(!f.wake_allowed(), "a tick or a step gets the turn");
        f.on_other();
        assert!(f.wake_allowed());
    }

    /// XM8-BE1 (review D3, D5): the reason of a refused or unanswered hub
    /// request. While the run takes inputs it is `IngressFull:hub`, a hub
    /// gone mid run included; from `sealing` on, or once a seal is seen at
    /// the edge or in the hub's last status, the run's end. The account
    /// view subscribe and the order session open take the same reason.
    #[test]
    fn the_run_over_reason_needs_the_run_to_be_over() {
        struct Gone;
        impl HubPort for Gone {
            fn request(&self, _: HubRequest) -> Result<(), RequestRefused> {
                Err(RequestRefused::HubGone)
            }
        }
        let shared = |clock: Option<crate::status::RunClock>| {
            Shared::new(
                WsConfig::default(),
                RunInfo {
                    run_id: "r".to_owned(),
                    cash_decimals: 6,
                    xyz_quantum: Published::new("0.001").expect("decimal"),
                    clock,
                    economics: None,
                    funding: None,
                },
                Arc::new(Gone),
                None,
                None,
                BTreeMap::new(),
            )
        };
        let full = hub_unavailable().text();
        let state = Arc::new(crate::status::RunState::new());
        let s = shared(Some(crate::status::RunClock {
            start_t: xynthex_types::SimTime(0),
            end_t: xynthex_types::SimTime(10),
            k: Published::new("1").expect("decimal"),
            state: Arc::clone(&state),
        }));
        assert_eq!(s.hub_refusal(), full, "starting");
        state.set_live(1);
        assert_eq!(s.hub_refusal(), full, "a hub gone mid run");
        // A seal in the hub's last status, before `serve` sets the phase.
        *s.hub_status.write().expect("lock") = Some(xynthex_gateway::hub::HubStatus {
            seq: 1,
            sealed: Some(xynthex_driver::scheduler::RunResults {
                end: xynthex_driver::scheduler::RunEnd::Completed { last_seq: 1 },
                last_seq: 1,
                final_t: None,
            }),
            driver: None,
            t: None,
        });
        assert_eq!(s.hub_refusal(), "RunEnded:sealing");
        state.set_sealing(2);
        assert_eq!(s.hub_refusal(), "RunEnded:sealing");
        state.set_ended();
        assert_eq!(s.hub_refusal(), "RunEnded");
        // No clock: a seal seen at the edge is the end.
        let s = shared(None);
        assert_eq!(s.hub_refusal(), full);
        *s.sealed.write().expect("lock") = true;
        assert_eq!(s.hub_refusal(), "RunEnded");
        // The account view and the order open carry the reason given.
        let mut orders = OrderConn::new(None);
        let frames = orders
            .snapshot(
                1,
                None,
                Outbound::new(ConnectionKind::Subscriber, 4, || {}),
                Outbound::new(ConnectionKind::Subscriber, 4, || {}),
                "RunEnded".to_owned(),
            )
            .expect_err("refused");
        assert!(frames[0].contains("\"reason\":\"RunEnded\""), "{frames:?}");
        let frames = orders.opened(
            2,
            None,
            6,
            Published::new("0.001").expect("decimal"),
            "RunEnded:sealing".to_owned(),
        );
        assert!(frames[0].contains("RunEnded:sealing"), "{frames:?}");
    }

    /// At the connection: fed a continuous stream of hub
    /// wakes, it still sends its heartbeat and writes a pending snapshot
    /// step (the branch kind of a recovery step). A wake drains the whole
    /// queue, so the race also lets other branches run; the bound above is
    /// what holds when wakes never pause.
    #[test]
    fn a_stream_of_hub_wakes_does_not_starve_the_tick_or_a_step() {
        struct NoHub;
        impl HubPort for NoHub {
            fn request(&self, _: HubRequest) -> Result<(), RequestRefused> {
                Err(RequestRefused::Full)
            }
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("rt");
        let got = rt.block_on(async {
            let tokens = crate::config::Tokens::new([(
                "op".to_owned(),
                crate::config::Role::Operator { feed: 1 },
            )])
            .expect("tokens");
            let cfg = WsConfig {
                tokens: tokens.clone(),
                heartbeat_ms: 10,
                ..WsConfig::default()
            };
            let run = RunInfo {
                run_id: "r".to_owned(),
                cash_decimals: 6,
                xyz_quantum: Published::new("0.001").expect("decimal"),
                clock: None,
                economics: None,
                funding: None,
            };
            let shared = Arc::new(Shared::new(
                cfg,
                run.clone(),
                Arc::new(NoHub),
                None,
                None,
                BTreeMap::new(),
            ));
            let mut session = Session::new(
                SessionConfig {
                    heartbeat_ms: 10,
                    snapshot_part_levels: 16,
                    trades_kept: 10,
                    run,
                },
                Arc::new(tokens),
            );
            let _ = session.on_client(r#"{"type":"hello","protocol":1,"token":"op"}"#);
            let _ = session.on_snapshot(ViewState::default());
            // A pending snapshot step: the reference subscription's.
            let actions = session.on_client(r#"{"type":"subscribe","id":1,"scope":"reference"}"#);
            assert!(session.busy());
            let wake = Arc::new(Notify::new());
            let notify = {
                let wake = Arc::clone(&wake);
                move || wake.notify_one()
            };
            let queue = Outbound::new(ConnectionKind::Subscriber, 1 << 12, notify.clone());
            // The feeder: one release end at a time, the next as soon as the
            // last is drained, so a wake is always pending.
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let feeder = {
                let queue = queue.clone();
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut seq = 0;
                    while !stop.load(Ordering::SeqCst) {
                        if queue.is_empty() {
                            seq += 1;
                            let _ = queue.try_push(Arc::new(MdMessage::ReleaseEnd {
                                feed_seq: seq,
                                release_t: xynthex_types::SimTime(seq),
                            }));
                        }
                        std::hint::spin_loop();
                    }
                })
            };
            struct Out(tokio::sync::mpsc::UnboundedSender<Message>);
            impl futures_util::Sink<Message> for Out {
                type Error = ();
                fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
                fn start_send(self: Pin<&mut Self>, m: Message) -> Result<(), ()> {
                    self.0.send(m).map_err(|_| ())
                }
                fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
                fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
                    Poll::Ready(Ok(()))
                }
            }
            let (out, mut sent) = tokio::sync::mpsc::unbounded_channel::<Message>();
            let mut tx = Out(out);
            let mut orders = OrderConn::new(None);
            let mut subscribed = Some(1);
            let conn = tokio::spawn(async move {
                let _ = run_connection(
                    &shared,
                    &mut session,
                    &mut orders,
                    &queue,
                    &wake,
                    notify,
                    actions,
                    &mut tx,
                    futures_util::stream::pending(),
                    &mut subscribed,
                    &mut Waits::default(),
                    (&Notify::new(), None),
                )
                .await;
            });
            let mut seen = (false, false);
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(Message::Text(t)) = sent.recv().await {
                    seen.0 |= t.contains("refSnapshot");
                    seen.1 |= t.contains("heartbeat");
                    if seen.0 && seen.1 {
                        break;
                    }
                }
            })
            .await;
            stop.store(true, Ordering::SeqCst);
            conn.abort();
            let _ = feeder.join();
            seen
        });
        assert_eq!(
            got,
            (true, true),
            "(snapshot step, heartbeat) under a stream of wakes"
        );
    }

    #[test]
    fn an_end_without_a_stop_is_recorded_and_a_stop_is_not() {
        let ended = Arc::new(std::sync::Mutex::new(None));
        let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = EndGuard {
            ended: Arc::clone(&ended),
            stopping: Arc::clone(&stopping),
        };
        let t = std::thread::spawn(move || {
            let _guard = guard;
            panic!("a dead listener");
        });
        assert!(t.join().is_err());
        assert_eq!(
            ended.lock().expect("lock").as_deref(),
            Some("the server thread panicked")
        );
        let ended = Arc::new(std::sync::Mutex::new(None));
        stopping.store(true, Ordering::SeqCst);
        drop(EndGuard {
            ended: Arc::clone(&ended),
            stopping,
        });
        assert_eq!(*ended.lock().expect("lock"), None, "after a stop");
    }

    #[test]
    fn hub_unavailable_is_ingress_full_hub() {
        assert_eq!(hub_unavailable().text(), "IngressFull:hub");
    }

    #[test]
    fn subscribe_refusals_carry_their_suffix() {
        assert_eq!(
            subscribe_refusal(SubscribeRefused::Full).text(),
            "SessionLimit:subscribers"
        );
        assert_eq!(
            subscribe_refusal(SubscribeRefused::UnknownFeed).text(),
            "Unsupported:feed"
        );
    }
}
