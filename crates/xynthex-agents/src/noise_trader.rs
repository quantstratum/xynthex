//! Poisson noise traders (XM3-14, CORE 14 B4).
//!
//! A [`NoiseTrader`] sends market orders on a declared set of instruments
//! at the arrivals of a Poisson process. A run instantiates it once per
//! trader ([`population`]); benchmark B4 has [`B4_TRADERS`] of them.
//!
//! - **Arrivals.** The gaps between arrivals are exponential draws with
//!   mean [`NoiseConfig::mean_gap`], in whole nanoseconds
//!   (`xynthex_kernels::latency::exponential_ns`: inversion on `libm::log`,
//!   CORE 6.1). The first gap starts at the time of `on_start`. The float
//!   stays inside the kernel: this module holds integers only.
//! - **Orders.** Each arrival is one market order, which the core turns
//!   into an IOC limit at the best opposite price plus or minus the
//!   instrument's collar. The instrument is uniform over
//!   [`NoiseConfig::instruments`], the side is a buy with probability
//!   [`NoiseConfig::buy_per_mille`] in 1000, and the size is uniform in
//!   `[min_lots, max_lots]`.
//! - **Draws.** All on the trader's own `AGENT` stream (index 0), a fixed
//!   number per step: one gap at the start, then per arrival the
//!   instrument, the side, the size and the next gap, in that order. A
//!   uniform integer below `n` is the high 64 bits of `x * n` for one raw
//!   output `x`, so it uses no division and no float.
//! - **Wakeups.** The agent API has no timers yet, so the host wakes the
//!   trader: it reads [`NoiseTrader::next_arrival`], sets a wakeup at that
//!   time and delivers [`NoiseEvent::Wake`]. A wakeup sends every arrival
//!   that is due at `now`, in order. The host MUST wake the trader
//!   exactly at `next_arrival`. A late wakeup is a degraded mode: the
//!   sequence of orders is the same, but `submit` stamps each order at
//!   `now`, not at its due time, so the arrivals are no longer those of
//!   the Poisson process. [`NoiseTrader::late`] counts such orders; a
//!   correct host keeps it at 0.
//! - **Activity.** A host may set a rate ([`NoiseTrader::set_rate`], in
//!   thousandths of the base rate; feat/volume-activity): each gap drawn
//!   after it is the exponential draw scaled by `1000 / rate`
//!   ([`xynthex_kernels::activity::scaled_gap`]), so the trader's rate
//!   follows the market's activity at each arrival. The draws are the
//!   same in number and order; without a rate (the default) every gap is
//!   the draw itself.
//! - **Reports.** A rejection (for example a market order on an empty
//!   book) is counted and changes nothing else: the arrival process does
//!   not read the market.
//!
//! Nothing here depends on another agent or on a report, so adding or
//! removing a trader leaves the commands of the others unchanged (CORE 9
//! item 7). The tier is `CrossPlatform`.

use xynthex_core::orders::{OrderKind, Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::{
    Agent, AgentApi, AgentArrival, AgentCommand, AgentDescriptor, ArrivalSink, SubmitError,
};
use xynthex_kernels::activity::scaled_gap;
use xynthex_kernels::latency::exponential_ns;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_tape::manifest::Tier;
use xynthex_types::{AgentId, InstrumentId, Lots, SimDuration, SimTime};

/// The number of noise traders in benchmark B4 (CORE 14).
pub const B4_TRADERS: u32 = 50;

/// The parameters of one noise trader. CORE 14 fixes only the number of
/// traders, so every value here is a run parameter; [`NoiseConfig::new`]
/// gives the defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoiseConfig {
    /// The instruments it trades, each chosen with equal probability. A
    /// repeated instrument is chosen proportionally more often.
    pub instruments: Vec<InstrumentId>,
    /// Mean time between two arrivals, in `[1, 2^53)` ns. Default: 1 s,
    /// one order per simulated second.
    pub mean_gap: SimDuration,
    /// Buys per 1000 orders on average, at most 1000. Default: 500.
    pub buy_per_mille: u16,
    /// Smallest order in lots, at least 1. Default: 1.
    pub min_lots: Lots,
    /// Largest order in lots, at least `min_lots`. Default: 10.
    pub max_lots: Lots,
}

