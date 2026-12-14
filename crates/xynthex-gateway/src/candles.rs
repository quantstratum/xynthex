//! Candle history (XM8-24, `docs/design/candle-history.md`): one second
//! bars of each instrument's released trades, per feed, kept by the edge's
//! REST view (`xynthex-ws`, `RestView`) outside the core. Nothing in the core, the tape, the run files or any
//! hash reads them.
//!
//! A bar exists only for a second with a trade. The coarser timeframes
//! are folded from the one second bars per answer. Every figure is an
//! exact integer: prices in ticks, quantities in lots, and `pq`, the sum
//! of price times quantity, for a VWAP.

use std::collections::{BTreeMap, VecDeque};
use xynthex_core::outputs::Trade;
use xynthex_types::{InstrumentId, SimTime};

/// Nanoseconds per second.
const NS: u64 = 1_000_000_000;

/// The default seconds of history kept per instrument
/// (`gateway.candle_history_s`).
pub const CANDLE_HISTORY_S: u64 = 7_200;

/// The most seconds of history a store may keep: one year.
pub const CANDLE_HISTORY_MAX_S: u64 = 31_536_000;

/// The most bars one answer carries.
pub const CANDLES_PER_PAGE: usize = 2_000;

/// The timeframes a query may ask for, in seconds.
pub const TIMEFRAMES: [u64; 9] = [1, 5, 15, 60, 300, 900, 3_600, 14_400, 86_400];

/// One bar: the trades of `[t, t + tf)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    /// The bar's start, simulated ns.
    pub t: u64,
    /// The first trade's price, ticks.
    pub open: u128,
    /// The highest price, ticks.
    pub high: u128,
    /// The lowest price, ticks.
    pub low: u128,
    /// The last trade's price, ticks.
    pub close: u128,
    /// The quantity traded, lots.
    pub volume: u64,
    /// The sum of price times quantity, ticks times lots.
    pub pq: u128,
    /// The number of trades.
    pub trades: u32,
}

impl Bar {
    #[cfg(test)]
    const fn first(t: u64, price: u128, qty: u64) -> Self {
        Self {
            t,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: qty,
            pq: price.saturating_mul(qty as u128),
            trades: 1,
        }
    }

    /// `later`, the bar after this one in time, folded in.
    fn merge(&mut self, later: &Self) {
        self.high = self.high.max(later.high);
        self.low = self.low.min(later.low);
        self.close = later.close;
        self.volume = self.volume.saturating_add(later.volume);
        self.pq = self.pq.saturating_add(later.pq);
        self.trades = self.trades.saturating_add(later.trades);
    }
}

/// What a query answers besides its bars: where the history stops (the
/// cut) and the series' totals at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cut {
    /// The instrument's `instSeq` of the last trade folded in; live trades
    /// at or before it are in the bars.
    pub inst_seq: u64,
    /// That trade's id.
    pub trade_id: u64,
    /// The time of the series' first trade, simulated ns: the totals are
    /// from it.
    pub since_t: u64,
    /// Lots traded since `since_t`, never thinned.
    pub total_volume: u64,
    /// Price times quantity since `since_t`, never thinned.
    pub total_pq: u128,
}

/// One answer: at most [`CANDLES_PER_PAGE`] bars of the range, oldest
/// first, the newest of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandlePage {
    /// The bars, oldest first.
    pub bars: Vec<Bar>,
    /// Bars of the range exist before the first one: ask again with `to`
    /// at its start.
    pub older: bool,
    /// The cut and the totals.
    pub cut: Cut,
}

/// A query's range and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandleQuery {
    /// The timeframe in seconds, one of [`TIMEFRAMES`].
    pub tf_s: u64,
    /// Bars starting at or after it, simulated ns.
    pub from: u64,
    /// Bars starting before it, simulated ns.
    pub to: u64,
    /// The most bars answered, 1 to [`CANDLES_PER_PAGE`].
    pub limit: usize,
}

/// Why a query is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryError {
    /// The timeframe is not one of [`TIMEFRAMES`].
    Timeframe,
    /// `limit` is 0 or above [`CANDLES_PER_PAGE`].
    Limit,
    /// `from` is not before `to`.
    Range,
}

