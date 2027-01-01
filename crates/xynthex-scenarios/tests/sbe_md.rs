//! XM4-13: SBE market data against the hub of a real run
//! (`docs/design/gateway.md` 13.4, 13.5, 13.7; I13, I19, I21, I22, I23,
//! I27).
//!
//! 1. The SBE stream of a whole R-M3 run, through the edge's session, read
//!    by the reader on the generated decoders, rebuilds every book equal to
//!    the hub's released view, with contiguous counters and every live
//!    message inside its release.
//! 2. Over loopback TCP on `ironsbe-transport`: the same, and a run's
//!    hashes are the same with zero, one and three SBE subscribers.
//! 3. The connection rules: token, logon deadline from accept, the cap, the
//!    frame limit, an unlisted scope, hub refusals and `Unsubscribe`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
use tokio_util::codec::Framed;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Afap, DriverStatus, HubGone, HubSink, RunResults, Trace};
use xynthex_gateway::feeds::{COLLATERAL_HELD, MdMessage, TRADES_KEPT, ViewState};
use xynthex_gateway::hub::{Hub, HubRequest, RequestRefused, Subscription, inbox, spawn};
use xynthex_gateway::outbound::{ConnectionKind, Outbound};
use xynthex_sbe::codec;
use xynthex_sbe::reader::{Book, Reader};
use xynthex_sbe::server::{HubPort, SbeConfig, SbeServer};
use xynthex_sbe::session::{Action, Role, RunInfo, Session, SessionConfig, Tokens};
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_hub, run_with_options};
use xynthex_scenarios::rm2::Out;
use xynthex_types::{AccountId, Decimal, SimDuration, SimTime};

const MS: u64 = 1_000_000;
const TOKEN: &[u8] = b"operator-token";

/// The release of feed 1 the mid run view is taken at.
const MID_RELEASE: u64 = 20;

/// A hub sink that forwards everything and, at the `MID_RELEASE`th release
/// of feed 1, asks the hub for its view inline until the hub has applied
/// that release (its `feed_seq` is the release's `seq`): a view at a fixed point of the run, the run held meanwhile.
struct ViewAt {
    inner: xynthex_gateway::hub::NoticeSink<Out>,
    req: xynthex_gateway::hub::RequestSender<Out>,
    releases: u64,
    view: Option<Arc<ViewState>>,
}

impl HubSink<Out> for ViewAt {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        self.inner.dispatched(trace, seq)
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.inner.committed(seq, t, outputs)
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.inner.released(feed, seq, t)?;
        if feed == 1 {
            self.releases += 1;
            if self.releases == MID_RELEASE {
                // The hub may serve a request before the notices queued
                // ahead of it: ask again until its view has the release.
                // The run waits here, so the hub drains its notices; the
                // bound only turns a hang into a failure.
                let deadline = std::time::Instant::now() + Duration::from_secs(300);
                loop {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "no hub view with release {seq} within the bound"
                    );
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    if self
                        .req
                        .try_send(HubRequest::View { feed: 1, reply: tx })
                        .is_ok()
                        && let Ok(Some(v)) = rx.recv()
                        && v.feed_seq >= seq
                    {
                        self.view = Some(v);
                        break;
                    }
                    std::thread::yield_now();
                }
            }
        }
        Ok(())
    }
    fn status(&mut self, status: &DriverStatus) -> Result<(), HubGone> {
        self.inner.status(status)
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        self.inner.sealed(results)
    }
}

fn feeds() -> Vec<ExternalFeedSpec> {
    vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(3 * MS)),
        conflation: Conflation::EveryDelta,
    }]
}

fn tokens() -> Tokens {
    Tokens::new([
        (TOKEN.to_vec(), Role::Operator { feed: 1 }),
        (
            b"account-token".to_vec(),
            Role::Account {
                account: AccountId(9),
                feed: 1,
            },
        ),
    ])
    .expect("tokens")
}

fn run_info() -> RunInfo {
    RunInfo {
        cash_decimals: 6,
        xyz_quantum: Decimal::new(1, 3),
    }
}

// ----- client frames -----

fn logon(token: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 1024];
    let mut e = codec::MdLogonEncoder::wrap(&mut b, 0).expect("wrap");
    e.set_token(token);
    let n = e.finish().expect("finish");
    b.truncate(n);
    b
}

