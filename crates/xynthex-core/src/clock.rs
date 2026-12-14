//! The book clock (CORE 3.2).
//!
//! orderbook-rs books read time through [`Clock::now_millis`]. Xynthex
//! installs one [`SimBookClock`] on every book: a millisecond value that the
//! driver sets to `floor(t / 1_000_000)` before each core input. Reading it
//! never advances it, unlike `StubClock`, where every read moves time for
//! every book that shares the clock.
//!
//! [`SimBookClock::pair`] returns the shared reader and the one
//! [`BookClockSetter`]. The setter is not `Clone`, so the driver's core step
//! is the only writer. The reader must be installed when a book is built
//! (`OrderBook::with_clock_and_namespace`, and the OCOB `set_clock` before
//! any leaf exists), because a book keeps the clock it was built with.

use core::fmt;
use orderbook_rs::{Clock, prelude::TimestampMs};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use xynthex_types::SimTime;

const NS_PER_MS: u64 = 1_000_000;

/// The simulated book clock: the millisecond of the current core input.
///
/// It starts at millisecond 0 and only moves through the
/// [`BookClockSetter`].
#[derive(Debug, Default)]
pub struct SimBookClock {
    millis: AtomicU64,
}

/// The one writer of a [`SimBookClock`].
pub struct BookClockSetter {
    clock: Arc<SimBookClock>,
}

/// A rejected clock move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockBackwards {
    /// The millisecond the clock holds.
    pub current_ms: u64,
    /// The earlier millisecond that was asked for.
    pub requested_ms: u64,
}

impl fmt::Display for ClockBackwards {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "book clock cannot move back from {} ms to {} ms",
            self.current_ms, self.requested_ms
        )
    }
}

impl std::error::Error for ClockBackwards {}

impl SimBookClock {
    /// A new clock at millisecond 0, as the shared reader to install on
    /// books and its only setter.
    #[must_use]
    pub fn pair() -> (Arc<Self>, BookClockSetter) {
        let clock = Arc::new(Self::default());
        let setter = BookClockSetter {
            clock: Arc::clone(&clock),
        };
        (clock, setter)
    }

    /// The current millisecond.
    #[must_use]
    pub fn millis(&self) -> u64 {
        self.millis.load(Ordering::Acquire)
    }
}

impl Clock for SimBookClock {
    fn now_millis(&self) -> TimestampMs {
        TimestampMs::new(self.millis())
    }
}

impl BookClockSetter {
    /// The book millisecond of `t`: `floor(t / 1_000_000)`.
    #[must_use]
    pub const fn millis_of(t: SimTime) -> u64 {
        t.as_nanos() / NS_PER_MS
    }

    /// Checks that the clock may move to `t`, without moving it.
    ///
    /// # Errors
    ///
    /// [`ClockBackwards`] if `t` falls in an earlier millisecond than the
    /// clock holds.
    pub fn check(&self, t: SimTime) -> Result<u64, ClockBackwards> {
        let current_ms = self.clock.millis();
        let requested_ms = Self::millis_of(t);
        if requested_ms < current_ms {
            Err(ClockBackwards {
                current_ms,
                requested_ms,
            })
        } else {
            Ok(requested_ms)
        }
    }

    /// Moves the clock to the millisecond of `t`. The same millisecond is
    /// accepted: many inputs share one book millisecond.
    ///
    /// # Errors
    ///
    /// [`ClockBackwards`] if `t` falls in an earlier millisecond; the clock
    /// is then unchanged.
    pub fn set(&mut self, t: SimTime) -> Result<(), ClockBackwards> {
        let ms = self.check(t)?;
        self.clock.millis.store(ms, Ordering::Release);
        Ok(())
    }

    /// The clock this setter writes.
    #[must_use]
    pub fn clock(&self) -> &Arc<SimBookClock> {
        &self.clock
    }
}

impl fmt::Debug for BookClockSetter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BookClockSetter")
            .field("millis", &self.clock.millis())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_never_advances_the_clock() {
        let (clock, mut setter) = SimBookClock::pair();
        setter.set(SimTime(1_234_999_999)).unwrap();
        let shared: Arc<dyn Clock> = clock.clone();
        for _ in 0..5 {
            assert_eq!(shared.now_millis(), TimestampMs::new(1_234));
        }
        assert_eq!(clock.millis(), 1_234);
    }

    #[test]
    fn the_clock_is_the_floor_of_t_in_milliseconds() {
        let (clock, mut setter) = SimBookClock::pair();
        for (t, ms) in [
            (0, 0),
            (999_999, 0),
            (1_000_000, 1),
            (1_999_999, 1),
            (u64::MAX, u64::MAX / NS_PER_MS),
        ] {
            setter.set(SimTime(t)).unwrap();
            assert_eq!(clock.millis(), ms, "t = {t}");
        }
    }

    #[test]
    fn the_same_millisecond_is_accepted_and_an_earlier_one_is_not() {
        let (clock, mut setter) = SimBookClock::pair();
        setter.set(SimTime(5_000_000)).unwrap();
        setter.set(SimTime(5_000_001)).unwrap();
        setter.set(SimTime(5_999_999)).unwrap();
        // Back within the same millisecond: the book clock cannot tell, so
        // the scheduler compares nanoseconds (its watermark), not the clock.
        setter.set(SimTime(5_000_000)).unwrap();
        let err = setter.set(SimTime(4_999_999)).unwrap_err();
        assert_eq!(
            err,
            ClockBackwards {
                current_ms: 5,
                requested_ms: 4
            }
        );
        assert_eq!(clock.millis(), 5);
        assert_eq!(setter.check(SimTime(4_000_000)), Err(err));
    }
}
