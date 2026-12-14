//! B1: router plus books (core-sequencer.md sections 8 and 14).
//!
//! A dense router of 647 slots, indexed by instrument id. In the leaf
//! variants it holds 7 linear `orderbook-rs` books (spot, 5 futures, perp)
//! and 640 Option-Chain-OrderBook leaves (8 expiries x 40 strikes x C/P),
//! created through OCOB's hierarchy with a settable clock installed first.
//! In the raw variants all 647 slots are plain `orderbook-rs` books. Each
//! book starts with `depth` levels per side, one maker order per level.
//!
//! The synthetic load is a seeded mix of operations on uniformly chosen
//! books: requote (cancel plus add, the price-change replace of DES-CORE
//! 8.3.2), same-price size-down (`UpdateQuantity`), passive add then
//! cancel, IOC cross of one lot at the touch, and a market order (native on
//! linear books, collar IOC on leaves). The book never empties: a level
//! consumed to zero is requoted.

use crate::clock::SimBookClock;
use crate::rng::SplitMix64;
use crate::stats::{self, Spread};
use chrono::{TimeZone, Utc};
use expiration_date::ExpirationDate;
use hdrhistogram::Histogram;
use option_chain_orderbook::{OptionOrderBook, UnderlyingOrderBookManager, Uuid};
use orderbook_rs::{
    Clock, Id, OrderBook, OrderStateTracker, OrderType, PriceLevelChangedEvent, Side, TimeInForce,
    TimestampMs, TradeListener, TradeResult,
};
use pricelevel::{Hash32, OrderUpdate, Price, Quantity};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Linear books: spot, 5 dated futures, perp.
pub const LINEAR_BOOKS: usize = 7;
/// Option expiries.
pub const EXPIRIES: usize = 8;
/// Strikes per expiry.
pub const STRIKES: usize = 40;
/// Total books.
pub const BOOKS: usize = LINEAR_BOOKS + EXPIRIES * STRIKES * 2;

const MID: u128 = 100_000;
const MAKER_QTY: u64 = 10;
const COLLAR_TICKS: u128 = 5;
const MAKER: Hash32 = Hash32([1; 32]);
const TAKER: Hash32 = Hash32([2; 32]);

/// What is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// 647 plain `orderbook-rs` books: baseline.
    Raw,
    /// Raw books with an `OrderStateTracker` attached (cost behind UP-1).
    RawTracker,
    /// Raw books with a trade listener and a price-level listener (the
    /// listener alternative to level reads, UP-6).
    RawListener,
    /// 7 raw linear books plus 640 OCOB leaves, trade capture off.
    Leaf,
    /// As `Leaf`, with leaf state tracking off (UP-1, OCOB 0.14.1): the exact
    /// cost of the tracker (section 3.3 finding 2).
    LeafNoTracking,
    /// As `Leaf`, with trade capture armed and cleared/taken around every
    /// leaf call (DES-CORE 8.3.1; cost behind UP-10).
    LeafCapture,
    /// As `LeafCapture`, plus a `total_quantity_at_price` read of every
    /// touched level after each op (the DES-CORE L2 path).
    LeafCaptureL2,
}

impl Variant {
    /// Every variant, in report order.
    pub const ALL: [Self; 7] = [
        Self::Raw,
        Self::RawTracker,
        Self::RawListener,
        Self::Leaf,
        Self::LeafNoTracking,
        Self::LeafCapture,
        Self::LeafCaptureL2,
    ];

    /// Short label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::RawTracker => "raw+tracker",
            Self::RawListener => "raw+listeners",
            Self::Leaf => "leaf",
            Self::LeafNoTracking => "leaf, tracking off",
            Self::LeafCapture => "leaf+capture",
            Self::LeafCaptureL2 => "leaf+capture+L2 reads",
        }
    }

    const fn leaves(self) -> bool {
        matches!(
            self,
            Self::Leaf | Self::LeafNoTracking | Self::LeafCapture | Self::LeafCaptureL2
        )
    }
    const fn capture(self) -> bool {
        matches!(self, Self::LeafCapture | Self::LeafCaptureL2)
    }
    const fn l2_reads(self) -> bool {
        matches!(self, Self::LeafCaptureL2)
    }
}