impl CandleQuery {
    /// Checks the query.
    ///
    /// # Errors
    ///
    /// [`QueryError`] for a timeframe, limit or range out of bounds.
    pub fn check(&self) -> Result<(), QueryError> {
        if !TIMEFRAMES.contains(&self.tf_s) {
            return Err(QueryError::Timeframe);
        }
        if self.limit == 0 || self.limit > CANDLES_PER_PAGE {
            return Err(QueryError::Limit);
        }
        if self.from >= self.to {
            return Err(QueryError::Range);
        }
        Ok(())
    }
}

/// A bar as held: prices in `u64` ticks and `pq` as two words, so a slot
/// is 72 bytes rather than [`Bar`]'s 112 (16 byte `u128` alignment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    t: u64,
    open: u64,
    high: u64,
    low: u64,
    close: u64,
    volume: u64,
    /// `pq` as `[low word, high word]`.
    pq: [u64; 2],
    trades: u32,
}

fn split(v: u128) -> [u64; 2] {
    let word = |w: u128| u64::try_from(w & u128::from(u64::MAX)).unwrap_or(u64::MAX);
    [word(v), word(v >> 64)]
}

const fn join(w: [u64; 2]) -> u128 {
    (w[1] as u128) << 64 | w[0] as u128
}

impl Slot {
    fn first(t: u64, price: u64, qty: u64) -> Self {
        Self {
            t,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: qty,
            pq: split(u128::from(price) * u128::from(qty)),
            trades: 1,
        }
    }

    fn add(&mut self, price: u64, qty: u64) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.volume = self.volume.saturating_add(qty);
        self.pq = split(join(self.pq).saturating_add(u128::from(price) * u128::from(qty)));
        self.trades = self.trades.saturating_add(1);
    }

    fn bar(&self) -> Bar {
        Bar {
            t: self.t,
            open: u128::from(self.open),
            high: u128::from(self.high),
            low: u128::from(self.low),
            close: u128::from(self.close),
            volume: self.volume,
            pq: join(self.pq),
            trades: self.trades,
        }
    }
}

/// One instrument's bars and cut.
#[derive(Debug, Clone, Default)]
struct Series {
    bars: VecDeque<Slot>,
    cut: Cut,
    /// Bars before this time were dropped by the window: a coarse bucket
    /// that starts before it would be partial, so it is not answered.
    trimmed_to: u64,
}

/// One feed's candle history.
#[derive(Debug, Clone)]
pub struct CandleStore {
    series: BTreeMap<InstrumentId, Series>,
    keep_s: u64,
    /// Trades not kept: older than their series' last bar (never expected:
    /// one sequencer releases in event order) or priced above `u64` ticks.
    /// Answered as `dropped`.
    dropped: u64,
    /// Set when the view that feeds this store subscribed again: the
    /// trades of the dropped messages are missing. Answered as `complete`.
    gap: bool,
}

impl Default for CandleStore {
    fn default() -> Self {
        Self::new(CANDLE_HISTORY_S)
    }
}

impl CandleStore {
    /// A store keeping `keep_s` seconds of each series, clamped to
    /// `1..=`[`CANDLE_HISTORY_MAX_S`].
    #[must_use]
    pub fn new(keep_s: u64) -> Self {
        Self {
            series: BTreeMap::new(),
            keep_s: keep_s.clamp(1, CANDLE_HISTORY_MAX_S),
            dropped: 0,
            gap: false,
        }
    }

    /// The feeding view subscribed again: trades may be missing.
    pub const fn mark_gap(&mut self) {
        self.gap = true;
    }

    /// No trade is known to be missing (see [`Self::mark_gap`]).
    #[must_use]
    pub const fn complete(&self) -> bool {
        !self.gap
    }

    /// Seconds of history kept per series.
    #[must_use]
    pub const fn keep_s(&self) -> u64 {
        self.keep_s
    }

