//! A settable book clock, as DES-CORE section 3.2 specifies (`SimBookClock`).

use orderbook_rs::{Clock, TimestampMs};
use std::sync::atomic::{AtomicU64, Ordering};

/// Millisecond clock set by the driver; reading it never advances it.
#[derive(Debug, Default)]
pub struct SimBookClock {
    ms: AtomicU64,
}

impl SimBookClock {
    /// A clock at `ms`.
    #[must_use]
    pub const fn new(ms: u64) -> Self {
        Self {
            ms: AtomicU64::new(ms),
        }
    }

    /// Sets the clock to `ms`.
    pub fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::Relaxed);
    }
}

impl Clock for SimBookClock {
    fn now_millis(&self) -> TimestampMs {
        TimestampMs::new(self.ms.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::SimBookClock;
    use orderbook_rs::Clock;

    #[test]
    fn reads_do_not_advance() {
        let c = SimBookClock::new(5);
        assert_eq!(c.now_millis().as_u64(), 5);
        assert_eq!(c.now_millis().as_u64(), 5);
        c.set(9);
        assert_eq!(c.now_millis().as_u64(), 9);
    }
}