/// Measured operation kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Cancel plus add at a level (price-change replace).
    Requote,
    /// Same-price size-down.
    SizeDown,
    /// Passive add joining a level.
    Add,
    /// Cancel of that add.
    Cancel,
    /// IOC limit of one lot at the touch.
    Ioc,
    /// Market order of one lot (collar IOC on leaves).
    Market,
}

impl Op {
    /// Every op, in report order.
    pub const ALL: [Self; 6] = [
        Self::Requote,
        Self::SizeDown,
        Self::Add,
        Self::Cancel,
        Self::Ioc,
        Self::Market,
    ];
    /// Short label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Requote => "requote (cancel+add)",
            Self::SizeDown => "size-down",
            Self::Add => "add (passive)",
            Self::Cancel => "cancel",
            Self::Ioc => "IOC cross",
            Self::Market => "market / collar",
        }
    }
    const fn idx(self) -> usize {
        self as usize
    }
}

enum Backend {
    // Boxed like the leaf `Arc`, so both backends cost one indirection.
    Linear(Box<OrderBook<()>>),
    Leaf(Arc<OptionOrderBook>),
}

#[derive(Debug, Clone, Copy)]
struct Resting {
    id: Id,
    price: u128,
    qty: u64,
}

struct Slot {
    backend: Backend,
    /// Index 0 is the best level.
    bids: Vec<Resting>,
    asks: Vec<Resting>,
}

/// The router plus its books for one variant.
pub struct Universe {
    variant: Variant,
    clock: Arc<SimBookClock>,
    slots: Vec<Slot>,
    next_id: u64,
    /// Listener events (raw+listeners) and L2 reads, to keep work observable.
    pub sink: Arc<AtomicU64>,
    /// Errors returned by the books; 0 in a correct run.
    pub errors: u64,
    /// Trades seen by the harness.
    pub trades: u64,
}

fn linear_book(
    variant: Variant,
    i: usize,
    clock: &Arc<SimBookClock>,
    sink: &Arc<AtomicU64>,
) -> OrderBook<()> {
    let symbol = format!("LIN-{i}");
    let ns = Uuid::from_u128(0x5859_4e54_4845_5800_0000_0000_0000_0000 | i as u128);
    let clock_dyn: Arc<dyn Clock> = clock.clone();
    match variant {
        Variant::RawListener => {
            let s1 = Arc::clone(sink);
            let s2 = Arc::clone(sink);
            let tl: TradeListener = Arc::new(move |tr: &TradeResult| {
                s1.fetch_add(tr.match_result.trades().len() as u64, Ordering::Relaxed);
            });
            let ll = Arc::new(move |_e: PriceLevelChangedEvent| {
                s2.fetch_add(1, Ordering::Relaxed);
            });
            let mut b = OrderBook::with_trade_and_price_level_listener(&symbol, tl, ll);
            b.set_clock(clock_dyn);
            b.set_trade_id_namespace(ns);
            b
        }
        Variant::RawTracker => {
            let mut b = OrderBook::with_clock_and_namespace(&symbol, clock_dyn, ns);
            b.set_order_state_tracker(OrderStateTracker::new());
            b
        }
        _ => OrderBook::with_clock_and_namespace(&symbol, clock_dyn, ns),
    }
}

