//! Limit order takers (feat/takers): Poisson arrivals of limit orders at
//! or inside the spread, some resting for a while, for the live market's
//! taker population.
//!
//! A [`LimitTaker`] trades one instrument. At each arrival of a Poisson
//! process (exponential gaps of mean `mean_gap`, as the noise traders) it
//! sends one limit order, priced from the top of book the host hands it
//! at the wakeup:
//!
//! - **IOC** (with probability `1 - gtc_per_mille / 1000`): a buy at the
//!   best ask, a sell at the best bid: it takes the touch and what it does
//!   not take is cancelled by the core.
//! - **GTC** (with probability `gtc_per_mille / 1000`): a buy at the best
//!   bid improved by `j` ticks, `j` uniform in `[0, improve_ticks]`, kept
//!   at least one tick below the ask (a sell mirrored), so it joins or
//!   improves the bid and never crosses; on a one tick spread it joins the
//!   touch. It rests until it fills or `timeout` after it was sent, when
//!   the taker cancels it.
//!
//! An arrival sends nothing (it is counted as skipped) when the side it
//! needs is empty, when the price is more than `band_bps` from the
//! reference price the host gives (the instrument's mark, the index for
//! the spot book; at most the 5 % price band of ADR 0027, so the venue
//! never refuses it for the band), when `max_outstanding` orders are
//! already out, or when the order could take the position past
//! `max_position` lots (its filled position plus every open order on that
//! side).
//!
//! - **Draws.** On its own `AGENT` stream (index 0), a fixed number per
//!   step: one gap at the start, then per arrival the side, the size, the
//!   time in force, the improvement and the next gap, in that order,
//!   whether or not the arrival sends an order. A uniform integer below
//!   `n` is the high 64 bits of `x * n`.
//! - **Wakeups.** The host wakes it at [`LimitTaker::next_wake`]: the next
//!   arrival or the earliest timeout, whichever comes first. A wakeup
//!   cancels every order past its timeout, then sends every arrival due.
//!   A late wakeup sends the same orders, stamped at the wakeup
//!   ([`LimitTaker::late`] counts them).
//! - **Activity.** A host may set a rate ([`LimitTaker::set_rate`],
//!   feat/volume-activity), as for the noise traders: each gap drawn after
//!   it is scaled by `1000 / rate`, the draws unchanged.
//! - **Tier.** Integers and `Decimal` only: `CrossPlatform`.

use crate::arbitrageur::BookTop;
use std::collections::BTreeMap;
use xynthex_core::orders::{OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_kernels::activity::scaled_gap;
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AgentId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks,
};

/// The most orders a limit taker keeps out at once.
pub const MAX_OUTSTANDING: u32 = 64;
/// The widest band a limit taker may declare: the venue's 5 % (ADR 0027).
pub const MAX_BAND_BPS: u32 = 500;
/// Mean gaps are below `2^53` ns, as the noise traders'.
const MEAN_GAP_BOUND: u64 = 1 << 53;

/// The parameters of one limit taker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitConfig {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its tick, as a price, positive.
    pub tick: Decimal,
    /// Mean time between two arrivals, in `[1, 2^53)` ns.
    pub mean_gap: SimDuration,
    /// Buys per 1000 arrivals on average, at most 1000.
    pub buy_per_mille: u16,
    /// Smallest order in lots, at least 1.
    pub min_lots: Lots,
    /// Largest order in lots, at least `min_lots`.
    pub max_lots: Lots,
    /// GTC orders per 1000 arrivals, at most 1000; the rest are IOC.
    pub gtc_per_mille: u16,
    /// The most ticks a GTC order improves its touch, at most 10,000.
    pub improve_ticks: u64,
    /// How long a GTC order rests before it is cancelled, positive.
    pub timeout: SimDuration,
    /// The most orders out at once, in `1..=MAX_OUTSTANDING`.
    pub max_outstanding: u32,
    /// The largest position, long or short, counting open orders, in
    /// lots, at least `max_lots` and below `2^62`.
    pub max_position: u64,
    /// The farthest a price may be from the reference, in basis points,
    /// in `1..=MAX_BAND_BPS`.
    pub band_bps: u32,
}