impl NoiseConfig {
    /// Default mean gap: 1 s.
    pub const DEFAULT_MEAN_GAP: SimDuration = SimDuration(1_000_000_000);
    /// Default share of buys: one half.
    pub const DEFAULT_BUY_PER_MILLE: u16 = 500;
    /// Default smallest order.
    pub const DEFAULT_MIN_LOTS: Lots = Lots(1);
    /// Default largest order.
    pub const DEFAULT_MAX_LOTS: Lots = Lots(10);
    /// Mean gaps are below this bound, `2^53` ns (about 104 days), so the
    /// mean converts to the kernel's `f64` exactly and every draw fits a
    /// `u64`.
    pub const MEAN_GAP_BOUND: u64 = 1 << 53;

    /// The default parameters on `instruments`.
    #[must_use]
    pub fn new(instruments: impl IntoIterator<Item = InstrumentId>) -> Self {
        Self {
            instruments: instruments.into_iter().collect(),
            mean_gap: Self::DEFAULT_MEAN_GAP,
            buy_per_mille: Self::DEFAULT_BUY_PER_MILLE,
            min_lots: Self::DEFAULT_MIN_LOTS,
            max_lots: Self::DEFAULT_MAX_LOTS,
        }
    }

    /// Checks every field.
    ///
    /// # Errors
    ///
    /// The first [`NoiseConfigError`] found, in field order.
    pub fn validate(&self) -> Result<(), NoiseConfigError> {
        if self.instruments.is_empty() {
            return Err(NoiseConfigError::NoInstruments);
        }
        if self.mean_gap.0 == 0 || self.mean_gap.0 >= Self::MEAN_GAP_BOUND {
            return Err(NoiseConfigError::MeanGap(self.mean_gap));
        }
        if self.buy_per_mille > 1000 {
            return Err(NoiseConfigError::BuyPerMille(self.buy_per_mille));
        }
        if self.min_lots.0 == 0 || self.max_lots < self.min_lots {
            return Err(NoiseConfigError::Lots {
                min: self.min_lots,
                max: self.max_lots,
            });
        }
        Ok(())
    }
}

/// A [`NoiseConfig`] that cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoiseConfigError {
    /// No instrument to trade.
    #[error("a noise trader needs at least one instrument")]
    NoInstruments,
    /// A mean gap of 0, or one that is not below `2^53` ns.
    #[error("mean gap {0:?} is not in [1, 2^53) ns")]
    MeanGap(SimDuration),
    /// More than 1000 buys per 1000 orders.
    #[error("{0} buys per mille is above 1000")]
    BuyPerMille(u16),
    /// A smallest order of 0 lots, or a largest order below the smallest.
    #[error("order sizes [{min:?}, {max:?}] are not a range of at least 1 lot")]
    Lots {
        /// Smallest order.
        min: Lots,
        /// Largest order.
        max: Lots,
    },
    /// Focus windows that are empty, or not ascending and disjoint.
    #[error("focus windows must be non-empty, ascending and apart")]
    Windows,
    /// More traders than agent ids from the first one.
    #[error("{count} traders from {first:?} do not fit the agent ids")]
    AgentIds {
        /// The first agent id.
        first: AgentId,
        /// Traders asked for.
        count: u32,
    },
}

/// Why a trader stopped: it sends nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoiseHalt {
    /// The next arrival is past the end of simulated time, or the gap
    /// does not fit a whole number of nanoseconds.
    #[error("the next arrival is past the end of simulated time, or the gap does not fit")]
    EndOfTime,
    /// The driver refused an order.
    #[error("an order was not submitted: {0}")]
    Submit(#[from] SubmitError),
}

/// What a noise trader receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoiseEvent {
    /// A wakeup: send what is due.
    Wake,
    /// One of its execution reports.
    Report(CoreOutput),
}