impl Universe {
    /// Builds the books and seeds `depth` maker levels per side.
    #[must_use]
    pub fn new(variant: Variant, depth: usize) -> Self {
        let clock = Arc::new(SimBookClock::new(1));
        let sink = Arc::new(AtomicU64::new(0));
        let mut backends: Vec<Backend> = Vec::with_capacity(BOOKS);
        if variant.leaves() {
            for i in 0..LINEAR_BOOKS {
                backends.push(Backend::Linear(Box::new(linear_book(
                    variant, i, &clock, &sink,
                ))));
            }
            let mgr = UnderlyingOrderBookManager::new();
            let clock_dyn: Arc<dyn Clock> = clock.clone();
            mgr.set_clock(clock_dyn);
            mgr.set_trade_id_namespace(Uuid::from_u128(0x5859_4e54_4845_5801));
            if variant == Variant::LeafNoTracking {
                mgr.set_state_tracking(false);
            }
            let und = mgr.get_or_create("XYZ");
            for e in 0..EXPIRIES {
                let dt = Utc
                    .timestamp_opt(1_798_761_600 + 86_400 * (e as i64 + 1), 0)
                    .single()
                    .unwrap_or_default();
                let exp = und.get_or_create_expiration(ExpirationDate::DateTime(dt));
                for k in 0..STRIKES {
                    let strike = exp.get_or_create_strike(800 + 10 * k as u64);
                    for leaf in [strike.call_arc(), strike.put_arc()] {
                        if variant.capture() {
                            leaf.arm_trade_capture(true);
                        }
                        backends.push(Backend::Leaf(leaf));
                    }
                }
            }
        } else {
            for i in 0..BOOKS {
                backends.push(Backend::Linear(Box::new(linear_book(
                    variant, i, &clock, &sink,
                ))));
            }
        }
        let slots = backends
            .into_iter()
            .map(|backend| Slot {
                backend,
                bids: Vec::with_capacity(depth),
                asks: Vec::with_capacity(depth),
            })
            .collect();
        let mut u = Self {
            variant,
            clock,
            slots,
            next_id: 1,
            sink,
            errors: 0,
            trades: 0,
        };
        for b in 0..BOOKS {
            for l in 0..depth {
                let bid = MID - 1 - l as u128;
                let ask = MID + 1 + l as u128;
                let id = u.fresh_id();
                u.add(b, id, Side::Buy, bid, MAKER_QTY, TimeInForce::Gtc, MAKER);
                u.slots[b].bids.push(Resting {
                    id,
                    price: bid,
                    qty: MAKER_QTY,
                });
                let id = u.fresh_id();
                u.add(b, id, Side::Sell, ask, MAKER_QTY, TimeInForce::Gtc, MAKER);
                u.slots[b].asks.push(Resting {
                    id,
                    price: ask,
                    qty: MAKER_QTY,
                });
            }
        }
        u
    }

    fn fresh_id(&mut self) -> Id {
        let id = Id::from_u64(self.next_id);
        self.next_id += 1;
        id
    }

    /// Sets the book clock (DES-CORE 3.2: once per core input).
    pub fn set_ms(&self, ms: u64) {
        self.clock.set(ms);
    }

    fn l2_read(&self, b: usize, price: u128, side: Side) {
        if !self.variant.l2_reads() {
            return;
        }
        let q = match &self.slots[b].backend {
            Backend::Linear(book) => book.total_quantity_at_price(price, side),
            Backend::Leaf(leaf) => leaf.inner().total_quantity_at_price(price, side),
        };
        if let Ok(Some(q)) = q {
            self.sink.fetch_add(q, Ordering::Relaxed);
        }
    }

