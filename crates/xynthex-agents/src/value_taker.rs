//! Value agents (ADR 0029): takers with an opinion on what XYZ is worth.
//!
//! A [`ValueTaker`] observes the value of XYZ, the fundamental without the
//! order flow's impact, with noise, and keeps an estimate of it: the
//! exponential average of its observations. At the arrivals of a Poisson
//! process it compares the estimate with the middle of its book and, when
//! they are at least its threshold apart, sends one market order toward the
//! estimate.
//!
//! - **Observations.** The host gives the value at each step it chooses
//!   ([`ValueEvent::Value`]), already delayed. The agent multiplies it by
//!   `1 + noise`, a normal draw of standard deviation `noise_bps`, rounded
//!   to 9 decimals.
//! - **Orders.** The size goes linearly from `min_lots` at the threshold to
//!   `max_lots` at [`FULL_SIZE_AT`] times the threshold, cut to the room
//!   left in `[-max_position, max_position]`. One order in flight at a time.
//! - **Exit.** Within `exit_bps` of its estimate it closes its position, at
//!   most `max_lots` at a time, so it is free to trade the next move.
//! - **Draws.** One normal per observation on the agent's `INFO` stream, and
//!   one exponential gap at the start and at each arrival on its `AGENT`
//!   stream, so the draws do not depend on the market.
//! - **Wakeups.** As the noise traders: the host wakes it exactly at
//!   [`ValueTaker::next_arrival`] with the top of its book.

use crate::arbitrageur::BookTop;
use xynthex_core::orders::{OrderKind, Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink,
};
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_tape::manifest::Tier;
use xynthex_types::{AgentId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, SimDuration, SimTime};

/// The distance, in thresholds, at which an order has its largest size.
pub const FULL_SIZE_AT: u32 = 4;

/// The parameters of one value agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueConfig {
    /// The instrument it trades.
    pub instrument: InstrumentId,
    /// Its price tick, in USDC.
    pub tick: Decimal,
    /// Mean time between two looks at the book.
    pub mean_gap: SimDuration,
    /// The standard deviation of an observation, in basis points, at most
    /// 1,000.
    pub noise_bps: u32,
    /// The weight of a new observation in the estimate, in thousandths,
    /// in `1..=1_000`.
    pub weight: u32,
    /// The least distance to trade, in basis points, in `1..=10_000`.
    pub threshold_bps: u32,
    /// The distance, in basis points and below the threshold, at which it
    /// closes its position; 0 closes it only at the estimate.
    pub exit_bps: u32,
    /// Smallest order in lots, at least 1.
    pub min_lots: Lots,
    /// Largest order in lots, at least `min_lots`.
    pub max_lots: Lots,
    /// The largest filled position, long or short, in lots, at least
    /// `max_lots` and below `2^62`.
    pub max_position: u64,
}

/// A [`ValueConfig`] that cannot be used: the name of the first field out
/// of its domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("value agent: {0} is out of its domain")]
pub struct ValueConfigError(pub &'static str);

/// The longest mean gap: one day.
const MAX_GAP: SimDuration = SimDuration(86_400_000_000_000);

impl ValueConfig {
    /// Checks every field, in field order.
    ///
    /// # Errors
    ///
    /// [`ValueConfigError`] naming the first field out of its domain.
    pub fn validate(&self) -> Result<(), ValueConfigError> {
        if self.tick <= Decimal::ZERO {
            return Err(ValueConfigError("tick"));
        }
        if self.mean_gap.0 == 0 || self.mean_gap > MAX_GAP {
            return Err(ValueConfigError("mean_gap"));
        }
        if self.noise_bps > 1_000 {
            return Err(ValueConfigError("noise_bps"));
        }
        if self.weight == 0 || self.weight > 1_000 {
            return Err(ValueConfigError("weight"));
        }
        if self.threshold_bps == 0 || self.threshold_bps > 10_000 {
            return Err(ValueConfigError("threshold_bps"));
        }
        if self.exit_bps >= self.threshold_bps {
            return Err(ValueConfigError("exit_bps"));
        }
        if self.min_lots.0 == 0 || self.max_lots < self.min_lots {
            return Err(ValueConfigError("lots"));
        }
        if self.max_position < self.max_lots.0 || self.max_position >= 1 << 62 {
            return Err(ValueConfigError("max_position"));
        }
        Ok(())
    }
}

/// What a value agent receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueEvent {
    /// The value of XYZ, without the order flow's impact, as of the
    /// agent's delay.
    Value(Decimal),
    /// A wakeup at [`ValueTaker::next_arrival`], with the top of its book.
    Wake(BookTop),
    /// One of its execution reports.
    Report(CoreOutput),
}

/// The order in flight: its `ClOrdId`, then its id once accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InFlight {
    cl_ord_id: ClOrdId,
    order: Option<OrderId>,
}

/// What a value agent did, for the run's report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ValueCounts {
    /// Orders sent.
    pub sent: u64,
    /// Of them, buys.
    pub buys: u64,
    /// Rejections received.
    pub rejected: u64,
    /// Lots filled.
    pub filled: u64,
}

