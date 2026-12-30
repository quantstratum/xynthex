//! The SBE market data server (`docs/design/gateway.md` 13.5.1; XM4-13)
//! on its own tokio runtime, over the `ironsbe-transport` TCP connection
//! (not `ironsbe-server`, whose unbounded per-session queue cannot enforce
//! the slow consumer rule of 8.3).
//!
//! The same edge limits as WS (XM4-14):
//! - **Accept loop** with a cap: over `max_connections`, closed at accept,
//!   before any read.
//! - **Logon deadline** counted from accept (`auth_timeout`).
//! - **Frame limit** `max_frame` (the transport's, enforced before
//!   allocation): a larger frame closes the connection.
//! - **Write deadline** `write_timeout` on every frame: a client that stops
//!   reading frees its slot.
//! - **One hub subscription per connection,** into a bounded queue the hub
//!   never waits on: a dropped (slow) subscriber is closed. A refused
//!   subscription is `MdLogonReject` with `SessionLimit` (the feed is
//!   full) or `Unsupported` (an unknown feed); a full hub request queue or
//!   no answer in time is `IngressFull`. SBE carries the S1 number only:
//!   `MdLogonReject` has no text for the WS suffix (`:subscribers`,
//!   `:feed`, `:hub`).
//! - **`HubRequest::Unsubscribe`** when a connection ends, and after a
//!   subscribe that timed out.
//!
//! Nothing read from a client reaches ingress, a record or a hash (D6):
//! the publisher sends no ingress item.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;

use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
use ironsbe_transport::traits::Connection;
use tokio::net::TcpListener;
use tokio::sync::{Notify, oneshot};
use tokio_util::codec::Framed;
use xynthex_gateway::auth::RevocationWatch;
use xynthex_gateway::feeds::{MdMessage, SubscribeRefused, ViewState};
use xynthex_gateway::hub::{HubRequest, RequestRefused, RequestSender, Subscription};
use xynthex_gateway::outbound::{ConnectionKind, Outbound, OutboundState};
use xynthex_gateway::s1::S1;

use crate::encode::MAX_FRAME;
use crate::session::{Action, PUMP_FRAMES, RunInfo, Session, SessionConfig, Tokens, reason};
use crate::unused::{first_byte, reset_on_close};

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

/// The server's settings (gateway configuration, section 7.2 and 13).
#[derive(Debug, Clone)]
pub struct SbeConfig {
    /// Where to listen: loopback by default.
    pub listen: SocketAddr,
    /// Connections over it are closed at accept.
    pub max_connections: usize,
    /// From accept: no `MdLogon` by then closes the connection.
    pub auth_timeout: Duration,
    /// A frame not written by then closes the connection.
    pub write_timeout: Duration,
    /// The hub's answer to a request by then, else `IngressFull`.
    pub hub_answer_timeout: Duration,
    /// The largest frame a client may send (64 KiB, the transport's).
    pub max_frame: usize,
    /// Announced in `MdLogonAck`.
    pub heartbeat_ms: u32,
    /// Messages per connection's outbound queue (8.3).
    pub outbound_capacity: usize,
    /// Levels per book snapshot part (13.4).
    pub snapshot_part_levels: usize,
    /// The tokens.
    pub tokens: Tokens,
    /// Set once the driver's run has ended (XM8-BE1): a subscribe the hub
    /// then refuses as gone is 26 `RunEnded`. Unset, or while it is false,
    /// a gone hub (it panicked mid run) is 19 `IngressFull`.
    pub run_ended: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl Default for SbeConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            max_connections: 256,
            auth_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(5),
            hub_answer_timeout: Duration::from_secs(10),
            max_frame: MAX_FRAME,
            heartbeat_ms: 1_000,
            outbound_capacity: 8_192,
            snapshot_part_levels: 2_048,
            tokens: Tokens::default(),
            run_ended: None,
        }
    }
}

struct Shared {
    cfg: SbeConfig,
    run: RunInfo,
    hub: Arc<dyn HubPort>,
}

