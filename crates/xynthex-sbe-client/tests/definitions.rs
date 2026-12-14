//! The client's read of the SBE definitions (13.5) against a fake market
//! data server: after an empty snapshot it waits for live listings and
//! stops only at a release's end (so the choice does not depend on how a
//! release's frames arrive); a status change before that boundary counts;
//! and one bound covers the whole read, heartbeats or not (paused tokio
//! time, no real clock). The live run's Linux gate failure was the
//! empty snapshot ("no answer: an active perpetual").

use std::time::Duration;

use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
use xynthex_sbe::codec;

fn definition(id: u32, kind: u8, expiry: u64) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    let mut e = codec::InstrumentDefinitionEncoder::wrap(&mut b, 0).unwrap();
    e.set_instrument(id)
        .set_kind(kind)
        .set_expiry(expiry)
        .set_max_qty(1_000)
        .set_status(0);
    // A tick of 0.01: a resting price of 1 is 100 ticks.
    e.set_tick().set_lo(1).set_hi(0).set_scale(2);
    let n = e.finish();
    b.truncate(n);
    b
}

fn status(id: u32, status: u8) -> Vec<u8> {
    let mut b = vec![0u8; 128];
    let mut e = codec::InstrumentStatusEncoder::wrap(&mut b, 0).unwrap();
    e.set_instrument(id).set_status(status);
    let n = e.finish();
    b.truncate(n);
    b
}

fn definitions_end() -> Vec<u8> {
    let mut b = vec![0u8; 64];
    let mut e = codec::DefinitionsEndEncoder::wrap(&mut b, 0).unwrap();
    e.set_request_id(1).set_def_seq(0);
    let n = e.finish();
    b.truncate(n);
    b
}

fn release_end() -> Vec<u8> {
    let mut b = vec![0u8; 64];
    let mut e = codec::ReleaseEndEncoder::wrap(&mut b, 0).unwrap();
    e.set_feed_seq(1).set_release_t(1);
    let n = e.finish();
    b.truncate(n);
    b
}

fn heartbeat() -> Vec<u8> {
    let mut b = vec![0u8; 64];
    let mut e = codec::HeartbeatEncoder::wrap(&mut b, 0).unwrap();
    e.set_feed_seq(1).set_release_t(1);
    let n = e.finish();
    b.truncate(n);
    b
}

/// A fake market data server on 127.0.0.1:0: it reads the client's
/// `MdLogon` and `Subscribe`, sends `frames`, then holds the connection
/// until the client leaves. The client's own bound ends each socket test.
async fn server(frames: Vec<Vec<u8>>) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, peer) = listener.accept().await.unwrap();
        let mut c = TcpConnection::from_framed(
            tokio_util::codec::Framed::new(stream, SbeFrameCodec::new(1 << 20)),
            peer,
        );
        for _ in 0..2 {
            c.recv().await.unwrap().expect("a client frame");
        }
        for f in frames {
            c.send(&f).await.unwrap();
        }
        while let Ok(Some(_)) = c.recv().await {}
    });
    addr
}

/// An empty snapshot, then one release listing a perpetual and two options:
/// the choice is made at the release's end, the option expiring last (35),
/// not the first one read.
#[tokio::test]
async fn the_client_waits_for_live_listings_and_stops_at_the_release_end() {
    let addr = server(vec![
        definitions_end(),
        definition(6, 2, 0),
        definition(30, 3, 100),
        definition(35, 3, 200),
        release_end(),
    ])
    .await;
    let ids = xynthex_sbe_client::instruments_from_market_data(addr, b"token")
        .await
        .expect("the live listings");
    assert_eq!(
        (ids.perp, ids.option, ids.perp_max_qty, ids.resting_ticks),
        (6, 35, 1_000, 100)
    );
}

/// A status change inside the release counts before the stop: option 35
/// is halted (status 1) before the release's end, so the choice is 30.
#[tokio::test]
async fn a_status_change_before_the_release_end_counts() {
    let addr = server(vec![
        definitions_end(),
        definition(6, 2, 0),
        definition(30, 3, 100),
        definition(35, 3, 200),
        status(35, 1),
        release_end(),
    ])
    .await;
    let ids = xynthex_sbe_client::instruments_from_market_data(addr, b"token")
        .await
        .expect("the live listings");
    assert_eq!((ids.perp, ids.option), (6, 30));
}

/// One bound for the whole read: a listing with no active option, then a
/// heartbeat every second, fails at the bound and names what is missing.
/// In memory (no sockets) on paused tokio time: the clock moves only when
/// every task waits, so the times and the count are exact. The bound is
/// 30.5 s, so heartbeats 1 to 30 arrive and the 31st finds the reader gone.
/// An outer bound of twice that fails the test (instead of looping forever
/// in virtual time) if heartbeats ever extended the read.
#[tokio::test(start_paused = true)]
async fn the_bound_fires_despite_heartbeats() {
    let bound = Duration::from_millis(30_500);
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    for f in [definitions_end(), definition(6, 2, 0), release_end()] {
        tx.send(f).await.unwrap();
    }
    let beats = tokio::spawn(async move {
        let mut beats = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if tx.send(heartbeat()).await.is_err() {
                return beats;
            }
            beats += 1;
        }
    });
    let start = tokio::time::Instant::now();
    let err = tokio::time::timeout(bound * 2, async move {
        xynthex_sbe_client::read_definitions(&mut rx, start + bound).await
    })
    .await
    .expect("the read's own bound fired first")
    .expect_err("no active option within the bound");
    assert_eq!(start.elapsed(), bound);
    assert_eq!(err.to_string(), "not listed: no active option");
    assert_eq!(beats.await.unwrap(), 30);
}