/// A [`LimitConfig`] that cannot be used: the name of the first field out
/// of its domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("limit taker: {0} is out of its domain")]
pub struct LimitConfigError(pub &'static str);

impl LimitConfig {
    /// Checks every field, in field order.
    ///
    /// # Errors
    ///
    /// [`LimitConfigError`] naming the first field out of its domain.
    pub fn validate(&self) -> Result<(), LimitConfigError> {
        if self.tick <= Decimal::ZERO {
            return Err(LimitConfigError("tick"));
        }
        if self.mean_gap.0 == 0 || self.mean_gap.0 >= MEAN_GAP_BOUND {
            return Err(LimitConfigError("mean_gap"));
        }
        if self.buy_per_mille > 1000 {
            return Err(LimitConfigError("buy_per_mille"));
        }
        if self.min_lots.0 == 0 || self.max_lots < self.min_lots {
            return Err(LimitConfigError("lots"));
        }
        if self.gtc_per_mille > 1000 {
            return Err(LimitConfigError("gtc_per_mille"));
        }
        if self.improve_ticks > 10_000 {
            return Err(LimitConfigError("improve_ticks"));
        }
        if self.timeout.0 == 0 {
            return Err(LimitConfigError("timeout"));
        }
        if self.max_outstanding == 0 || self.max_outstanding > MAX_OUTSTANDING {
            return Err(LimitConfigError("max_outstanding"));
        }
        if self.max_position < self.max_lots.0 || self.max_position >= 1 << 62 {
            return Err(LimitConfigError("max_position"));
        }
        if self.band_bps == 0 || self.band_bps > MAX_BAND_BPS {
            return Err(LimitConfigError("band_bps"));
        }
        Ok(())
    }
}

/// What a limit taker receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitEvent {
    /// A wakeup at [`LimitTaker::next_wake`], with the top of its book and
    /// the reference price (its mark, or the index for spot) as the host
    /// sees them.
    Wake {
        /// The top of its book.
        top: BookTop,
        /// The reference price; `None` before the first.
        reference: Option<Decimal>,
    },
    /// One of its execution reports.
    Report(CoreOutput),
}

/// An order out: its side, open lots, the instant past which it is
/// cancelled (`None` for an IOC) and whether a cancel was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Out {
    side: Side,
    open: u64,
    expires: Option<SimTime>,
    cancelling: bool,
}

/// The high 64 bits of `x * n`: uniform in `[0, n)` for a uniform `x`.
fn below(x: u64, n: u64) -> u64 {
    // The product of two u64 shifted right by 64 bits fits a u64.
    ((u128::from(x) * u128::from(n)) >> 64) as u64
}

/// What a limit taker did, for the run's report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LimitCounts {
    /// GTC orders sent.
    pub gtc: u64,
    /// IOC orders sent.
    pub ioc: u64,
    /// Arrivals that sent nothing.
    pub skipped: u64,
    /// Cancels sent at a timeout.
    pub timeouts: u64,
    /// Rejections received.
    pub rejected: u64,
    /// Lots filled.
    pub filled: u64,
}

/// One limit order taker.
#[derive(Debug, Clone)]
pub struct LimitTaker {
    agent: AgentId,
    config: LimitConfig,
    stream: Stream,
    next: Option<SimTime>,
    pending: BTreeMap<ClOrdId, Out>,
    live: BTreeMap<OrderId, Out>,
    position: i64,
    counts: LimitCounts,
    late: u64,
    /// The rate in thousandths of the base rate (feat/volume-activity).
    rate: Option<u32>,
}

impl LimitTaker {
    /// The taker `agent` of the run `run_seed`.
    ///
    /// # Errors
    ///
    /// [`LimitConfigError`] if `config` is not valid.
    pub fn new(
        run_seed: u64,
        agent: AgentId,
        config: LimitConfig,
    ) -> Result<Self, LimitConfigError> {
        config.validate()?;
        Ok(Self {
            agent,
            config,
            stream: Stream::new(run_seed, StreamKey::new(Domain::AGENT, agent.0, 0)),
            next: None,
            pending: BTreeMap::new(),
            live: BTreeMap::new(),
            position: 0,
            counts: LimitCounts::default(),
            late: 0,
            rate: None,
        })
    }

    /// Its agent id, which keys its stream.
    #[must_use]
    pub const fn agent(&self) -> AgentId {
        self.agent
    }

    /// Its parameters.
    #[must_use]
    pub const fn config(&self) -> &LimitConfig {
        &self.config
    }