/// A running server.
pub struct SbeServer {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for SbeServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SbeServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl SbeServer {
    /// Starts the server on its own thread and runtime.
    ///
    /// # Errors
    ///
    /// When the runtime cannot be built or the address cannot be bound.
    pub fn start(cfg: SbeConfig, run: RunInfo, hub: Arc<dyn HubPort>) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("xynthex-sbe")
            .build()?;
        let listener = rt.block_on(TcpListener::bind(cfg.listen))?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared { cfg, run, hub });
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("xynthex-sbe".to_owned())
            .spawn(move || rt.block_on(accept_loop(listener, shared, stop_rx)))?;
        Ok(Self {
            addr,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// The bound address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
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

impl Drop for SbeServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Counts a connection out when its task ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>, stop: oneshot::Receiver<()>) {
    let live = Arc::new(AtomicUsize::new(0));
    let mut conns = tokio::task::JoinSet::new();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                };
                reset_on_close(&stream);
                if live.fetch_add(1, Ordering::SeqCst) >= shared.cfg.max_connections {
                    // Over the cap: closed before any read.
                    live.fetch_sub(1, Ordering::SeqCst);
                    drop(stream);
                    continue;
                }
                let slot = Slot(Arc::clone(&live));
                let at = tokio::time::Instant::now();
                let _ = stream.set_nodelay(true);
                let shared = Arc::clone(&shared);
                conns.spawn(async move {
                    let _slot = slot;
                    if !first_byte(&stream, at + shared.cfg.auth_timeout).await {
                        return;
                    }
                    let framed = Framed::new(stream, SbeFrameCodec::new(shared.cfg.max_frame));
                    let conn = TcpConnection::from_framed(framed, peer);
                    let _ = connection(&shared, conn, at).await;
                });
            }
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
        }
    }
    conns.abort_all();
}

/// Asks the hub, then waits for its answer off the runtime's threads.
async fn ask<T: Send + 'static>(rx: Receiver<T>, deadline: Duration) -> Option<T> {
    tokio::task::spawn_blocking(move || rx.recv_timeout(deadline).ok())
        .await
        .ok()
        .flatten()
}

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

/// The S1 number of a hub refusal of a subscribe (as WS:
/// `SessionLimit:subscribers`, `Unsupported:feed`, without the text).
#[must_use]
pub const fn subscribe_refusal(r: SubscribeRefused) -> u16 {
    match r {
        SubscribeRefused::Full => reason(S1::SessionLimit),
        SubscribeRefused::UnknownFeed => reason(S1::Unsupported),
    }
}

async fn subscribe(
    shared: &Shared,
    feed: u32,
    queue: &Outbound<Arc<MdMessage>>,
) -> Result<Arc<ViewState>, u16> {
    let (tx, rx) = sync_channel(1);
    shared
        .hub
        .request(HubRequest::Subscribe {
            feed,
            queue: queue.clone(),
            reply: tx,
        })
        .map_err(|r| hub_refusal(&shared.cfg, Some(r)))?;
    match ask(rx, shared.cfg.hub_answer_timeout).await {
        Some(Ok(view)) => Ok(view),
        Some(Err(r)) => Err(subscribe_refusal(r)),
        None => {
            // No answer in time: the hub may still register the queue.
            unsubscribe(shared, Some(feed), queue);
            Err(hub_refusal(&shared.cfg, None))
        }
    }
}

/// A request the hub refused (`Some`) or did not answer (`None`, a reply
/// dropped when the hub exited included): 26 `RunEnded` once the driver's
/// run has ended (XM8-BE1), else 19 `IngressFull` (a full queue, no answer
/// in time, or a hub gone mid run).
fn hub_refusal(cfg: &SbeConfig, r: Option<RequestRefused>) -> u16 {
    let ended = cfg
        .run_ended
        .as_ref()
        .is_some_and(|e| e.load(std::sync::atomic::Ordering::SeqCst));
    if ended && r != Some(RequestRefused::Full) {
        reason(S1::RunEnded)
    } else {
        reason(S1::IngressFull)
    }
}

async fn view(shared: &Shared, feed: u32) -> Option<Arc<ViewState>> {
    let (tx, rx) = sync_channel(1);
    shared
        .hub
        .request(HubRequest::View { feed, reply: tx })
        .ok()?;
    ask(rx, shared.cfg.hub_answer_timeout).await.flatten()
}

/// A hub wait of the connection, polled in its select.
enum Waited {
    Subscribed(u32, Result<Arc<ViewState>, u16>),
    View(Option<Arc<ViewState>>),
}

type Wait = std::pin::Pin<Box<dyn std::future::Future<Output = Waited> + Send>>;

async fn write<C: Connection>(conn: &mut C, frame: &[u8], deadline: Duration) -> bool {
    matches!(
        tokio::time::timeout(deadline, conn.send(frame)).await,
        Ok(Ok(()))
    )
}

/// Why a market data connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// No logon within `auth_timeout` of accept.
    NoLogon,
    /// The client closed, or sent a frame over the limit.
    Client,
    /// The session closed it (a refused logon, an unlisted scope).
    Session,
    /// A frame was not written within `write_timeout`.
    WriteTimeout,
    /// The hub dropped its queue as a slow subscriber (8.3).
    SlowConsumer,
    /// The logon's token was revoked (issue #26).
    Revoked,
}