    /// Adds a limit order; returns the number of trades.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        b: usize,
        id: Id,
        side: Side,
        price: u128,
        qty: u64,
        tif: TimeInForce,
        user: Hash32,
    ) -> usize {
        let capture = self.variant.capture();
        let n = match &self.slots[b].backend {
            Backend::Linear(book) => {
                let order = OrderType::Standard {
                    id,
                    price: Price::new(price),
                    quantity: Quantity::new(qty),
                    side,
                    user_id: user,
                    timestamp: TimestampMs::new(0),
                    time_in_force: tif,
                    extra_fields: (),
                };
                match book.add_order_with_committed(order) {
                    Ok((_, tr)) => tr.map_or(0, |t| t.match_result.trades().len()),
                    // Every IOC in this load is 1 lot at the touch against at
                    // least 1 lot resting, so it fills completely and returns
                    // `Ok`. No error is expected; each one is counted, and
                    // its committed trades are still recorded.
                    Err(f) => {
                        self.errors += 1;
                        f.committed.map_or(0, |t| t.match_result.trades().len())
                    }
                }
            }
            Backend::Leaf(leaf) => {
                if capture {
                    leaf.clear_trade_capture();
                }
                let r =
                    leaf.add_limit_order_with_tif_and_user_full(id, side, price, qty, tif, user);
                let captured = if capture {
                    leaf.take_trade_result()
                } else {
                    None
                };
                match r {
                    Ok(tr) => tr.match_result.trades().len(),
                    Err(_) => {
                        self.errors += 1;
                        captured.map_or(0, |t| t.match_result.trades().len())
                    }
                }
            }
        };
        self.trades += n as u64;
        n
    }

    fn cancel(&mut self, b: usize, id: Id) {
        let capture = self.variant.capture();
        let ok = match &self.slots[b].backend {
            Backend::Linear(book) => matches!(book.cancel_order(id), Ok(Some(_))),
            Backend::Leaf(leaf) => {
                if capture {
                    leaf.clear_trade_capture();
                }
                let r = matches!(leaf.cancel_order(id), Ok(true));
                if capture {
                    let _ = leaf.take_trade_result();
                }
                r
            }
        };
        if !ok {
            self.errors += 1;
        }
    }

    fn size_down(&mut self, b: usize, id: Id, new_qty: u64) {
        let update = OrderUpdate::UpdateQuantity {
            order_id: id,
            new_quantity: Quantity::new(new_qty),
        };
        let ok = match &self.slots[b].backend {
            Backend::Linear(book) => book.update_order(update).is_ok(),
            // DES-CORE 8.3.2: the one allowed write through `inner()`.
            Backend::Leaf(leaf) => leaf.inner().update_order(update).is_ok(),
        };
        if !ok {
            self.errors += 1;
        }
    }

    fn market(&mut self, b: usize, id: Id, side: Side, qty: u64) -> usize {
        match &self.slots[b].backend {
            Backend::Linear(book) => match book.submit_market_order_with_committed(id, qty, side) {
                Ok(m) => {
                    let n = m.trades().len();
                    self.trades += n as u64;
                    n
                }
                Err(_) => {
                    self.errors += 1;
                    0
                }
            },
            Backend::Leaf(leaf) => {
                let best = match side {
                    Side::Buy => leaf.best_ask().map(|p| p + COLLAR_TICKS),
                    Side::Sell => leaf.best_bid().map(|p| p.saturating_sub(COLLAR_TICKS)),
                };
                match best {
                    Some(limit) => self.add(b, id, side, limit, qty, TimeInForce::Ioc, TAKER),
                    None => {
                        self.errors += 1;
                        0
                    }
                }
            }
        }
    }

    /// Requotes level `l` of `side` in book `b`: cancel then add a fresh
    /// maker order at the same price.
    fn requote(&mut self, b: usize, side: Side, l: usize) {
        let old = match side {
            Side::Buy => self.slots[b].bids[l],
            Side::Sell => self.slots[b].asks[l],
        };
        self.cancel(b, old.id);
        self.refill(b, side, l);
    }

    /// Adds a fresh maker order at level `l` (after a cancel, or after the
    /// previous maker was filled to zero).
    fn refill(&mut self, b: usize, side: Side, l: usize) {
        let old = match side {
            Side::Buy => self.slots[b].bids[l],
            Side::Sell => self.slots[b].asks[l],
        };
        let id = self.fresh_id();
        self.add(b, id, side, old.price, MAKER_QTY, TimeInForce::Gtc, MAKER);
        let fresh = Resting {
            id,
            price: old.price,
            qty: MAKER_QTY,
        };
        match side {
            Side::Buy => self.slots[b].bids[l] = fresh,
            Side::Sell => self.slots[b].asks[l] = fresh,
        }
        self.l2_read(b, old.price, side);
    }

    /// Runs one synthetic step; `h` receives one latency per measured op
    /// when present.
    fn step(&mut self, rng: &mut SplitMix64, mut h: Option<&mut [Histogram<u64>; 6]>) {
        let b = rng.index(BOOKS);
        let side = if rng.below(2) == 0 {
            Side::Buy
        } else {
            Side::Sell
        };
        let depth = self.slots[b].bids.len();
        let l = rng.index(depth);
        let mut timed = |u: &mut Self, op: Op, f: &mut dyn FnMut(&mut Self)| {
            if let Some(hs) = h.as_deref_mut() {
                let a = Instant::now();
                f(u);
                stats::record(&mut hs[op.idx()], a.elapsed().as_nanos() as u64);
            } else {
                f(u);
            }
        };
        match rng.below(100) {
            0..=59 => timed(self, Op::Requote, &mut |u| u.requote(b, side, l)),
            60..=74 => {
                let r = match side {
                    Side::Buy => self.slots[b].bids[l],
                    Side::Sell => self.slots[b].asks[l],
                };
                if r.qty > 1 {
                    timed(self, Op::SizeDown, &mut |u| {
                        u.size_down(b, r.id, r.qty - 1);
                        u.l2_read(b, r.price, side);
                    });
                    match side {
                        Side::Buy => self.slots[b].bids[l].qty -= 1,
                        Side::Sell => self.slots[b].asks[l].qty -= 1,
                    }
                } else {
                    timed(self, Op::Requote, &mut |u| u.requote(b, side, l));
                }
            }
            75..=84 => {
                let price = match side {
                    Side::Buy => self.slots[b].bids[l].price,
                    Side::Sell => self.slots[b].asks[l].price,
                };
                let id = self.fresh_id();
                timed(self, Op::Add, &mut |u| {
                    u.add(b, id, side, price, 1, TimeInForce::Gtc, MAKER);
                    u.l2_read(b, price, side);
                });
                timed(self, Op::Cancel, &mut |u| {
                    u.cancel(b, id);
                    u.l2_read(b, price, side);
                });
            }
            roll => {
                // Taker of one lot against the best opposite level.
                let opp = side.opposite();
                let best = match opp {
                    Side::Buy => self.slots[b].bids[0],
                    Side::Sell => self.slots[b].asks[0],
                };
                let id = self.fresh_id();
                if roll < 95 {
                    timed(self, Op::Ioc, &mut |u| {
                        u.add(b, id, side, best.price, 1, TimeInForce::Ioc, TAKER);
                        u.l2_read(b, best.price, opp);
                    });
                } else {
                    timed(self, Op::Market, &mut |u| {
                        u.market(b, id, side, 1);
                        u.l2_read(b, best.price, opp);
                    });
                }
                let lvl = match opp {
                    Side::Buy => &mut self.slots[b].bids[0],
                    Side::Sell => &mut self.slots[b].asks[0],
                };
                lvl.qty -= 1;
                if lvl.qty == 0 {
                    // The maker was filled to zero and has left the book.
                    timed(self, Op::Add, &mut |u| u.refill(b, opp, 0));
                }
            }
        }
    }

    /// Issues `n` cancels of ids that never existed; each is a book error.
    /// In the leaf variants they hit the first option leaf, otherwise the
    /// first linear book.
    pub fn inject_errors(&mut self, n: u64) {
        let b = if self.variant.leaves() {
            LINEAR_BOOKS
        } else {
            0
        };
        for _ in 0..n {
            let id = Id::from_u64(u64::MAX - self.next_id);
            self.cancel(b, id);
        }
    }

    /// Checks that every book's resting quantity matches the harness ladder.
    ///
    /// # Errors
    ///
    /// A description of the first mismatch.
    pub fn verify(&self) -> Result<(), String> {
        for (b, slot) in self.slots.iter().enumerate() {
            for (side, ladder) in [(Side::Buy, &slot.bids), (Side::Sell, &slot.asks)] {
                for r in ladder {
                    let q = match &slot.backend {
                        Backend::Linear(book) => book.total_quantity_at_price(r.price, side),
                        Backend::Leaf(leaf) => leaf.inner().total_quantity_at_price(r.price, side),
                    }
                    .map_err(|e| format!("book {b}: {e}"))?;
                    if q != Some(r.qty) {
                        return Err(format!(
                            "book {b} {side:?} {}: book {q:?}, ladder {}",
                            r.price, r.qty
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Parameters of one B1 run.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// Variant.
    pub variant: Variant,
    /// Maker levels per side.
    pub depth: usize,
    /// Measured steps per round (after a 10 % warm-up).
    pub steps: usize,
    /// Rounds.
    pub rounds: usize,
    /// Seed.
    pub seed: u64,
    /// Book errors to inject (cancels of unknown ids) at the start of each
    /// measured pass. 0 in real runs; tests use it to check that an error
    /// fails the run.
    pub inject_errors: u64,
}

/// Per-op latency summary.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpStats {
    /// Samples in the last round.
    pub count: u64,
    /// p50, ns, median over rounds.
    pub p50: u64,
    /// p99, ns, median over rounds.
    pub p99: u64,
    /// Mean, ns, median over rounds.
    pub mean: f64,
}

/// Result of one B1 run.
#[derive(Debug, Clone)]
pub struct Report {
    /// Parameters.
    pub params: Params,
    /// Batch ns per step, no per-op timer.
    pub ns_per_step: Spread,
    /// Book operations per step (calls into a book), from the latency pass.
    pub ops_per_step: f64,
    /// Per-op latencies (timer overhead included).
    pub ops: [OpStats; 6],
    /// Errors returned by the books. Always 0 in a returned report: any
    /// error makes [`run`] fail.
    pub errors: u64,
    /// Trades executed in the last round.
    pub trades: u64,
}

/// Runs B1 for one variant and depth.
///
/// # Errors
///
/// A ladder mismatch found by the final verification, or any book error
/// (no error is expected in this load).
pub fn run(p: Params) -> Result<Report, String> {
    let mut batch = Vec::with_capacity(p.rounds);
    let mut per_op: Vec<[(f64, f64, f64); 6]> = Vec::with_capacity(p.rounds);
    let mut counts = [0u64; 6];
    let mut errors = 0;
    let mut trades = 0;
    let warm = p.steps / 10;
    for round in 0..p.rounds {
        let seed = p.seed ^ (round as u64).wrapping_mul(0x9E37);
        // Batch pass.
        let mut u = Universe::new(p.variant, p.depth);
        let mut rng = SplitMix64::new(seed);
        for i in 0..warm {
            u.set_ms(2 + i as u64 / 100);
            u.step(&mut rng, None);
        }
        u.inject_errors(p.inject_errors);
        let start = Instant::now();
        for i in 0..p.steps {
            u.set_ms(2 + (warm + i) as u64 / 100);
            u.step(&mut rng, None);
        }
        batch.push(start.elapsed().as_nanos() as f64 / p.steps as f64);
        u.verify()?;
        errors += u.errors;
        trades = u.trades;
        drop(u);

        // Latency pass, same seed.
        let mut u = Universe::new(p.variant, p.depth);
        let mut rng = SplitMix64::new(seed);
        let mut hs: [Histogram<u64>; 6] = std::array::from_fn(|_| stats::histogram());
        for i in 0..warm {
            u.set_ms(2 + i as u64 / 100);
            u.step(&mut rng, None);
        }
        for i in 0..p.steps {
            u.set_ms(2 + (warm + i) as u64 / 100);
            u.step(&mut rng, Some(&mut hs));
        }
        u.verify()?;
        errors += u.errors;
        let mut row = [(0.0, 0.0, 0.0); 6];
        for op in Op::ALL {
            let h = &hs[op.idx()];
            counts[op.idx()] = h.len();
            row[op.idx()] = (
                h.value_at_quantile(0.5) as f64,
                h.value_at_quantile(0.99) as f64,
                h.mean(),
            );
        }
        per_op.push(row);
    }
    if errors > 0 {
        return Err(format!(
            "{}: {errors} unexpected book errors; the run is invalid",
            p.variant.label()
        ));
    }
    let ops = std::array::from_fn(|i| {
        let col = |f: fn(&(f64, f64, f64)) -> f64| -> Vec<f64> {
            per_op.iter().map(|r| f(&r[i])).collect()
        };
        OpStats {
            count: counts[i],
            p50: Spread::of(&col(|x| x.0)).median as u64,
            p99: Spread::of(&col(|x| x.1)).median as u64,
            mean: Spread::of(&col(|x| x.2)).median,
        }
    });
    let book_calls: u64 = Op::ALL
        .iter()
        .map(|op| {
            let c = counts[op.idx()];
            if *op == Op::Requote { 2 * c } else { c }
        })
        .sum();
    Ok(Report {
        params: p,
        ns_per_step: Spread::of(&batch),
        ops_per_step: book_calls as f64 / p.steps as f64,
        ops,
        errors,
        trades,
    })
}

#[cfg(test)]
mod tests {
    use super::{BOOKS, Params, Universe, Variant, run};
    use crate::rng::SplitMix64;

    #[test]
    fn universe_has_647_books_seeded_and_consistent() {
        for v in [Variant::Raw, Variant::LeafCaptureL2] {
            let u = Universe::new(v, 5);
            assert_eq!(u.slots.len(), BOOKS);
            assert_eq!(BOOKS, 647);
            assert_eq!(u.errors, 0);
            assert!(u.verify().is_ok());
        }
    }

    #[test]
    fn every_variant_runs_clean_and_matches_its_ladder() {
        for v in Variant::ALL {
            let p = Params {
                variant: v,
                depth: 5,
                steps: 20_000,
                rounds: 1,
                seed: 11,
                inject_errors: 0,
            };
            let r = run(p);
            assert!(r.is_ok(), "{v:?}: {r:?}");
            if let Ok(r) = r {
                assert_eq!(r.errors, 0, "{v:?}");
                assert!(r.trades > 0, "{v:?}");
            }
        }
    }

    #[test]
    fn an_injected_book_error_fails_the_run() {
        for v in [Variant::Raw, Variant::LeafCapture] {
            let p = Params {
                variant: v,
                depth: 5,
                steps: 1_000,
                rounds: 1,
                seed: 11,
                inject_errors: 1,
            };
            let mut u = Universe::new(v, 5);
            u.inject_errors(1);
            assert_eq!(u.errors, 1, "{v:?}");
            if v == Variant::LeafCapture {
                assert!(matches!(
                    u.slots[super::LINEAR_BOOKS].backend,
                    super::Backend::Leaf(_)
                ));
            }
            let r = run(p);
            assert!(r.is_err(), "{v:?}");
            assert!(
                r.err()
                    .is_some_and(|e| e.contains("unexpected book errors"))
            );
        }
    }

    #[test]
    fn same_seed_same_trades_across_backends() {
        let trades = |v| {
            let mut u = Universe::new(v, 5);
            let mut rng = SplitMix64::new(5);
            for _ in 0..10_000 {
                u.step(&mut rng, None);
            }
            u.trades
        };
        let raw = trades(Variant::Raw);
        assert_eq!(raw, trades(Variant::Raw));
        assert_eq!(raw, trades(Variant::LeafCapture));
    }
}