    /// Its counts.
    #[must_use]
    pub const fn counts(&self) -> LimitCounts {
        self.counts
    }

    /// The same taker holding `position` lots already: one that starts again
    /// on an account that has traded (ADR 0033).
    #[must_use]
    pub const fn with_position(mut self, position: i64) -> Self {
        self.position = position;
        self
    }

    /// Its filled position in lots, long positive.
    #[must_use]
    pub const fn position(&self) -> i64 {
        self.position
    }

    /// Orders out: sent and not yet done.
    #[must_use]
    pub fn outstanding(&self) -> usize {
        self.pending.len() + self.live.len()
    }

    /// Orders sent after their due time; a host that wakes it on time keeps
    /// this at 0.
    #[must_use]
    pub const fn late(&self) -> u64 {
        self.late
    }

    /// The next arrival; `None` before `on_start` or past the end of time.
    #[must_use]
    pub const fn next_arrival(&self) -> Option<SimTime> {
        self.next
    }

    /// When it next wants a wakeup: the next arrival or the earliest
    /// timeout of a resting order not yet cancelled.
    #[must_use]
    pub fn next_wake(&self) -> Option<SimTime> {
        let timeout = self
            .live
            .values()
            .chain(self.pending.values())
            .filter(|o| !o.cancelling)
            .filter_map(|o| o.expires)
            .min();
        match (self.next, timeout) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Sets the rate of the gaps it draws from now on, in thousandths of
    /// its base rate (feat/volume-activity), as
    /// [`crate::noise_trader::NoiseTrader::set_rate`].
    pub const fn set_rate(&mut self, per_mille: Option<u32>) {
        self.rate = per_mille;
    }

    fn schedule(&mut self, from: SimTime) {
        let rate = self.rate;
        self.next = exponential_ns(&mut self.stream, self.config.mean_gap.0)
            .and_then(|gap| rate.map_or(Some(gap), |r| scaled_gap(gap, r)))
            .and_then(|gap| from.checked_add(SimDuration(gap)).ok());
    }

    /// Open lots out on `side`.
    fn open(&self, side: Side) -> u64 {
        self.live
            .values()
            .chain(self.pending.values())
            .filter(|o| o.side == side)
            .map(|o| o.open)
            .fold(0, u64::saturating_add)
    }

    /// True if `qty` more on `side` keeps the position bound.
    fn fits(&self, side: Side, qty: u64) -> bool {
        let max = i128::from(self.config.max_position);
        let open = i128::from(self.open(side)) + i128::from(qty);
        let pos = i128::from(self.position);
        match side {
            Side::Buy => pos + open <= max,
            Side::Sell => open - pos <= max,
        }
    }

    /// The limit of an arrival on `side`, from the top; `None` when the
    /// side it needs is empty.
    fn price(top: &BookTop, side: Side, gtc: bool, improve: u64) -> Option<Ticks> {
        let bid = top.bid.map(|(p, _)| p);
        let ask = top.ask.map(|(p, _)| p);
        match (side, gtc) {
            (Side::Buy, false) => ask,
            (Side::Sell, false) => bid,
            (Side::Buy, true) => {
                let b = bid?;
                let p = Ticks(b.0.saturating_add(u128::from(improve)));
                Some(match ask {
                    Some(a) if a.0 > b.0 + 1 => Ticks(p.0.min(a.0 - 1)),
                    _ => b,
                })
            }
            (Side::Sell, true) => {
                let a = ask?;
                let p = Ticks(a.0.saturating_sub(u128::from(improve)).max(1));
                Some(match bid {
                    Some(b) if a.0 > b.0 + 1 => Ticks(p.0.max(b.0 + 1)),
                    _ => a,
                })
            }
        }
    }

    /// True if `price` is within the band around `reference`.
    fn in_band(&self, price: Ticks, reference: Option<Decimal>) -> bool {
        let Some(r) = reference.filter(|r| *r > Decimal::ZERO) else {
            return true;
        };
        let Some(p) =
            Decimal::from_i128_with_scale(i128::try_from(price.0).unwrap_or(i128::MAX), 0)
                .checked_mul(self.config.tick)
        else {
            return false;
        };
        let band = r * Decimal::from(self.config.band_bps) / Decimal::from(10_000);
        (p - r).abs() <= band
    }

    fn wake<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        top: &BookTop,
        reference: Option<Decimal>,
    ) {
        let now = api.now();
        let expired: Vec<OrderId> = self
            .live
            .iter()
            .filter(|(_, o)| !o.cancelling && o.expires.is_some_and(|e| e <= now))
            .map(|(id, _)| *id)
            .collect();
        for order in expired {
            if api.submit(AgentCommand::Cancel { order }).is_ok()
                && let Some(o) = self.live.get_mut(&order)
            {
                o.cancelling = true;
                self.counts.timeouts += 1;
            }
        }
        while let Some(due) = self.next.filter(|due| *due <= now) {
            let side = if below(self.stream.next_u64(), 1000) < u64::from(self.config.buy_per_mille)
            {
                Side::Buy
            } else {
                Side::Sell
            };
            // Validated: 1 <= min <= max, so the span is in [1, 2^64 - 1].
            let span = self.config.max_lots.0 - self.config.min_lots.0 + 1;
            let qty = self.config.min_lots.0 + below(self.stream.next_u64(), span);
            let gtc = below(self.stream.next_u64(), 1000) < u64::from(self.config.gtc_per_mille);
            let improve = below(self.stream.next_u64(), self.config.improve_ticks + 1);
            self.schedule(due);
            let price = Self::price(top, side, gtc, improve)
                .filter(|p| p.0 > 0 && self.in_band(*p, reference));
            let ok = u32::try_from(self.outstanding()).unwrap_or(u32::MAX)
                < self.config.max_outstanding
                && self.fits(side, qty);
            let Some(price) = price.filter(|_| ok) else {
                self.counts.skipped += 1;
                continue;
            };
            let command = AgentCommand::New {
                instrument: self.config.instrument,
                side,
                qty: Lots(qty),
                kind: OrderKind::Limit {
                    price,
                    tif: if gtc { Tif::Gtc } else { Tif::Ioc },
                },
                cl_ord_id: None,
            };
            let Ok(Some(id)) = api.submit(command) else {
                self.counts.skipped += 1;
                continue;
            };
            let expires = if gtc {
                Some(SimTime(
                    due.0.saturating_add(self.config.timeout.0).max(now.0),
                ))
            } else {
                None
            };
            self.pending.insert(
                id,
                Out {
                    side,
                    open: qty,
                    expires,
                    cancelling: false,
                },
            );
            if gtc {
                self.counts.gtc += 1;
            } else {
                self.counts.ioc += 1;
            }
            if due < now {
                self.late += 1;
            }
        }
    }

