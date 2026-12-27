//! The hub's book replica (gateway.md 2, 6.2; XM4-09): every book as the
//! committed outputs leave it, rebuilt from the `Level` deltas (each
//! carries the level's resulting quantity, so applying it is a plain
//! overwrite) and the listings.
//!
//! It is the at-commit replica: it serves only the differential test (I14)
//! and the derivation of the released feed views. No public market data
//! leaves the hub from it (I19).

use std::collections::{BTreeMap, BTreeSet};

use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_types::{InstrumentId, Lots, Ticks};

use crate::hub::VenueOutputs;

/// Every level of every book: `(instrument, side, price) -> qty`.
pub type Levels = BTreeMap<(InstrumentId, Side, Ticks), Lots>;

/// The replica refused a notice (review F5): inputs must come in seq order
/// without a gap, as the driver commits them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("committed input {got} after {last}: the replica needs seq {last} + 1")]
pub struct ReplicaError {
    /// The last input applied.
    pub last: u64,
    /// The input that came.
    pub got: u64,
}

/// The books at the last committed `seq`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookReplica {
    levels: Levels,
    listed: BTreeSet<InstrumentId>,
    seq: u64,
}

impl BookReplica {
    /// An empty replica, before any input.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies the outputs of input `seq`, in emission order. Every output
    /// kind is classified here by name, so a new kind does not compile
    /// until it is (review F5).
    ///
    /// # Errors
    ///
    /// [`ReplicaError`] unless `seq` follows the last input applied; the
    /// replica is unchanged.
    pub fn apply<O: VenueOutputs>(&mut self, seq: u64, outputs: &[O]) -> Result<(), ReplicaError> {
        if self.seq.checked_add(1) != Some(seq) {
            return Err(ReplicaError {
                last: self.seq,
                got: seq,
            });
        }
        for out in outputs {
            match out.venue_output() {
                VenueOutput::Core(core) => match core {
                    CoreOutput::Level(delta) => {
                        let key = (delta.instrument, delta.side, delta.price);
                        if delta.qty.0 == 0 {
                            self.levels.remove(&key);
                        } else {
                            self.levels.insert(key, delta.qty);
                        }
                    }
                    // Book state is in the level deltas alone (each carries
                    // the level's resulting quantity, CORE 17 item 6).
                    CoreOutput::Posting(_)
                    | CoreOutput::Accepted { .. }
                    | CoreOutput::Rejected { .. }
                    | CoreOutput::Replaced { .. }
                    | CoreOutput::ReplaceRejected { .. }
                    | CoreOutput::CancelRejected { .. }
                    | CoreOutput::Fill(_)
                    | CoreOutput::Trade(_)
                    | CoreOutput::Done { .. }
                    | CoreOutput::AdlClose(_)
                    | CoreOutput::MassCancelled(_)
                    | CoreOutput::MassCancelRejected { .. }
                    | CoreOutput::Fatal(_) => {}
                },
                VenueOutput::Listed(spec, ..) => {
                    self.listed.insert(spec.spec().id);
                }
                VenueOutput::Fundamental(_)
                | VenueOutput::Index(_)
                | VenueOutput::Fixing(_)
                | VenueOutput::Mark(_)
                | VenueOutput::Funding(_)
                | VenueOutput::Expiry(_)
                | VenueOutput::Collateral(_)
                | VenueOutput::Roll(_)
                | VenueOutput::Forward(_)
                | VenueOutput::Vol(_)
                | VenueOutput::Liquidation(_)
                | VenueOutput::Fatal(_)
                | VenueOutput::SpeedChanged(_)
                | VenueOutput::AccountAdjusted(_)
                | VenueOutput::AccountAdjustRejected(_)
                | VenueOutput::AccountOpened(_)
                | VenueOutput::AccountOpenRejected(_)
                | VenueOutput::PositionModeChanged(_)
                | VenueOutput::PositionModeRejected { .. }
                | VenueOutput::Carried(_)
                | VenueOutput::CarriedLegs(_)
                | VenueOutput::CarrySettled(_)
                | VenueOutput::SessionOpened { .. }
                | VenueOutput::SessionOpenRejected { .. }
                | VenueOutput::SessionClosed { .. }
                | VenueOutput::SessionCloseRejected { .. } => {}
                // A trigger changes no book: its child's book outputs are
                // `Core`. Trigger reports reach the edges in XM8-15b.
                VenueOutput::Trigger(_) => {}
            }
        }
        self.seq = seq;
        Ok(())
    }

    /// The first difference with `core`, the core's books after the same
    /// input, or `None`.
    #[must_use]
    pub fn differs_from(&self, core: &Levels) -> Option<String> {
        if &self.levels == core {
            return None;
        }
        let only_replica = self.levels.iter().find(|(k, v)| core.get(k) != Some(v));
        let only_core = core.iter().find(|(k, v)| self.levels.get(k) != Some(v));
        Some(format!(
            "after seq {}: replica {only_replica:?}, core {only_core:?}",
            self.seq
        ))
    }

    /// As [`Self::differs_from`], on the books of `ids` only.
    #[must_use]
    pub fn differs_on(&self, core: &Levels, ids: &BTreeSet<InstrumentId>) -> Option<String> {
        let mine: Levels = self
            .levels
            .iter()
            .filter(|((id, ..), _)| ids.contains(id))
            .map(|(k, v)| (*k, *v))
            .collect();
        if &mine == core {
            return None;
        }
        Some(format!(
            "after seq {} on {ids:?}: replica {:?}, core {:?}",
            self.seq,
            mine.iter().find(|(k, v)| core.get(k) != Some(v)),
            core.iter().find(|(k, v)| mine.get(k) != Some(v))
        ))
    }

    /// The last applied input.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// Every instrument listed so far.
    #[must_use]
    pub const fn listed(&self) -> &BTreeSet<InstrumentId> {
        &self.listed
    }

    /// The levels of `instrument`: bids then asks, each by price ascending.
    #[must_use]
    pub fn levels(&self, instrument: InstrumentId) -> Vec<(Side, Ticks, Lots)> {
        let mut out = Vec::new();
        for side in [Side::Buy, Side::Sell] {
            out.extend(
                self.levels
                    .range((instrument, side, Ticks(0))..=(instrument, side, Ticks(u128::MAX)))
                    .map(|((_, s, p), q)| (*s, *p, *q)),
            );
        }
        out
    }
}