fn subscribe(id: u32, scope: u8, instruments: &[u32]) -> Vec<u8> {
    let mut b = vec![0u8; 64 * 1024];
    let mut e = codec::SubscribeEncoder::wrap(&mut b, 0).expect("wrap");
    // Scope all with the orders of each level (ADR 0032).
    e.set_request_id(id)
        .set_scope(scope)
        .set_orders(u8::from(scope == 1));
    {
        let n = u16::try_from(instruments.len()).expect("u16");
        let mut g = e.instruments_count(n).expect("group");
        for i in instruments {
            g.next_entry()
                .expect("entry")
                .expect("room")
                .set_instrument(*i);
        }
    }
    let n = e.finish().expect("finish");
    b.truncate(n);
    b
}

fn sends(actions: Vec<Action>) -> Vec<Vec<u8>> {
    actions
        .into_iter()
        .filter_map(|a| match a {
            Action::Send(f) => Some(f),
            _ => None,
        })
        .collect()
}

fn want_books(view: &ViewState) -> std::collections::BTreeMap<u32, Book> {
    view.instruments
        .iter()
        .map(|(id, i)| {
            let book: Book = i
                .levels
                .iter()
                .map(|((side, price), qty)| ((xynthex_sbe::values::side(*side), price.0), qty.0))
                .collect();
            (id.0, book)
        })
        .collect()
}

fn check(reader: &Reader, view: &ViewState) {
    assert!(!view.instruments.is_empty());
    let want = want_books(view);
    for (id, book) in &want {
        assert_eq!(
            reader.books.get(id).cloned().unwrap_or_default(),
            *book,
            "book {id} (I21)"
        );
        let queues = &view.instruments[&xynthex_types::InstrumentId(*id)].queues;
        let queues: xynthex_sbe::reader::BookQueues = queues
            .iter()
            .map(|((side, price), q)| {
                (
                    (xynthex_sbe::values::side(*side), price.0),
                    q.iter().map(|o| (o.order.0, o.qty.0)).collect(),
                )
            })
            .collect();
        assert_eq!(
            reader.queues.get(id).cloned().unwrap_or_default(),
            queues,
            "the orders of book {id} (ADR 0032)"
        );
        for (level, orders) in &queues {
            assert_eq!(
                orders.iter().map(|(_, q)| q).sum::<u64>(),
                book[level],
                "book {id} {level:?}"
            );
        }
        assert_eq!(
            reader.inst_seq.get(id).copied().unwrap_or(0),
            view.instruments[&xynthex_types::InstrumentId(*id)].inst_seq,
            "instSeq {id}"
        );
    }
    assert_eq!(reader.ref_seq, view.ref_seq);
    assert!(reader.releases > 10);
}

