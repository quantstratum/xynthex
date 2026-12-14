//! Simulated time (CORE 3.1).
//!
//! [`SimTime`] counts nanoseconds since the Unix epoch on the simulated
//! calendar. Configured instants (run start, expiries, listings, sample and
//! funding instants) must be whole milliseconds; [`SimTime::from_millis`]
//! builds them and [`SimTime::ensure_whole_ms`] checks them. There is no
//! wall clock here.

use crate::error::{Result, TypesError};
use core::fmt;

const NS_PER_MS: u64 = 1_000_000;
const NS_PER_DAY: u64 = 86_400_000_000_000;

/// An instant in nanoseconds since the Unix epoch, simulated calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimTime(pub u64);

/// A non-negative length of simulated time in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimDuration(pub u64);

impl SimTime {
    /// The instant `ms` milliseconds after the epoch.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] past `u64` nanoseconds (year 2554).
    pub fn from_millis(ms: u64) -> Result<Self> {
        ms.checked_mul(NS_PER_MS)
            .map(Self)
            .ok_or(TypesError::Overflow {
                op: "SimTime::from_millis",
            })
    }

    /// Nanoseconds since the epoch.
    #[must_use]
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// True if the instant is a whole millisecond.
    #[must_use]
    pub const fn is_whole_ms(self) -> bool {
        self.0.is_multiple_of(NS_PER_MS)
    }

    /// Checks that a configured instant is a whole millisecond.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] otherwise.
    pub fn ensure_whole_ms(self, field: &'static str) -> Result<()> {
        if self.is_whole_ms() {
            Ok(())
        } else {
            Err(TypesError::InvalidSpec {
                field,
                reason: "a configured instant must be a whole millisecond",
            })
        }
    }

    /// `self + d`.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] past `u64` nanoseconds.
    pub fn checked_add(self, d: SimDuration) -> Result<Self> {
        self.0
            .checked_add(d.0)
            .map(Self)
            .ok_or(TypesError::Overflow {
                op: "SimTime::checked_add",
            })
    }

    /// `self - earlier`, or `None` if `earlier` is later.
    #[must_use]
    pub fn since(self, earlier: Self) -> Option<SimDuration> {
        self.0.checked_sub(earlier.0).map(SimDuration)
    }

    /// The UTC calendar date `(year, month, day)` of the instant, from the
    /// day count alone (proleptic Gregorian, no clock).
    #[must_use]
    pub fn utc_date(self) -> (u32, u32, u32) {
        civil_from_days(self.0 / NS_PER_DAY)
    }

    /// The UTC date as `YYYYMMDD`, as in instrument symbols (ECON 3.1).
    #[must_use]
    pub fn yyyymmdd(self) -> String {
        let (y, m, d) = self.utc_date();
        format!("{y:04}{m:02}{d:02}")
    }
}

impl SimDuration {
    /// A duration of `ms` milliseconds.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] past `u64` nanoseconds.
    pub fn from_millis(ms: u64) -> Result<Self> {
        ms.checked_mul(NS_PER_MS)
            .map(Self)
            .ok_or(TypesError::Overflow {
                op: "SimDuration::from_millis",
            })
    }

    /// True if the duration is a whole millisecond.
    #[must_use]
    pub const fn is_whole_ms(self) -> bool {
        self.0.is_multiple_of(NS_PER_MS)
    }
}

impl fmt::Display for SimTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ns", self.0)
    }
}

/// Days since 1970-01-01 to a civil date (H. Hinnant's algorithm, integer
/// only, for non-negative day counts).
fn civil_from_days(days: u64) -> (u32, u32, u32) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    // y < 2^32 for any u64 nanosecond instant (year 2554 at most).
    (
        u32::try_from(y).unwrap_or(u32::MAX),
        u32::try_from(m).unwrap_or(0),
        u32::try_from(d).unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(SimTime(0).utc_date(), (1970, 1, 1));
        // 2027-01-01T00:00:00Z = 1798761600 s.
        let t = SimTime::from_millis(1_798_761_600_000).unwrap();
        assert_eq!(t.yyyymmdd(), "20270101");
        // 2028-02-29T08:00:00Z = 1835395200 s + 8 h.
        let t = SimTime::from_millis(1_835_395_200_000 + 8 * 3_600_000).unwrap();
        assert_eq!(t.yyyymmdd(), "20280229");
        // One nanosecond before midnight stays on the previous day.
        let t = SimTime(1_798_761_600_000_000_000 - 1);
        assert_eq!(t.yyyymmdd(), "20261231");
        assert_eq!(SimTime(u64::MAX).utc_date().0, 2554);
    }

    #[test]
    fn whole_milliseconds() {
        assert!(SimTime::from_millis(5).unwrap().is_whole_ms());
        assert!(!SimTime(5_000_001).is_whole_ms());
        assert!(SimTime(1).ensure_whole_ms("expiry").is_err());
        assert_eq!(
            SimTime::from_millis(u64::MAX),
            Err(TypesError::Overflow {
                op: "SimTime::from_millis"
            })
        );
    }
}
