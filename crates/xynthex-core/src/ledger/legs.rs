//! The two legs of a hedged account (ADR 0028, issue #35).
//!
//! The net [`Position`] of an account in an instrument stays the only one
//! that moves cash and sets margin. An account in hedge mode also keeps, per
//! derivative, a **long** and a **short** leg: how the net position, its
//! realised amount, its fees and its funding split between the sides. While
//! the account is hedged, every input keeps, to the quantum:
//!
//! - `long.q + short.q = net.q`, with `long.q >= 0 >= short.q`;
//! - `realised - basis`, `fees` and `funding` of the two legs move by
//!   exactly what those of the net position move.
//!
//! `realised - basis` is what a fill, a close or a settlement adds its cash
//! to, whatever the entry prices, so the legs and the net position agree on
//! the result and differ only in how much of it is realised.

use super::{Position, Result, add, apply_adl_to_position, apply_to_position};
use xynthex_types::{Lots, Ticks, ValidatedSpec};

/// A leg of a hedged position: the side an order of a hedged account names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PositionSide {
    /// The long leg: buys open it, sells close it.
    Long,
    /// The short leg: sells open it, buys close it.
    Short,
}

impl PositionSide {
    /// The other leg.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Long => Self::Short,
            Self::Short => Self::Long,
        }
    }

    /// Whether a buy (`buy`) or a sell closes this leg.
    #[must_use]
    pub const fn closed_by(self, buy: bool) -> bool {
        matches!(self, Self::Short) == buy
    }

    /// The leg a buy or a sell closes.
    #[must_use]
    pub const fn closing(buy: bool) -> Self {
        if buy { Self::Short } else { Self::Long }
    }
}

/// The legs of one hedged account in one derivative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Legs {
    /// The long leg: `q` is never negative.
    pub long: Position,
    /// The short leg: `q` is never positive.
    pub short: Position,
}

impl Legs {
    /// The leg of `side`.
    #[must_use]
    pub const fn leg(&self, side: PositionSide) -> &Position {
        match side {
            PositionSide::Long => &self.long,
            PositionSide::Short => &self.short,
        }
    }

    pub(super) const fn leg_mut(&mut self, side: PositionSide) -> &mut Position {
        match side {
            PositionSide::Long => &mut self.long,
            PositionSide::Short => &mut self.short,
        }
    }

    /// True if neither leg is open.
    #[must_use]
    pub const fn is_flat(&self) -> bool {
        self.long.q == 0 && self.short.q == 0
    }

    /// Books a fill of `n` lots at `p` with the `fee` of this side.
    /// `leg` is the one its order names; a fill of the core's own orders
    /// names none and closes the leg its side reduces. A close larger than
    /// its leg closes it and opens the rest on the other leg, as a fill
    /// larger than a net position flips it: admission and the pass over the
    /// resting closes keep it from happening, and the identities of the
    /// module hold if it does.
    ///
    /// # Errors
    ///
    /// Arithmetic errors.
    pub fn apply_fill(
        &mut self,
        leg: Option<PositionSide>,
        side: super::Side,
        p: Ticks,
        n: Lots,
        fee: i128,
        spec: &ValidatedSpec,
    ) -> Result<()> {
        let buy = side == super::Side::Buy;
        let named = leg.unwrap_or(PositionSide::closing(buy));
        let on_named = if named.closed_by(buy) {
            n.get().min(self.leg(named).q.unsigned_abs())
        } else {
            n.get()
        };
        for (at, lots) in [(named, on_named), (named.opposite(), n.get() - on_named)] {
            if lots == 0 {
                continue;
            }
            let pos = self.leg_mut(at);
            let realised = apply_to_position(pos, side, p, Lots(lots), spec)?;
            pos.realised = add(pos.realised, realised)?;
        }
        let pos = self.leg_mut(named);
        pos.fees = add(pos.fees, fee)?;
        Ok(())
    }

    /// Books an ADL close of `lots` at the gross `cash` on the leg of the
    /// net position `net_q`, which is at least as large as it.
    ///
    /// # Errors
    ///
    /// As [`apply_adl_to_position`].
    pub fn apply_adl(&mut self, net_q: i64, lots: u64, cash: i128) -> Result<()> {
        let leg = if net_q > 0 {
            PositionSide::Long
        } else {
            PositionSide::Short
        };
        apply_adl_to_position(self.leg_mut(leg), lots, cash).map(|_| ())
    }
}
