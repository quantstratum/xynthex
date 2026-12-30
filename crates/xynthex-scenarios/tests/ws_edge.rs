//! XM4-14: the WS and REST edge against the hub of a real run
//! (`docs/design/gateway.md` 13.7, 13.8; I13, I19, I21, I22, I23, I24, I27).
//!
//! 1. The JSON stream of a whole R-M3 run, through the edge's session,
//!    rebuilt by a client model, equals the hub's released view at the end
//!    (I21, I22), with contiguous counters (I27) and only digit strings for
//!    integers on the wire (I24, 13.3).
//! 2. Observer neutrality over real sockets: a run's hashes are the same
//!    with zero, one and three WS subscribers (I13, I23).
//! 3. The connection rules: hello, protocol, token, the authentication
//!    deadline, the connection cap; REST answers from the released view.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::Afap;
use xynthex_gateway::feeds::{COLLATERAL_HELD, MdMessage, TRADES_KEPT};
use xynthex_gateway::hub::{Hub, HubRequest, inbox, spawn};
use xynthex_gateway::outbound::{ConnectionKind, Outbound};
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_hub, run_with_options};
use xynthex_scenarios::rm2::Out;
use xynthex_types::{AccountId, SimDuration};
use xynthex_ws::wire::{Published, Server};
use xynthex_ws::{Role, RunInfo, Session, SessionConfig, Tokens, WsConfig, WsServer};

const MS: u64 = 1_000_000;
const NS: u64 = 1_000_000_000;

fn feeds() -> Vec<ExternalFeedSpec> {
    vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(3 * MS)),
        conflation: Conflation::EveryDelta,
    }]
}

fn run_info() -> RunInfo {
    RunInfo {
        run_id: "test-run".to_owned(),
        cash_decimals: 6,
        xyz_quantum: Published::new("0.001").expect("decimal"),
        clock: None,
        economics: None,
        funding: None,
    }
}

fn tokens() -> Tokens {
    Tokens::new([
        ("operator-token".to_owned(), Role::Operator { feed: 1 }),
        (
            "account-token".to_owned(),
            Role::Account {
                account: AccountId(9),
                feed: 1,
            },
        ),
    ])
    .expect("no empty token")
}

#[path = "support/ws_client.rs"]
mod ws_client;
use ws_client::Client;

/// A session call, then every snapshot frame it started (`pump_all`).
macro_rules! all {
    ($s:ident . $($call:tt)*) => {{
        let mut a = $s.$($call)*;
        a.extend($s.pump_all());
        texts(a)
    }};
}

fn texts(actions: Vec<xynthex_ws::Action>) -> Vec<String> {
    actions
        .into_iter()
        .filter_map(|a| match a {
            xynthex_ws::Action::Send(f) => Some(f.to_json()),
            _ => None,
        })
        .collect()
}

