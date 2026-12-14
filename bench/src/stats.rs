//! Rounds, percentiles and latency histograms.

use hdrhistogram::Histogram;
use std::time::Instant;

/// A latency histogram in nanoseconds (1 ns to 10 s, 3 significant digits).
#[must_use]
pub fn histogram() -> Histogram<u64> {
    match Histogram::new_with_bounds(1, 10_000_000_000, 3) {
        Ok(h) => h,
        Err(e) => panic!("histogram bounds are constant and valid: {e}"),
    }
}

/// Records `ns` into `h`, saturating at the histogram's upper bound.
pub fn record(h: &mut Histogram<u64>, ns: u64) {
    h.saturating_record(ns.max(1));
}

/// Median, p10 and p90 of a set of per-round values (nearest rank).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spread {
    /// Median.
    pub median: f64,
    /// 10th percentile.
    pub p10: f64,
    /// 90th percentile.
    pub p90: f64,
}

impl Spread {
    /// The spread of `values` (must not be empty).
    #[must_use]
    pub fn of(values: &[f64]) -> Self {
        assert!(!values.is_empty(), "no rounds");
        let mut v = values.to_vec();
        v.sort_by(f64::total_cmp);
        let rank = |p: f64| {
            let idx = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
            v[idx]
        };
        Self {
            median: rank(0.5),
            p10: rank(0.1),
            p90: rank(0.9),
        }
    }
}

/// Median cost of one `Instant::now()` pair, in ns, over `n` samples. The
/// per-op latencies include this overhead; the batch figures do not.
#[must_use]
pub fn timer_overhead_ns(n: usize) -> u64 {
    let mut h = histogram();
    for _ in 0..n {
        let a = Instant::now();
        let b = Instant::now();
        record(&mut h, b.duration_since(a).as_nanos() as u64);
    }
    h.value_at_quantile(0.5)
}

#[cfg(test)]
mod tests {
    use super::Spread;

    #[test]
    fn spread_of_five_rounds() {
        let s = Spread::of(&[5.0, 1.0, 3.0, 2.0, 4.0]);
        assert_eq!(s.median, 3.0);
        assert_eq!(s.p10, 1.0);
        assert_eq!(s.p90, 5.0);
    }

    #[test]
    fn spread_of_one_round() {
        let s = Spread::of(&[7.0]);
        assert_eq!((s.median, s.p10, s.p90), (7.0, 7.0, 7.0));
    }
}