/// Serves one connection accepted now, over any `Connection` of the
/// transport (13.5.1: the tests drive it in memory, as IronSBE ships no
/// in-memory transport); why it ended.
pub async fn serve_connection<C: Connection>(
    cfg: SbeConfig,
    run: RunInfo,
    hub: Arc<dyn HubPort>,
    conn: C,
) -> End {
    let shared = Arc::new(Shared { cfg, run, hub });
    connection(&shared, conn, tokio::time::Instant::now()).await
}

async fn connection<C: Connection>(
    shared: &Arc<Shared>,
    mut conn: C,
    accepted: tokio::time::Instant,
) -> End {
    let cfg = &shared.cfg;
    let mut session = Session::new(
        SessionConfig {
            heartbeat_ms: cfg.heartbeat_ms,
            snapshot_part_levels: cfg.snapshot_part_levels,
            run: shared.run.clone(),
        },
        Arc::new(cfg.tokens.clone()),
    );
    // The logon, within the deadline counted from accept.
    let Ok(Ok(Some(first))) =
        tokio::time::timeout_at(accepted + cfg.auth_timeout, conn.recv()).await
    else {
        return End::NoLogon;
    };
    let wake = Arc::new(Notify::new());
    let queue = {
        let wake = Arc::clone(&wake);
        Outbound::new(
            ConnectionKind::Subscriber,
            cfg.outbound_capacity,
            move || {
                wake.notify_one();
            },
        )
    };
    let mut subscribed: Option<u32> = None;
    let mut waiting: Option<Wait> = None;
    let mut actions = session.on_frame(&first);
    // The logon's signed token, watched while the connection lives: its
    // revocation closes the connection (issue #26).
    let revoked = Arc::new(Notify::new());
    let watch = session.grant().cloned().and_then(|g| {
        let revoked = Arc::clone(&revoked);
        cfg.tokens.watch(g, move || revoked.notify_one())
    });
    let hb = Duration::from_millis(u64::from(cfg.heartbeat_ms.max(1)));
    let mut tick = tokio::time::interval(hb);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    let end = 'conn: loop {
        for a in std::mem::take(&mut actions) {
            match a {
                Action::Send(f) => {
                    if !write(&mut conn, &f, cfg.write_timeout).await {
                        break 'conn End::WriteTimeout;
                    }
                }
                // The hub waits are futures polled in the select, so the
                // connection reads and ticks meanwhile.
                Action::SubscribeHub { feed } => {
                    let (sh, q) = (Arc::clone(shared), queue.clone());
                    waiting = Some(Box::pin(async move {
                        Waited::Subscribed(feed, subscribe(&sh, feed, &q).await)
                    }));
                }
                Action::View { feed } => {
                    let sh = Arc::clone(shared);
                    waiting = Some(Box::pin(async move { Waited::View(view(&sh, feed).await) }));
                }
                Action::Close => break 'conn End::Session,
            }
        }
        if !actions.is_empty() {
            continue;
        }
        let busy = session.busy();
        // Biased: client frames, hub wakes, ticks and hub answers go before
        // a snapshot step, so a long snapshot never starves them.
        tokio::select! {
            biased;
            incoming = conn.recv() => match incoming {
                Ok(Some(frame)) => actions = session.on_frame(&frame),
                // Closed, or a frame over the limit: the connection ends.
                _ => break 'conn End::Client,
            },
            // While a snapshot is written (or messages are still held from
            // it) the hub's messages stay in the bounded queue, so a slow
            // snapshot still meets the slow consumer rule (8.3), and the
            // releases keep their order (I17).
            () = revoked.notified(), if watch.is_some() => {
                if watch.as_ref().and_then(RevocationWatch::ended).is_some() {
                    for a in session.on_revoked() {
                        if let Action::Send(f) = a {
                            let _ = write(&mut conn, &f, cfg.write_timeout).await;
                        }
                    }
                    break 'conn End::Revoked;
                }
            }
            () = wake.notified(), if !busy => {
                if queue.state() == OutboundState::Dropped {
                    // A slow subscriber (8.3): closed; it resyncs on reconnect.
                    break 'conn End::SlowConsumer;
                }
                for m in queue.drain() {
                    actions.extend(session.on_hub(m));
                }
            }
            _ = tick.tick() => actions = session.on_tick(),
            done = async { waiting.as_mut().expect("a wait").await }, if waiting.is_some() => {
                waiting = None;
                actions = match done {
                    Waited::Subscribed(feed, Ok(v)) => {
                        subscribed = Some(feed);
                        session.on_subscribed(&v)
                    }
                    Waited::Subscribed(_, Err(r)) => session.on_refused(r),
                    Waited::View(Some(v)) => session.on_view(v),
                    // That request is refused; the session goes on (L1).
                    Waited::View(None) => session.on_view_failed(),
                };
            }
            () = std::future::ready(()), if busy => actions = session.pump(PUMP_FRAMES),
        }
    };
    unsubscribe(shared, subscribed, &queue);
    end
}
