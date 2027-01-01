//! Signal takers (feat/takers): a momentum (trend following) taker and a
//! mean reverting taker, for the live market's taker population.
//!
//! A [`SignalTaker`] reads one published price of one instrument (the
//! host hands it the instrument's mark, or the index for the spot book, at
//! each mark publication: once a second in R-FULL) and sends market orders
//! when a signal crosses its threshold:
//!
//! - **Momentum** ([`Signal::Momentum`]): the move from the price
//!   `lookback` samples ago to the latest, in basis points of the older
//!   price. At or above `threshold_bps` it buys; at or below
//!   `-threshold_bps` it sells.
//! - **Mean reversion** ([`Signal::MeanReversion`]): the latest price's
//!   distance from the mean of the last `lookback` samples (the latest
//!   included), in basis points of the mean. At or above the threshold it
//!   sells; at or below its negative it buys: it fades the move.
//!
//! Neither acts before it holds `lookback + 1` samples.
//!
//! - **Bounds.** One order in flight at a time (from `submit` to its
//!   `Done` or `Rejected`), at least `cooldown` between two orders, and
//!   a filled position within `[-max_position, max_position]` lots: an
//!   order is cut to the room left on its side, and none is sent when
//!   there is no room. The size is uniform in `[min_lots, max_lots]`
//!   before that cut.
//! - **Orders.** Market orders, which the core turns into an IOC limit at
//!   the best opposite price plus or minus the collar, inside the 5 %
//!   price band around the mark (ADR 0027): the venue refuses or cuts
//!   what would trade beyond it.
//! - **Draws.** On its own `AGENT` stream (index 0): one draw, the size,
//!   per order sent and none otherwise, so its draws depend only on the
//!   prices it read and its own reports. A uniform integer below `n` is
//!   the high 64 bits of `x * n` for one raw output `x`, as for the
//!   noise traders.
//! - **Arithmetic.** `Decimal` throughout, so the tier is `CrossPlatform`.
//!
//! Its reports change only its own bookkeeping (in flight order, position,
//! rejections), so adding or removing a taker leaves the decisions of the
//! others unchanged at equal market data.

use std::collections::VecDeque;
use xynthex_core::orders::{OrderKind, Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_tape::manifest::Tier;
use xynthex_types::{AgentId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, SimDuration, SimTime};

/// The most samples a signal looks back over: one hour at one a second.
pub const MAX_LOOKBACK: u32 = 3_600;

/// Which way a [`SignalTaker`] reads its price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Buys after a rise over the lookback, sells after a fall.
    Momentum,
    /// Sells above the moving average, buys below it.
    MeanReversion,
}

/// The parameters of one signal taker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalConfig {
    /// Its signal.
    pub signal: Signal,
    /// The instrument it trades and whose price it reads.
    pub instrument: InstrumentId,
    /// Samples it looks back over, in `1..=MAX_LOOKBACK`.
    pub lookback: u32,
    /// The threshold, in basis points, in `1..=10_000`.
    pub threshold_bps: u32,
    /// The least time between two orders.
    pub cooldown: SimDuration,
    /// Smallest order in lots, at least 1.
    pub min_lots: Lots,
    /// Largest order in lots, at least `min_lots`.
    pub max_lots: Lots,
    /// The largest filled position, long or short, in lots, at least
    /// `max_lots` and below `2^62`.
    pub max_position: u64,
}

/// A [`SignalConfig`] that cannot be used: the name of the first field out
/// of its domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("signal taker: {0} is out of its domain")]
pub struct SignalConfigError(pub &'static str);

impl SignalConfig {
    /// Checks every field, in field order.
    ///
    /// # Errors
    ///
    /// [`SignalConfigError`] naming the first field out of its domain.
    pub fn validate(&self) -> Result<(), SignalConfigError> {
        if self.lookback == 0 || self.lookback > MAX_LOOKBACK {
            return Err(SignalConfigError("lookback"));
        }
        if self.threshold_bps == 0 || self.threshold_bps > 10_000 {
            return Err(SignalConfigError("threshold_bps"));
        }
        if self.min_lots.0 == 0 || self.max_lots < self.min_lots {
            return Err(SignalConfigError("lots"));
        }
        if self.max_position < self.max_lots.0 || self.max_position >= 1 << 62 {
            return Err(SignalConfigError("max_position"));
        }
        Ok(())
    }
}

/// What a signal taker receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalEvent {
    /// A published price of its instrument: its mark, or the index for
    /// the spot book.
    Price(Decimal),
    /// One of its execution reports.
    Report(CoreOutput),
}

/// The high 64 bits of `x * n`: uniform in `[0, n)` for a uniform `x`.
fn below(x: u64, n: u64) -> u64 {
    // The product of two u64 shifted right by 64 bits fits a u64.
    ((u128::from(x) * u128::from(n)) >> 64) as u64
}

/// The order in flight: its `ClOrdId`, then its id once accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InFlight {
    cl_ord_id: ClOrdId,
    order: Option<OrderId>,
}

/// One momentum or mean reverting taker.
#[derive(Debug, Clone)]
pub struct SignalTaker {
    agent: AgentId,
    config: SignalConfig,
    stream: Stream,
    /// The last `lookback + 1` prices, oldest first.
    prices: VecDeque<Decimal>,
    position: i64,
    in_flight: Option<InFlight>,
    last_order: Option<SimTime>,
    sent: u64,
    rejected: u64,
    signals: u64,
}

