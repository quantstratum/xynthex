//! Typed errors.

/// Result alias of the crate.
pub type Result<T> = core::result::Result<T, TypesError>;

/// Every failure the crate reports. Arithmetic never saturates, wraps or
/// rounds silently (ECON 2.2 rule 5): an out-of-range result is
/// [`TypesError::Overflow`], and a value that a `Decimal` cannot hold
/// exactly is [`TypesError::Inexact`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TypesError {
    /// The result is out of the range of its type.
    #[error("overflow in {op}")]
    Overflow {
        /// The operation.
        op: &'static str,
    },
    /// The exact result has no exact representation in the target type.
    #[error("inexact result in {op}")]
    Inexact {
        /// The operation.
        op: &'static str,
    },
    /// A value that must not be negative is (for example a margin
    /// requirement).
    #[error("negative value in {op}")]
    Negative {
        /// The operation.
        op: &'static str,
    },
    /// An instrument spec or a configured value breaks a rule.
    #[error("invalid {field}: {reason}")]
    InvalidSpec {
        /// The field.
        field: &'static str,
        /// The rule it breaks.
        reason: &'static str,
    },
}