/// I21, I22, I27: the whole SBE stream of an R-M3 run, read by the reader
/// on the generated decoders, equals the hub's released view at the end.
#[test]
fn the_sbe_stream_rebuilds_the_released_view() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (sender, req_tx, notices) = inbox::<Out>(64, 8);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    // Subscribe and take two views before the run: the empty view.
    let queue = Outbound::new(ConnectionKind::Subscriber, 1 << 24, || {});
    let (tx, sub) = std::sync::mpsc::sync_channel(1);
    req_tx
        .try_send(HubRequest::Subscribe {
            feed: 1,
            queue: queue.clone(),
            reply: tx,
        })
        .expect("queued");
    let views: Vec<_> = (0..2)
        .map(|_| {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            req_tx
                .try_send(HubRequest::View { feed: 1, reply: tx })
                .expect("queued");
            rx
        })
        .collect();
    let answers = std::thread::spawn(move || {
        let s = sub.recv().expect("reply").expect("feed 1");
        let v: Vec<_> = views
            .into_iter()
            .map(|rx| rx.recv().expect("view").expect("feed 1"))
            .collect();
        (s, v)
    });
    // A view taken at a fixed point of the run, for a subscription made
    // mid run: the run stops at its `MID_RELEASE`th release until the hub
    // has a view at least that far (no sampler racing the
    // run).
    let mut sender = ViewAt {
        inner: sender,
        req: req_tx.clone(),
        releases: 0,
        view: None,
    };
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    let mid_view = sender.view.take().expect("a view taken mid run");
    drop(sender);
    let hub = hub.join().expect("hub");
    let (first, mut views) = answers.join().expect("answers");
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    assert_eq!(run.tape.output_hash, plain.tape.output_hash, "I13");

    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 3,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let mut reader = Reader::default();
    let mut read = |frames: Vec<Vec<u8>>| {
        for f in frames {
            reader.apply(&f).expect("a valid stream");
        }
    };
    let a = s.on_frame(&logon(TOKEN));
    assert_eq!(a, vec![Action::SubscribeHub { feed: 1 }]);
    read(sends(s.on_subscribed(&first)));
    let a = s.on_frame(&subscribe(1, 1, &[]));
    assert_eq!(a, vec![Action::View { feed: 1 }]);
    let mut a = s.on_view(views.remove(0));
    a.extend(s.pump_all());
    read(sends(a));
    let a = s.on_frame(&subscribe(2, 2, &[]));
    assert_eq!(a, vec![Action::View { feed: 1 }]);
    let mut a = s.on_view(views.remove(0));
    a.extend(s.pump_all());
    read(sends(a));
    let messages: Vec<Arc<MdMessage>> = queue.drain();
    assert!(messages.len() > 100);
    let kept = messages.clone();
    for m in messages {
        let mut a = s.on_hub(m);
        a.extend(s.pump_all());
        read(sends(a));
    }
    let end = hub.feed(1).expect("feed").state();
    check(&reader, end);

    // A subscription made mid run, from a view `H` of the hub: the queued
    // releases up to `H` are skipped for it (they are in its snapshot), and
    // a release that arrives while its snapshot is pending is held, then
    // sent after it. The reader sees no gap and rebuilds the view.
    assert!(!mid_view.instruments.is_empty(), "a view with books");
    let h = mid_view.feed_seq;
    // Twice: from a position before `H` (the queued releases up to `H`
    // are skipped), and from `H` itself (the held release is after `H`
    // and must be sent).
    for before in [h / 2, h] {
        let mut s = Session::new(
            SessionConfig {
                heartbeat_ms: 1000,
                snapshot_part_levels: 3,
                run: run_info(),
            },
            Arc::new(tokens()),
        );
        let mut reader = Reader::default();
        let mut read = |frames: Vec<Vec<u8>>| {
            for f in frames {
                reader
                    .apply(&f)
                    .expect("a valid stream after a mid run subscribe");
            }
        };
        let _ = s.on_frame(&logon(TOKEN));
        read(sends(s.on_subscribed(&first)));
        let mut rest = kept.iter();
        // The connection has passed some releases before `H`.
        for m in rest.by_ref() {
            read(sends(s.on_hub(Arc::clone(m))));
            if matches!(**m, MdMessage::ReleaseEnd { feed_seq, .. } if feed_seq >= before) {
                break;
            }
        }
        let _ = s.on_frame(&subscribe(5, 1, &[]));
        read(sends(s.on_view(Arc::clone(&mid_view))));
        assert!(s.busy(), "the snapshot is pending");
        // A whole release arrives before anything is pumped: held.
        let mut held = 0;
        for m in rest.by_ref() {
            assert!(sends(s.on_hub(Arc::clone(m))).is_empty(), "held");
            held += 1;
            if matches!(**m, MdMessage::ReleaseEnd { .. }) && held > 1 {
                break;
            }
        }
        read(sends(s.pump_all()));
        for m in rest {
            let mut a = s.on_hub(Arc::clone(m));
            a.extend(s.pump_all());
            read(sends(a));
        }
        let want = want_books(end);
        for (id, book) in &want {
            assert_eq!(
                reader.books.get(id).cloned().unwrap_or_default(),
                *book,
                "book {id}"
            );
        }
    }
}

// ----- loopback -----

type Client = TcpConnection;

async fn connect(addr: SocketAddr) -> Client {
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let peer = stream.peer_addr().expect("peer");
    TcpConnection::from_framed(Framed::new(stream, SbeFrameCodec::new(1 << 20)), peer)
}

async fn next(c: &mut Client, wait: Duration) -> Option<Vec<u8>> {
    match tokio::time::timeout(wait, c.recv()).await {
        Ok(Ok(Some(f))) => Some(f.to_vec()),
        _ => None,
    }
}

