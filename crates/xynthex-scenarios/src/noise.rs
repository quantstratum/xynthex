//! A noise trader for R-M2: at each of its wakeups it may send one market
//! order of a random size and side on one instrument. Integer draws on its
//! own `AGENT` stream, so it is `CrossPlatform`. It is what moves the market
//! maker's inventory, and so its quotes, off parity for the arbitrageur.
//!
//! The X-M3 Poisson noise traders are `xynthex_agents::noise_trader`
//! (XM3-14). R-M2 stays on this one: its draws are part of the R-M2 golden
//! tape hashes.

use xynthex_core::orders::{OrderKind, Side};
use xynthex_driver::agent::{AgentApi, AgentArrival, AgentCommand, ArrivalSink};
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_types::{InstrumentId, Lots};

/// The noise trader.
#[derive(Debug, Clone)]
pub struct Noise {
    stream: Stream,
    instrument: InstrumentId,
    /// Acts on one wakeup in `every`.
    every: u64,
    /// Largest order, in lots.
    max_lots: u64,
}

impl Noise {
    /// A noise trader `agent` on `instrument`.
    #[must_use]
    pub fn new(
        run_seed: u64,
        agent: u32,
        instrument: InstrumentId,
        every: u64,
        max_lots: u64,
    ) -> Self {
        Self {
            stream: Stream::new(run_seed, StreamKey::new(Domain::AGENT, agent, 0)),
            instrument,
            every: every.max(1),
            max_lots: max_lots.max(1),
        }
    }

    /// One wakeup: three draws, act, side and size.
    pub fn wake<S: ArrivalSink<AgentArrival>>(&mut self, api: &mut AgentApi<'_, S>) {
        let act = self.stream.next_u64().is_multiple_of(self.every);
        let side = if self.stream.next_u64().is_multiple_of(2) {
            Side::Buy
        } else {
            Side::Sell
        };
        let lots = 1 + self.stream.next_u64() % self.max_lots;
        if act {
            let _ = api.submit(AgentCommand::New {
                instrument: self.instrument,
                side,
                qty: Lots(lots),
                kind: OrderKind::Market,
                cl_ord_id: None,
            });
        }
    }
}
