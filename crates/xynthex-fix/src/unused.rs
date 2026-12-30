//! The close of a connection its client has not used yet (QA P50).
//!
//! A TLS proxy dials the server before its client has finished the TLS
//! handshake. If the server then closes with a FIN, the proxy of the public
//! venue (Traefik, a Go `tls.Conn`) cannot tell its client, which stays
//! connected and silent until its second write. A reset makes the client's
//! first write fail at the proxy, which then closes the client's side. So
//! a connection resets on close until its first byte arrives; after it the
//! handshake is over, and it closes as usual, its last frames delivered.

use tokio::net::TcpStream;
use tokio::time::Instant;

/// Makes a close of `stream` a reset, until [`first_byte`].
pub(crate) fn reset_on_close(stream: &TcpStream) {
    // Best effort: without it the close is a FIN, as before.
    let _ = stream.set_zero_linger();
}

/// Waits for the client's first byte, without taking it, and gives
/// `stream` its usual close back. False if the client left, or sent
/// nothing by `deadline`: the caller drops the stream.
pub(crate) async fn first_byte(stream: &TcpStream, deadline: Instant) -> bool {
    let mut byte = [0_u8; 1];
    let sent = matches!(
        tokio::time::timeout_at(deadline, stream.peek(&mut byte)).await,
        Ok(Ok(n)) if n > 0
    );
    if sent {
        // Deprecated for the durations that block a close; `None` is the
        // system's default.
        #[allow(deprecated)]
        let _ = stream.set_linger(None);
    }
    sent
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let server = server.expect("accept").0;
        reset_on_close(&server);
        (client.expect("connect"), server)
    }

    #[tokio::test]
    async fn an_unused_connection_is_reset() {
        let (mut client, server) = pair().await;
        let soon = Instant::now() + Duration::from_millis(20);
        assert!(!first_byte(&server, soon).await, "nothing was sent");
        drop(server);
        let e = client.read(&mut [0; 8]).await.expect_err("a reset");
        assert_eq!(e.kind(), ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn a_used_connection_delivers_its_last_bytes_and_ends() {
        let (mut client, mut server) = pair().await;
        client.write_all(b"logon").await.expect("send");
        let late = Instant::now() + Duration::from_secs(300);
        assert!(first_byte(&server, late).await);
        let mut got = [0; 5];
        server
            .read_exact(&mut got)
            .await
            .expect("the byte is still there");
        assert_eq!(&got, b"logon");
        server.write_all(b"bye").await.expect("answer");
        drop(server);
        let mut all = Vec::new();
        client.read_to_end(&mut all).await.expect("a clean end");
        assert_eq!(all, b"bye");
    }
}