/// One Poisson noise trader.
#[derive(Debug, Clone)]
pub struct NoiseTrader {
    agent: AgentId,
    config: NoiseConfig,
    stream: Stream,
    /// The next arrival; `None` before `on_start` and after a halt.
    next: Option<SimTime>,
    halt: Option<NoiseHalt>,
    sent: u64,
    rejected: u64,
    late: u64,
    /// Focus windows `[from, to)` (XM5-11, DES-SCEN 4 `focus`), ascending
    /// and disjoint, with the order terms they apply.
    windows: Vec<(SimTime, SimTime)>,
    focus: Option<NoiseConfig>,
    /// The rate in thousandths of the base rate for the next gaps
    /// (feat/volume-activity); `None` keeps every gap as drawn.
    rate: Option<u32>,
}

/// The high 64 bits of `x * n`: uniform in `[0, n)` for a uniform `x`, up
/// to a bias below `n / 2^64`.
fn below(x: u64, n: u64) -> u64 {
    // The product of two u64 shifted right by 64 bits fits a u64.
    ((u128::from(x) * u128::from(n)) >> 64) as u64
}

impl NoiseTrader {
    /// The trader `agent` of the run `run_seed`.
    ///
    /// # Errors
    ///
    /// [`NoiseConfigError`] if `config` is not valid.
    pub fn new(
        run_seed: u64,
        agent: AgentId,
        config: NoiseConfig,
    ) -> Result<Self, NoiseConfigError> {
        config.validate()?;
        Ok(Self {
            agent,
            config,
            stream: Stream::new(run_seed, StreamKey::new(Domain::AGENT, agent.0, 0)),
            next: None,
            halt: None,
            sent: 0,
            rejected: 0,
            late: 0,
            windows: Vec::new(),
            focus: None,
            rate: None,
        })
    }

    /// The same trader with focus windows (XM5-11, DES-SCEN 4 `focus`): an
    /// arrival due in one of `windows` (each `[from, to)`) takes its
    /// instrument, side and size from `focus` (its `mean_gap` is not read);
    /// any other arrival from its own config. The draws are the same in
    /// number and order, so its draws before a window equal those of the
    /// trader without it.
    ///
    /// # Errors
    ///
    /// [`NoiseConfigError`] if `focus` is not valid, and
    /// [`NoiseConfigError::Windows`] if a window is empty or the windows
    /// are not ascending and apart (a window ending where the next starts
    /// is refused, as in the scenario's validation).
    pub fn with_focus(
        mut self,
        windows: Vec<(SimTime, SimTime)>,
        focus: NoiseConfig,
    ) -> Result<Self, NoiseConfigError> {
        focus.validate()?;
        if windows.iter().any(|(from, to)| from >= to)
            || windows.windows(2).any(|w| w[0].1 >= w[1].0)
        {
            return Err(NoiseConfigError::Windows);
        }
        self.windows = windows;
        self.focus = Some(focus);
        Ok(self)
    }

    /// Its agent id, which keys its stream.
    #[must_use]
    pub const fn agent(&self) -> AgentId {
        self.agent
    }

    /// Sets the instruments it trades from its next arrival on (XM9-M4: a
    /// continuous run follows the listings, so it never sends an order to
    /// a settled instrument and trades the series a roll lists). The draws
    /// are unchanged in number and order.
    ///
    /// # Errors
    ///
    /// [`NoiseConfigError`] if the set is empty; the trader keeps its set.
    pub fn set_instruments(
        &mut self,
        instruments: Vec<InstrumentId>,
    ) -> Result<(), NoiseConfigError> {
        let config = NoiseConfig {
            instruments,
            ..self.config.clone()
        };
        config.validate()?;
        self.config = config;
        Ok(())
    }

    /// Its parameters.
    #[must_use]
    pub const fn config(&self) -> &NoiseConfig {
        &self.config
    }

    /// When it next wants a [`NoiseEvent::Wake`]; `None` before `on_start`
    /// and once halted.
    #[must_use]
    pub const fn next_arrival(&self) -> Option<SimTime> {
        self.next
    }