    fn on_report<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        report: &CoreOutput,
    ) {
        let mine = |owner: &Owner| *owner == Owner::Agent(self.agent);
        match report {
            CoreOutput::Accepted {
                order,
                owner,
                cl_ord_id,
                ..
            } if mine(owner) => {
                let Some(mut out) = self.pending.remove(cl_ord_id) else {
                    return;
                };
                // Past its timeout already: cancel at once.
                if out.expires.is_some_and(|e| e <= api.now())
                    && api.submit(AgentCommand::Cancel { order: *order }).is_ok()
                {
                    out.cancelling = true;
                    self.counts.timeouts += 1;
                }
                self.live.insert(*order, out);
            }
            CoreOutput::Rejected {
                owner, cl_ord_id, ..
            } if mine(owner) => {
                self.counts.rejected += 1;
                self.pending.remove(cl_ord_id);
            }
            CoreOutput::Fill(fill) => {
                if let Some(o) = self.live.get_mut(&fill.order) {
                    o.open = o.open.saturating_sub(fill.qty.0);
                    let q = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                    self.position = match fill.side {
                        Side::Buy => self.position.saturating_add(q),
                        Side::Sell => self.position.saturating_sub(q),
                    };
                    self.counts.filled = self.counts.filled.saturating_add(fill.qty.0);
                }
            }
            CoreOutput::Done { order, .. } => {
                self.live.remove(order);
            }
            _ => {}
        }
    }
}

impl Agent<LimitEvent> for LimitTaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "limit-taker".to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    /// Draws the first gap from the start time. A second call is ignored.
    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        if self.next.is_none() {
            self.schedule(api.now());
        }
    }

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &LimitEvent,
    ) {
        match event {
            LimitEvent::Wake { top, reference } => self.wake(api, top, *reference),
            LimitEvent::Report(r) => self.on_report(api, r),
        }
    }
}
