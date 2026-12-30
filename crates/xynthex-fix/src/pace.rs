//! Reading a client no faster than its messages are answered (gateway.md
//! 12.3, "A burst"; QA P42).
//!
//! The engine hands each inbound application message to `from_app` through a
//! queue of 1,024 and closes the session when it is full, with no Logout and
//! none of the answers. So the edge stops reading the socket while the
//! session has [`HIGH`] messages handed over and not yet answered, and each
//! read is short enough that what it holds still fits. The client's bytes
//! wait in the TCP window for the time `from_app` takes; every message is
//! read and gets its answer (`IngressFull` or `RateLimited` when it is over
//! a limit), as on the other protocols.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll, Waker, ready};

use ironfix_engine::Connection;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Messages handed over and not yet answered at which reading stops.
const HIGH: u64 = 512;

/// Messages left unanswered at which reading resumes.
const LOW: u64 = 256;

/// The most bytes of one read: under 250 of the shortest application
/// messages (72 bytes with their header), so `HIGH` and one read stay below
/// the engine's 1,024.
const CHUNK: usize = 16 * 1024;

/// The most bytes read before the session is established: the engine's
/// largest Logon, and under 1,024 messages sent behind one.
const OPENING: usize = 64 * 1024;

/// A reader waiting: woken once `resume_at` messages were answered.
#[derive(Debug)]
struct Parked {
    waker: Waker,
    resume_at: u64,
}

/// One connection's count of answered messages, shared by its stream and
/// `from_app`.
#[derive(Debug, Default)]
pub(crate) struct Pace {
    answered: AtomicU64,
    /// The established session, which counts what it hands over. Weak: the
    /// engine logs a session out when its last handle is dropped.
    connection: OnceLock<Weak<Connection>>,
    parked: Mutex<Option<Parked>>,
}

impl Pace {
    /// The session is established: from here its count bounds the reads.
    pub(crate) fn attach(&self, connection: &Arc<Connection>) {
        let _ = self.connection.set(Arc::downgrade(connection));
        self.wake(|_| true);
    }

    /// `from_app` has finished with one message.
    pub(crate) fn answered(&self) {
        let n = self.answered.fetch_add(1, Ordering::AcqRel) + 1;
        self.wake(|p| n >= p.resume_at);
    }

    /// Wakes the parked reader if `when` holds for it.
    fn wake(&self, when: impl FnOnce(&Parked) -> bool) {
        let parked = self
            .parked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|p| when(p));
        if let Some(p) = parked {
            p.waker.wake();
        }
    }

    /// How many bytes may be read now, when `read` have been so far.
    fn poll_room(&self, cx: &Context<'_>, read: usize) -> Poll<usize> {
        let handed_over = || {
            self.connection
                .get()
                .map(|c| c.upgrade().map_or(0, |c| c.inbound_app_messages()))
        };
        let resume_at = match handed_over() {
            None if read < OPENING => return Poll::Ready(CHUNK.min(OPENING - read)),
            // Woken by `attach`.
            None => u64::MAX,
            Some(n) if n.saturating_sub(self.answered.load(Ordering::Acquire)) < HIGH => {
                return Poll::Ready(CHUNK);
            }
            Some(n) => n - LOW,
        };
        *self.parked.lock().unwrap_or_else(PoisonError::into_inner) = Some(Parked {
            waker: cx.waker().clone(),
            resume_at,
        });
        // What happened between the check and the registration woke no one.
        let attached = resume_at == u64::MAX && self.connection.get().is_some();
        if attached || self.answered.load(Ordering::Acquire) >= resume_at {
            return Poll::Ready(CHUNK);
        }
        Poll::Pending
    }
}

/// A client's stream, read at its [`Pace`]; writes pass through.
pub(crate) struct Paced<S> {
    inner: S,
    pace: Arc<Pace>,
    read: usize,
}

impl<S> Paced<S> {
    pub(crate) fn new(inner: S, pace: Arc<Pace>) -> Self {
        Self {
            inner,
            pace,
            read: 0,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Paced<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let room = ready!(self.pace.poll_room(cx, self.read)).min(buf.remaining());
        let mut part = ReadBuf::new(buf.initialize_unfilled_to(room));
        ready!(Pin::new(&mut self.inner).poll_read(cx, &mut part))?;
        let n = part.filled().len();
        buf.advance(n);
        self.read = self.read.saturating_add(n);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Paced<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