    /// Trades not kept: out of order, or priced above `u64` ticks.
    #[must_use]
    pub const fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Adds a released trade at event time `t` with its `instSeq`.
    pub fn add(&mut self, inst_seq: u64, t: SimTime, trade: &Trade) {
        let Ok(price) = u64::try_from(trade.price.0) else {
            self.dropped += 1;
            return;
        };
        let qty = trade.qty.0;
        let s = self.series.entry(trade.instrument).or_default();
        let sec = t.0 - t.0 % NS;
        match s.bars.back_mut() {
            Some(last) if last.t == sec => last.add(price, qty),
            Some(last) if last.t > sec => {
                debug_assert!(false, "a trade older than its series' last bar");
                self.dropped += 1;
                return;
            }
            _ => s.bars.push_back(Slot::first(sec, price, qty)),
        }
        if s.cut.total_volume == 0 && s.cut.inst_seq == 0 {
            s.cut.since_t = t.0;
        }
        s.cut.inst_seq = inst_seq;
        s.cut.trade_id = trade.id.0;
        s.cut.total_volume = s.cut.total_volume.saturating_add(qty);
        s.cut.total_pq = s
            .cut
            .total_pq
            .saturating_add(u128::from(price) * u128::from(qty));
        // Sparse bars: the window is in seconds, so at most `keep_s` bars.
        let oldest = sec.saturating_sub((self.keep_s - 1).saturating_mul(NS));
        while s.bars.front().is_some_and(|b| b.t < oldest) {
            s.bars.pop_front();
            s.trimmed_to = oldest;
        }
    }

    /// The first bucket of `tf_s` seconds a query of `instrument` can
    /// answer: after the window trimmed its oldest seconds, the first
    /// whole bucket after the cut; 0 when nothing was trimmed.
    #[must_use]
    pub fn answered_from(&self, instrument: InstrumentId, tf_s: u64) -> u64 {
        let tf = tf_s.saturating_mul(NS).max(1);
        self.series.get(&instrument).map_or(0, |s| {
            if s.trimmed_to % tf == 0 {
                s.trimmed_to
            } else {
                s.trimmed_to - s.trimmed_to % tf + tf
            }
        })
    }

    /// The bars of `instrument` in the query's range at its timeframe,
    /// or `None` for an instrument with no trade.
    #[must_use]
    pub fn query(&self, instrument: InstrumentId, q: &CandleQuery) -> Option<CandlePage> {
        let s = self.series.get(&instrument)?;
        let tf = q.tf_s.saturating_mul(NS);
        // A coarse bucket the window cut into is partial: not answered.
        let from = if s.trimmed_to % tf == 0 {
            q.from.max(s.trimmed_to)
        } else {
            q.from.max(s.trimmed_to - s.trimmed_to % tf + tf)
        };
        // The bars whose coarse bucket starts in [from, to).
        let lo = s.bars.partition_point(|b| b.t - b.t % tf < from);
        let hi = s.bars.partition_point(|b| b.t - b.t % tf < q.to).max(lo);
        if tf == NS {
            // One second bars as held: copy only the page.
            let start = hi.saturating_sub(q.limit).max(lo);
            return Some(CandlePage {
                bars: s.bars.range(start..hi).map(Slot::bar).collect(),
                older: start > lo,
                cut: s.cut,
            });
        }
        let mut folded: Vec<Bar> = Vec::new();
        for b in s.bars.range(lo..hi) {
            let start = b.t - b.t % tf;
            let b = b.bar();
            match folded.last_mut() {
                Some(last) if last.t == start => last.merge(&b),
                _ => folded.push(Bar { t: start, ..b }),
            }
        }
        let older = folded.len() > q.limit;
        let skip = folded.len().saturating_sub(q.limit);
        Some(CandlePage {
            bars: folded.split_off(skip),
            older,
            cut: s.cut,
        })
    }