/// One value agent.
#[derive(Debug, Clone)]
pub struct ValueTaker {
    agent: AgentId,
    config: ValueConfig,
    arrivals: Stream,
    noise: Stream,
    estimate: Option<Decimal>,
    next: Option<SimTime>,
    position: i64,
    in_flight: Option<InFlight>,
    counts: ValueCounts,
}

impl ValueTaker {
    /// The agent `agent` of the run `run_seed`.
    ///
    /// # Errors
    ///
    /// [`ValueConfigError`] if `config` is not valid.
    pub fn new(
        run_seed: u64,
        agent: AgentId,
        config: ValueConfig,
    ) -> Result<Self, ValueConfigError> {
        config.validate()?;
        let stream = |domain| Stream::new(run_seed, StreamKey::new(domain, agent.0, 0));
        Ok(Self {
            agent,
            config,
            arrivals: stream(Domain::AGENT),
            noise: stream(Domain::INFO),
            estimate: None,
            next: None,
            position: 0,
            in_flight: None,
            counts: ValueCounts::default(),
        })
    }

    /// Its agent id, which keys its streams.
    #[must_use]
    pub const fn agent(&self) -> AgentId {
        self.agent
    }

    /// Its parameters.
    #[must_use]
    pub const fn config(&self) -> &ValueConfig {
        &self.config
    }