/// The bound of a wait whose end the test asserts: it only turns a hang
/// into a failure, a loaded runner never reaches it.
const BOUND: Duration = Duration::from_secs(300);

/// Reads until the server closes the connection; every frame before the
/// close must be a heartbeat (21). True at a close (the end of the stream
/// or a socket error), false if the connection stayed silent for
/// [`BOUND`]: a timeout is never taken for a close.
async fn closed(c: &mut Client) -> bool {
    closed_after(c, |f| assert_eq!(template(f), 21, "heartbeats only")).await
}

/// [`closed`], checking each frame before the close with `each`.
async fn closed_after(c: &mut Client, mut each: impl FnMut(&[u8])) -> bool {
    loop {
        match tokio::time::timeout(BOUND, c.recv()).await {
            Err(_) => return false,
            Ok(Ok(Some(f))) => each(&f),
            Ok(Ok(None) | Err(_)) => return true,
        }
    }
}

fn template(f: &[u8]) -> u16 {
    ironsbe_core::header::MessageHeader::wrap(f, 0).template_id
}

fn rt(workers: usize) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("rt")
}

/// Runs R-M3 with `n` SBE subscribers on loopback; each reader rebuilds
/// the view; returns the hashes (I13, I23).
fn with_subscribers(n: usize) -> ([u8; 32], [u8; 32]) {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = SbeServer::start(
        SbeConfig {
            auth_timeout: BOUND,
            tokens: tokens(),
            outbound_capacity: 1 << 20,
            ..SbeConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let rt = rt(2);
    let clients: Vec<Client> = rt.block_on(async {
        let mut cs = Vec::new();
        for _ in 0..n {
            let mut c = connect(addr).await;
            c.send(&logon(TOKEN)).await.expect("logon");
            let ack = next(&mut c, BOUND).await.expect("ack");
            assert_eq!(template(&ack), 2, "MdLogonAck");
            c.send(&subscribe(1, 1, &[])).await.expect("sub");
            c.send(&subscribe(2, 2, &[])).await.expect("sub");
            cs.push(c);
        }
        cs
    });
    let readers: Vec<_> = clients
        .into_iter()
        .map(|mut c| {
            rt.spawn(async move {
                let mut reader = Reader::default();
                while let Some(f) = next(&mut c, BOUND).await {
                    if reader.apply(&f).expect("a valid stream") == 23 {
                        break;
                    }
                }
                reader
            })
        })
        .collect();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let hub = hub.join().expect("hub");
    for r in readers {
        let reader = rt.block_on(r).expect("reader");
        check(&reader, hub.feed(1).expect("feed").state());
    }
    server.stop();
    (run.tape.input_hash, run.tape.output_hash)
}

/// I13, I23: zero, one and three SBE subscribers leave the hashes as they
/// are; every reader rebuilds the released view.
#[test]
fn observer_neutrality_with_sbe_subscribers() {
    let zero = with_subscribers(0);
    assert_eq!(with_subscribers(1), zero);
    assert_eq!(with_subscribers(3), zero);
}

// ----- connection rules -----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Pass,
    RefuseAll,
    /// The hub thread has ended: every request is refused `HubGone`.
    Gone,
    /// The request is taken and its reply dropped (a hub that exits with
    /// it still queued): no answer.
    Dropped,
}

struct Recording {
    hub: Option<xynthex_gateway::hub::RequestSender<Out>>,
    mode: Mode,
    unsubscribed: Arc<Mutex<Vec<u32>>>,
}

impl HubPort for Recording {
    fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
        if let HubRequest::Unsubscribe(Subscription::Feed { feed, .. }) = &r {
            self.unsubscribed.lock().expect("lock").push(*feed);
        }
        match (self.mode, &self.hub) {
            (Mode::RefuseAll, _) => Err(RequestRefused::Full),
            (Mode::Gone, _) => Err(RequestRefused::HubGone),
            (Mode::Dropped, _) => Ok(()),
            (_, Some(h)) => h.try_send(r),
            (_, None) => Ok(()),
        }
    }
}