/// I21, I22, I27, I24: the whole JSON stream of an R-M3 run, rebuilt by a
/// client model, equals the hub's released view at the end.
#[test]
fn the_json_stream_rebuilds_the_released_view() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 8);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    // Subscribe before the run starts: the snapshot is the empty view.
    let queue = Outbound::new(ConnectionKind::Subscriber, 1 << 24, || {});
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    req_tx
        .try_send(HubRequest::Subscribe {
            feed: 1,
            queue: queue.clone(),
            reply: tx,
        })
        .expect("queued");
    let reader = std::thread::spawn(move || rx.recv().expect("reply").expect("feed 1"));
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let hub = hub.join().expect("hub");
    let snapshot = Arc::unwrap_or_clone(reader.join().expect("snapshot"));
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    assert_eq!(run.tape.output_hash, plain.tape.output_hash, "I13");

    let mut session = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 3,
            trades_kept: TRADES_KEPT,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let mut client = Client::default();
    let mut feed = |text: String| client.apply(&text);
    for t in all!(session.on_client(r#"{"type":"hello","protocol":1,"token":"operator-token"}"#)) {
        feed(t);
    }
    let first_view = snapshot.clone();
    for t in all!(session.on_snapshot(snapshot)) {
        feed(t);
    }
    for t in all!(session.on_client(r#"{"type":"subscribe","id":1,"scope":"all"}"#)) {
        feed(t);
    }
    for t in all!(session.on_client(r#"{"type":"subscribe","id":2,"scope":"reference"}"#)) {
        feed(t);
    }
    let messages: Vec<Arc<MdMessage>> = queue.drain();
    assert!(messages.len() > 100, "a run releases messages");
    let kept = messages.clone();
    for m in messages {
        for t in all!(session.on_hub(m)) {
            feed(t);
        }
    }
    // The client's books equal the hub's released view (I21).
    let view = hub.feed(1).expect("feed").state();
    assert!(!view.instruments.is_empty());
    for (id, inst) in &view.instruments {
        let want: BTreeMap<(String, u128), u64> = inst
            .levels
            .iter()
            .map(|((side, price), qty)| {
                (
                    xynthex_ws::view::side_name(*side).to_owned(),
                    price.0,
                    qty.0,
                )
            })
            .map(|(s, p, q)| ((s, p), q))
            .collect();
        assert_eq!(
            client.books.get(&id.0).cloned().unwrap_or_default(),
            want,
            "book {}",
            id.0
        );
        assert_eq!(
            client.inst_seq.get(&id.0).copied().unwrap_or(0),
            inst.inst_seq
        );
    }
    assert_eq!(client.ref_seq, view.ref_seq);
    assert!(client.frames > 100);
    assert!(client.releases > 10, "releases ended");
    assert!(
        client.live.is_empty(),
        "no live frame after the last releaseEnd"
    );

    // A resubscribe at a boundary mid run, then a whole
    // release arrives before anything is pumped: it is held, written after
    // the snapshot, and the client model still rebuilds the view.
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 3,
            trades_kept: TRADES_KEPT,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let mut model = Client::default();
    for t in all!(s.on_client(r#"{"type":"hello","protocol":1,"token":"operator-token"}"#)) {
        model.apply(&t);
    }
    for t in all!(s.on_snapshot(first_view.clone())) {
        model.apply(&t);
    }
    for t in all!(s.on_client(r#"{"type":"subscribe","id":1,"scope":"all"}"#)) {
        model.apply(&t);
    }
    let half = kept.len() / 2;
    let mut held = false;
    let mut rest = kept.iter();
    for (i, m) in rest.by_ref().enumerate() {
        for t in all!(s.on_hub(Arc::clone(m))) {
            model.apply(&t);
        }
        if i >= half && matches!(**m, MdMessage::ReleaseEnd { .. }) {
            break;
        }
    }
    let first = s.on_client(r#"{"type":"subscribe","id":9,"scope":"all"}"#);
    for t in texts(first) {
        model.apply(&t);
    }
    assert!(s.busy(), "the resubscribe's snapshot is pending");
    let mut in_release = 0;
    for m in rest.by_ref() {
        let end = matches!(**m, MdMessage::ReleaseEnd { .. });
        assert!(
            texts(s.on_hub(Arc::clone(m))).is_empty(),
            "held, nothing written"
        );
        in_release += 1;
        if end && in_release > 1 {
            held = true;
            break;
        }
    }
    assert!(held, "a whole release was held");
    for t in texts(s.pump_all()) {
        model.apply(&t);
    }
    for m in rest {
        for t in all!(s.on_hub(Arc::clone(m))) {
            model.apply(&t);
        }
    }
    for (id, inst) in &view.instruments {
        let want: BTreeMap<(String, u128), u64> = inst
            .levels
            .iter()
            .map(|((side, price), qty)| {
                (
                    (xynthex_ws::view::side_name(*side).to_owned(), price.0),
                    qty.0,
                )
            })
            .collect();
        assert_eq!(
            model.books.get(&id.0).cloned().unwrap_or_default(),
            want,
            "book {} after the held release",
            id.0
        );
        assert_eq!(
            model.inst_seq.get(&id.0).copied().unwrap_or(0),
            inst.inst_seq
        );
    }

    // A subscription to one instrument gets only its frames.
    let one = *view.instruments.keys().next().expect("an instrument");
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 3,
            trades_kept: TRADES_KEPT,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let _ = all!(s.on_client(r#"{"type":"hello","protocol":1,"token":"operator-token"}"#));
    let _ = all!(s.on_snapshot(first_view.clone()));
    let sub = format!(
        r#"{{"type":"subscribe","id":1,"scope":"instruments","instruments":[{}]}}"#,
        one.0
    );
    let mut subscribed = false;
    let mut theirs = 0;
    for m in &kept {
        if !subscribed
            && s.mirror()
                .is_some_and(|v| v.at_boundary() && v.state().instruments.contains_key(&one))
        {
            // Listed now: subscribe at this boundary.
            let _ = all!(s.on_client(&sub));
            subscribed = true;
        }
        for t in all!(s.on_hub(Arc::clone(m))) {
            let v: Value = serde_json::from_str(&t).expect("JSON");
            if let Some(i) = v["instrument"].as_u64() {
                assert_eq!(i, u64::from(one.0), "only the subscribed instrument: {t}");
                theirs += 1;
            }
            assert!(v["refSeq"].is_null(), "no reference frame: {t}");
        }
    }
    assert!(subscribed && theirs > 0, "the instrument's frames came");

    // Subscribe lists are deduplicated and capped by the view,
    // and a snapshot is written a bounded step at a time.
    let known = view.instruments.len();
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 3,
            trades_kept: TRADES_KEPT,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let _ = all!(s.on_client(r#"{"type":"hello","protocol":1,"token":"operator-token"}"#));
    let _ = all!(s.on_snapshot(view.clone()));
    let ids = |n: usize| {
        std::iter::repeat_n(one.0.to_string(), n)
            .collect::<Vec<_>>()
            .join(",")
    };
    let over = format!(
        r#"{{"type":"subscribe","id":2,"scope":"instruments","instruments":[{}]}}"#,
        ids(known + 1)
    );
    assert_eq!(
        all!(s.on_client(&over)),
        vec![r#"{"type":"error","reason":"Unsupported:instruments","id":2}"#.to_owned()]
    );
    let dup = format!(
        r#"{{"type":"subscribe","id":3,"scope":"instruments","instruments":[{}]}}"#,
        ids(known)
    );
    let frames = all!(s.on_client(&dup));
    let defs = frames
        .iter()
        .filter(|t| t.contains("instrumentDefinition"))
        .count();
    assert_eq!(
        defs, 1,
        "one definition for an instrument named {known} times"
    );
    let first = s.on_client(r#"{"type":"subscribe","id":4,"scope":"all"}"#);
    assert_eq!(
        texts(first),
        vec![r#"{"type":"subscribed","id":4}"#.to_owned()]
    );
    assert!(s.busy(), "the snapshot is written by pump, not built whole");
    let step = s.pump(1);
    assert!(
        !step.is_empty() && step.len() < 64,
        "one bounded step: {}",
        step.len()
    );
}

/// The session alone: snapshots in parts, an unknown instrument refused
/// with its id named, order entry `Unsupported`.
#[test]
fn session_rules() {
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 2,
            trades_kept: 10,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let bad = all!(s.on_client(r#"{"type":"hello","protocol":2,"token":"operator-token"}"#));
    assert_eq!(
        bad,
        vec![r#"{"type":"error","reason":"Unsupported"}"#.to_owned()]
    );
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 2,
            trades_kept: 10,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    assert_eq!(
        all!(s.on_client(r#"{"type":"hello","protocol":1,"token":"nope"}"#)),
        vec![r#"{"type":"error","reason":"NotAuthorized"}"#.to_owned()]
    );
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 2,
            trades_kept: 10,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let w = all!(s.on_client(r#"{"type":"hello","protocol":1,"token":"account-token"}"#));
    assert!(w[0].contains(r#""account":9"#) && w[0].contains(r#""cashDecimals":6"#));
    let _ = s.on_snapshot(xynthex_gateway::feeds::ViewState {
        feed_seq: 1,
        release_t: Some(xynthex_types::SimTime(1)),
        ..xynthex_gateway::feeds::ViewState::default()
    });
    let r = texts(
        s.on_client(r#"{"type":"subscribe","id":4,"scope":"instruments","instruments":[77]}"#),
    );
    assert_eq!(
        r,
        vec![r#"{"type":"error","reason":"UnknownInstrument","id":4,"instrument":77}"#.to_owned()]
    );
    // A frame that is not of the protocol is refused with the ids it
    // carries, if they can be read (QA P5).
    for (sent, ids) in [
        (r#"{"type":"newOrder","reqId":"1"}"#, r#","reqId":"1""#),
        (
            r#"{"type":"newOrder","reqId":"2","clOrdId":"7","qty":1}"#,
            r#","reqId":"2","clOrdId":"7""#,
        ),
        (r#"{"type":"subscribe","id":5}"#, r#","id":5"#),
        (r#"{"type":"newOrder","reqId":3}"#, ""),
        ("not json", ""),
    ] {
        assert_eq!(
            all!(s.on_client(sent)),
            vec![format!(r#"{{"type":"error","reason":"Unsupported"{ids}}}"#)],
            "{sent}"
        );
    }
    // A heartbeat when idle; none right after a frame.
    assert!(all!(s.on_tick()).is_empty());
    assert_eq!(
        all!(s.on_tick()),
        vec![r#"{"type":"heartbeat","feedSeq":"1","releaseT":"1"}"#.to_owned()]
    );
}

// ----- live sockets -----

async fn client(
    addr: std::net::SocketAddr,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("connect");
    ws.send(Message::text(format!(
        r#"{{"type":"hello","protocol":1,"token":"{token}"}}"#
    )))
    .await
    .expect("hello");
    ws
}

async fn next_text(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<String> {
    // The bound only turns a hang into a failure.
    next_text_within(ws, BOUND).await
}

/// The bound of a wait whose end the test asserts: it only turns a hang
/// into a failure, a loaded runner never reaches it.
const BOUND: Duration = Duration::from_secs(300);

/// Reads until the server closes the connection, checking each text frame
/// with `each`. True at a close (a close frame, the end of the stream or a
/// socket error), false if the connection stayed silent for [`BOUND`]: a
/// timeout is never taken for a close.
async fn until_closed(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    mut each: impl FnMut(&str),
) -> bool {
    loop {
        match tokio::time::timeout(BOUND, ws.next()).await {
            Err(_) => return false,
            Ok(Some(Ok(Message::Text(t)))) => each(&t),
            Ok(Some(Ok(
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_),
            ))) => {}
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => return true,
        }
    }
}

async fn next_text_within(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    wait: Duration,
) -> Option<String> {
    loop {
        match tokio::time::timeout(wait, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(t.to_string()),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            _ => return None,
        }
    }
}

fn hashes_with_subscribers(n: usize) -> ([u8; 32], [u8; 32]) {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            ..WsConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    // A runtime with its own workers: the readers keep reading while the
    // run goes on on this thread (a socket stays on the runtime that
    // opened it).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    // Connect and subscribe every client before the run starts.
    let mut clients = rt.block_on(async {
        let mut cs = Vec::new();
        for _ in 0..n {
            let mut ws = client(addr, "operator-token").await;
            let welcome = next_text(&mut ws).await.expect("welcome");
            assert!(welcome.contains("\"welcome\""));
            ws.send(Message::text(
                r#"{"type":"subscribe","id":1,"scope":"all"}"#,
            ))
            .await
            .expect("sub");
            let ack = next_text(&mut ws).await.expect("subscribed");
            assert!(ack.contains("\"subscribed\""), "{ack}");
            cs.push(ws);
        }
        cs
    });
    let readers: Vec<_> = clients
        .drain(..)
        .map(|mut ws| {
            rt.spawn(async move {
                let mut n = 0usize;
                let mut last = String::new();
                while let Some(t) = next_text_within(&mut ws, Duration::from_secs(120)).await {
                    let _: Server = serde_json::from_str(&t).expect("a protocol frame");
                    n += 1;
                    last = t;
                }
                (n, last)
            })
        })
        .collect();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let _ = hub.join();
    for r in readers {
        let (n, last) = rt.block_on(r).expect("reader");
        assert!(n > 0, "each subscriber received frames");
        // The stream ends with the run's end (the hub's seal), or earlier
        // when the subscriber was dropped as a slow consumer (8.3).
        assert!(n > 1, "live frames after the subscription");
        if !last.is_empty() {
            let _: Server = serde_json::from_str(&last).expect("frame");
        }
    }
    server.stop();
    (run.tape.input_hash, run.tape.output_hash)
}

/// I13, I23: zero, one or three WS subscribers leave the hashes unchanged.
#[test]
fn observer_neutrality_with_ws_subscribers() {
    let zero = hashes_with_subscribers(0);
    assert_eq!(hashes_with_subscribers(1), zero);
    assert_eq!(hashes_with_subscribers(3), zero);
}

fn idle_server(
    cap: usize,
    auth: Duration,
) -> (
    WsServer,
    std::thread::JoinHandle<Hub>,
    xynthex_gateway::hub::NoticeSink<Out>,
) {
    let (sender, req_tx, notices) = inbox::<Out>(4, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            max_connections: cap,
            auth_timeout: auth,
            ..WsConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    (server, hub, sender)
}

/// 13.8.1: a protocol mismatch and a bad token are refused and closed;
/// connections over the cap are refused. The server's hello deadline is
/// long: no live client here races it.
#[test]
fn connection_rules() {
    let (server, hub, sender) = idle_server(2, BOUND);
    let addr = server.addr();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        ws.send(Message::text(
            r#"{"type":"hello","protocol":2,"token":"operator-token"}"#,
        ))
        .await
        .expect("send");
        assert_eq!(
            next_text(&mut ws).await.as_deref(),
            Some(r#"{"type":"error","reason":"Unsupported"}"#)
        );
        assert_eq!(next_text(&mut ws).await, None, "closed");

        let mut ws = client(addr, "wrong").await;
        assert_eq!(
            next_text(&mut ws).await.as_deref(),
            Some(r#"{"type":"error","reason":"NotAuthorized"}"#)
        );

        // The hello deadline is tested where no live client races it: on
        // the paused clock (the_hello_deadline_counts_from_accept) and with
        // silent or retrying clients (limits_and_deadlines).

        // The cap: two held, the third refused before any read.
        let mut a = client(addr, "operator-token").await;
        let mut b = client(addr, "operator-token").await;
        assert!(
            next_text(&mut a)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        assert!(
            next_text(&mut b)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        assert!(
            tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
                .await
                .is_err(),
            "over the cap"
        );
    });
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// 13.8.1: a binary frame is refused and the connection stays; a frame the
/// server cannot take ends it with a close frame that says why, before the
/// hello and after it (QA P22, P23).
#[test]
fn an_unreadable_frame_is_answered() {
    use tokio::io::AsyncWriteExt;

    // A client frame with a zero mask: the first byte, then the payload.
    fn raw(first: u8, payload: &[u8]) -> Vec<u8> {
        let len = u8::try_from(payload.len()).expect("a short payload");
        assert!(len < 126);
        let mut f = vec![first, 0x80 | len, 0, 0, 0, 0];
        f.extend_from_slice(payload);
        f
    }
    // Only the header of a text one byte over the limit: the server refuses
    // it by the length it declares.
    let mut over = vec![0x81, 0xff];
    over.extend_from_slice(&(64 * 1024 + 1_u64).to_be_bytes());
    over.extend_from_slice(&[0; 4]);
    let cases = [
        (over, 1009, "message over the limit of 65536 bytes"),
        (raw(0x81, &[0xff, 0xfe]), 1007, "text is not UTF-8"),
        (raw(0xc1, b"{}"), 1002, "invalid WebSocket frame"),
        (raw(0x83, b"{}"), 1002, "invalid WebSocket frame"),
        (raw(0x80, b"{}"), 1002, "invalid WebSocket frame"),
    ];

    let (server, hub, sender) = idle_server(64, BOUND);
    let addr = server.addr();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        let closed = async |ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >| loop {
            match tokio::time::timeout(BOUND, ws.next()).await {
                Ok(Some(Ok(Message::Close(f)))) => {
                    return f.map(|f| (u16::from(f.code), f.reason.to_string()));
                }
                Ok(Some(Ok(_))) => {}
                other => panic!("no close frame: {other:?}"),
            }
        };

        let mut ws = client(addr, "operator-token").await;
        assert!(
            next_text(&mut ws)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        for _ in 0..2 {
            ws.send(Message::binary(
                br#"{"type":"subscribe","id":1,"scope":"all"}"#.to_vec(),
            ))
            .await
            .expect("send");
            loop {
                let t = next_text(&mut ws).await.expect("still open");
                if t.contains(r#""type":"error""#) {
                    assert_eq!(t, r#"{"type":"error","reason":"Unsupported"}"#);
                    break;
                }
            }
        }

        for (bytes, code, reason) in &cases {
            for hello in [true, false] {
                let mut ws = if hello {
                    let mut ws = client(addr, "operator-token").await;
                    assert!(
                        next_text(&mut ws)
                            .await
                            .is_some_and(|t| t.contains("welcome"))
                    );
                    ws
                } else {
                    tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
                        .await
                        .expect("connect")
                        .0
                };
                ws.get_mut().write_all(bytes).await.expect("write");
                assert_eq!(
                    closed(&mut ws).await,
                    Some((*code, (*reason).to_owned())),
                    "{bytes:?}, after the hello: {hello}"
                );
            }
        }

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        ws.send(Message::binary(b"{}".to_vec()))
            .await
            .expect("send");
        assert_eq!(
            closed(&mut ws).await,
            Some((1003, "the hello is a text frame".to_owned()))
        );
    });
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// A closed connection frees its subscriber slot: more connections than
/// `MAX_SUBSCRIBERS` open, subscribe and close one after the other, and
/// each is subscribed (the feed never fills with dead queues). The edge
/// sends `Unsubscribe` and closes its queue; the hub also prunes closed
/// queues, so either alone keeps this true.
#[test]
fn closed_connections_unsubscribe() {
    let (server, hub, sender) = idle_server(64, BOUND);
    let addr = server.addr();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        for i in 0..xynthex_gateway::feeds::MAX_SUBSCRIBERS + 16 {
            let mut ws = client(addr, "operator-token").await;
            assert!(
                next_text(&mut ws)
                    .await
                    .is_some_and(|t| t.contains("welcome"))
            );
            ws.send(Message::text(
                r#"{"type":"subscribe","id":1,"scope":"all"}"#,
            ))
            .await
            .expect("sub");
            let ack = next_text(&mut ws).await.expect("an answer");
            assert!(ack.contains("\"subscribed\""), "connection {i}: {ack}");
            ws.close(None).await.expect("close");
            while next_text(&mut ws).await.is_some() {}
        }
    });
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// 13.8.3: REST needs a token, answers from the released view with its
/// `feedSeq`, and 404s an id the view does not hold.
#[test]
fn rest_answers_from_the_released_view() {
    let (server, hub, sender) = idle_server(8, BOUND);
    let addr = server.addr();
    let get = |path: &str, token: Option<&str>| -> (u16, Value) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(addr).expect("connect");
        let auth = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n"
        )
        .expect("write");
        let mut buf = String::new();
        s.read_to_string(&mut buf).expect("read");
        let code: u16 = buf[9..12].parse().expect("status");
        let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
        (code, serde_json::from_str(body).unwrap_or(Value::Null))
    };
    // Wait for the REST mirror's snapshot.
    // The bound only turns a hang into a failure.
    let mirrored = (0..BOUND.as_millis()).any(|_| {
        if get("/api/v1/run", Some("operator-token")).0 == 200 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(mirrored, "the REST mirror's snapshot");
    assert_eq!(get("/api/v1/instruments", None).0, 401);
    let (code, body) = get("/api/v1/instruments", Some("account-token"));
    assert_eq!(code, 200);
    assert_eq!(body["feedSeq"], json!("0"));
    assert_eq!(body["instruments"], json!([]));
    // Nothing released yet: no answer about an instrument, never "unknown"
    // (QA P49).
    for path in [
        "/api/v1/book/5",
        "/api/v1/instruments/5",
        "/api/v1/candles/5",
    ] {
        let (code, body) = get(path, Some("operator-token"));
        assert_eq!(
            (code, &body["reason"]),
            (503, &json!("IngressFull:hub")),
            "{path}"
        );
    }
    let (code, run) = get("/api/v1/run", Some("operator-token"));
    assert_eq!(code, 200);
    assert_eq!(run["cashDecimals"], json!(6));
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// XM8-24: a client that connects after a run traded reads the candle
/// history of every trade before it: one bar per second with a trade, by
/// symbol or id, every timeframe a fold of the one second bars, paged with
/// `to`, with the cut and the totals.
#[test]
fn a_late_client_reads_the_candle_history() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    // Feed 2 is 3 s behind feed 1 (the run lasts about 9 s): its history must not hold a trade
    // it has not released.
    cfg.external_feeds = feeds();
    cfg.external_feeds.push(ExternalFeedSpec {
        id: 2,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(SLOW_NS)),
        conflation: Conflation::EveryDelta,
    });
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = WsServer::start(
        WsConfig {
            tokens: Tokens::new([
                ("operator-token".to_owned(), Role::Operator { feed: 1 }),
                ("slow-token".to_owned(), Role::Operator { feed: 2 }),
            ])
            .expect("no empty token"),
            feeds: vec![1, 2],
            candle_history_s: 1_000_000,
            ..WsConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    // The REST view subscribes before the run, as in a deployment.
    let mirrored = (0..BOUND.as_millis()).any(|_| {
        if http(addr, "/api/v1/instruments").0 == 200 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(mirrored, "the REST mirror's snapshot");
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    // Connected now, after every trade: the REST mirror catches up first.
    let (_, run) = http(addr, "/api/v1/run");
    let released = run["feedSeq"].clone();
    let caught_up = (0..BOUND.as_millis()).any(|_| {
        let (code, v) = http(addr, "/api/v1/instruments");
        if code == 200 && v["feedSeq"] == released && v["feedSeq"] != json!("0") {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(caught_up, "the REST mirror reaches the last release");
    let (_, instruments) = http(addr, "/api/v1/instruments");
    let traded = instruments["instruments"]
        .as_array()
        .expect("instruments")
        .iter()
        .filter_map(|i| {
            let id = i["instrument"].as_u64()?;
            let (code, page) = http(addr, &format!("/api/v1/candles/{id}"));
            (code == 200).then(|| {
                (
                    id,
                    i["symbol"].as_str().unwrap_or_default().to_owned(),
                    page,
                )
            })
        })
        .max_by_key(|(_, _, page)| page["bars"].as_array().map_or(0, Vec::len));
    let (id, symbol, page) = traded.expect("an instrument");
    assert!(
        page["bars"].as_array().is_some_and(|b| b.len() >= 2),
        "trades in two seconds or more"
    );
    let bars = page["bars"].as_array().expect("bars").clone();
    let num = |v: &Value| {
        v.as_str()
            .expect("decimal string")
            .parse::<u128>()
            .expect("number")
    };
    // Ascending seconds; the totals are every bar's (nothing thinned).
    let ts: Vec<u128> = bars.iter().map(|b| num(&b["t"])).collect();
    assert!(
        ts.windows(2)
            .all(|w| w[0] < w[1] && w[0] % 1_000_000_000 == 0)
    );
    let volume: u128 = bars.iter().map(|b| num(&b["volume"])).sum();
    assert_eq!(volume, num(&page["totalVolume"]));
    assert_ne!(page["instSeq"], json!("0"));
    // The same series by symbol.
    let (code, by_symbol) = http(addr, &format!("/api/v1/candles/{symbol}"));
    assert_eq!(code, 200);
    assert_eq!(by_symbol["bars"], page["bars"]);
    // A coarser timeframe folds the one second bars.
    let (code, minutes) = http(addr, &format!("/api/v1/candles/{id}?tf=1m"));
    assert_eq!(code, 200);
    let mv: u128 = minutes["bars"]
        .as_array()
        .expect("bars")
        .iter()
        .map(|b| num(&b["volume"]))
        .sum();
    assert_eq!(mv, volume);
    // Paging: the newest one, then the rest before it.
    let (_, newest) = http(addr, &format!("/api/v1/candles/{id}?limit=1"));
    assert_eq!(
        newest["bars"].as_array().expect("bars")[..],
        bars[bars.len() - 1..]
    );
    assert_eq!(newest["older"], json!(true));
    let to = bars[bars.len() - 1]["t"].as_str().expect("t");
    let (_, older) = http(addr, &format!("/api/v1/candles/{id}?to={to}"));
    assert_eq!(
        older["bars"].as_array().expect("bars")[..],
        bars[..bars.len() - 1]
    );
    assert_eq!(older["older"], json!(false));
    // Without a history store the index is 503 (XM9-M1b).
    assert_eq!(http(addr, "/api/v1/index").0, 503);
    // Auth and bounds.
    let (code, _) = http_as(addr, &format!("/api/v1/candles/{id}"), "no-such-token");
    assert_eq!(code, 401);
    assert_eq!(http(addr, &format!("/api/v1/candles/{id}?tf=2m")).0, 400);
    // An unsupported timeframe is named, with the supported ones.
    let (code, bad_tf) = http(addr, &format!("/api/v1/candles/{id}?tf=2h"));
    assert_eq!(
        (code, &bad_tf["reason"], &bad_tf["param"], &bad_tf["detail"]),
        (
            400,
            &json!("Unsupported"),
            &json!("tf"),
            &json!("1s, 5s, 15s, 1m, 5m, 15m, 1h, 4h or 1d")
        ),
        "{bad_tf}"
    );
    assert_eq!(
        http(addr, &format!("/api/v1/candles/{id}?limit=2001")).0,
        400
    );
    assert_eq!(http(addr, "/api/v1/candles/NO-SUCH").0, 404);
    for bad in [
        "tf=2m",
        "tf=",
        "limit=0",
        "limit=2001",
        "limit=x",
        "from=5&to=5",
        "from=6&to=5",
        "from=abc",
        "to=-1",
    ] {
        assert_eq!(
            http(addr, &format!("/api/v1/candles/{id}?{bad}")).0,
            400,
            "{bad}"
        );
    }
    // The view's own counter and the run.
    assert!(num(&page["viewSeq"]) >= num(&page["instSeq"]));
    assert_eq!(page["runId"], json!("test-run"));
    assert_eq!(page["complete"], json!(true));
    // Feed isolation: the slow feed's history has only what it released,
    // so every trade in it happened a latency before its last release.
    let slow_run = (0..BOUND.as_millis()).find_map(|_| {
        let (_, r) = http_as(addr, "/api/v1/run", "slow-token");
        let (code, v) = http_as(addr, "/api/v1/instruments", "slow-token");
        if code == 200 && v["feedSeq"] == r["feedSeq"] && r["sealed"] == json!(true) {
            return Some(r);
        }
        std::thread::sleep(Duration::from_millis(1));
        None
    });
    let slow_run = slow_run.expect("the slow feed's REST view caught up");
    let (code, slow) = http_as(addr, &format!("/api/v1/candles/{id}"), "slow-token");
    assert_eq!(code, 200);
    let release_t = num(&slow["releaseT"]);
    assert_eq!(slow["feedSeq"], slow_run["feedSeq"]);
    for b in slow["bars"].as_array().expect("bars") {
        assert!(num(&b["t"]) + u128::from(SLOW_NS) <= release_t, "{b}");
    }
    assert!(
        num(&slow["totalVolume"]) < volume,
        "the slow feed has not released the last trades"
    );
    assert_ne!(slow["bars"], json!([]), "the slow feed released some");
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// The edge's OpenAPI document (issue #4), served with no token: the one
/// the code generates.
fn served_openapi(addr: std::net::SocketAddr) -> Value {
    let (code, doc) = http_public(addr, "/api/v1/openapi.json");
    assert_eq!(code, 200);
    let generated: Value = serde_json::from_str(
        &xynthex_ws::openapi::document_json().expect("the document serializes"),
    )
    .expect("json");
    assert_eq!(doc, generated, "the served document is the generated one");
    doc
}

/// `body`, the answer `code` of `GET path` (a documented template), conforms
/// to the document.
#[track_caller]
fn conforms(doc: &Value, path: &str, code: u16, body: &Value) {
    if let Err(e) = xynthex_ws::openapi::check_answer(doc, path, "get", code, body) {
        panic!("{e}\n{body:#}");
    }
}

/// The CORS headers name every method the API routes take (the order
/// writes use PUT and DELETE beside GET and POST), for the one origin
/// configured, on a preflight and on an answer; with no origin
/// configured there is none.
#[test]
fn cors_allows_every_method_the_api_uses() {
    use std::io::{Read, Write};
    let head = |addr: std::net::SocketAddr, method: &str| {
        let mut s = std::net::TcpStream::connect(addr).expect("connect");
        write!(
            s,
            "{method} /api/v1/orders HTTP/1.1\r\nHost: x\r\nOrigin: https://app.example\r\n\
             Access-Control-Request-Method: DELETE\r\nConnection: close\r\n\r\n"
        )
        .expect("write");
        let mut buf = String::new();
        s.read_to_string(&mut buf).expect("read");
        let head = buf.split_once("\r\n\r\n").map_or(buf.as_str(), |(h, _)| h);
        head.lines()
            .filter_map(|l| {
                let (k, v) = l.split_once(':')?;
                Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    for origin in [Some("https://app.example"), None] {
        let (sender, req_tx, notices) = inbox::<Out>(64, 64);
        let hub = spawn(notices, Hub::without_sessions());
        let server = WsServer::start(
            WsConfig {
                tokens: tokens(),
                feeds: vec![1],
                cors_origin: origin.map(str::to_owned),
                ..WsConfig::default()
            },
            run_info(),
            Arc::new(req_tx),
        )
        .expect("server");
        for method in ["OPTIONS", "GET"] {
            let h = head(server.addr(), method);
            let methods = h.get("access-control-allow-methods");
            if origin.is_none() {
                assert!(methods.is_none(), "{method}: {h:?}");
                continue;
            }
            let methods: std::collections::BTreeSet<&str> = methods
                .unwrap_or_else(|| panic!("{method}: {h:?}"))
                .split(',')
                .map(str::trim)
                .collect();
            assert_eq!(
                methods,
                ["DELETE", "GET", "OPTIONS", "POST", "PUT"].into(),
                "{method}"
            );
            assert_eq!(
                h.get("access-control-allow-origin").map(String::as_str),
                Some("https://app.example"),
                "{method}"
            );
        }
        server.stop();
        drop(sender);
        let _ = hub.join();
    }
}

/// One GET: the status, the `Content-Type` and the raw body.
fn http_raw(addr: std::net::SocketAddr, path: &str, token: Option<&str>) -> (u16, String, String) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
    let content_type = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-type")
                .then(|| v.trim().to_owned())
        })
        .unwrap_or_default();
    (code, content_type, body.to_owned())
}

/// Issue #4: the OpenAPI document the edge serves is the generated one,
/// every path it documents is routed, and the answers of a real run, its
/// error answers included, conform to the documented schemas: field names,
/// types, required and nullable fields, enumerated names and the wire's
/// digit strings. The history store's answers are checked in
/// [`the_history_store_answers_across_runs_and_feeds`].
#[test]
fn the_openapi_document_describes_the_real_answers() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    // Under `serve`'s funding terms, so a perpetual's funding answer
    // carries its prediction (QA item 58).
    let terms = xynthex_scenarios::serve::run_funding(&cfg).expect("funding terms");
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            candle_history_s: 1_000_000,
            ..WsConfig::default()
        },
        RunInfo {
            funding: Some(terms),
            ..run_info()
        },
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let mirrored = (0..BOUND.as_millis()).any(|_| {
        if http(addr, "/api/v1/instruments").0 == 200 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(mirrored, "the REST mirror's snapshot");
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    let caught_up = (0..BOUND.as_millis()).any(|_| {
        let (_, run) = http(addr, "/api/v1/run");
        if run["sealed"] == json!(true) && run["feedSeq"] != json!("0") {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(caught_up, "the REST mirror reaches the seal");
    let doc = served_openapi(addr);
    let (_, instruments) = http(addr, "/api/v1/instruments");
    let listed: Vec<(u64, String)> = instruments["instruments"]
        .as_array()
        .expect("instruments")
        .iter()
        .filter_map(|i| Some((i["instrument"].as_u64()?, i["symbol"].as_str()?.to_owned())))
        .collect();
    let (first, symbol) = listed.first().cloned().expect("an instrument");

    // Every documented GET path is routed: an unrouted path is an empty
    // 404, a wrong method a 405. Without a token each answers its
    // documented 401, or its public 200. The order entry's writes (issue
    // #24) are exercised by tests/rest_orders.rs.
    for (path, item) in doc["paths"].as_object().expect("paths") {
        if item.get("get").is_none() {
            continue;
        }
        let url = path
            .replace("{id}", &first.to_string())
            .replace("{key}", &first.to_string())
            .replace("{orderId}", "1")
            .replace("{clOrdId}", "1");
        let (code, _, body) = http_raw(addr, &url, None);
        assert!(
            code != 405 && !(code == 404 && body.is_empty()),
            "{path} is documented but not routed ({code})"
        );
        let body: Value = serde_json::from_str(&body).expect("a JSON answer");
        assert!(code == 200 || code == 401, "{path}: {code}");
        conforms(&doc, path, code, &body);
    }

    // The answers of the run.
    conforms(
        &doc,
        "/api/v1/status",
        200,
        &http_public(addr, "/api/v1/status").1,
    );
    for (path, url) in [
        ("/api/v1/run", "/api/v1/run".to_owned()),
        ("/api/v1/instruments", "/api/v1/instruments".to_owned()),
        (
            "/api/v1/instruments",
            "/api/v1/instruments?status=active".to_owned(),
        ),
        ("/api/v1/reference", "/api/v1/reference".to_owned()),
        ("/api/v1/marks", "/api/v1/marks".to_owned()),
        (
            "/api/v1/marks",
            "/api/v1/marks?includeGreeks=true".to_owned(),
        ),
        ("/api/v1/candles/{key}", format!("/api/v1/candles/{symbol}")),
        (
            "/api/v1/candles/{key}",
            format!("/api/v1/candles/{first}?tf=1m"),
        ),
        (
            "/api/v1/candles/{key}",
            format!("/api/v1/candles/{first}?limit=1"),
        ),
        (
            "/api/v1/trades/{id}",
            format!("/api/v1/trades/{first}?limit=2"),
        ),
        (
            "/api/v1/book/{id}",
            format!("/api/v1/book/{first}?orders=true"),
        ),
    ] {
        let (code, body) = http(addr, &url);
        assert_eq!(code, 200, "{url}");
        // ADR 0032: a level's orders sum to its quantity.
        if path == "/api/v1/book/{id}" {
            let n = |v: &serde_json::Value| v.as_str().unwrap().parse::<u64>().unwrap();
            let levels = body["book"]["levels"].as_array().unwrap();
            assert!(!levels.is_empty(), "{url}");
            for l in levels {
                let sum: u64 = l["orders"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|o| n(&o["qty"]))
                    .sum();
                assert_eq!(sum, n(&l["qty"]), "{url}: {l}");
            }
        }
        conforms(&doc, path, 200, &body);
    }
    let mut seen = std::collections::BTreeSet::new();
    for (id, _) in &listed {
        for path in [
            "/api/v1/instruments/{id}",
            "/api/v1/book/{id}",
            "/api/v1/trades/{id}",
            "/api/v1/funding/{id}",
            "/api/v1/candles/{key}",
        ] {
            let url = path
                .replace("{id}", &id.to_string())
                .replace("{key}", &id.to_string());
            let (code, body) = http(addr, &url);
            assert_eq!(code, 200, "{url}");
            conforms(&doc, path, 200, &body);
            if path == "/api/v1/funding/{id}" {
                seen.insert(body["funding"].is_null());
                // QA item 58: the prediction the WS `mark` carries, beside
                // the last record, for the perpetual alone; its next
                // funding instant is the one after the answer's release.
                let predicted = &body["predicted"];
                if body["funding"].is_null() {
                    assert!(predicted.is_null(), "{url}: {body}");
                } else {
                    let release_t: u64 = body["releaseT"]
                        .as_str()
                        .and_then(|t| t.parse().ok())
                        .expect("releaseT");
                    let next = terms
                        .next_after(xynthex_types::SimTime(release_t))
                        .expect("next");
                    assert_eq!(
                        predicted["nextFundingT"],
                        json!(next.0.to_string()),
                        "{url}: {body}"
                    );
                    assert!(predicted["rate"].is_string(), "{url}: {body}");
                }
            }
        }
    }
    // Both shapes of a funding answer: a perpetual's record and `null`.
    assert_eq!(
        seen.len(),
        2,
        "a funded perpetual and an unfunded instrument"
    );
    let (_, reference) = http(addr, "/api/v1/reference");
    assert!(!reference["reference"]["index"].is_null(), "an index value");
    let (_, marks) = http(addr, "/api/v1/marks");
    assert!(
        marks["marks"].as_array().is_some_and(|m| !m.is_empty()),
        "marks"
    );
    // `includeGreeks` adds each option's Greeks and nothing else.
    assert!(
        marks["marks"]
            .as_array()
            .is_some_and(|m| m.iter().all(|r| r.get("greeks").is_none())),
        "{marks}"
    );
    for bad in ["yes", "true&includeGreeks=true"] {
        let url = format!("/api/v1/marks?includeGreeks={bad}");
        let (code, body) = http(addr, &url);
        assert_eq!((code, body["param"].as_str()), (400, Some("includeGreeks")));
        conforms(&doc, "/api/v1/marks", 400, &body);
    }

    // The error answers.
    for (path, url, token, want) in [
        (
            "/api/v1/instruments",
            "/api/v1/instruments",
            "no-such-token",
            401,
        ),
        (
            "/api/v1/book/{id}",
            "/api/v1/book/4000000000",
            "operator-token",
            404,
        ),
        (
            "/api/v1/candles/{key}",
            "/api/v1/candles/NO-SUCH",
            "operator-token",
            404,
        ),
        (
            "/api/v1/candles/{key}",
            "/api/v1/candles/1?tf=2m",
            "operator-token",
            400,
        ),
        (
            "/api/v1/trades/{id}",
            "/api/v1/trades/1?limit=x",
            "operator-token",
            400,
        ),
        ("/api/v1/index", "/api/v1/index", "operator-token", 503),
        (
            "/api/v1/triggers",
            "/api/v1/triggers",
            "operator-token",
            403,
        ),
        // After the seal the venue does not answer: 503.
        ("/api/v1/triggers", "/api/v1/triggers", "account-token", 503),
        ("/api/v1/equity", "/api/v1/equity", "account-token", 503),
        ("/api/v1/equity", "/api/v1/equity", "operator-token", 403),
    ] {
        let (code, body) = http_as(addr, url, token);
        assert_eq!(code, want, "{url}");
        conforms(&doc, path, code, &body);
    }
    // The JSON of a parameter that is not valid names it (QA P4).
    for (path, url, param) in [
        ("/api/v1/book/{id}", "/api/v1/book/abc", "id"),
        ("/api/v1/book/{id}", "/api/v1/book/1?orders=1", "orders"),
        ("/api/v1/trades/{id}", "/api/v1/trades/abc", "id"),
        ("/api/v1/trades/{id}", "/api/v1/trades/1?limit=-1", "limit"),
    ] {
        let (code, body) = http_as(addr, url, "operator-token");
        assert_eq!(
            (code, &body["reason"], &body["param"]),
            (400, &json!("Unsupported"), &json!(param)),
            "{url}: {body}"
        );
        assert!(body["detail"].is_string(), "{url}: {body}");
        conforms(&doc, path, code, &body);
    }
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// A run behind an edge that writes the history store at `db` (XM9-M1b):
/// feed 1 is the history feed, feed 2 is `SLOW_NS` behind it. Returns
/// once both feeds' REST views reached the run's last release.
struct HistoryEdge {
    server: WsServer,
    hub: std::thread::JoinHandle<Hub>,
    sender: xynthex_gateway::hub::NoticeSink<Out>,
    writer: xynthex_history::WriterHandle,
}

fn history_run(cfg: &RFullConfig, run_id: &str, db: &std::path::Path, keep_s: u64) -> HistoryEdge {
    let settings = xynthex_history::Settings {
        commit_ms: 1,
        ..xynthex_history::Settings::at(db.to_owned())
    };
    let (writer_tx, writer) = xynthex_history::spawn(settings).expect("the store opens");
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let server = WsServer::start(
        WsConfig {
            tokens: Tokens::new([
                ("operator-token".to_owned(), Role::Operator { feed: 1 }),
                ("slow-token".to_owned(), Role::Operator { feed: 2 }),
            ])
            .expect("no empty token"),
            feeds: vec![1, 2],
            candle_history_s: keep_s,
            history: Some(xynthex_ws::config::HistoryConfig {
                feed: 1,
                sender: writer_tx,
                reader: Arc::new(xynthex_history::Reader::new(db)),
            }),
            ..WsConfig::default()
        },
        RunInfo {
            run_id: run_id.to_owned(),
            clock: Some(xynthex_ws::RunClock {
                start_t: cfg.start,
                end_t: cfg.end(),
                k: Published::new("1").expect("decimal"),
                state: Arc::new(xynthex_ws::RunState::new()),
            }),
            ..run_info()
        },
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    for token in ["operator-token", "slow-token"] {
        let mirrored = (0..BOUND.as_millis()).any(|_| {
            http_as(addr, "/api/v1/instruments", token).0 == 200 || {
                std::thread::sleep(Duration::from_millis(1));
                false
            }
        });
        assert!(mirrored, "the REST mirror's snapshot");
    }
    let _ = run_with_hub(cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    for token in ["operator-token", "slow-token"] {
        let caught_up = (0..BOUND.as_millis()).any(|_| {
            let (_, r) = http_as(addr, "/api/v1/run", token);
            let (code, v) = http_as(addr, "/api/v1/instruments", token);
            if code == 200 && v["feedSeq"] == r["feedSeq"] && r["sealed"] == json!(true) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
            false
        });
        assert!(caught_up, "{token}: the REST view reached the last release");
    }
    HistoryEdge {
        server,
        hub,
        sender,
        writer,
    }
}

impl HistoryEdge {
    fn stop(self) {
        self.server.stop();
        drop(self.sender);
        let _ = self.hub.join();
        self.writer.close();
    }
}

fn two_feeds() -> Vec<ExternalFeedSpec> {
    let mut f = feeds();
    f.push(ExternalFeedSpec {
        id: 2,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(SLOW_NS)),
        conflation: Conflation::EveryDelta,
    });
    f
}

/// XM9-M1b (`docs/design/history-store.md` sections 6 and 10): a second
/// run reads the first run's bars from the store before its start, the
/// coarse timeframes fold both, a view that trimmed its window is
/// completed from the store, a symbol of an earlier run is answered from
/// the store and listed in `past`, and a slower feed's index stops at
/// what that feed released.
#[test]
fn the_history_store_answers_across_runs_and_feeds() {
    let num = |v: &Value| {
        v.as_str()
            .expect("decimal string")
            .parse::<u128>()
            .expect("number")
    };
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ws-edge-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let db = dir.join("history.db");
    let mut first = RFullConfig::rm3_days(7, 1);
    first.external_feeds = two_feeds();
    assert!(first.start.0 > 60 * NS, "room before the first run");
    // An earlier run's symbol, before the first run.
    {
        let mut s = xynthex_history::Store::open(
            xynthex_history::Settings::at(db.clone()),
            Arc::new(xynthex_history::Status::default()),
        )
        .expect("open");
        let t = first.start.0 - 30 * NS;
        let old = |t: u64| xynthex_history::Listing {
            symbol: "OLD-SYM".into(),
            kind: "Spot".into(),
            underlying: "OLD".into(),
            quote: "USDC".into(),
            expiry: 0,
            strike: None,
            put_call: "None".into(),
            tick: "0.5".into(),
            lot: "0.01".into(),
            contract_size: "1".into(),
            settlement: "USDC".into(),
            min_qty: 1,
            max_qty: 1_000,
            fee_schedule: 0,
            listing_time: 0,
            settlement_window: None,
            t,
            id: 9_999,
        };
        // Run 0 and then run 0b, which goes back 10 s: segment 1, the
        // current one; segment 0 keeps run 0's trade.
        s.apply(&xynthex_history::Release {
            run_id: "run-0".into(),
            run_start: t - NS,
            release_t: t + 1,
            events: vec![
                xynthex_history::Event::Listed(Box::new(xynthex_history::Listing {
                    symbol: "OLD-SYM".into(),
                    kind: "Spot".into(),
                    underlying: "OLD".into(),
                    quote: "USDC".into(),
                    expiry: 0,
                    strike: None,
                    put_call: "None".into(),
                    tick: "0.5".into(),
                    lot: "0.01".into(),
                    contract_size: "1".into(),
                    settlement: "USDC".into(),
                    min_qty: 1,
                    max_qty: 1_000,
                    fee_schedule: 0,
                    listing_time: 0,
                    settlement_window: None,
                    t: t - NS,
                    id: 9_999,
                })),
                xynthex_history::Event::Trade {
                    symbol: "OLD-SYM".into(),
                    t,
                    price: 40,
                    qty: 3,
                },
            ],
        })
        .expect("apply");
        let back = t - 10 * NS;
        s.apply(&xynthex_history::Release {
            run_id: "run-0b".into(),
            run_start: back,
            release_t: back + 1,
            events: vec![
                xynthex_history::Event::Listed(Box::new(old(back))),
                xynthex_history::Event::Trade {
                    symbol: "OLD-SYM".into(),
                    t: back,
                    price: 41,
                    qty: 1,
                },
            ],
        })
        .expect("apply");
        s.close().expect("close");
    }
    history_run(&first, "run-1", &db, 1_000_000).stop();

    // The second run continues the first; its view keeps 2 s only.
    let mut second = RFullConfig::rm3_days(8, 1);
    second.external_feeds = two_feeds();
    second.start = first.end();
    let edge = history_run(&second, "run-2", &db, 2);
    let addr = edge.server.addr();
    let start = u128::from(second.start.0);
    let doc = served_openapi(addr);
    let (_, instruments) = http(addr, "/api/v1/instruments");
    let (id, symbol, total) = instruments["instruments"]
        .as_array()
        .expect("instruments")
        .iter()
        .filter_map(|i| {
            let id = i["instrument"].as_u64()?;
            let (code, page) = http(addr, &format!("/api/v1/candles/{id}"));
            (code == 200).then(|| {
                (
                    id,
                    i["symbol"].as_str().unwrap_or_default().to_owned(),
                    num(&page["totalVolume"]),
                )
            })
        })
        .max_by_key(|(_, _, v)| *v)
        .expect("an instrument");
    assert!(total > 0, "a traded instrument");
    // The run's bars, the trimmed seconds from the store, sum to its
    // totals; the first run's bars come before its start.
    let page = (0..BOUND.as_millis())
        .find_map(|_| {
            let (code, page) = http(addr, &format!("/api/v1/candles/{id}"));
            let own: u128 = page["bars"]
                .as_array()
                .expect("bars")
                .iter()
                .filter(|b| num(&b["t"]) >= start)
                .map(|b| num(&b["volume"]))
                .sum();
            if code == 200 && own == total {
                return Some(page);
            }
            std::thread::sleep(Duration::from_millis(1));
            None
        })
        .expect("the run's trimmed seconds answered from the store");
    let bars = page["bars"].as_array().expect("bars");
    // Some symbol traded in both runs: its answer holds the first run's
    // bars, from the store, before the second run's.
    let both = instruments["instruments"]
        .as_array()
        .expect("instruments")
        .iter()
        .filter_map(|i| i["instrument"].as_u64())
        .filter_map(|id| {
            let (_, p) = http(addr, &format!("/api/v1/candles/{id}"));
            let ts: Vec<u128> = p["bars"].as_array()?.iter().map(|b| num(&b["t"])).collect();
            (ts.iter().any(|t| *t < start) && ts.iter().any(|t| *t >= start)).then_some(ts)
        })
        .collect::<Vec<_>>();
    assert!(!both.is_empty(), "the first run's bars, from the store");
    for ts in &both {
        assert!(ts.windows(2).all(|w| w[0] < w[1]), "ascending: {ts:?}");
    }
    assert_eq!(page["runStart"], json!(start.to_string()));
    conforms(&doc, "/api/v1/candles/{key}", 200, &page);
    let all: u128 = bars.iter().map(|b| num(&b["volume"])).sum();
    let ts: Vec<u128> = bars.iter().map(|b| num(&b["t"])).collect();
    assert!(
        ts.windows(2).all(|w| w[0] < w[1]),
        "ascending, no bar twice"
    );
    for tf in ["1m", "1h", "1d"] {
        let (code, coarse) = http(addr, &format!("/api/v1/candles/{symbol}?tf={tf}"));
        assert_eq!(code, 200, "{tf}");
        let v: u128 = coarse["bars"]
            .as_array()
            .expect("bars")
            .iter()
            .map(|b| num(&b["volume"]))
            .sum();
        assert_eq!(v, all, "{tf}: the fold of both runs");
    }
    // An earlier run's symbol: in `past`, its bars from the store.
    for token in ["operator-token", "slow-token"] {
        let (code, listed) = http_as(addr, "/api/v1/instruments?status=all", token);
        assert_eq!(code, 200);
        let past: Vec<&str> = listed["past"]
            .as_array()
            .expect("past")
            .iter()
            .filter_map(|p| p["symbol"].as_str())
            .collect();
        // The earlier run's symbol, and the first run's that the second
        // does not list (its expired options).
        assert!(past.contains(&"OLD-SYM"), "{token}: {past:?}");
        conforms(&doc, "/api/v1/instruments", 200, &listed);
        let (code, old) = http_as(addr, "/api/v1/candles/OLD-SYM", token);
        assert_eq!(code, 200);
        conforms(&doc, "/api/v1/candles/{key}", 200, &old);
        assert_eq!(old["instrument"], Value::Null);
        assert_eq!(old["bars"].as_array().map(Vec::len), Some(1));
        assert!(old["releaseT"].is_string());
    }
    assert_eq!(http(addr, "/api/v1/candles/NO-SUCH-SYM").0, 404);
    // `?segment=`: an earlier segment as written; the current one, a
    // later one or a bad value is 400; a symbol the segment lacks, 404.
    let (code, seg0) = http(addr, "/api/v1/candles/OLD-SYM?segment=0");
    assert_eq!(code, 200, "{seg0}");
    assert_eq!(seg0["segment"], json!("0"));
    conforms(&doc, "/api/v1/candles/{key}", 200, &seg0);
    let bars = seg0["bars"].as_array().expect("bars");
    assert_eq!(bars.len(), 1, "run 0's trade, which the lineage hides");
    assert_eq!(bars[0]["close"], json!("40"));
    let (_, lineage) = http(addr, "/api/v1/candles/OLD-SYM");
    assert_eq!(lineage["bars"][0]["close"], json!("41"), "run 0b's");
    let (_, bad) = http(addr, "/api/v1/candles/OLD-SYM?segment=x");
    assert_eq!(bad["param"], "segment", "{bad}");
    let (code, bad) = http(addr, "/api/v1/index?segment=x");
    assert_eq!((code, &bad["param"]), (400, &serde_json::json!("segment")));
    for q in ["segment=1", "segment=2", "segment=x"] {
        assert_eq!(
            http(addr, &format!("/api/v1/candles/OLD-SYM?{q}")).0,
            400,
            "{q}"
        );
        assert_eq!(http(addr, &format!("/api/v1/index?{q}")).0, 400, "{q}");
    }
    assert_eq!(http(addr, "/api/v1/candles/NO-SUCH-SYM?segment=0").0, 404);
    let (code, ix0) = http(addr, "/api/v1/index?segment=0");
    assert_eq!(code, 200);
    assert!(ix0["bars"].as_array().is_some_and(Vec::is_empty));
    conforms(&doc, "/api/v1/index", 200, &ix0);
    // Feed isolation: the slow feed's index stops at what it released.
    let index = |token: &str| {
        (0..BOUND.as_millis())
            .find_map(|_| {
                let (code, v) = http_as(addr, "/api/v1/index?tf=1s&limit=2000", token);
                if code == 200 && v["bars"].as_array().is_some_and(|b| !b.is_empty()) {
                    return Some(v);
                }
                std::thread::sleep(Duration::from_millis(1));
                None
            })
            .expect("the index is stored")
    };
    let fast = index("operator-token");
    let slow = index("slow-token");
    let (_, slow_run) = http_as(addr, "/api/v1/run", "slow-token");
    let slow_release = num(&slow_run["releaseT"]);
    for b in slow["bars"].as_array().expect("bars") {
        assert!(
            num(&b["t"]) + u128::from(NS) + u128::from(SLOW_NS) <= slow_release,
            "a value the slow feed released: {b}"
        );
    }
    assert!(
        fast["bars"].as_array().map(Vec::len) > slow["bars"].as_array().map(Vec::len),
        "the fast feed released more"
    );
    assert!(fast["gaps"].as_array().is_some_and(Vec::is_empty));
    conforms(&doc, "/api/v1/index", 200, &fast);
    conforms(&doc, "/api/v1/index", 200, &slow);
    assert_eq!(http(addr, "/api/v1/index?tf=2m").0, 400);
    let (_, status) = http(addr, "/api/v1/status");
    assert_eq!(status["history"]["state"], json!("ok"));
    assert_eq!(status["history"]["dropped"], json!("0"));
    assert_eq!(status["history"]["restartStreak"], json!("0"));
    conforms(&doc, "/api/v1/status", 200, &status);
    edge.stop();
}

/// XM9-M1b (review M2): the history feed's REST view dropped mid run
/// while releases go on. Its resubscribe is held back a simulated day, so
/// releases are lost; the store records a `resubscribe` gap over them and
/// every instrument listed meanwhile is in the store's `instruments`.
#[test]
fn a_dropped_rest_view_records_the_outage_and_lists_again() {
    use std::sync::Mutex;
    use xynthex_driver::scheduler::{ClockMode, Wait};

    /// Passes every request; captures the history feed's first queue and
    /// holds its next subscribe until released.
    struct Faulty {
        hub: xynthex_gateway::hub::RequestSender<Out>,
        first: Mutex<Option<Outbound<Arc<MdMessage>>>>,
        hold: std::sync::atomic::AtomicBool,
        held: Mutex<Option<HubRequest>>,
    }
    impl xynthex_ws::HubPort for Faulty {
        fn request(&self, r: HubRequest) -> Result<(), xynthex_gateway::hub::RequestRefused> {
            if let HubRequest::Subscribe { feed: 1, queue, .. } = &r {
                let mut first = self.first.lock().expect("lock");
                if first.is_none() {
                    *first = Some(queue.clone());
                } else if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
                    *self.held.lock().expect("lock") = Some(r);
                    return Ok(());
                }
            }
            self.hub.try_send(r)
        }
    }
    impl Faulty {
        fn release(&self) {
            self.hold.store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some(r) = self.held.lock().expect("lock").take() {
                self.hub.try_send(r).expect("the hub takes the subscribe");
            }
        }
    }
    /// As fast as possible; drops the view at `t1`, lets it back at `t2`.
    struct Outage {
        port: Arc<Faulty>,
        t1: u64,
        t2: u64,
        step: u8,
        addr: std::net::SocketAddr,
        before: Vec<String>,
    }
    impl ClockMode for Outage {
        fn wait_until(&mut self, t: xynthex_types::SimTime) -> Wait {
            if self.step == 0 && t.0 >= self.t1 {
                self.step = 1;
                let (_, v) = http(self.addr, "/api/v1/instruments");
                self.before = v["instruments"]
                    .as_array()
                    .expect("instruments")
                    .iter()
                    .filter_map(|i| i["symbol"].as_str().map(str::to_owned))
                    .collect();
                let q = self.port.first.lock().expect("lock").clone();
                q.expect("the view subscribed").drop_now();
            }
            if self.step == 1 && t.0 >= self.t2 {
                self.step = 2;
                // The view noticed the drop and asked again.
                let asked = (0..BOUND.as_millis()).any(|_| {
                    self.port.held.lock().expect("lock").is_some() || {
                        std::thread::sleep(Duration::from_millis(1));
                        false
                    }
                });
                assert!(asked, "the view resubscribes");
                self.port.release();
            }
            Wait::Reached
        }
    }

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ws-edge-resubscribe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let db = dir.join("history.db");
    let mut cfg = RFullConfig::rm3_days(9, 4);
    cfg.external_feeds = feeds();
    let day = xynthex_scenarios::rfull::RM3_DAY.0;
    let (t1, t2) = (cfg.start.0 + day + day / 2, cfg.start.0 + 2 * day + day / 2);
    let settings = xynthex_history::Settings {
        commit_ms: 1,
        ..xynthex_history::Settings::at(db.clone())
    };
    let (writer_tx, writer) = xynthex_history::spawn(settings).expect("the store opens");
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 64);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let port = Arc::new(Faulty {
        hub: req_tx,
        first: Mutex::new(None),
        hold: std::sync::atomic::AtomicBool::new(true),
        held: Mutex::new(None),
    });
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            history: Some(xynthex_ws::config::HistoryConfig {
                feed: 1,
                sender: writer_tx,
                reader: Arc::new(xynthex_history::Reader::new(&db)),
            }),
            ..WsConfig::default()
        },
        RunInfo {
            run_id: "run-m2".to_owned(),
            clock: Some(xynthex_ws::RunClock {
                start_t: cfg.start,
                end_t: cfg.end(),
                k: Published::new("1").expect("decimal"),
                state: Arc::new(xynthex_ws::RunState::new()),
            }),
            ..run_info()
        },
        Arc::clone(&port) as Arc<dyn xynthex_ws::HubPort>,
    )
    .expect("server");
    let addr = server.addr();
    let mirrored = (0..BOUND.as_millis()).any(|_| {
        http(addr, "/api/v1/instruments").0 == 200 || {
            std::thread::sleep(Duration::from_millis(1));
            false
        }
    });
    assert!(mirrored, "the REST mirror's snapshot");
    let mut mode = Outage {
        port: Arc::clone(&port),
        t1,
        t2,
        step: 0,
        addr,
        before: Vec::new(),
    };
    let _ = run_with_hub(&cfg, &mut mode, false, HostOptions::BENCH, &mut sender);
    assert_eq!(mode.step, 2, "the outage ran");
    let caught_up = (0..BOUND.as_millis()).any(|_| {
        let (_, r) = http(addr, "/api/v1/run");
        let (code, v) = http(addr, "/api/v1/instruments");
        if code == 200 && v["feedSeq"] == r["feedSeq"] && r["sealed"] == json!(true) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(1));
        false
    });
    assert!(caught_up, "the new view reached the last release");
    server.stop();
    drop(sender);
    let last: Vec<String> = hub
        .join()
        .expect("hub")
        .feed(1)
        .expect("feed")
        .state()
        .instruments
        .values()
        .map(|v| v.spec.spec().symbol.clone())
        .collect();
    writer.close();

    let r = xynthex_history::Reader::new(&db);
    let gaps: Vec<_> = r
        .gaps(0, u64::MAX)
        .expect("gaps")
        .into_iter()
        .filter(|g| g.reason == "resubscribe")
        .collect();
    assert_eq!(gaps.len(), 1, "{gaps:?}");
    let (from, to) = (gaps[0].from, gaps[0].to);
    assert!(
        from < t1 && to >= t2 - NS && to < t2 + day,
        "{from} {to} {t1} {t2}"
    );
    // The instruments listed in the outage: in the hub's final view, and
    // in the store.
    let stored: BTreeMap<String, u64> = r
        .instruments()
        .expect("instruments")
        .into_iter()
        .map(|i| (i.listing.symbol, i.listing.t))
        .collect();
    for sym in &last {
        assert!(
            stored.contains_key(sym),
            "{sym}: the hub lists it, the store does not"
        );
    }
    let during: Vec<&String> = last
        .iter()
        .filter(|s| !mode.before.contains(s) && stored[*s] == to)
        .collect();
    assert!(
        !during.is_empty(),
        "an instrument listed in the outage, written by the resync at its end"
    );
}

/// XM9-M1b: a store that did not open is `failed` in the status and its
/// routes answer 503; a store needs the run's clock.
#[test]
fn a_store_that_did_not_open_answers_503() {
    let e = xynthex_history::HistoryError::Corrupt("test".into());
    let (_sender, req_tx, _notices) = inbox::<Out>(64, 64);
    let history = xynthex_ws::config::HistoryConfig {
        feed: 1,
        sender: xynthex_history::HistorySender::not_opened(&e),
        reader: Arc::new(xynthex_history::Reader::new(std::path::Path::new(
            "/nonexistent",
        ))),
    };
    let cfg = WsConfig {
        tokens: tokens(),
        feeds: vec![1],
        history: Some(history),
        ..WsConfig::default()
    };
    assert!(matches!(
        WsServer::start(cfg.clone(), run_info(), Arc::new(req_tx.clone())),
        Err(xynthex_ws::StartError::HistoryWithoutClock)
    ));
    let server = WsServer::start(
        cfg,
        RunInfo {
            clock: Some(xynthex_ws::RunClock {
                start_t: xynthex_types::SimTime(NS),
                end_t: xynthex_types::SimTime(2 * NS),
                k: Published::new("1").expect("decimal"),
                state: Arc::new(xynthex_ws::RunState::new()),
            }),
            ..run_info()
        },
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    assert_eq!(http(addr, "/api/v1/index").0, 503);
    assert_eq!(http(addr, "/api/v1/index?segment=0").0, 503);
    assert_eq!(http(addr, "/api/v1/candles/X?segment=0").0, 503);
    assert_eq!(http(addr, "/api/v1/instruments?status=all").0, 503);
    let (_, status) = http(addr, "/api/v1/status");
    assert_eq!(status["history"]["state"], json!("failed"));
    server.stop();
}

// ----- Limits, deadlines, the hub port -----

/// A hub port that records the feed unsubscribes and can refuse or drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Every request to the hub.
    Pass,
    /// Every request refused: the request queue is full.
    RefuseAll,
    /// A subscribe accepted but never answered (its reply dropped).
    NoAnswer,
}

struct Recording {
    hub: Option<xynthex_gateway::hub::RequestSender<Out>>,
    mode: Mode,
    unsubscribed: Arc<std::sync::Mutex<Vec<u32>>>,
}

impl xynthex_ws::HubPort for Recording {
    fn request(&self, r: HubRequest) -> Result<(), xynthex_gateway::hub::RequestRefused> {
        if let HubRequest::Unsubscribe(xynthex_gateway::hub::Subscription::Feed { feed, .. }) = &r {
            self.unsubscribed.lock().expect("lock").push(*feed);
        }
        match (self.mode, &self.hub) {
            (Mode::RefuseAll, _) => Err(xynthex_gateway::hub::RequestRefused::Full),
            (Mode::NoAnswer, _) if matches!(r, HubRequest::Subscribe { .. }) => Ok(()),
            (_, Some(h)) => h.try_send(r),
            (_, None) => Ok(()),
        }
    }
}

/// The slow feed's latency, simulated ns.
const SLOW_NS: u64 = 3_000_000_000;

fn http(addr: std::net::SocketAddr, path: &str) -> (u16, Value) {
    http_as(addr, path, "operator-token")
}

fn http_as(addr: std::net::SocketAddr, path: &str, token: &str) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt")
}

/// W5, W8, W4: a full hub queue and an unanswered subscribe are
/// `IngressFull:hub` then close on WS and 503 on REST; the unanswered
/// subscribe is unsubscribed anyway; a closed connection sends
/// `HubRequest::Unsubscribe`.
#[test]
fn hub_unavailable_and_unsubscribe() {
    let start = |mode: Mode, hub: Option<xynthex_gateway::hub::RequestSender<Out>>| {
        let unsubscribed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let port = Recording {
            hub,
            mode,
            unsubscribed: Arc::clone(&unsubscribed),
        };
        let server = WsServer::start(
            WsConfig {
                tokens: tokens(),
                feeds: vec![1],
                // The no-answer port drops the reply: the edge sees it at
                // once, never by this timeout.
                hub_answer_timeout: Duration::from_secs(3_600),
                ..WsConfig::default()
            },
            run_info(),
            Arc::new(port),
        )
        .expect("server");
        (server, unsubscribed)
    };
    let refused = r#"{"type":"error","reason":"IngressFull:hub"}"#;
    for mode in [Mode::RefuseAll, Mode::NoAnswer] {
        let (server, unsubscribed) = start(mode, None);
        let addr = server.addr();
        rt().block_on(async {
            let mut ws = client(addr, "operator-token").await;
            assert!(
                next_text(&mut ws)
                    .await
                    .is_some_and(|t| t.contains("welcome"))
            );
            assert_eq!(next_text(&mut ws).await.as_deref(), Some(refused));
            assert_eq!(next_text(&mut ws).await, None, "closed");
        });
        let (code, body) = http(addr, "/api/v1/instruments");
        assert_eq!(
            (code, body["reason"].as_str()),
            (503, Some("IngressFull:hub"))
        );
        // The open triggers need the hub: refused or unanswered, 503.
        let (code, _) = http_as(addr, "/api/v1/triggers", "account-token");
        assert_eq!(code, 503, "{mode:?}");
        let feeds = unsubscribed.lock().expect("lock").clone();
        if mode == Mode::NoAnswer {
            assert!(
                feeds.contains(&1),
                "an unanswered subscribe is unsubscribed (W8)"
            );
        }
        server.stop();
    }

    let (sender, req_tx, notices) = inbox::<Out>(4, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let (server, unsubscribed) = start(Mode::Pass, Some(req_tx));
    let addr = server.addr();
    rt().block_on(async {
        let mut ws = client(addr, "operator-token").await;
        assert!(
            next_text(&mut ws)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        ws.send(Message::text(
            r#"{"type":"subscribe","id":1,"scope":"all"}"#,
        ))
        .await
        .expect("sub");
        assert!(
            next_text(&mut ws)
                .await
                .is_some_and(|t| t.contains("subscribed"))
        );
        ws.close(None).await.expect("close");
        while next_text(&mut ws).await.is_some() {}
        // The REST view subscribed too; the WS connection adds one more.
        // The bound only turns a hang into a failure.
        for _ in 0..BOUND.as_millis() {
            if unsubscribed.lock().expect("lock").contains(&1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    assert!(
        unsubscribed.lock().expect("lock").contains(&1),
        "a closed connection sends Unsubscribe (W4)"
    );
    // GET /api/v1/triggers (XM8-15b): the operator has no account, and an
    // account the hub keeps no store for is not external; both 403.
    for token in ["operator-token", "account-token"] {
        let (code, body) = http_as(addr, "/api/v1/triggers", token);
        assert_eq!(
            (code, body["reason"].as_str()),
            (403, Some("NotExternal")),
            "{token}"
        );
    }
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// W1, W2: a message over `ws_max_message` closes the connection; silent
/// sockets and an idle keep-alive connection are closed by `auth_timeout`
/// from accept, freeing the cap.
#[test]
fn limits_and_deadlines() {
    use std::io::{Read, Write};
    let (server, hub, sender) = idle_server(2, BOUND);
    let addr = server.addr();
    rt().block_on(async {
        let mut ws = client(addr, "operator-token").await;
        assert!(
            next_text(&mut ws)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        let big = format!(
            r#"{{"type":"subscribe","id":1,"scope":"instruments","instruments":[{}]}}"#,
            vec!["1"; 40_000].join(",")
        );
        assert!(big.len() > 64 * 1024);
        let _ = ws.send(Message::text(big)).await;
        // A close, waited for explicitly: silence is not a close.
        let closed = until_closed(&mut ws, |t| assert!(t.contains("heartbeat"), "{t}")).await;
        assert!(closed, "a message over ws_max_message closes (W1)");
    });

    server.stop();
    drop(sender);
    let _ = hub.join();

    // W2 on a server with a short hello deadline. Only silent clients and
    // clients that retry, as one that comes back would, meet it: no live
    // client races the deadline, and nothing waits a fixed time for it.
    let (server, hub, sender) = idle_server(2, Duration::from_millis(300));
    let addr = server.addr();

    // A WS connection with no hello is closed, waited for explicitly.
    rt().block_on(async {
        let (mut silent, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        assert!(
            until_closed(&mut silent, |t| panic!("a frame before any hello: {t}")).await,
            "closed after the deadline"
        );
    });

    // Two silent sockets take the whole cap, then are closed by the deadline.
    let a = std::net::TcpStream::connect(addr).expect("a");
    let b = std::net::TcpStream::connect(addr).expect("b");
    // A new connection is welcomed once the deadline freed the cap; the
    // bound only turns a hang into a failure.
    let freed = rt().block_on(async {
        tokio::time::timeout(BOUND, async {
            loop {
                if let Ok((mut ws, _)) =
                    tokio_tungstenite::connect_async(format!("ws://{addr}/ws")).await
                {
                    let _ = ws
                        .send(Message::text(
                            r#"{"type":"hello","protocol":1,"token":"operator-token"}"#,
                        ))
                        .await;
                    if next_text(&mut ws)
                        .await
                        .is_some_and(|t| t.contains("welcome"))
                    {
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .is_ok()
    });
    assert!(freed, "silent sockets freed the cap (W2)");
    drop((a, b));

    // An idle keep-alive REST connection is closed too. A request that
    // missed the deadline on a loaded runner is sent again on a new
    // connection; the bound only turns a hang into a failure.
    let mut buf = [0u8; 4096];
    let mut k = (0..BOUND.as_millis())
        .find_map(|_| {
            let mut k = std::net::TcpStream::connect(addr).ok()?;
            k.set_read_timeout(Some(BOUND)).expect("timeout");
            let answered = write!(
                k,
                "GET /api/v1/run HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer operator-token\r\n\r\n"
            )
            .is_ok()
                && k.read(&mut buf).is_ok_and(|n| n > 0 && buf.starts_with(b"HTTP/1.1 "));
            if answered {
                return Some(k);
            }
            std::thread::sleep(Duration::from_millis(1));
            None
        })
        .expect("the answer");
    let mut rest = Vec::new();
    let closed = loop {
        match k.read(&mut buf) {
            Ok(0) => break true,
            Ok(n) => rest.extend_from_slice(&buf[..n]),
            Err(_) => break false,
        }
    };
    assert!(closed, "an idle keep-alive connection is closed (W2)");
    server.stop();
    drop(sender);
    let _ = hub.join();
}

/// A subscriber the hub drops as slow (8.3) is closed by the edge, not
/// left open on heartbeats.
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
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            outbound_capacity: 1,
            ..WsConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("rt");
    let mut ws = rt.block_on(async {
        let mut ws = client(addr, "operator-token").await;
        assert!(
            next_text(&mut ws)
                .await
                .is_some_and(|t| t.contains("welcome"))
        );
        ws.send(Message::text(
            r#"{"type":"subscribe","id":1,"scope":"all"}"#,
        ))
        .await
        .expect("sub");
        ws
    });
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let _ = hub.join();
    // A close, waited for explicitly: silence is not a close. It says why.
    let close = rt.block_on(async {
        loop {
            match tokio::time::timeout(BOUND, ws.next()).await {
                Ok(Some(Ok(Message::Close(f)))) => break f.expect("a code"),
                Ok(Some(Ok(_))) => {}
                other => panic!("no close frame: {other:?}"),
            }
        }
    });
    assert_eq!(
        (u16::from(close.code), close.reason.as_str()),
        (4009, "SlowConsumer")
    );
    server.stop();
}

/// On tokio's paused clock, the hello deadline counts
/// from accept, not from when the connection task starts (the upgrade). The
/// task starts `0.6 auth` after accept and the hello comes `0.6 auth` after
/// that: closed with no welcome.
#[test]
fn the_hello_deadline_counts_from_accept() {
    use axum::extract::ws::Message;
    use std::pin::Pin;
    use std::task::{Context, Poll};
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
    struct NoHub;
    impl xynthex_ws::HubPort for NoHub {
        fn request(&self, _: HubRequest) -> Result<(), xynthex_gateway::hub::RequestRefused> {
            Err(xynthex_gateway::hub::RequestRefused::Full)
        }
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("rt");
    rt.block_on(async {
        let auth = Duration::from_secs(10);
        let accepted = tokio::time::Instant::now();
        tokio::time::advance(auth * 6 / 10).await;
        let (to_server, from_client) =
            tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
        let rx = Box::pin(futures_util::stream::unfold(
            from_client,
            |mut r| async move { r.recv().await.map(|m| (m, r)) },
        ));
        let (out, mut sent) = tokio::sync::mpsc::unbounded_channel::<Message>();
        let conn = tokio::spawn(xynthex_ws::server::serve_socketless(
            WsConfig {
                tokens: tokens(),
                auth_timeout: auth,
                ..WsConfig::default()
            },
            run_info(),
            Arc::new(NoHub),
            Out(out),
            rx,
            accepted,
        ));
        // Let the task reach its wait for the hello before the clock moves.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(auth * 6 / 10).await;
        // And let it see its deadline pass before the hello arrives.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let _ = to_server.send(Ok(Message::Text(
            r#"{"type":"hello","protocol":1,"token":"operator-token"}"#.into(),
        )));
        conn.await.expect("the connection ended");
        let mut frames = Vec::new();
        while let Ok(m) = sent.try_recv() {
            frames.push(m);
        }
        assert!(
            !frames
                .iter()
                .any(|m| matches!(m, Message::Text(t) if t.contains("welcome"))),
            "a hello after auth_timeout from accept is not welcomed: {frames:?}"
        );
    });
}

// ----- Ported to WS: release order and held messages -----

/// The reviewer's probe on WS: with the snapshot written but messages still
/// held, a new release arrives; releases keep their `feedSeq` order (I17).
#[test]
fn probe_held_then_wake_keeps_release_order() {
    use xynthex_types::{Decimal, SimTime};
    let mut s = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 16,
            trades_kept: 10,
            run: run_info(),
        },
        Arc::new(tokens()),
    );
    let _ = s.on_client(r#"{"type":"hello","protocol":1,"token":"operator-token"}"#);
    let _ = s.on_snapshot(xynthex_gateway::feeds::ViewState::default());
    let _ = s.on_client(r#"{"type":"subscribe","id":1,"scope":"reference"}"#);
    assert!(s.busy());
    let rel = |k: u64| -> Vec<Arc<MdMessage>> {
        vec![
            Arc::new(MdMessage::Index {
                ref_seq: k,
                event_t: SimTime(k),
                index: xynthex_core::reference::IndexEvent {
                    t: SimTime(k),
                    value: Decimal::new(i64::try_from(k).expect("i64"), 0),
                    stale: false,
                    stale_count: 0,
                },
            }),
            Arc::new(MdMessage::ReleaseEnd {
                feed_seq: k,
                release_t: SimTime(k),
            }),
        ]
    };
    let mut out = Vec::new();
    for k in 1..=3 {
        for m in rel(k) {
            out.extend(s.on_hub(m));
        }
    }
    // One pump step, then a wake before the held messages are all out.
    out.extend(s.pump(2));
    for m in rel(4) {
        out.extend(s.on_hub(m));
    }
    out.extend(s.pump_all());
    let seqs: Vec<u64> = texts(out)
        .iter()
        .filter_map(|t| {
            let v: Value = serde_json::from_str(t).ok()?;
            (v["type"] == "releaseEnd").then(|| v["feedSeq"].as_str()?.parse().ok())?
        })
        .collect();
    assert_eq!(seqs, vec![1, 2, 3, 4], "releaseEnd feedSeq order");
}

/// On WS, without a clock: while a snapshot is written the
/// hub's messages stay in the connection's bounded queue (the wake branch
/// is off while busy), so a feed that fills it during the snapshot gets the
/// queue dropped (8.3), and the connection ends as a slow consumer. The
/// client's reads are gated by permits the test grants one at a time.
#[test]
#[allow(clippy::too_many_lines)] // one scenario
fn a_slow_snapshot_with_a_busy_feed_ends_as_a_slow_consumer() {
    use axum::extract::ws::Message;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll};
    use tokio::sync::{OwnedSemaphorePermit, Semaphore};
    use xynthex_gateway::feeds::ViewState;
    use xynthex_gateway::hub::RequestRefused;
    use xynthex_gateway::outbound::{OutboundState, PushRefused};
    use xynthex_ws::session::PUMP_FRAMES;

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
        unsubscribed: std::sync::atomic::AtomicBool,
    }
    impl xynthex_ws::HubPort for Fake {
        fn request(&self, r: HubRequest) -> Result<(), RequestRefused> {
            match r {
                HubRequest::Subscribe { queue, reply, .. } => {
                    *self.queue.lock().expect("lock") = Some(queue);
                    let _ = reply.send(Ok(Arc::clone(&self.view)));
                }
                HubRequest::Unsubscribe(_) => {
                    self.unsubscribed
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                _ => {}
            }
            Ok(())
        }
    }

    type Acquire = Pin<Box<dyn std::future::Future<Output = OwnedSemaphorePermit> + Send>>;
    /// The client: each frame waits for a permit, then its type is recorded.
    struct Gated {
        permits: Arc<Semaphore>,
        acquiring: Option<Acquire>,
        frames: Arc<Mutex<Vec<String>>>,
    }
    impl futures_util::Sink<Message> for Gated {
        type Error = ();
        fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), ()>> {
            let permits = Arc::clone(&self.permits);
            let f = self.acquiring.get_or_insert_with(|| {
                Box::pin(async move { permits.acquire_owned().await.expect("open") })
            });
            match f.as_mut().poll(cx) {
                Poll::Ready(p) => {
                    p.forget();
                    self.acquiring = None;
                    Poll::Ready(Ok(()))
                }
                Poll::Pending => Poll::Pending,
            }
        }
        fn start_send(self: Pin<&mut Self>, m: Message) -> Result<(), ()> {
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(&t).expect("JSON");
                self.frames
                    .lock()
                    .expect("lock")
                    .push(v["type"].as_str().unwrap_or("").to_owned());
            }
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Ready(Ok(()))
        }
    }

    let fake = Arc::new(Fake {
        view,
        queue: Mutex::new(None),
        unsubscribed: std::sync::atomic::AtomicBool::new(false),
    });
    let permits = Arc::new(Semaphore::new(0));
    let frames: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let rt = rt();
    rt.block_on(async {
        let (to_server, from_client) =
            tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
        to_server
            .send(Ok(Message::text(
                r#"{"type":"hello","protocol":1,"token":"operator-token"}"#,
            )))
            .expect("hello");
        to_server
            .send(Ok(Message::text(
                r#"{"type":"subscribe","id":1,"scope":"all"}"#,
            )))
            .expect("sub");
        let rx = Box::pin(futures_util::stream::unfold(
            from_client,
            |mut r| async move { r.recv().await.map(|m| (m, r)) },
        ));
        let conn = tokio::spawn(xynthex_ws::server::serve_socketless(
            WsConfig {
                tokens: tokens(),
                outbound_capacity: 4,
                ..WsConfig::default()
            },
            run_info(),
            Arc::clone(&fake) as Arc<dyn xynthex_ws::HubPort>,
            Gated {
                permits: Arc::clone(&permits),
                acquiring: None,
                frames: Arc::clone(&frames),
            },
            rx,
            tokio::time::Instant::now(),
        ));
        let seen = |t: &str| {
            frames
                .lock()
                .expect("lock")
                .iter()
                .filter(|f| *f == t)
                .count()
        };
        let step = || async {
            let n = frames.lock().expect("lock").len();
            permits.add_permits(1);
            while frames.lock().expect("lock").len() == n {
                tokio::task::yield_now().await;
            }
        };
        // The welcome, the ack and a few snapshot frames: busy.
        while seen("instrumentDefinition") < 3 {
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
        // The rest of the first pump batch and the first frame of the next.
        let first = seen("instrumentDefinition");
        while seen("instrumentDefinition") <= first + PUMP_FRAMES {
            step().await;
        }
        assert!(
            matches!(push(5), Err(PushRefused::Overflow)),
            "the queue was not drained"
        );
        assert_eq!(queue.state(), OutboundState::Dropped);
        permits.add_permits(1 << 20);
        conn.await.expect("the connection ended");
        drop(to_server);
    });
    assert!(
        fake.unsubscribed.load(std::sync::atomic::Ordering::SeqCst),
        "Unsubscribe on the close"
    );
}

/// A GET with no `Authorization` header.
fn http_public(addr: std::net::SocketAddr, path: &str) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("");
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// Reads text frames until one has `type` `want`, within [`BOUND`].
async fn until_type(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    want: &str,
    pred: impl Fn(&Value) -> bool,
) -> Value {
    loop {
        let text = next_text(ws).await.expect("a frame before the close");
        let v: Value = serde_json::from_str(&text).expect("JSON");
        if v["type"] == want && pred(&v) {
            return v;
        }
    }
}

/// XM8-BE1 items 2 to 4 (gateway.md 13.8.1 to 13.8.3): the welcome carries
/// the run's times; `runStatus` carries the driver's `k`, lag and late
/// count, the phase, the reached time and the wall times, and follows a
/// change; `/api/v1/run` adds them; `/api/v1/status` answers with no token
/// and names no account; once the run is over a connection's subscribe is
/// refused `RunEnded:sealing`, then `RunEnded`, not `IngressFull:hub`.
#[test]
#[allow(clippy::too_many_lines)] // one scenario
fn run_status_public_status_and_the_seal_reason() {
    use xynthex_driver::scheduler::{DriverStatus, HubSink, LagSample, RunEnd, RunResults, Speed};
    use xynthex_types::{Decimal, SimTime};
    use xynthex_ws::{Phase, RunClock, RunState};
    const START: u64 = 1_799_053_200_000_000_000;
    const END: u64 = START + 1_200_000_000_000;
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let state = Arc::new(RunState::new());
    let mut run = run_info();
    run.clock = Some(RunClock {
        start_t: SimTime(START),
        end_t: SimTime(END),
        k: Published::new("1").expect("decimal"),
        state: Arc::clone(&state),
    });
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            ..WsConfig::default()
        },
        run,
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    // Starting: the public status answers before the driver runs.
    let (code, body) = http_public(addr, "/api/v1/status");
    assert_eq!(code, 200);
    assert_eq!(body["phase"], "starting");
    assert_eq!(body["runId"], "test-run");
    assert_eq!(body["startT"], START.to_string());
    assert_eq!(body["endT"], END.to_string());
    assert!(body.get("startWall").is_none(), "{body}");
    for private in [
        "account",
        "accounts",
        "positions",
        "orders",
        "collateral",
        "feed",
    ] {
        assert!(body.get(private).is_none(), "{private}: {body}");
    }
    state.set_live(1_000);
    // A minute in at k = 2, 3 ms behind, 5 events late.
    let t = START + 60_000_000_000;
    sender.committed(1, SimTime(t), &[]).expect("hub");
    sender
        .status(&DriverStatus {
            lag: LagSample {
                wall: 0,
                current: 3_000_000,
                max: 3_000_000,
                late: 5,
            },
            k: Speed::new(Decimal::from(2)).expect("k"),
        })
        .expect("hub");
    rt().block_on(async {
        let mut ws = client(addr, "account-token").await;
        let welcome = until_type(&mut ws, "welcome", |_| true).await;
        assert_eq!(welcome["startT"], START.to_string());
        assert_eq!(welcome["endT"], END.to_string());
        let status = until_type(&mut ws, "runStatus", |v| v["k"] == "2").await;
        assert_eq!(status["lagNs"], "3000000");
        assert_eq!(status["lateCount"], "5");
        assert_eq!(status["sealed"], false);
        assert_eq!(status["phase"], "live");
        assert_eq!(status["t"], t.to_string());
        assert_eq!(status["startT"], START.to_string());
        assert_eq!(status["startWall"], "1000");
        // Nineteen simulated minutes left at k = 2: about 9.5 wall minutes.
        let end_wall: u64 = status["endWall"]
            .as_str()
            .expect("endWall")
            .parse()
            .expect("u64");
        let now = xynthex_ws::status::unix_now();
        assert!(end_wall > now + 9 * 60_000_000_000 && end_wall <= now + 570_000_000_000);
        // `Server` decodes the frame (the vectors' Rust side).
        let text = serde_json::to_string(&status).expect("json");
        assert!(serde_json::from_str::<Server>(&text).is_ok());
        // A speed change reaches the client as a new runStatus.
        sender
            .status(&DriverStatus {
                lag: LagSample {
                    wall: 0,
                    current: 0,
                    max: 0,
                    late: 5,
                },
                k: Speed::new(Decimal::new(5, 1)).expect("k"),
            })
            .expect("hub");
        until_type(&mut ws, "runStatus", |v| v["k"] == "0.5").await;
    });
    let (code, body) = http(addr, "/api/v1/run");
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["k"], "0.5");
    assert_eq!(body["lateCount"], "5");
    assert_eq!(body["phase"], "live");
    assert_eq!(body["runId"], "test-run");
    assert_eq!(body["endT"], END.to_string());
    let (_, body) = http_public(addr, "/api/v1/status");
    assert_eq!(
        (body["phase"].as_str(), body["k"].as_str()),
        (Some("live"), Some("0.5"))
    );
    // A connection that is there when the run ends.
    let watching = rt();
    let mut there = watching.block_on(async {
        let mut ws = client(addr, "operator-token").await;
        until_type(&mut ws, "runStatus", |_| true).await;
        ws
    });
    // The run ends: the driver's run is over, its files are written.
    state.set_sealing(2_000);
    sender
        .sealed(&RunResults {
            end: RunEnd::Completed { last_seq: 1 },
            last_seq: 1,
            final_t: Some(SimTime(t)),
        })
        .expect("hub");
    let _ = hub.join();
    // `runEnded`, then a close that says why (1001, going away).
    watching.block_on(async {
        until_type(&mut there, "runEnded", |_| true).await;
        let close = loop {
            match tokio::time::timeout(BOUND, there.next()).await {
                Ok(Some(Ok(Message::Close(f)))) => break f.expect("a code"),
                Ok(Some(Ok(_))) => {}
                other => panic!("no close frame: {other:?}"),
            }
        };
        assert_eq!(
            (u16::from(close.code), close.reason.as_str()),
            (1001, "the run is over")
        );
    });
    rt().block_on(async {
        let mut ws = client(addr, "operator-token").await;
        until_type(&mut ws, "welcome", |_| true).await;
        // A page loaded during the seal learns the run's status before
        // the refusal: the very next frame, phase `sealing`, k and walls.
        let status: serde_json::Value =
            serde_json::from_str(&next_text(&mut ws).await.expect("a frame")).expect("json");
        assert_eq!(status["type"], "runStatus", "{status}");
        assert_eq!(
            (
                status["phase"].as_str(),
                status["k"].as_str(),
                status["endWall"].as_str()
            ),
            (Some("sealing"), Some("0.5"), Some("2000"))
        );
        let refused: serde_json::Value =
            serde_json::from_str(&next_text(&mut ws).await.expect("a frame")).expect("json");
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["reason"], "RunEnded:sealing");
        assert_eq!(next_text(&mut ws).await, None, "closed");
    });
    let (_, body) = http_public(addr, "/api/v1/status");
    assert_eq!(body["phase"], "sealing");
    assert_eq!(body["endWall"], "2000");
    state.set_ended();
    assert_eq!(state.phase(), Phase::Ended);
    rt().block_on(async {
        let mut ws = client(addr, "account-token").await;
        until_type(&mut ws, "welcome", |_| true).await;
        let status = until_type(&mut ws, "runStatus", |_| true).await;
        assert_eq!(status["phase"], "ended");
        let refused = until_type(&mut ws, "error", |_| true).await;
        assert_eq!(refused["reason"], "RunEnded");
        assert_eq!(next_text(&mut ws).await, None, "closed");
    });
    let (_, body) = http_public(addr, "/api/v1/status");
    assert_eq!(
        (body["phase"].as_str(), body["sealed"].as_bool()),
        (Some("ended"), Some(true))
    );
    server.stop();
}

/// XM8-BE1 (review D5, D7, R1): over WS, `runStatus` in phase `starting`
/// comes right after the welcome; with nothing changing it repeats every
/// `status_period`, not at every poll; it is not a message for the
/// heartbeat, so a quiet subscription still gets its heartbeat with the
/// release point; a hub gone mid run (no seal, phase `live`) still refuses a
/// subscribe `IngressFull:hub`, not `RunEnded`.
#[test]
fn run_status_starting_cadence_and_a_hub_gone_mid_run() {
    use xynthex_types::SimTime;
    use xynthex_ws::{RunClock, RunState};
    let (sender, req_tx, notices) = inbox::<Out>(64, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let state = Arc::new(RunState::new());
    let mut run = run_info();
    run.clock = Some(RunClock {
        start_t: SimTime(1_000),
        end_t: SimTime(2_000),
        k: Published::new("1").expect("decimal"),
        state: Arc::clone(&state),
    });
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            status_poll: Duration::from_millis(10),
            status_period: Duration::from_millis(50),
            heartbeat_ms: 400,
            ..WsConfig::default()
        },
        run,
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    rt().block_on(async {
        let mut ws = client(addr, "account-token").await;
        until_type(&mut ws, "welcome", |_| true).await;
        let first = until_type(&mut ws, "runStatus", |_| true).await;
        assert_eq!(first["phase"], "starting");
        assert!(first.get("startWall").is_none(), "{first}");
        // Ten periodic frames with nothing changing take at least nine
        // periods (a frame at every 10 ms poll would not), and the
        // heartbeat (400 ms) still comes between them with its release
        // point: runStatus does not count for it (13.8.2).
        let since = std::time::Instant::now();
        let (mut periodic, mut heartbeat) = (0, None);
        while periodic < 10 || heartbeat.is_none() {
            let text = next_text(&mut ws).await.expect("a frame");
            let v: Value = serde_json::from_str(&text).expect("json");
            match v["type"].as_str() {
                Some("runStatus") => {
                    assert_eq!(v["phase"], "starting");
                    periodic += 1;
                    if periodic == 10 {
                        assert!(since.elapsed() >= Duration::from_millis(9 * 50));
                    }
                }
                Some("heartbeat") => heartbeat = Some(v),
                _ => {}
            }
        }
        let heartbeat = heartbeat.expect("a heartbeat");
        assert!(heartbeat["feedSeq"].as_str().is_some(), "{heartbeat}");
        assert!(heartbeat["releaseT"].as_str().is_some(), "{heartbeat}");
    });
    // The hub thread ends without a seal (it panicked, say): the run is
    // live and not over.
    state.set_live(5);
    drop(sender);
    let _ = hub.join();
    rt().block_on(async {
        let mut ws = client(addr, "account-token").await;
        until_type(&mut ws, "welcome", |_| true).await;
        let refused = until_type(&mut ws, "error", |_| true).await;
        assert_eq!(refused["reason"], "IngressFull:hub");
    });
    let (_, body) = http_public(addr, "/api/v1/status");
    assert_eq!(body["phase"], "live");
    server.stop();
}

/// QA item 10: a live run of the `seconds` preset is far shorter than the
/// funding interval (8 h), so it never publishes a funding record and the
/// perpetual's header showed no funding. Under `serve`'s funding terms
/// every mark of the perpetual carries its predicted funding: the venue's
/// rate (ECON 15.2) of the view's premium sample and the run's first
/// funding instant, in the snapshot and in the live stream; no other
/// instrument's mark carries one.
#[test]
fn a_perpetual_mark_carries_its_predicted_funding_before_the_first_funding() {
    use xynthex_core::funding::rate_of;
    use xynthex_scenarios::rfull::MarketProfile;
    use xynthex_types::{Decimal, InstrumentKind};
    let mut cfg = RFullConfig::seconds(7, 4).with_market(MarketProfile::LIQUID);
    cfg.external_feeds = feeds();
    let terms = xynthex_scenarios::serve::run_funding(&cfg).expect("funding terms");
    assert_eq!(
        terms.first.0,
        cfg.start.0 + 8 * 3_600 * NS,
        "a run that is not continuous funds H after its start"
    );
    assert!(terms.first > cfg.end(), "no funding event in the run");
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 8);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    let queue = Outbound::new(ConnectionKind::Subscriber, 1 << 24, || {});
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    req_tx
        .try_send(HubRequest::Subscribe {
            feed: 1,
            queue: queue.clone(),
            reply: tx,
        })
        .expect("queued");
    let reader = std::thread::spawn(move || rx.recv().expect("reply").expect("feed 1"));
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let hub = hub.join().expect("hub");
    let snapshot = Arc::unwrap_or_clone(reader.join().expect("snapshot"));
    let view = hub.feed(1).expect("feed").state();
    let perp = view
        .instruments
        .iter()
        .find(|(_, i)| i.spec.spec().kind == InstrumentKind::Perpetual)
        .map(|(id, _)| id.0)
        .expect("a perpetual");
    let mut session = Session::new(
        SessionConfig {
            heartbeat_ms: 1000,
            snapshot_part_levels: 64,
            trades_kept: TRADES_KEPT,
            run: RunInfo {
                funding: Some(terms),
                ..run_info()
            },
        },
        Arc::new(tokens()),
    );
    let mut frames = Vec::new();
    frames.extend(all!(session.on_client(
        r#"{"type":"hello","protocol":1,"token":"operator-token"}"#
    )));
    frames.extend(all!(session.on_snapshot(snapshot)));
    frames.extend(all!(
        session.on_client(r#"{"type":"subscribe","id":1,"scope":"all"}"#)
    ));
    let messages: Vec<Arc<MdMessage>> = queue.drain();
    // Half the run, then a subscription to the perpetual alone: its
    // snapshot's mark carries the prediction too.
    let half = messages.len() / 2;
    let mut late = Vec::new();
    for (k, m) in messages.into_iter().enumerate() {
        frames.extend(all!(session.on_hub(m)));
        if k == half {
            while session.busy() {
                frames.extend(texts(session.pump_all()));
            }
        }
        if k > half
            && late.is_empty()
            && !session.busy()
            && session.mirror().is_some_and(|m| m.at_boundary())
        {
            late = all!(session.on_client(&format!(
                r#"{{"type":"subscribe","id":2,"scope":"instruments","instruments":[{perp}]}}"#
            )));
        }
    }
    let parsed: Vec<Value> = frames
        .iter()
        .chain(&late)
        .map(|t| serde_json::from_str(t).expect("json"))
        .collect();
    assert!(
        !parsed.iter().any(|v| v["type"] == "fundingRate"),
        "a run shorter than H has no funding record"
    );
    let marks: Vec<&Value> = parsed.iter().filter(|v| v["type"] == "mark").collect();
    let (perp_marks, others): (Vec<&Value>, Vec<&Value>) =
        marks.into_iter().partition(|v| v["instrument"] == perp);
    assert!(perp_marks.len() > 3, "the perpetual is marked every second");
    assert!(
        others.iter().all(|v| v.get("predictedFunding").is_none()),
        "only a perpetual's mark carries a prediction"
    );
    let late_marks = late
        .iter()
        .filter(|t| t.contains(r#""type":"mark""#))
        .count();
    assert_eq!(late_marks, 1, "the late subscription's snapshot mark");
    let dec = |v: &Value| {
        v.as_str()
            .expect("string")
            .parse::<Decimal>()
            .expect("decimal")
    };
    for m in perp_marks {
        let p = &m["predictedFunding"];
        assert!(p.is_object(), "every perpetual mark has one: {m}");
        assert_eq!(p["nextFundingT"], terms.first.0.to_string(), "{m}");
        let (interest, rate) = rate_of(&terms.params, dec(&p["premium"])).expect("rate");
        assert_eq!(dec(&p["rate"]), rate, "{m}");
        assert_eq!(dec(&p["interest"]), interest, "{m}");
        assert!(rate.abs() <= terms.params.cap);
    }
}

/// Issue #27: REST over a limit is 429 `RateLimited` with `Retry-After`.
/// An account's requests take its key's tokens; a request without a valid
/// token only its address's, which (behind a trusted proxy) is the
/// `X-Forwarded-For` hop the proxy appended; the operator is never
/// limited; the WS upgrade counts as a REST request.
#[test]
fn rest_over_the_limit_is_429_with_retry_after() {
    use xynthex_gateway::{Bucket, ClassLimits, RateLimiter, RateLimits};
    let (sender, req_tx, notices) = inbox::<Out>(4, 16);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
            .expect("the feeds are declared"),
    );
    // Bursts of 2 per key and 3 per address, one more an hour: the test
    // never earns a token back.
    let per_hour = |burst| Bucket::every(Duration::from_secs(3_600), burst);
    let limiter = RateLimiter::new(RateLimits {
        rest: ClassLimits {
            per_key: per_hour(2),
            per_ip: per_hour(3),
        },
        trusted_proxies: vec!["127.0.0.0/8".parse().expect("net")],
        ..RateLimits::default()
    });
    let server = WsServer::start(
        WsConfig {
            tokens: tokens(),
            feeds: vec![1],
            rate_limiter: limiter,
            ..WsConfig::default()
        },
        run_info(),
        Arc::new(req_tx),
    )
    .expect("server");
    let addr = server.addr();
    let get = |token: Option<&str>, xff: Option<&str>| -> (u16, String, String) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(addr).expect("connect");
        let auth = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let fwd = xff
            .map(|x| format!("X-Forwarded-For: {x}\r\n"))
            .unwrap_or_default();
        write!(
            s,
            "GET /api/v1/instruments HTTP/1.1\r\nHost: x\r\n{auth}{fwd}Connection: close\r\n\r\n"
        )
        .expect("write");
        let mut buf = String::new();
        s.read_to_string(&mut buf).expect("read");
        let code: u16 = buf[9..12].parse().expect("status");
        let (head, body) = buf.split_once("\r\n\r\n").unwrap_or((&buf, ""));
        let retry = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("retry-after")
                    .then(|| v.trim().to_owned())
            })
            .unwrap_or_default();
        (code, retry, body.to_owned())
    };
    // The operator: never limited.
    for _ in 0..5 {
        assert_ne!(get(Some("operator-token"), None).0, 429);
    }
    // The account, from a proxy that named no client: its key's two.
    assert_ne!(get(Some("account-token"), None).0, 429);
    assert_ne!(get(Some("account-token"), None).0, 429);
    let (code, retry, body) = get(Some("account-token"), None);
    assert_eq!(code, 429);
    let secs: u64 = retry.parse().expect("Retry-After in seconds");
    assert!((1..=3_600).contains(&secs), "{secs}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).expect("JSON"),
        json!({"reason": "RateLimited"})
    );
    // No token: the client the trusted proxy appended, its three; a
    // spoofed first hop does not make a new client.
    for _ in 0..3 {
        assert_eq!(get(None, Some("198.51.100.9, 203.0.113.5")).0, 401);
    }
    assert_eq!(get(None, Some("192.0.2.1, 203.0.113.5")).0, 429);
    // The WS upgrade counts too.
    assert_eq!(get(Some("wrong"), Some("203.0.113.5")).0, 429);
    // Another client has its own bucket.
    assert_eq!(get(None, Some("203.0.113.6")).0, 401);
    server.stop();
    drop(sender);
    let _ = hub.join();
}
