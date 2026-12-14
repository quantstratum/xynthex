//! Latency draws (XM2-15b, CORE 5.3): an exponential number of nanoseconds
//! on one of the exchange-owned latency streams.

use crate::rng::{Rate, Stream};
use rust_decimal::Decimal;

/// `2^64` as an `f64`, exactly.
const TWO_64: f64 = 18_446_744_073_709_551_616.0;

/// An exponential draw with mean `mean_ns`, rounded half away from zero to
/// whole nanoseconds; `None` if it does not fit a `u64`. One stream output
/// per draw.
#[must_use]
pub fn exponential_ns(stream: &mut Stream, mean_ns: u64) -> Option<u64> {
    let unit = Rate::new(Decimal::ONE).ok()?;
    // Exact below 2^53 ns, about 104 days.
    #[expect(
        clippy::cast_precision_loss,
        reason = "a mean latency below 2^53 ns converts exactly"
    )]
    let mean = mean_ns as f64;
    let draw = libm::round(stream.exponential(unit) * mean);
    if !draw.is_finite() || !(0.0..TWO_64).contains(&draw) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a finite whole value in [0, 2^64) converts exactly"
    )]
    let ns = draw as u64;
    Some(ns)
}