    /// The bars held, over every series (a bound check and diagnostics).
    #[must_use]
    pub fn bars_held(&self) -> usize {
        self.series.values().map(|s| s.bars.len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::orders::Side;
    use xynthex_types::{Lots, OrderId, Ticks, TradeId};

    const I: InstrumentId = InstrumentId(7);

    fn trade(id: u64, price: u128, qty: u64) -> Trade {
        Trade {
            id: TradeId(id),
            instrument: I,
            price: Ticks(price),
            qty: Lots(qty),
            taker_side: Side::Buy,
            maker: OrderId(1),
            taker: OrderId(2),
        }
    }

    fn all(tf_s: u64) -> CandleQuery {
        CandleQuery {
            tf_s,
            from: 0,
            to: u64::MAX,
            limit: CANDLES_PER_PAGE,
        }
    }

    /// Trades as `(t ns, price, qty)`, ids and `instSeq` in order.
    fn store(trades: &[(u64, u128, u64)]) -> CandleStore {
        let mut s = CandleStore::default();
        for (n, (t, p, q)) in trades.iter().enumerate() {
            let n = n as u64 + 1;
            s.add(n * 3, SimTime(*t), &trade(100 + n, *p, *q));
        }
        s
    }

    #[test]
    fn trades_fold_into_one_second_bars_at_the_boundaries() {
        // The last ns of second 1, then the first ns of second 2.
        let s = store(&[
            (NS, 10, 1),
            (2 * NS - 1, 12, 2),
            (2 * NS, 9, 3),
            (2 * NS + 5, 11, 1),
        ]);
        let p = s.query(I, &all(1)).unwrap();
        assert_eq!(
            p.bars,
            vec![
                Bar {
                    t: NS,
                    open: 10,
                    high: 12,
                    low: 10,
                    close: 12,
                    volume: 3,
                    pq: 34,
                    trades: 2
                },
                Bar {
                    t: 2 * NS,
                    open: 9,
                    high: 11,
                    low: 9,
                    close: 11,
                    volume: 4,
                    pq: 38,
                    trades: 2
                },
            ]
        );
        assert!(!p.older);
        assert_eq!(
            p.cut,
            Cut {
                inst_seq: 12,
                trade_id: 104,
                since_t: NS,
                total_volume: 7,
                total_pq: 72
            }
        );
    }

    /// Every timeframe equals a fold of the trades straight into its own
    /// buckets.
    #[test]
    fn coarser_timeframes_equal_a_fold_of_the_trades() {
        let trades: Vec<(u64, u128, u64)> = (0..400u64)
            .filter(|n| n % 7 != 3)
            .map(|n| {
                (
                    n * NS + (n * 37 % 1_000) * 1_000_000,
                    u128::from(100 + n * 13 % 17),
                    1 + n % 5,
                )
            })
            .collect();
        let s = store(&trades);
        for tf_s in TIMEFRAMES {
            let tf = tf_s * NS;
            let mut expect: Vec<Bar> = Vec::new();
            for (t, p, q) in &trades {
                let b = Bar::first(t - t % tf, *p, *q);
                match expect.last_mut() {
                    Some(last) if last.t == b.t => last.merge(&b),
                    _ => expect.push(b),
                }
            }
            assert_eq!(s.query(I, &all(tf_s)).unwrap().bars, expect, "tf {tf_s}");
        }
    }

    #[test]
    fn a_page_is_the_newest_bars_of_its_range_and_says_older() {
        let trades: Vec<(u64, u128, u64)> = (0..10u64).map(|n| (n * NS, 10, 1)).collect();
        let s = store(&trades);
        let q = CandleQuery {
            tf_s: 1,
            from: 0,
            to: 8 * NS,
            limit: 3,
        };
        let p = s.query(I, &q).unwrap();
        assert_eq!(
            p.bars.iter().map(|b| b.t / NS).collect::<Vec<_>>(),
            [5, 6, 7]
        );
        assert!(p.older);
        let q = CandleQuery {
            to: 5 * NS,
            limit: 5,
            ..q
        };
        let p = s.query(I, &q).unwrap();
        assert_eq!(
            p.bars.iter().map(|b| b.t / NS).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        assert!(!p.older);
    }

    #[test]
    fn the_window_keeps_its_seconds_and_the_totals_stay_whole() {
        let mut s = CandleStore::new(3);
        for n in 0..10u64 {
            s.add(n + 1, SimTime(n * NS), &trade(n + 1, 10, 2));
        }
        let p = s.query(I, &all(1)).unwrap();
        assert_eq!(
            p.bars.iter().map(|b| b.t / NS).collect::<Vec<_>>(),
            [7, 8, 9]
        );
        assert_eq!(s.bars_held(), 3);
        assert_eq!(p.cut.total_volume, 20);
        assert_eq!(p.cut.since_t, 0);
    }

    /// A client that connects mid bar: the history up to the cut and the
    /// live trades after it are the bars of all the trades, the shared
    /// second included, with no trade twice.
    #[test]
    fn a_reconnect_mid_bar_merges_at_the_cut() {
        let trades = [
            (NS, 10, 1),
            (NS + 10, 12, 1),
            (NS + 20, 8, 1),
            (2 * NS, 9, 1),
        ];
        let whole = store(&trades).query(I, &all(1)).unwrap().bars;
        let history = store(&trades[..2]).query(I, &all(1)).unwrap();
        assert_eq!(history.cut.inst_seq, 6);
        let mut merged = history.bars;
        for (n, (t, p, q)) in trades.iter().enumerate().skip(2) {
            let inst_seq = (n as u64 + 1) * 3;
            assert!(inst_seq > history.cut.inst_seq);
            let b = Bar::first(t - t % NS, *p, *q);
            match merged.last_mut() {
                Some(last) if last.t == b.t => last.merge(&b),
                _ => merged.push(b),
            }
        }
        assert_eq!(merged, whole);
    }

    #[test]
    fn a_slot_is_compact() {
        assert_eq!(std::mem::size_of::<Slot>(), 72);
    }

    /// Past the window, a coarse bucket the window cut into is not
    /// answered: its open, volume and trades would be partial.
    #[test]
    fn a_coarse_bucket_cut_by_the_window_is_not_answered() {
        let mut s = CandleStore::new(7);
        for n in 0..12u64 {
            s.add(n + 1, SimTime(n * NS), &trade(n + 1, 10, 1));
        }
        // Seconds 5 to 11 held; the 5 s bucket at 5 is whole, the one at 0
        // was cut.
        let p = s.query(I, &all(5)).unwrap();
        assert_eq!(
            p.bars
                .iter()
                .map(|b| (b.t / NS, b.trades))
                .collect::<Vec<_>>(),
            [(5, 5), (10, 2)]
        );
        let mut s = CandleStore::new(6);
        for n in 0..12u64 {
            s.add(n + 1, SimTime(n * NS), &trade(n + 1, 10, 1));
        }
        // Seconds 6 to 11 held: the bucket at 5 was cut.
        let p = s.query(I, &all(5)).unwrap();
        assert_eq!(
            p.bars
                .iter()
                .map(|b| (b.t / NS, b.trades))
                .collect::<Vec<_>>(),
            [(10, 2)]
        );
        assert_eq!(s.query(I, &all(1)).unwrap().bars.len(), 6);
    }

    #[test]
    fn a_huge_window_and_a_huge_price_do_not_panic() {
        let mut s = CandleStore::new(u64::MAX);
        assert_eq!(s.keep_s(), CANDLE_HISTORY_MAX_S);
        s.add(1, SimTime(u64::MAX), &trade(1, 10, 1));
        s.add(2, SimTime(u64::MAX), &trade(2, u128::from(u64::MAX) + 1, 1));
        assert_eq!(s.dropped(), 1);
        let p = s.query(I, &all(900)).unwrap();
        assert_eq!(p.cut.total_volume, 1);
        assert!(s.complete());
        s.mark_gap();
        assert!(!s.complete());
    }

    #[test]
    fn queries_out_of_bounds_are_refused() {
        let ok = CandleQuery {
            tf_s: 60,
            from: 0,
            to: 1,
            limit: 1,
        };
        assert_eq!(ok.check(), Ok(()));
        assert_eq!(
            CandleQuery { tf_s: 2, ..ok }.check(),
            Err(QueryError::Timeframe)
        );
        assert_eq!(
            CandleQuery { limit: 0, ..ok }.check(),
            Err(QueryError::Limit)
        );
        assert_eq!(
            CandleQuery { limit: 2_001, ..ok }.check(),
            Err(QueryError::Limit)
        );
        assert_eq!(
            CandleQuery { from: 1, ..ok }.check(),
            Err(QueryError::Range)
        );
        assert!(CandleStore::default().query(I, &ok).is_none());
    }
}
