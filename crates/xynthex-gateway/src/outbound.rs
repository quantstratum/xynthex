//! Per-connection outbound queues and the slow consumer policy
//! (gateway.md 8.3; XM4-09).
//!
//! Each connection has one bounded queue the hub fills and the
//! connection's task drains. The hub **never waits** on a connection: it
//! pushes with [`Outbound::try_push`], and on overflow the policy of the
//! connection's kind applies at once:
//!
//! - a **market data subscriber** is dropped: its queue is closed and
//!   emptied, and the edge closes the connection; the client subscribes
//!   again and gets a snapshot. Nothing reaches ingress;
//! - an **order entry session** is marked slow: the hub stops writing to
//!   it, and the edge closes the connection and pushes exactly one
//!   `SessionClose { SlowConsumer }` ([`Outbound::take_slow_close`] hands
//!   that duty out once).
//!
//! A stalled subscriber therefore cannot change the tape: its only effect is
//! on its own queue, which no core input reads (contract).
//!
//! The queue wakes the connection's task through a callback the edge
//! supplies (an async edge passes a notifier of its runtime); the hub needs
//! no runtime of its own.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The default outbound capacity (gateway.md 8.3).
pub const OUTBOUND_CAPACITY: usize = 8192;

/// What kind of connection a queue serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    /// Market data or account views: dropped on overflow.
    Subscriber,
    /// Order entry: marked slow on overflow, then closed by the edge.
    Session,
}

/// Where a queue stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundState {
    /// Accepting messages.
    Open,
    /// A subscriber that overflowed: dropped by the hub.
    Dropped,
    /// A session that overflowed: the edge must close it with
    /// `SlowConsumer`.
    Slow,
    /// Closed by the edge (the connection ended).
    Closed,
}

/// Why a push did not queue the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushRefused {
    /// The queue was full: this push applied the slow consumer policy.
    Overflow,
    /// The queue is no longer open.
    NotOpen(OutboundState),
}

struct Inner<M> {
    items: VecDeque<M>,
    state: OutboundState,
}

/// One connection's bounded outbound queue. Cheap to clone: the hub and
/// the connection's task share it.
pub struct Outbound<M> {
    inner: Arc<Mutex<Inner<M>>>,
    capacity: usize,
    kind: ConnectionKind,
    wake: Arc<dyn Fn() + Send + Sync>,
    slow_close_taken: Arc<AtomicBool>,
    overflow_dropped: Arc<AtomicU64>,
}

impl<M> Clone for Outbound<M> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            capacity: self.capacity,
            kind: self.kind,
            wake: Arc::clone(&self.wake),
            slow_close_taken: Arc::clone(&self.slow_close_taken),
            overflow_dropped: Arc::clone(&self.overflow_dropped),
        }
    }
}

