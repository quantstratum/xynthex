//! Integer units of ECON 2.1.
//!
//! | Type | Representation | Meaning |
//! |---|---|---|
//! | [`Ticks`] | `u128` | a book price in ticks |
//! | [`Lots`] | `u64` | a book quantity in lots |
//! | [`PosLots`] | `i64` | a signed position in lots |
//! | [`CashQ`] | `i128` | a USDC ledger amount in cash quanta `c_q` |
//! | [`BaseQ`] | `i128` | an XYZ ledger amount in base quanta |
//!
//! Every operation is checked: an out-of-range result is
//! [`TypesError::Overflow`], never a saturation or a wrap (ECON 2.2 rule 5).
//! Conversions to and from `Decimal` are exact or fail.

use crate::error::{Result, TypesError};
use crate::wide::{Exact, Factor};
use core::fmt;
use rust_decimal::Decimal;

macro_rules! checked_ops {
    ($name:ident, $inner:ty) => {
        impl $name {
            /// Zero.
            pub const ZERO: Self = Self(0);

            /// The raw count.
            #[must_use]
            pub const fn get(self) -> $inner {
                self.0
            }

            /// `self + other`.
            ///
            /// # Errors
            ///
            /// [`TypesError::Overflow`] out of range.
            pub fn checked_add(self, other: Self) -> Result<Self> {
                self.0
                    .checked_add(other.0)
                    .map(Self)
                    .ok_or(TypesError::Overflow {
                        op: concat!(stringify!($name), "::checked_add"),
                    })
            }

            /// `self - other`.
            ///
            /// # Errors
            ///
            /// [`TypesError::Overflow`] out of range.
            pub fn checked_sub(self, other: Self) -> Result<Self> {
                self.0
                    .checked_sub(other.0)
                    .map(Self)
                    .ok_or(TypesError::Overflow {
                        op: concat!(stringify!($name), "::checked_sub"),
                    })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

macro_rules! signed_ops {
    ($name:ident) => {
        impl $name {
            /// `-self`.
            ///
            /// # Errors
            ///
            /// [`TypesError::Overflow`] for the minimum value.
            pub fn checked_neg(self) -> Result<Self> {
                self.0.checked_neg().map(Self).ok_or(TypesError::Overflow {
                    op: concat!(stringify!($name), "::checked_neg"),
                })
            }

            /// `|self|`.
            ///
            /// # Errors
            ///
            /// [`TypesError::Overflow`] for the minimum value.
            pub fn checked_abs(self) -> Result<Self> {
                self.0.checked_abs().map(Self).ok_or(TypesError::Overflow {
                    op: concat!(stringify!($name), "::checked_abs"),
                })
            }

            /// True if strictly below zero.
            #[must_use]
            pub const fn is_negative(self) -> bool {
                self.0 < 0
            }
        }
    };
}

/// A book price as a count of ticks: `price = ticks * tick`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticks(pub u128);

/// A book quantity as a count of lots: `quantity = lots * lot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lots(pub u64);

/// A signed position as a count of lots: positive is long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PosLots(pub i64);

/// A USDC ledger amount as a signed count of cash quanta `c_q`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CashQ(pub i128);

/// An XYZ ledger amount as a signed count of base quanta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BaseQ(pub i128);

checked_ops!(Ticks, u128);
checked_ops!(Lots, u64);
checked_ops!(PosLots, i64);
checked_ops!(CashQ, i128);
checked_ops!(BaseQ, i128);
signed_ops!(PosLots);
signed_ops!(CashQ);
signed_ops!(BaseQ);

/// `value / unit` when it is a non-negative whole number, as a `u128`,
/// divided exactly in wide integers (a quotient may exceed a `Decimal`).
fn whole_count(value: Decimal, unit: Decimal, op: &'static str) -> Result<u128> {
    crate::wide::whole_quotient(value, unit, op)?.ok_or(TypesError::InvalidSpec {
        field: op,
        reason: "must be a non-negative whole multiple of its unit",
    })
}

/// `count * unit` as an exact `Decimal`.
fn times_unit(count: u128, unit: Decimal, op: &'static str) -> Result<Decimal> {
    Exact::product(&[Factor::UInt(count), Factor::Dec(unit)], op)?.to_decimal(op)
}

impl Ticks {
    /// The ticks of `price` on a grid of `tick`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] if `price` is negative or not on the grid,
    /// or `tick` is not positive.
    pub fn from_price(price: Decimal, tick: Decimal) -> Result<Self> {
        whole_count(price, tick, "price").map(Self)
    }

    /// `ticks * tick`, exactly.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] or [`TypesError::Inexact`] if no `Decimal`
    /// equals it.
    pub fn to_price(self, tick: Decimal) -> Result<Decimal> {
        times_unit(self.0, tick, "Ticks::to_price")
    }
}

impl Lots {
    /// The lots of `quantity` on a grid of `lot`.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] if `quantity` is negative or not on the
    /// grid, or `lot` is not positive; [`TypesError::Overflow`] above
    /// `u64::MAX` lots.
    pub fn from_quantity(quantity: Decimal, lot: Decimal) -> Result<Self> {
        let n = whole_count(quantity, lot, "quantity")?;
        u64::try_from(n)
            .map(Self)
            .map_err(|_| TypesError::Overflow {
                op: "Lots::from_quantity",
            })
    }

    /// `lots * lot`, exactly.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] or [`TypesError::Inexact`] if no `Decimal`
    /// equals it.
    pub fn to_quantity(self, lot: Decimal) -> Result<Decimal> {
        times_unit(u128::from(self.0), lot, "Lots::to_quantity")
    }

    /// The same count as a long position.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] above `i64::MAX` lots.
    pub fn to_long(self) -> Result<PosLots> {
        i64::try_from(self.0)
            .map(PosLots)
            .map_err(|_| TypesError::Overflow {
                op: "Lots::to_long",
            })
    }

    /// The same count as a short position.
    ///
    /// # Errors
    ///
    /// [`TypesError::Overflow`] above `2^63` lots (`i64::MIN` is
    /// representable).
    pub fn to_short(self) -> Result<PosLots> {
        0i64.checked_sub_unsigned(self.0)
            .map(PosLots)
            .ok_or(TypesError::Overflow {
                op: "Lots::to_short",
            })
    }
}

impl PosLots {
    /// `|self|` as lots; `i64::MIN` maps to `2^63` lots.
    #[must_use]
    pub const fn unsigned_abs(self) -> Lots {
        Lots(self.0.unsigned_abs())
    }
}