impl SignalTaker {
    /// The taker `agent` of the run `run_seed`.
    ///
    /// # Errors
    ///
    /// [`SignalConfigError`] if `config` is not valid.
    pub fn new(
        run_seed: u64,
        agent: AgentId,
        config: SignalConfig,
    ) -> Result<Self, SignalConfigError> {
        config.validate()?;
        Ok(Self {
            agent,
            config,
            stream: Stream::new(run_seed, StreamKey::new(Domain::AGENT, agent.0, 0)),
            prices: VecDeque::new(),
            position: 0,
            in_flight: None,
            last_order: None,
            sent: 0,
            rejected: 0,
            signals: 0,
        })
    }

    /// Its agent id, which keys its stream.
    #[must_use]
    pub const fn agent(&self) -> AgentId {
        self.agent
    }

    /// Its parameters.
    #[must_use]
    pub const fn config(&self) -> &SignalConfig {
        &self.config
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

    /// Orders submitted.
    #[must_use]
    pub const fn sent(&self) -> u64 {
        self.sent
    }

    /// Rejections received for its orders.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.rejected
    }

    /// Prices at which its signal crossed the threshold, whether or not an
    /// order followed.
    #[must_use]
    pub const fn signals(&self) -> u64 {
        self.signals
    }

    /// True while an order is in flight.
    #[must_use]
    pub const fn in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    /// The side the signal asks for at the latest price, if any: `None`
    /// before `lookback + 1` samples or inside the threshold.
    #[must_use]
    pub fn decision(&self) -> Option<Side> {
        let n = usize::try_from(self.config.lookback).ok()?;
        if self.prices.len() < n + 1 {
            return None;
        }
        let last = *self.prices.back()?;
        let base = match self.config.signal {
            Signal::Momentum => *self.prices.front()?,
            Signal::MeanReversion => {
                let mut sum = Decimal::ZERO;
                for p in self.prices.iter().skip(1) {
                    sum = sum.checked_add(*p)?;
                }
                sum.checked_div(Decimal::from(self.config.lookback))?
            }
        };
        if base <= Decimal::ZERO {
            return None;
        }
        let bps = last
            .checked_sub(base)?
            .checked_mul(Decimal::from(10_000))?
            .checked_div(base)?;
        let threshold = Decimal::from(self.config.threshold_bps);
        let up = bps >= threshold;
        let down = bps <= -threshold;
        match (self.config.signal, up, down) {
            (Signal::Momentum, true, _) | (Signal::MeanReversion, _, true) => Some(Side::Buy),
            (Signal::Momentum, _, true) | (Signal::MeanReversion, true, _) => Some(Side::Sell),
            _ => None,
        }
    }

    /// The lots left on `side` before the position bound.
    fn room(&self, side: Side) -> u64 {
        let max = i64::try_from(self.config.max_position).unwrap_or(i64::MAX);
        let left = match side {
            Side::Buy => max.saturating_sub(self.position),
            Side::Sell => max.saturating_add(self.position),
        };
        u64::try_from(left).unwrap_or(0)
    }

    fn on_price<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        price: Decimal,
    ) {
        let keep = usize::try_from(self.config.lookback)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        self.prices.push_back(price);
        while self.prices.len() > keep {
            self.prices.pop_front();
        }
        let Some(side) = self.decision() else {
            return;
        };
        self.signals += 1;
        let now = api.now();
        if self.in_flight.is_some()
            || self.last_order.is_some_and(|t| {
                t.checked_add(self.config.cooldown)
                    .is_ok_and(|next| now < next)
            })
        {
            return;
        }
        let room = self.room(side);
        if room == 0 {
            return;
        }
        // Validated: 1 <= min <= max, so the span is in [1, 2^64 - 1].
        let span = self.config.max_lots.0 - self.config.min_lots.0 + 1;
        let qty = (self.config.min_lots.0 + below(self.stream.next_u64(), span)).min(room);
        let command = AgentCommand::New {
            instrument: self.config.instrument,
            side,
            qty: Lots(qty),
            kind: OrderKind::Market,
            cl_ord_id: None,
        };
        if let Ok(Some(cl_ord_id)) = api.submit(command) {
            self.in_flight = Some(InFlight {
                cl_ord_id,
                order: None,
            });
            self.last_order = Some(now);
            self.sent += 1;
        }
    }

    fn on_report(&mut self, report: &CoreOutput) {
        let mine = |owner: &Owner| *owner == Owner::Agent(self.agent);
        match report {
            CoreOutput::Accepted {
                order,
                owner,
                cl_ord_id,
                ..
            } if mine(owner) => {
                if let Some(f) = &mut self.in_flight
                    && f.cl_ord_id == *cl_ord_id
                {
                    f.order = Some(*order);
                }
            }
            CoreOutput::Rejected {
                owner, cl_ord_id, ..
            } if mine(owner) => {
                self.rejected += 1;
                if self.in_flight.is_some_and(|f| f.cl_ord_id == *cl_ord_id) {
                    self.in_flight = None;
                }
            }
            CoreOutput::Fill(fill) if self.in_flight.and_then(|f| f.order) == Some(fill.order) => {
                let q = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                self.position = match fill.side {
                    Side::Buy => self.position.saturating_add(q),
                    Side::Sell => self.position.saturating_sub(q),
                };
            }
            CoreOutput::Done { order, .. }
                if self.in_flight.and_then(|f| f.order) == Some(*order) =>
            {
                self.in_flight = None;
            }
            _ => {}
        }
    }
}

impl Agent<SignalEvent> for SignalTaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: match self.config.signal {
                Signal::Momentum => "momentum-taker",
                Signal::MeanReversion => "mean-reversion-taker",
            }
            .to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    /// Nothing: it acts on prices only.
    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, _api: &mut AgentApi<'_, S>) {}

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &SignalEvent,
    ) {
        match event {
            SignalEvent::Price(p) => self.on_price(api, *p),
            SignalEvent::Report(r) => self.on_report(r),
        }
    }
}
