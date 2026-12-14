//! The same-instant order of CORE 2.2, as types.
//!
//! [`Slot`] is the one definition of what runs first within an instant.
//! [`Slot::ALL`] lists the rows of the CORE 2.2 table in order, and the
//! order key takes its `class` and `sub` from the slot alone, so no other
//! code can define or bend that order.

/// A fixed sub-step of class 2, System (CORE 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SystemStep {
    /// 2.1: index update.
    Index,
    /// 2.2: TWAP fixings; the last fixing of expiry `T` is the index
    /// published at `T`.
    Twap,
    /// 2.3: marks, by kind (spot, futures, perp, options) and then by
    /// `InstrumentId`.
    Marks,
    /// 2.4: perp premium sample.
    PremiumSample,
    /// 2.5: funding.
    Funding,
    /// 2.6: expiry of `T`: halt and cancel, settlement price, futures,
    /// options, close.
    Expiry,
    /// 2.7: listings and rolls, each with a seed mark.
    Listing,
    /// 2.8: collateral views.
    Collateral,
    /// 2.9: liquidation (ADR 0014), scheduled from the `LiquidationDue`
    /// output of 2.8, not from the configuration.
    Liquidation,
}

impl SystemStep {
    /// The sub-steps in table order.
    pub const ALL: [Self; 9] = [
        Self::Index,
        Self::Twap,
        Self::Marks,
        Self::PremiumSample,
        Self::Funding,
        Self::Expiry,
        Self::Listing,
        Self::Collateral,
        Self::Liquidation,
    ];

    /// The `sub` key of this sub-step, 1 to 9.
    #[must_use]
    pub const fn sub(self) -> u8 {
        match self {
            Self::Index => 1,
            Self::Twap => 2,
            Self::Marks => 3,
            Self::PremiumSample => 4,
            Self::Funding => 5,
            Self::Expiry => 6,
            Self::Listing => 7,
            Self::Collateral => 8,
            Self::Liquidation => 9,
        }
    }
}

/// A row of the CORE 2.2 table: where an event runs within its instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    /// Class 0: run start and stop, configuration and clock changes,
    /// `SessionOpen`.
    Control,
    /// Class 1: the fundamental process step.
    Fundamental,
    /// Class 2: a system sub-step.
    System(SystemStep),
    /// Class 3: order commands, `SessionClose`, GTD eviction.
    Arrival,
    /// Class 4: market data, execution reports, timers and wakeups
    /// delivered to agents. Driver only: never a core input (rule 6).
    Delivery,
}

impl Slot {
    /// The thirteen rows of the CORE 2.2 table, in order.
    pub const ALL: [Self; 13] = [
        Self::Control,
        Self::Fundamental,
        Self::System(SystemStep::Index),
        Self::System(SystemStep::Twap),
        Self::System(SystemStep::Marks),
        Self::System(SystemStep::PremiumSample),
        Self::System(SystemStep::Funding),
        Self::System(SystemStep::Expiry),
        Self::System(SystemStep::Listing),
        Self::System(SystemStep::Collateral),
        Self::System(SystemStep::Liquidation),
        Self::Arrival,
        Self::Delivery,
    ];

    /// The same-instant class, 0 to 4.
    #[must_use]
    pub const fn class(self) -> u8 {
        match self {
            Self::Control => 0,
            Self::Fundamental => 1,
            Self::System(_) => 2,
            Self::Arrival => 3,
            Self::Delivery => 4,
        }
    }

    /// The sub-step: 1 to 9 in class 2, and 0 in every other class.
    #[must_use]
    pub const fn sub(self) -> u8 {
        match self {
            Self::System(step) => step.sub(),
            Self::Control | Self::Fundamental | Self::Arrival | Self::Delivery => 0,
        }
    }

    /// True for classes 0 to 3, whose events become core inputs (rule 6).
    #[must_use]
    pub const fn is_core_input(self) -> bool {
        !matches!(self, Self::Delivery)
    }

    /// The slot of a `(class, sub)` pair, if the table has that row.
    #[must_use]
    pub fn from_key(class: u8, sub: u8) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|slot| slot.class() == class && slot.sub() == sub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_thirteen_rows_in_key_order() {
        let keys: Vec<(u8, u8)> = Slot::ALL.iter().map(|s| (s.class(), s.sub())).collect();
        assert_eq!(
            keys,
            [
                (0, 0),
                (1, 0),
                (2, 1),
                (2, 2),
                (2, 3),
                (2, 4),
                (2, 5),
                (2, 6),
                (2, 7),
                (2, 8),
                (2, 9),
                (3, 0),
                (4, 0)
            ]
        );
        // The derived order of the enums agrees with the key order.
        assert!(Slot::ALL.windows(2).all(|w| w[0] < w[1]));
        assert!(SystemStep::ALL.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn every_key_maps_back_to_its_slot_and_no_other_key_exists() {
        for slot in Slot::ALL {
            assert_eq!(Slot::from_key(slot.class(), slot.sub()), Some(slot));
        }
        for class in 0..=u8::MAX {
            for sub in 0..=u8::MAX {
                let known = Slot::ALL
                    .iter()
                    .any(|s| (s.class(), s.sub()) == (class, sub));
                assert_eq!(Slot::from_key(class, sub).is_some(), known);
            }
        }
    }

    #[test]
    fn only_delivery_stays_in_the_driver() {
        let core: Vec<Slot> = Slot::ALL
            .into_iter()
            .filter(|s| s.is_core_input())
            .collect();
        assert_eq!(core.len(), 12);
        assert!(core.iter().all(|s| s.class() <= 3));
        assert!(!Slot::Delivery.is_core_input());
    }
}