impl<M> std::fmt::Debug for Outbound<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbound")
            .field("kind", &self.kind)
            .field("capacity", &self.capacity)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl<M> Outbound<M> {
    /// A queue of `capacity` messages for a connection of `kind`; `wake`
    /// is called after every state change the task must see (a message, a
    /// drop, a slow mark).
    ///
    /// **The wake contract** (review F8): `wake` runs on the hub's thread,
    /// inside the hub's push. It must not block, and must not take a lock
    /// that the hub's caller may hold (the registry's, or one the edge holds
    /// while it calls into the registry): an async edge passes a notifier
    /// of its runtime (`Notify::notify_one`, a waker), a thread edge a
    /// condition variable's `notify_one`.
    ///
    /// # Panics
    ///
    /// If `capacity` is zero.
    #[must_use]
    pub fn new(
        kind: ConnectionKind,
        capacity: usize,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        assert!(capacity > 0, "an outbound queue holds at least one message");
        Self {
            inner: Arc::new(Mutex::new(Inner {
                items: VecDeque::new(),
                state: OutboundState::Open,
            })),
            capacity,
            kind,
            wake: Arc::new(wake),
            slow_close_taken: Arc::new(AtomicBool::new(false)),
            overflow_dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner<M>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Its capacity (S7: a replay writes only below half of it).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// The connection's kind.
    #[must_use]
    pub const fn kind(&self) -> ConnectionKind {
        self.kind
    }

    /// Where the queue stands.
    #[must_use]
    pub fn state(&self) -> OutboundState {
        self.lock().state
    }

    /// Messages queued.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().items.len()
    }

    /// True when nothing is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Messages discarded when the queue overflowed (for `diag/`).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.overflow_dropped.load(Ordering::SeqCst)
    }

    /// The hub's push: never waits. On overflow the policy of the
    /// connection's kind applies (module docs).
    ///
    /// # Errors
    ///
    /// [`PushRefused`]: the message is not queued.
    pub fn try_push(&self, message: M) -> Result<(), PushRefused> {
        let mut inner = self.lock();
        if inner.state != OutboundState::Open {
            return Err(PushRefused::NotOpen(inner.state));
        }
        if inner.items.len() >= self.capacity {
            let lost = u64::try_from(inner.items.len()).unwrap_or(u64::MAX) + 1;
            inner.state = match self.kind {
                ConnectionKind::Subscriber => {
                    inner.items.clear();
                    self.overflow_dropped.fetch_add(lost, Ordering::SeqCst);
                    OutboundState::Dropped
                }
                ConnectionKind::Session => {
                    self.overflow_dropped.fetch_add(1, Ordering::SeqCst);
                    OutboundState::Slow
                }
            };
            drop(inner);
            (self.wake)();
            return Err(PushRefused::Overflow);
        }
        inner.items.push_back(message);
        drop(inner);
        (self.wake)();
        Ok(())
    }

    /// The task's read: the next message, if any.
    #[must_use]
    pub fn pop(&self) -> Option<M> {
        self.lock().items.pop_front()
    }

    /// The task's read: every message queued, in order.
    #[must_use]
    pub fn drain(&self) -> Vec<M> {
        self.lock().items.drain(..).collect()
    }

    /// For a session marked slow, hands the duty of pushing its one
    /// `SessionClose { SlowConsumer }` to the first caller; `false` to
    /// every later caller and for any other state.
    pub fn take_slow_close(&self) -> bool {
        self.state() == OutboundState::Slow && !self.slow_close_taken.swap(true, Ordering::SeqCst)
    }

    /// Drops a subscriber's queue as an overflow does, from outside the
    /// hub's push (a fault injected in a test of the edge's resubscribe):
    /// the queued messages are discarded and the task is woken.
    pub fn drop_now(&self) {
        let mut inner = self.lock();
        if inner.state != OutboundState::Open {
            return;
        }
        let lost = u64::try_from(inner.items.len()).unwrap_or(u64::MAX);
        inner.items.clear();
        inner.state = OutboundState::Dropped;
        self.overflow_dropped.fetch_add(lost, Ordering::SeqCst);
        drop(inner);
        (self.wake)();
    }

    /// The edge closes the queue when the connection ends.
    pub fn close(&self) {
        let mut inner = self.lock();
        if inner.state == OutboundState::Open {
            inner.state = OutboundState::Closed;
        }
        inner.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn counter() -> (Arc<AtomicUsize>, impl Fn() + Send + Sync + 'static) {
        let n = Arc::new(AtomicUsize::new(0));
        let m = Arc::clone(&n);
        (n, move || {
            m.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn a_subscriber_that_overflows_is_dropped_and_emptied() {
        let (wakes, wake) = counter();
        let q = Outbound::new(ConnectionKind::Subscriber, 3, wake);
        for n in 0..3 {
            q.try_push(n).unwrap();
        }
        assert_eq!(q.try_push(3), Err(PushRefused::Overflow));
        assert_eq!(q.state(), OutboundState::Dropped);
        assert!(q.is_empty());
        assert_eq!(q.dropped(), 4);
        assert_eq!(
            q.try_push(4),
            Err(PushRefused::NotOpen(OutboundState::Dropped))
        );
        assert!(!q.take_slow_close());
        assert_eq!(wakes.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn a_session_that_overflows_is_closed_once_as_slow() {
        let (_, wake) = counter();
        let q = Outbound::new(ConnectionKind::Session, 2, wake);
        q.try_push("a").unwrap();
        q.try_push("b").unwrap();
        assert_eq!(q.try_push("c"), Err(PushRefused::Overflow));
        assert_eq!(q.state(), OutboundState::Slow);
        // What was queued stays readable; nothing more is written.
        assert_eq!(q.drain(), ["a", "b"]);
        assert_eq!(
            q.try_push("d"),
            Err(PushRefused::NotOpen(OutboundState::Slow))
        );
        // Exactly one caller gets the duty of the SlowConsumer close.
        let takers: Vec<_> = (0..4)
            .map(|_| {
                let q = q.clone();
                std::thread::spawn(move || q.take_slow_close())
            })
            .collect();
        let taken = takers
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|t| *t)
            .count();
        assert_eq!(taken + usize::from(q.take_slow_close()), 1);
    }

    #[test]
    fn a_closed_queue_takes_nothing() {
        let (_, wake) = counter();
        let q = Outbound::new(ConnectionKind::Subscriber, 4, wake);
        q.try_push(1).unwrap();
        q.close();
        assert!(q.is_empty());
        assert_eq!(
            q.try_push(2),
            Err(PushRefused::NotOpen(OutboundState::Closed))
        );
    }
}
