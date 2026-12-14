//! Bars and their fold: XM8-24's, so the store's coarse bars equal the
//! fold of its fine ones and the edge's on demand timeframes.

use rust_decimal::Decimal;

/// Nanoseconds per second.
pub const NS: u64 = 1_000_000_000;

/// The stored timeframes, in seconds, finest first.
pub const LEVELS: [u64; 4] = [1, 60, 3_600, 86_400];

/// One candle: the trades of `[t, t + tf)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    /// Its start, simulated ns.
    pub t: u64,
    /// The first price, ticks.
    pub open: u64,
    /// The highest.
    pub high: u64,
    /// The lowest.
    pub low: u64,
    /// The last.
    pub close: u64,
    /// Lots.
    pub volume: u64,
    /// Sum of price times quantity.
    pub pq: u128,
    /// Trades.
    pub trades: u64,
}

impl Bar {
    /// A bar of one trade.
    #[must_use]
    pub fn first(t: u64, price: u64, qty: u64) -> Self {
        Self {
            t,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: qty,
            pq: u128::from(price).saturating_mul(u128::from(qty)),
            trades: 1,
        }
    }

    /// `later`, the bar after this one in time, folded in.
    pub fn merge(&mut self, later: &Self) {
        self.high = self.high.max(later.high);
        self.low = self.low.min(later.low);
        self.close = later.close;
        self.volume = self.volume.saturating_add(later.volume);
        self.pq = self.pq.saturating_add(later.pq);
        self.trades = self.trades.saturating_add(later.trades);
    }
}

/// One index candle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexBar {
    /// Its start, simulated ns.
    pub t: u64,
    /// The first value.
    pub open: Decimal,
    /// The highest.
    pub high: Decimal,
    /// The lowest.
    pub low: Decimal,
    /// The last.
    pub close: Decimal,
}

impl IndexBar {
    /// A bar of one value.
    #[must_use]
    pub const fn first(t: u64, v: Decimal) -> Self {
        Self {
            t,
            open: v,
            high: v,
            low: v,
            close: v,
        }
    }

    /// `later` folded in.
    pub fn merge(&mut self, later: &Self) {
        self.high = self.high.max(later.high);
        self.low = self.low.min(later.low);
        self.close = later.close;
    }
}

/// The start of the `tf_s` wide bucket that holds `t`.
#[must_use]
pub const fn bucket(t: u64, tf_s: u64) -> u64 {
    let w = tf_s.saturating_mul(NS);
    if w == 0 { t } else { t - t % w }
}

/// Bars folded into `tf_s` buckets, in time order.
#[must_use]
pub fn fold(bars: &[Bar], tf_s: u64) -> Vec<Bar> {
    let mut out: Vec<Bar> = Vec::new();
    for b in bars {
        let t = bucket(b.t, tf_s);
        match out.last_mut() {
            Some(last) if last.t == t => last.merge(b),
            _ => out.push(Bar { t, ..*b }),
        }
    }
    out
}

/// Index bars folded into `tf_s` buckets, in time order.
#[must_use]
pub fn fold_index(bars: &[IndexBar], tf_s: u64) -> Vec<IndexBar> {
    let mut out: Vec<IndexBar> = Vec::new();
    for b in bars {
        let t = bucket(b.t, tf_s);
        match out.last_mut() {
            Some(last) if last.t == t => last.merge(b),
            _ => out.push(IndexBar { t, ..*b }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_coarse_bar_is_the_fold_of_its_fine_ones() {
        let trades = [(0, 10, 1), (NS, 12, 2), (61 * NS, 9, 1), (62 * NS, 11, 3)];
        let ones: Vec<Bar> = trades
            .iter()
            .map(|(t, p, q)| Bar::first(*t, *p, *q))
            .collect();
        let minutes = fold(&ones, 60);
        assert_eq!(minutes.len(), 2);
        assert_eq!(
            minutes[0],
            Bar {
                t: 0,
                open: 10,
                high: 12,
                low: 10,
                close: 12,
                volume: 3,
                pq: 34,
                trades: 2
            }
        );
        assert_eq!(minutes[1].t, 60 * NS);
        assert_eq!(fold(&minutes, 3_600), fold(&ones, 3_600));
        assert_eq!(bucket(3_599 * NS + 7, 3_600), 0);
    }
}
