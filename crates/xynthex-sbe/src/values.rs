//! The numbers of the enumerated `uint8` fields of SBE market data
//! (`docs/design/gateway.md` 13.5: no SBE `<enum>`; values are only
//! appended, with a schema version bump). Each is numbered from 0 in the
//! order the design lists it. Inbound, a value not listed is refused by
//! hand; outbound, a client keeps a value it does not know as unknown.

use xynthex_core::orders::{PositionSide, Side, Tif};
use xynthex_core::router::InstrumentStatus;
use xynthex_types::{InstrumentKind, OptionRight};

/// `Subscribe.scope` and `Unsubscribe.scope` (13.5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// 0: the listed instruments.
    Instruments,
    /// 1: every instrument of the feed, later listings included.
    All,
    /// 2: index, forwards, fixings, settlements.
    Reference,
    /// 3: definitions and status only.
    Definitions,
}

impl Scope {
    /// The scope of a wire value, `None` for a value not listed.
    #[must_use]
    pub const fn from_wire(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Instruments),
            1 => Some(Self::All),
            2 => Some(Self::Reference),
            3 => Some(Self::Definitions),
            _ => None,
        }
    }

    /// Its wire value.
    #[must_use]
    pub const fn wire(self) -> u8 {
        self as u8
    }
}

/// A book side or a taker side: 0 bid (buy), 1 ask (sell).
#[must_use]
pub const fn side(s: Side) -> u8 {
    match s {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

/// `positionSide` (since version 5, ADR 0028): 0 no leg, 1 long, 2 short.
#[must_use]
pub const fn position_side(leg: Option<PositionSide>) -> u8 {
    match leg {
        None => 0,
        Some(PositionSide::Long) => 1,
        Some(PositionSide::Short) => 2,
    }
}

/// `tif`: 0 GTC, 1 IOC, 2 FOK (as `NewOrder` reads it).
#[must_use]
pub const fn tif(t: Tif) -> u8 {
    match t {
        Tif::Gtc => 0,
        Tif::Ioc => 1,
        Tif::Fok => 2,
    }
}

/// `kind`: 0 `Spot`, 1 `Future`, 2 `Perpetual`, 3 `Option`; and
/// `putCall`: 0 `None`, 1 `Call`, 2 `Put`; and the strike.
#[must_use]
pub const fn kind(k: InstrumentKind) -> (u8, u8, u64) {
    match k {
        InstrumentKind::Spot => (0, 0, 0),
        InstrumentKind::Future => (1, 0, 0),
        InstrumentKind::Perpetual => (2, 0, 0),
        InstrumentKind::Option { strike, right } => (
            3,
            match right {
                OptionRight::Call => 1,
                OptionRight::Put => 2,
            },
            strike,
        ),
    }
}

/// `status`: 0 `Active`, 1 `Halted`, 2 `Settling`, 3 `Expired`.
#[must_use]
pub const fn status(s: InstrumentStatus) -> u8 {
    match s {
        InstrumentStatus::Active => 0,
        InstrumentStatus::Halted => 1,
        InstrumentStatus::Settling => 2,
        InstrumentStatus::Expired => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_round_trip_and_an_unlisted_value_is_refused() {
        for s in [
            Scope::Instruments,
            Scope::All,
            Scope::Reference,
            Scope::Definitions,
        ] {
            assert_eq!(Scope::from_wire(s.wire()), Some(s));
        }
        assert_eq!(Scope::from_wire(4), None);
        assert_eq!(Scope::from_wire(255), None);
    }
}
