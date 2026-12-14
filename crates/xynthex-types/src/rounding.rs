//! Rounding rules of ECON 2.2, one helper per rule.
//!
//! Every helper takes the **exact** value as an [`Exact`] (built with
//! [`Exact::sum_of_products`] from integers and decimal coefficients) and
//! rounds it **once**. Amounts are in the quote currency; the cash helpers
//! return a count of cash quanta `c_q`.
//!
//! | Rule | Helper | Rounding |
//! |---|---|---|
//! | 2, fees | [`round_fee`] | toward zero, so a rebate truncates toward zero too |
//! | 3, published values | [`publish`] | half to even, to the declared decimals |
//! | 4, per-account flows | [`round_flow`] | half to even |
//! | 6, margin | [`round_margin_up`], [`round_option_mm_up`] | up, per position; negative is an error |
//!
//! Rule 1 (exact trade cash) is [`crate::ValidatedSpec::cash`], and rule 5
//! (overflow is an error) holds everywhere in the crate.
//!
//! The discount factor `D(t, T)` is not published and not rounded
//! (ECON 2.3); it does not go through these helpers.

use crate::error::{Result, TypesError};
use crate::instrument::CashQuantum;
use crate::units::CashQ;
use crate::wide::{Exact, Factor, MAX_SCALE, Rounding};
use rust_decimal::Decimal;

/// A published reference value (ECON 2.2 rule 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PublishedValue {
    /// The index `I_t` (ECON 4).
    Index,
    /// A mark price of any instrument, including an option mark and the
    /// seed mark at listing (ECON 5 and 6).
    Mark,
    /// An option mark forward `F_A` (ECON 6).
    Forward,
    /// A TWAP fixing sample: the index published at a sample instant
    /// (ECON 7). It has the index decimals.
    Fixing,
    /// The settlement price `A_T`, the mean of the fixings (ECON 7). It has
    /// the index decimals.
    SettlementPrice,
    /// The funding rate of an interval (ECON 15.2).
    FundingRate,
}

/// Declared decimals of the published values. The defaults are ECON 2.1's;
/// a run may override them in its manifest, and the values in force are
/// part of the manifest hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicationDecimals {
    /// Index decimals; also the fixings and `A_T` (ECON 7). Default 6.
    pub index: u32,
    /// Mark decimals. Default 6.
    pub mark: u32,
    /// Option mark forward decimals. Default 6.
    pub forward: u32,
    /// Funding rate decimals. Default 10.
    pub funding_rate: u32,
}

impl Default for PublicationDecimals {
    fn default() -> Self {
        Self {
            index: 6,
            mark: 6,
            forward: 6,
            funding_rate: 10,
        }
    }
}

impl PublicationDecimals {
    /// Checks that every declared value is at most 28.
    ///
    /// # Errors
    ///
    /// [`TypesError::InvalidSpec`] otherwise.
    pub fn validate(&self) -> Result<()> {
        for (field, dp) in [
            ("index decimals", self.index),
            ("mark decimals", self.mark),
            ("forward decimals", self.forward),
            ("funding rate decimals", self.funding_rate),
        ] {
            if dp > MAX_SCALE {
                return Err(TypesError::InvalidSpec {
                    field,
                    reason: "must be at most 28",
                });
            }
        }
        Ok(())
    }

    /// The decimals of `value`.
    #[must_use]
    pub fn of(&self, value: PublishedValue) -> u32 {
        match value {
            PublishedValue::Index | PublishedValue::Fixing | PublishedValue::SettlementPrice => {
                self.index
            }
            PublishedValue::Mark => self.mark,
            PublishedValue::Forward => self.forward,
            PublishedValue::FundingRate => self.funding_rate,
        }
    }
}

/// Rule 3: the exact value rounded once, half to even, to the declared
/// decimals of `value`.
///
/// # Errors
///
/// [`TypesError::InvalidSpec`] for declared decimals above 28, and
/// [`TypesError::Overflow`] if the result does not fit a `Decimal`.
pub fn publish(
    exact: &Exact,
    value: PublishedValue,
    decimals: &PublicationDecimals,
) -> Result<Decimal> {
    decimals.validate()?;
    exact.round_to_decimal(decimals.of(value), Rounding::HalfEven, "publish")
}

/// Rule 3 for a mean: `sum / n` (for example `A_T`, the mean of the `N`
/// fixings, ECON 7) rounded once, half to even, to the declared decimals of
/// `value`.
///
/// # Errors
///
/// As [`publish`], and [`TypesError::InvalidSpec`] for `n = 0`.
pub fn publish_mean(
    sum: &Exact,
    n: u128,
    value: PublishedValue,
    decimals: &PublicationDecimals,
) -> Result<Decimal> {
    decimals.validate()?;
    sum.round_quotient(n, decimals.of(value), Rounding::HalfEven, "publish_mean")
}

/// Rule 2: a fee in cash quanta, truncated toward zero. A negative fee (a
/// rebate) truncates toward zero as well.
///
/// # Errors
///
/// [`TypesError::Overflow`] if it does not fit an `i128`.
pub fn round_fee(exact: &Exact, c_q: CashQuantum) -> Result<CashQ> {
    exact
        .round_to_units(c_q.dp(), Rounding::TowardZero, "round_fee")
        .map(CashQ)
}

/// Rule 4: a per-account flow (funding, option payoff, futures settlement)
/// in cash quanta, half to even. The CCP takes the opposite flows, so it
/// absorbs the residual.
///
/// # Errors
///
/// [`TypesError::Overflow`] if it does not fit an `i128`.
pub fn round_flow(exact: &Exact, c_q: CashQuantum) -> Result<CashQ> {
    exact
        .round_to_units(c_q.dp(), Rounding::HalfEven, "round_flow")
        .map(CashQ)
}

/// Rule 6: one position's margin requirement (`im` or `mm`) in cash quanta,
/// rounded up once. An account's requirement is the exact sum of these.
///
/// # Errors
///
/// [`TypesError::Negative`] for a negative requirement, and
/// [`TypesError::Overflow`] if it does not fit an `i128`.
pub fn round_margin_up(exact: &Exact, c_q: CashQuantum) -> Result<CashQ> {
    if exact.is_negative() {
        return Err(TypesError::Negative {
            op: "round_margin_up",
        });
    }
    exact
        .round_to_units(c_q.dp(), Rounding::Up, "round_margin_up")
        .map(CashQ)
}

/// Rule 6 for a short option: `mm` is 75 % of the **exact** `im`, rounded up
/// on its own (never 75 % of the rounded `im`).
///
/// # Errors
///
/// As [`round_margin_up`].
pub fn round_option_mm_up(exact_im: &Exact, c_q: CashQuantum) -> Result<CashQ> {
    let mm = exact_im.scaled(Factor::Dec(Decimal::new(75, 2)), "round_option_mm_up")?;
    round_margin_up(&mm, c_q)
}