    /// Its estimate of the value; `None` before the first observation.
    #[must_use]
    pub const fn estimate(&self) -> Option<Decimal> {
        self.estimate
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

    /// Its counts.
    #[must_use]
    pub const fn counts(&self) -> ValueCounts {
        self.counts
    }

    /// The next arrival; `None` before `on_start` or past the end of time.
    #[must_use]
    pub const fn next_arrival(&self) -> Option<SimTime> {
        self.next
    }

    fn schedule(&mut self, from: SimTime) {
        self.next = exponential_ns(&mut self.arrivals, self.config.mean_gap.0)
            .and_then(|gap| from.checked_add(SimDuration(gap)).ok());
    }

    /// One noisy observation into the estimate. The draw is made whatever
    /// the value, so the stream does not depend on it.
    fn observe(&mut self, value: Decimal) {
        let draw = Decimal::from_f64_retain(self.noise.standard_normal());
        let Some(seen) = draw
            .and_then(|z| z.checked_mul(Decimal::new(i64::from(self.config.noise_bps), 4)))
            .and_then(|e| Decimal::ONE.checked_add(e))
            .and_then(|f| value.checked_mul(f))
            .map(|v| v.round_dp(9))
            .filter(|v| *v > Decimal::ZERO)
        else {
            return;
        };
        self.estimate = match self.estimate {
            None => Some(seen),
            Some(old) => {
                let step = (seen - old) * Decimal::new(i64::from(self.config.weight), 3);
                Some((old + step).round_dp(9))
            }
        };
    }

    /// The side and size its estimate asks for with `top`, before the
    /// position bound: `None` with an empty side, or inside the threshold
    /// with nothing to close.
    #[must_use]
    pub fn decision(&self, top: &BookTop) -> Option<(Side, u64)> {
        let estimate = self.estimate?;
        let price = |t: xynthex_types::Ticks| {
            Decimal::from(u64::try_from(t.0).ok()?).checked_mul(self.config.tick)
        };
        let mid = price(top.bid?.0)?
            .checked_add(price(top.ask?.0)?)?
            .checked_div(Decimal::TWO)?;
        if mid <= Decimal::ZERO {
            return None;
        }
        let gap = estimate
            .checked_sub(mid)?
            .checked_mul(Decimal::from(10_000))?
            .checked_div(mid)?;
        let threshold = Decimal::from(self.config.threshold_bps);
        let over = gap.abs().checked_sub(threshold)?;
        if over < Decimal::ZERO {
            // Near its estimate it closes what it holds.
            let side = if self.position > 0 {
                Side::Sell
            } else {
                Side::Buy
            };
            let lots = self.position.unsigned_abs().min(self.config.max_lots.0);
            let near = gap.abs() <= Decimal::from(self.config.exit_bps);
            return (near && lots > 0).then_some((side, lots));
        }
        let share = over
            .checked_div(threshold * Decimal::from(FULL_SIZE_AT - 1))?
            .min(Decimal::ONE);
        let span = Decimal::from(self.config.max_lots.0 - self.config.min_lots.0);
        let more = u64::try_from(span.checked_mul(share)?.floor()).ok()?;
        let side = if gap > Decimal::ZERO {
            Side::Buy
        } else {
            Side::Sell
        };
        Some((side, self.config.min_lots.0 + more))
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

    fn wake<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>, top: &BookTop) {
        let now = api.now();
        let mut due = false;
        while let Some(at) = self.next.filter(|at| *at <= now) {
            due = true;
            self.schedule(at);
        }
        if !due || self.in_flight.is_some() {
            return;
        }
        let Some((side, lots)) = self.decision(top) else {
            return;
        };
        let qty = lots.min(self.room(side));
        if qty == 0 {
            return;
        }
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
            self.counts.sent += 1;
            self.counts.buys += u64::from(side == Side::Buy);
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
                self.counts.rejected += 1;
                if self.in_flight.is_some_and(|f| f.cl_ord_id == *cl_ord_id) {
                    self.in_flight = None;
                }
            }
            CoreOutput::Fill(fill) if self.in_flight.and_then(|f| f.order) == Some(fill.order) => {
                let q = i64::try_from(fill.qty.0).unwrap_or(i64::MAX);
                self.counts.filled = self.counts.filled.saturating_add(fill.qty.0);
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

impl Agent<ValueEvent> for ValueTaker {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "value-taker".to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        self.schedule(api.now());
    }

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &ValueEvent,
    ) {
        match event {
            ValueEvent::Value(v) => self.observe(*v),
            ValueEvent::Wake(top) => self.wake(api, top),
            ValueEvent::Report(r) => self.on_report(r),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_types::Ticks;

    fn config(noise_bps: u32) -> ValueConfig {
        ValueConfig {
            instrument: InstrumentId(0),
            tick: Decimal::new(1, 2),
            mean_gap: SimDuration(1_000_000_000),
            noise_bps,
            weight: 500,
            threshold_bps: 10,
            exit_bps: 2,
            min_lots: Lots(1),
            max_lots: Lots(31),
            max_position: 100,
        }
    }

    /// A book one tick either side of 1,000.
    fn top() -> BookTop {
        BookTop {
            bid: Some((Ticks(99_999), Lots(5))),
            ask: Some((Ticks(100_001), Lots(5))),
        }
    }

    fn taker(noise_bps: u32) -> ValueTaker {
        ValueTaker::new(7, AgentId(4_401), config(noise_bps)).expect("valid")
    }

    #[test]
    fn it_trades_toward_its_estimate_and_more_the_further_it_is() {
        for (value, want) in [
            (100_099, None),
            (100_100, Some((Side::Buy, 1))),
            (100_250, Some((Side::Buy, 16))),
            (100_400, Some((Side::Buy, 31))),
            (105_000, Some((Side::Buy, 31))),
            (99_900, Some((Side::Sell, 1))),
            (99_600, Some((Side::Sell, 31))),
        ] {
            let mut t = taker(0);
            assert_eq!(t.decision(&top()), None, "no estimate yet");
            t.observe(Decimal::new(value, 2));
            assert_eq!(t.decision(&top()), want, "{value}");
        }
    }

    #[test]
    fn near_its_estimate_it_closes_its_position() {
        for (value, position, want) in [
            (100_010, 40, Some((Side::Sell, 31))),
            (99_990, -5, Some((Side::Buy, 5))),
            (100_050, 40, None),
            (100_010, 0, None),
        ] {
            let mut t = taker(0);
            t.observe(Decimal::new(value, 2));
            t.position = position;
            assert_eq!(t.decision(&top()), want, "{value} {position}");
        }
    }

    #[test]
    fn an_empty_side_asks_for_nothing() {
        let mut t = taker(0);
        t.observe(Decimal::from(1_100));
        let one_sided = BookTop { bid: None, ..top() };
        assert_eq!(t.decision(&one_sided), None);
    }

    #[test]
    fn the_estimate_averages_the_observations() {
        let mut t = taker(0);
        t.observe(Decimal::from(1_000));
        t.observe(Decimal::from(1_010));
        assert_eq!(t.estimate(), Some(Decimal::from(1_005)));
    }

    #[test]
    fn the_noise_is_the_agents_own_and_repeats_with_the_seed() {
        let run = |agent| {
            let mut t = ValueTaker::new(7, AgentId(agent), config(20)).expect("valid");
            (0..5)
                .map(|_| {
                    t.observe(Decimal::from(1_000));
                    t.estimate().expect("an estimate")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(run(4_401), run(4_401));
        assert_ne!(run(4_401), run(4_402));
        assert!(run(4_401).iter().any(|e| *e != Decimal::from(1_000)));
    }

    #[test]
    fn a_config_out_of_its_domain_names_the_field() {
        let bad = |f: fn(&mut ValueConfig)| {
            let mut c = config(0);
            f(&mut c);
            c.validate().map_err(|e| e.0)
        };
        assert_eq!(bad(|_| {}), Ok(()));
        assert_eq!(bad(|c| c.tick = Decimal::ZERO), Err("tick"));
        assert_eq!(bad(|c| c.mean_gap = SimDuration(0)), Err("mean_gap"));
        assert_eq!(bad(|c| c.noise_bps = 1_001), Err("noise_bps"));
        assert_eq!(bad(|c| c.weight = 0), Err("weight"));
        assert_eq!(bad(|c| c.threshold_bps = 0), Err("threshold_bps"));
        assert_eq!(bad(|c| c.exit_bps = 10), Err("exit_bps"));
        assert_eq!(bad(|c| c.max_lots = Lots(0)), Err("lots"));
        assert_eq!(bad(|c| c.max_position = 30), Err("max_position"));
    }
}