/// 13.5.1 and the edge limits shared with WS: a bad token and a full hub
/// are `MdLogonReject` then close; no logon within `auth_timeout` of accept
/// closes and frees the cap; an unlisted scope and a frame over the limit
/// close; a closed connection sends `Unsubscribe`.
#[test]
#[allow(clippy::too_many_lines)] // one scenario per rule
fn connection_rules() {
    let (sender, req_tx, notices) = inbox::<Out>(4, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let start = |mode: Mode,
                 hub: Option<xynthex_gateway::hub::RequestSender<Out>>,
                 auth_timeout: Duration| {
        let unsubscribed = Arc::new(Mutex::new(Vec::new()));
        let server = SbeServer::start(
            SbeConfig {
                tokens: tokens(),
                max_connections: 2,
                auth_timeout,
                max_frame: 1024,
                ..SbeConfig::default()
            },
            run_info(),
            Arc::new(Recording {
                hub,
                mode,
                unsubscribed: Arc::clone(&unsubscribed),
            }),
        )
        .expect("server");
        (server, unsubscribed)
    };
    // No test here waits on the hello deadline but the one below, which
    // has its own server: a loaded runner never loses a logon to it.
    let (server, unsubscribed) = start(Mode::Pass, Some(req_tx.clone()), BOUND);
    let addr = server.addr();
    let rt = rt(2);
    rt.block_on(async {
        // A bad token: MdLogonReject NotAuthorized (28), then closed.
        let mut c = connect(addr).await;
        c.send(&logon(b"wrong")).await.expect("send");
        let f = next(&mut c, BOUND).await.expect("reject");
        assert_eq!(template(&f), 3);
        let r = <codec::MdLogonRejectDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        assert_eq!(r.reason(), 28);
        assert!(closed(&mut c).await, "closed");

        // An unlisted scope (7) closes the connection.
        let mut c = connect(addr).await;
        c.send(&logon(TOKEN)).await.expect("send");
        let f = next(&mut c, BOUND).await.expect("ack");
        assert_eq!(template(&f), 2);
        c.send(&subscribe(1, 7, &[])).await.expect("send");
        assert!(closed(&mut c).await, "an unlisted scope closes");

        // A frame over max_frame (1 KiB) closes the connection.
        let mut c = connect(addr).await;
        c.send(&logon(TOKEN)).await.expect("send");
        let _ = next(&mut c, BOUND).await.expect("ack");
        let ids: Vec<u32> = (0..400).collect();
        let _ = c.send(&subscribe(2, 0, &ids)).await;
        assert!(closed(&mut c).await, "a frame over the limit closes");
        // The bound only turns a hang into a failure.
        for _ in 0..BOUND.as_millis() {
            if unsubscribed.lock().expect("lock").len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    assert!(
        unsubscribed
            .lock()
            .expect("lock")
            .iter()
            .filter(|f| **f == 1)
            .count()
            >= 2,
        "each closed connection sent Unsubscribe"
    );
    server.stop();

    // Two silent sockets take the cap and are closed by the deadline: a
    // logon is acked once the deadline freed the cap. Retried, as a client
    // that comes back would; the bound only turns a hang into a failure,
    // and nothing waits a fixed time for the deadline.
    let (server, _) = start(Mode::Pass, Some(req_tx), Duration::from_millis(300));
    let addr = server.addr();
    rt.block_on(async {
        let a = tokio::net::TcpStream::connect(addr).await.expect("a");
        let b = tokio::net::TcpStream::connect(addr).await.expect("b");
        let freed = tokio::time::timeout(BOUND, async {
            loop {
                if let Ok(stream) = tokio::net::TcpStream::connect(addr).await {
                    // The server may have closed it already, and then the
                    // socket has no peer to ask for.
                    let mut c = TcpConnection::from_framed(
                        Framed::new(stream, SbeFrameCodec::new(1 << 20)),
                        addr,
                    );
                    if c.send(&logon(TOKEN)).await.is_ok()
                        && let Some(f) = next(&mut c, BOUND).await
                        && template(&f) == 2
                    {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .is_ok();
        assert!(freed, "the cap was freed by the deadline");
        drop((a, b));
    });
    server.stop();

    // A full hub request queue: MdLogonReject IngressFull (19).
    let (server, _) = start(Mode::RefuseAll, None, BOUND);
    let addr = server.addr();
    rt.block_on(async {
        let mut c = connect(addr).await;
        c.send(&logon(TOKEN)).await.expect("send");
        let f = next(&mut c, BOUND).await.expect("reject");
        assert_eq!(template(&f), 3);
        let r = <codec::MdLogonRejectDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        assert_eq!(r.reason(), 19);
        assert!(closed(&mut c).await, "closed");
    });
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// QA P50: a server that stops resets a connection that has sent nothing
/// yet. Closed with a FIN, a TLS proxy whose client is still in its
/// handshake leaves that client connected and silent.
#[test]
fn a_stop_resets_a_connection_not_used_yet() {
    use std::io::Read;
    let server = SbeServer::start(
        SbeConfig {
            tokens: tokens(),
            ..SbeConfig::default()
        },
        run_info(),
        Arc::new(Recording {
            hub: None,
            mode: Mode::Gone,
            unsubscribed: Arc::new(Mutex::new(Vec::new())),
        }),
    )
    .expect("start");
    let mut c = std::net::TcpStream::connect(server.addr()).expect("connect");
    // Time for the accept; reset either way, from the backlog too.
    std::thread::sleep(Duration::from_millis(200));
    server.stop();
    let e = c.read(&mut [0; 8]).expect_err("a reset, not an end");
    assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset);
}

/// XM8-BE1 (review D5, D7): a gone hub is 26 `RunEnded` once the driver's
/// run has ended, and 19 `IngressFull` before (a hub gone mid run), or
/// with no run end flag at all.
#[test]
fn a_gone_hub_is_run_ended_only_after_the_run() {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let reason = |mode: Mode, run_ended: Option<Arc<std::sync::atomic::AtomicBool>>| {
        let server = SbeServer::start(
            SbeConfig {
                tokens: tokens(),
                run_ended,
                ..SbeConfig::default()
            },
            run_info(),
            Arc::new(Recording {
                hub: None,
                mode,
                unsubscribed: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .expect("start");
        let addr = server.addr();
        let r = rt.block_on(async {
            let mut c = connect(addr).await;
            c.send(&logon(TOKEN)).await.expect("send");
            let f = next(&mut c, BOUND).await.expect("reject");
            assert_eq!(template(&f), 3);
            let r = <codec::MdLogonRejectDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
                .expect("decode");
            assert!(closed(&mut c).await, "closed");
            r.reason()
        });
        server.stop();
        r
    };
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for mode in [Mode::Gone, Mode::Dropped] {
        assert_eq!(reason(mode, None), 19, "no run end flag");
        assert_eq!(reason(mode, Some(Arc::clone(&ended))), 19, "mid run");
    }
    ended.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(reason(Mode::Gone, Some(Arc::clone(&ended))), 26, "RunEnded");
    // A reply dropped as the hub exits, after the run ended (review R2).
    assert_eq!(reason(Mode::Dropped, Some(ended)), 26, "unanswered");
}

/// 8.3: a subscriber the hub drops as slow is closed by the edge, not left
/// open on heartbeats.
#[test]
fn a_dropped_subscriber_is_closed() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = SbeServer::start(
        SbeConfig {
            auth_timeout: BOUND,
            tokens: tokens(),
            outbound_capacity: 1,
            heartbeat_ms: 200,
            ..SbeConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let rt = rt(2);
    let mut c = rt.block_on(async {
        let mut c = connect(addr).await;
        c.send(&logon(TOKEN)).await.expect("logon");
        let _ = next(&mut c, BOUND).await.expect("ack");
        c.send(&subscribe(1, 1, &[])).await.expect("sub");
        c
    });
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let _ = hub.join();
    // A close, waited for explicitly: silence is not a close.
    assert!(
        rt.block_on(closed_after(&mut c, |_| {})),
        "the dropped subscriber is closed"
    );
    server.stop();
}

/// Without a clock: while a snapshot is written the hub's
/// messages stay in the connection's bounded queue (the wake branch is off
/// while busy), so a feed that fills it during the snapshot gets the queue
/// dropped (8.3), and the connection ends as a slow consumer. The client's
/// writes wait on permits the test grants one at a time.
#[test]
#[allow(clippy::too_many_lines)] // one scenario
fn a_slow_snapshot_with_a_busy_feed_ends_as_a_slow_consumer() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Semaphore;
    use xynthex_gateway::outbound::{OutboundState, PushRefused};
    use xynthex_sbe::session::PUMP_FRAMES;

    // A view with the instruments of a 7 day run: many 64 frame batches.
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (mut sender, _req, notices) = inbox::<Out>(64, 8);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let view = Arc::new(
        hub.join()
            .expect("hub")
            .feed(1)
            .expect("feed")
            .state()
            .clone(),
    );
    assert!(
        view.instruments.len() > 2 * PUMP_FRAMES,
        "a snapshot of several batches"
    );

    struct Fake {
        view: Arc<ViewState>,
        queue: Mutex<Option<Outbound<Arc<MdMessage>>>>,
        unsubscribed: AtomicBool,
    }
    impl HubPort for Fake {
        fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
            match r {
                HubRequest::Subscribe { queue, reply, .. } => {
                    *self.queue.lock().expect("lock") = Some(queue);
                    let _ = reply.send(Ok(Arc::clone(&self.view)));
                }
                HubRequest::View { reply, .. } => {
                    let _ = reply.send(Some(Arc::clone(&self.view)));
                }
                HubRequest::Unsubscribe(_) => self.unsubscribed.store(true, Ordering::SeqCst),
                _ => {}
            }
            Ok(())
        }
    }

    /// The client: each write waits for a permit, then is recorded.
    struct Gated {
        inbound: tokio::sync::mpsc::Receiver<bytes::BytesMut>,
        permits: Arc<Semaphore>,
        frames: Arc<Mutex<Vec<u16>>>,
    }
    #[derive(Debug, thiserror::Error)]
    #[error("closed")]
    struct Gone;
    impl ironsbe_transport::traits::Connection for Gated {
        type Error = Gone;
        async fn recv(&mut self) -> Result<Option<bytes::BytesMut>, Gone> {
            Ok(self.inbound.recv().await)
        }
        async fn send<'a>(&'a mut self, msg: &'a [u8]) -> Result<(), Gone> {
            self.permits.acquire().await.map_err(|_| Gone)?.forget();
            self.frames.lock().expect("lock").push(template(msg));
            Ok(())
        }
        fn peer_addr(&self) -> std::io::Result<std::net::SocketAddr> {
            Ok(std::net::SocketAddr::from(([127, 0, 0, 1], 1)))
        }
    }

    let fake = Arc::new(Fake {
        view,
        queue: Mutex::new(None),
        unsubscribed: AtomicBool::new(false),
    });
    let permits = Arc::new(Semaphore::new(0));
    let frames: Arc<Mutex<Vec<u16>>> = Arc::new(Mutex::new(Vec::new()));
    let rt = rt(2);
    rt.block_on(async {
        let (tx, inbound) = tokio::sync::mpsc::channel(8);
        tx.send(bytes::BytesMut::from(&logon(TOKEN)[..]))
            .await
            .expect("logon");
        tx.send(bytes::BytesMut::from(&subscribe(1, 1, &[])[..]))
            .await
            .expect("sub");
        let conn = tokio::spawn(xynthex_sbe::server::serve_connection(
            SbeConfig {
                tokens: tokens(),
                outbound_capacity: 4,
                ..SbeConfig::default()
            },
            run_info(),
            Arc::clone(&fake) as Arc<dyn HubPort>,
            Gated {
                inbound,
                permits: Arc::clone(&permits),
                frames: Arc::clone(&frames),
            },
        ));
        let seen = |t: u16| {
            frames
                .lock()
                .expect("lock")
                .iter()
                .filter(|f| **f == t)
                .count()
        };
        // Grants one write and waits until it is recorded.
        let step = || async {
            let n = frames.lock().expect("lock").len();
            permits.add_permits(1);
            while frames.lock().expect("lock").len() == n {
                tokio::task::yield_now().await;
            }
        };
        // The ack, the subscribe ack and a few snapshot frames: busy.
        while seen(8) < 3 {
            step().await;
        }
        let queue = fake
            .queue
            .lock()
            .expect("lock")
            .clone()
            .expect("subscribed");
        let push = |k: u64| {
            queue.try_push(Arc::new(MdMessage::ReleaseEnd {
                feed_seq: k,
                release_t: xynthex_types::SimTime(k),
            }))
        };
        for k in 1..=4 {
            assert!(push(k).is_ok(), "room for 4");
        }
        // The rest of the first pump batch and the first frame of the next:
        // the loop has passed its select in between.
        let first = seen(8);
        while seen(8) <= first + PUMP_FRAMES {
            step().await;
        }
        // The wake branch was off while busy: the queue is still full, so
        // one more message drops it.
        assert!(
            matches!(push(5), Err(PushRefused::Overflow)),
            "the queue was not drained"
        );
        assert_eq!(queue.state(), OutboundState::Dropped);
        // The rest of the snapshot, then the close.
        permits.add_permits(1 << 20);
        assert_eq!(
            conn.await.expect("the connection ended"),
            xynthex_sbe::server::End::SlowConsumer,
            "it ends as a slow consumer (8.3)"
        );
        drop(tx);
    });
    assert!(
        fake.unsubscribed.load(Ordering::SeqCst),
        "Unsubscribe on the close"
    );
}

/// Issue #26: an SBE market data connection whose logon token is revoked
/// gets `MdLogonReject` with `NotAuthorized` and is closed; another key's
/// connection of the account stays until the account is revoked (a
/// deleted guest).
#[test]
fn a_revoked_token_closes_its_market_data_connection() {
    use ironsbe_core::decoder::SbeDecoder as _;
    use xynthex_gateway::auth::{
        AccountRole, SignedTokenClaims, SignedTokenSigner, TokenKind, default_scopes, now_unix_secs,
    };
    let signer = SignedTokenSigner::from_bytes(&[19_u8; 32]);
    let verifier = signer.verifier();
    let key = |jti: &str| {
        signer
            .sign(&SignedTokenClaims {
                sub: "u".into(),
                account_id: 100_000,
                role: AccountRole::Retail,
                kind: TokenKind::ApiKey,
                exp: now_unix_secs() + 3_600,
                jti: jti.into(),
                scopes: default_scopes(),
            })
            .expect("sign")
            .into_bytes()
    };
    let (sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = SbeServer::start(
        SbeConfig {
            auth_timeout: BOUND,
            tokens: Tokens::default().with_signed_verifier(verifier.clone(), 1),
            ..SbeConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let not_authorized = xynthex_gateway::s1::S1::NotAuthorized.number();
    rt(2).block_on(async {
        let mut a = connect(addr).await;
        a.send(&logon(&key("key-a"))).await.expect("logon");
        let ack = next(&mut a, BOUND).await.expect("ack");
        assert_eq!(template(&ack), codec::MdLogonAckDecoder::TEMPLATE_ID);
        let mut b = connect(addr).await;
        b.send(&logon(&key("key-b"))).await.expect("logon");
        let ack = next(&mut b, BOUND).await.expect("ack");
        assert_eq!(template(&ack), codec::MdLogonAckDecoder::TEMPLATE_ID);
        // Both watch their token once logged on.
        while verifier.watching() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        verifier.revoke_jti("key-a");
        let mut reasons = Vec::new();
        assert!(
            closed_after(&mut a, |f| {
                if template(f) == codec::MdLogonRejectDecoder::TEMPLATE_ID {
                    reasons.push(
                        codec::MdLogonRejectDecoder::decode(f)
                            .expect("decode")
                            .reason(),
                    );
                }
            })
            .await,
            "closed"
        );
        assert_eq!(reasons, [not_authorized]);
        // B still answers.
        b.send(&subscribe(1, 1, &[])).await.expect("subscribe");
        assert!(next(&mut b, BOUND).await.is_some(), "B answers");

        verifier.revoke_account(AccountId(100_000));
        let mut reasons = Vec::new();
        assert!(
            closed_after(&mut b, |f| {
                if template(f) == codec::MdLogonRejectDecoder::TEMPLATE_ID {
                    reasons.push(
                        codec::MdLogonRejectDecoder::decode(f)
                            .expect("decode")
                            .reason(),
                    );
                }
            })
            .await,
            "closed"
        );
        assert_eq!(reasons, [not_authorized]);
    });
    server.stop();
    drop(sender);
    let _ = hub.join();
}
