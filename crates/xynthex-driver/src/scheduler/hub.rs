//! The hub queue (`docs/design/gateway.md` 6.1, 8.2; XM4-09): what the
//! driver tells the fan-out hub after each core input. The driver pushes,
//! in this order, `Dispatched { trace, seq }` if the input came from
//! ingress, then `Committed { seq, t, outputs }`, and after the seal
//! `Sealed { results }`.
//!
//! The queue is bounded. When it is full the driver **waits**: the hub
//! replica must equal the core books at every seq, so no notice is ever
//! dropped. The wait only delays wall time, like a slow core; with no
//! ingress the tape does not depend on wall time, so a slow hub leaves the
//! hashes unchanged (contract). Nothing here reaches a record or a hash:
//! the hub reads committed outputs only.

use super::ingress::Trace;
use super::run::RunResults;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use xynthex_types::SimTime;

/// One message from the driver to the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubNotice<O> {
    /// The ingress item `trace` was dispatched as input `seq`.
    Dispatched {
        /// The item's trace.
        trace: Trace,
        /// Its input.
        seq: u64,
    },
    /// Input `seq` at `t` was taped and applied with these outputs.
    Committed {
        /// The input.
        seq: u64,
        /// Its time.
        t: SimTime,
        /// Its outputs, in emission order.
        outputs: Vec<O>,
    },
    /// External feed `feed` is released up to input `seq`, at the class 4
    /// instant `t` (gateway.md 6.2).
    Release {
        /// The feed.
        feed: u32,
        /// The last input of the released view.
        seq: u64,
        /// The release instant.
        t: SimTime,
    },
    /// The driver's status: lag and speed (gateway.md 3.3; XM4-16). Not a
    /// record; at most once per wall second.
    Status(super::paced::DriverStatus),
    /// The tape is sealed; nothing follows.
    Sealed {
        /// The run's results.
        results: RunResults,
    },
}

/// The hub is gone: its end was dropped or its thread ended. The loop
/// ends the run ([`super::run::AbortCause::HubGone`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the hub is gone")]
pub struct HubGone;

/// Where the dispatch loop sends its hub notices. `()` sends nothing.
/// A sink waits while the hub's queue is full, and returns [`HubGone`]
/// when the hub cannot take notices any more.
pub trait HubSink<O> {
    /// Input `seq` came from the ingress item `trace`.
    ///
    /// # Errors
    ///
    /// [`HubGone`].
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone>;
    /// Input `seq` at `t` produced `outputs`.
    ///
    /// # Errors
    ///
    /// [`HubGone`].
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[O]) -> Result<(), HubGone>;
    /// External feed `feed` is released up to `seq` at `t`.
    ///
    /// # Errors
    ///
    /// [`HubGone`].
    fn released(&mut self, _feed: u32, _seq: u64, _t: SimTime) -> Result<(), HubGone> {
        Ok(())
    }
    /// The driver's status (gateway.md 3.3; XM4-16), at most once per
    /// wall second: not a record. Sends nothing by default.
    ///
    /// # Errors
    ///
    /// [`HubGone`].
    fn status(&mut self, _status: &super::paced::DriverStatus) -> Result<(), HubGone> {
        Ok(())
    }
    /// The tape is sealed with `results`.
    ///
    /// # Errors
    ///
    /// [`HubGone`].
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone>;
}

impl<O> HubSink<O> for () {
    fn dispatched(&mut self, _trace: Trace, _seq: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _seq: u64, _t: SimTime, _outputs: &[O]) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _results: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

/// The driver's end of the bounded hub queue.
#[derive(Debug)]
pub struct HubSender<O> {
    tx: SyncSender<HubNotice<O>>,
    waits: u64,
}

/// A bounded hub queue of `capacity` notices (gateway.md 8.2; default
/// [`HUB_CAPACITY`]).
///
/// # Panics
///
/// If `capacity` is zero.
#[must_use]
pub fn hub_queue<O>(capacity: usize) -> (HubSender<O>, Receiver<HubNotice<O>>) {
    assert!(capacity > 0, "a hub queue holds at least one notice");
    let (tx, rx) = sync_channel(capacity);
    (HubSender { tx, waits: 0 }, rx)
}

/// The default hub queue capacity (gateway.md 8.2).
pub const HUB_CAPACITY: usize = 65_536;

impl<O> HubSender<O> {
    /// How many pushes found the queue full and waited (gateway.md 6.1:
    /// waiting is lag, and it is reported).
    #[must_use]
    pub const fn waits(&self) -> u64 {
        self.waits
    }

    fn send(&mut self, notice: HubNotice<O>) -> Result<(), HubGone> {
        match self.tx.try_send(notice) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(notice)) => {
                self.waits += 1;
                self.tx.send(notice).map_err(|_| HubGone)
            }
            Err(TrySendError::Disconnected(_)) => Err(HubGone),
        }
    }
}

impl<O: Clone> HubSink<O> for HubSender<O> {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        self.send(HubNotice::Dispatched { trace, seq })
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[O]) -> Result<(), HubGone> {
        self.send(HubNotice::Committed {
            seq,
            t,
            outputs: outputs.to_vec(),
        })
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.send(HubNotice::Release { feed, seq, t })
    }
    fn status(&mut self, status: &super::paced::DriverStatus) -> Result<(), HubGone> {
        self.send(HubNotice::Status(*status))
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        self.send(HubNotice::Sealed { results: *results })
    }
}