    /// Why it stopped, if it did.
    #[must_use]
    pub const fn halt(&self) -> Option<NoiseHalt> {
        self.halt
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

    /// Orders sent after their due time, because the wakeup came later
    /// than [`NoiseTrader::next_arrival`]. Such an order is stamped at the
    /// wakeup, not at its arrival, so a host that wakes the trader on time
    /// keeps this at 0, and a run should assert it.
    #[must_use]
    pub const fn late(&self) -> u64 {
        self.late
    }

    /// Sets the rate of the gaps it draws from now on, in thousandths of
    /// its base rate (feat/volume-activity): 2000 halves its mean gap.
    /// `None` (the default) keeps each gap as drawn; so does `Some(1000)`.
    /// The draws are unchanged in number and order. A zero rate halts it
    /// at its next gap.
    pub const fn set_rate(&mut self, per_mille: Option<u32>) {
        self.rate = per_mille;
    }

    /// Draws one gap and sets the arrival after `from`.
    fn schedule(&mut self, from: SimTime) {
        let rate = self.rate;
        let at = exponential_ns(&mut self.stream, self.config.mean_gap.0)
            .and_then(|gap| rate.map_or(Some(gap), |r| scaled_gap(gap, r)))
            .and_then(|gap| from.checked_add(SimDuration(gap)).ok());
        self.next = at;
        if at.is_none() {
            self.halt = Some(NoiseHalt::EndOfTime);
        }
    }

    /// The order of one arrival due at `due`: three draws, instrument,
    /// side and size, on the focus terms when `due` is in a window.
    fn draw_order(&mut self, due: SimTime) -> AgentCommand {
        let config = match &self.focus {
            Some(f) if self.windows.iter().any(|(a, b)| *a <= due && due < *b) => f,
            _ => &self.config,
        };
        let choices = config.instruments.len() as u64;
        let index = below(self.stream.next_u64(), choices);
        let instrument = usize::try_from(index)
            .ok()
            .and_then(|i| config.instruments.get(i))
            .copied()
            .unwrap_or_else(|| unreachable!("the index is below the number of instruments"));
        let side = if below(self.stream.next_u64(), 1000) < u64::from(config.buy_per_mille) {
            Side::Buy
        } else {
            Side::Sell
        };
        // Validated: 1 <= min <= max, so the span is in [1, 2^64 - 1].
        let span = config.max_lots.0 - config.min_lots.0 + 1;
        let qty = Lots(config.min_lots.0 + below(self.stream.next_u64(), span));
        AgentCommand::New {
            instrument,
            side,
            qty,
            kind: OrderKind::Market,
            cl_ord_id: None,
        }
    }

    /// Sends every arrival due at `now`, then waits for the next one.
    fn wake<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let now = api.now();
        while let Some(due) = self.next.filter(|due| *due <= now) {
            let command = self.draw_order(due);
            if let Err(error) = api.submit(command) {
                self.next = None;
                self.halt = Some(NoiseHalt::Submit(error));
                return;
            }
            self.sent += 1;
            if due < now {
                self.late += 1;
            }
            self.schedule(due);
        }
    }
}

impl Agent<NoiseEvent> for NoiseTrader {
    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            kind: "noise-trader".to_owned(),
            crate_name: "xynthex-agents".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tier: Tier::CrossPlatform,
            think: SimDuration(0),
        }
    }

    /// Draws the first gap from the start time. A second call is ignored.
    fn on_start<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        if self.next.is_none() && self.halt.is_none() {
            self.schedule(api.now());
        }
    }

    fn on_event<S: ArrivalSink<AgentArrival>>(
        &mut self,
        api: &mut AgentApi<'_, S>,
        event: &NoiseEvent,
    ) {
        match event {
            NoiseEvent::Wake => self.wake(api),
            NoiseEvent::Report(CoreOutput::Rejected { owner, .. })
                if *owner == Owner::Agent(self.agent) =>
            {
                self.rejected += 1;
            }
            NoiseEvent::Report(_) => {}
        }
    }
}

/// `count` traders with the same `config` and consecutive agent ids from
/// `first`. Each has its own stream, keyed by its id alone.
///
/// # Errors
///
/// [`NoiseConfigError`] if `config` is not valid or the ids do not fit.
pub fn population(
    run_seed: u64,
    first: AgentId,
    count: u32,
    config: &NoiseConfig,
) -> Result<Vec<NoiseTrader>, NoiseConfigError> {
    config.validate()?;
    (0..count)
        .map(|n| {
            let id = first
                .0
                .checked_add(n)
                .ok_or(NoiseConfigError::AgentIds { first, count })?;
            NoiseTrader::new(run_seed, AgentId(id), config.clone())
        })
        .collect()
}
