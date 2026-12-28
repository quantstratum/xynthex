//! S1 reject reason names (`docs/design/gateway.md` 12.1): one stable name
//! and one number for every reason the core or an edge can give, shared by
//! the FIX, SBE and WS edges, which keep no copy. Numbers are append only;
//! a protocol code (FIX `OrdRejReason`, `CxlRejReason`) is derived from the
//! name by its edge, never the reverse.

use xynthex_core::outputs::{
    AdmissionReject, CancelReject, LeafRefusal, RejectReason, ReplaceReject,
};
use xynthex_core::sessions::OpenReject;

macro_rules! s1 {
    ($($n:literal $name:ident,)*) => {
        /// An S1 name. Its discriminant is its S1 number.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u16)]
        pub enum S1 { $(
            #[doc = concat!("S1 ", stringify!($n), ".")]
            $name = $n,
        )* }

        impl S1 {
            /// Every name, in number order.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The stable name.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $(Self::$name => stringify!($name),)* }
            }

            /// The name of a number, if it has one.
            #[must_use]
            pub const fn from_number(n: u16) -> Option<Self> {
                match n { $($n => Some(Self::$name),)* _ => None }
            }
        }
    };
}

s1! {
    0 UnknownInstrument,
    1 NotActive,
    2 DuplicateClOrdId,
    3 QuantityOutOfRange,
    4 ZeroPrice,
    5 ZeroQuantity,
    6 RateLimited,
    7 InsufficientCollateral,
    8 AdmissionOther,
    9 NoOppositePrice,
    10 CollarOverflow,
    11 OrderIdExhausted,
    12 BookRefused,
    13 PriceBand,
    14 LeafRefused,
    15 UnknownOrder,
    16 NotOwner,
    17 SessionNotOpen,
    18 SessionAccountMismatch,
    19 IngressFull,
    20 SessionLimit,
    21 InvalidClOrdId,
    22 InvalidPrice,
    23 InvalidQuantity,
    24 UnknownOrderRef,
    25 Unsupported,
    26 RunEnded,
    27 NotLoggedOn,
    28 NotAuthorized,
    29 UnknownAccount,
    30 NotExternal,
    31 ReduceOnly,
    32 PostOnlyWouldCross,
    33 ReduceOnlyWouldIncrease,
    34 UnknownPosition,
    35 PositionSide,
    36 InvalidDisplayQty,
}

impl S1 {
    /// The S1 number (SBE `reason`).
    #[must_use]
    pub const fn number(self) -> u16 {
        self as u16
    }
}

impl core::fmt::Display for S1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

/// A reason with its S1 name and, for `AdmissionOther` and `BookRefused`,
/// the core's inner value (the suffix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// The S1 name.
    pub name: S1,
    /// The suffix: the core's inner value, or `None`.
    pub suffix: Option<String>,
}

impl Reason {
    /// A reason with no suffix (every edge reason).
    #[must_use]
    pub const fn plain(name: S1) -> Self {
        Self { name, suffix: None }
    }

    /// The text form: the name, then `:` and the suffix if there is one
    /// (FIX `Text (58)`, 12.1). Readers match the name before the colon.
    #[must_use]
    pub fn text(&self) -> String {
        match &self.suffix {
            Some(s) => format!("{}:{s}", self.name),
            None => self.name.name().to_owned(),
        }
    }
}

impl From<S1> for Reason {
    fn from(name: S1) -> Self {
        Self::plain(name)
    }
}

fn admission(a: &AdmissionReject) -> Reason {
    match a {
        AdmissionReject::RateLimited => S1::RateLimited.into(),
        AdmissionReject::InsufficientCollateral => S1::InsufficientCollateral.into(),
        AdmissionReject::ReduceOnly => S1::ReduceOnly.into(),
        AdmissionReject::Other(s) => Reason {
            name: S1::AdmissionOther,
            suffix: Some((*s).to_owned()),
        },
    }
}

impl From<&RejectReason> for Reason {
    fn from(r: &RejectReason) -> Self {
        match r {
            RejectReason::UnknownInstrument => S1::UnknownInstrument.into(),
            RejectReason::NotActive => S1::NotActive.into(),
            RejectReason::DuplicateClOrdId => S1::DuplicateClOrdId.into(),
            RejectReason::QuantityOutOfRange => S1::QuantityOutOfRange.into(),
            RejectReason::ZeroPrice => S1::ZeroPrice.into(),
            RejectReason::Admission(a) => admission(a),
            RejectReason::NoOppositePrice => S1::NoOppositePrice.into(),
            RejectReason::CollarOverflow => S1::CollarOverflow.into(),
            RejectReason::OrderIdExhausted => S1::OrderIdExhausted.into(),
            RejectReason::Book(code) => Self {
                name: S1::BookRefused,
                suffix: Some(book_code_name(*code).to_owned()),
            },
            RejectReason::Leaf(LeafRefusal::NotActive) => S1::NotActive.into(),
            RejectReason::Leaf(LeafRefusal::PriceBand) => S1::PriceBand.into(),
            RejectReason::Leaf(LeafRefusal::Other) => S1::LeafRefused.into(),
            RejectReason::SessionNotOpen => S1::SessionNotOpen.into(),
            RejectReason::SessionAccountMismatch => S1::SessionAccountMismatch.into(),
            RejectReason::PostOnlyWouldCross => S1::PostOnlyWouldCross.into(),
            RejectReason::ReduceOnlyWouldIncrease => S1::ReduceOnlyWouldIncrease.into(),
            RejectReason::PriceBand => S1::PriceBand.into(),
            // FIX and SBE keep `Unsupported` for an order that names no leg
            // (`Record::reject_reason`).
            RejectReason::PositionSide => S1::PositionSide.into(),
            RejectReason::DisplayQuantity => S1::InvalidDisplayQty.into(),
        }
    }
}

impl From<&ReplaceReject> for Reason {
    fn from(r: &ReplaceReject) -> Self {
        match r {
            ReplaceReject::UnknownOrder => S1::UnknownOrder.into(),
            ReplaceReject::NotOwner => S1::NotOwner.into(),
            ReplaceReject::NotActive => S1::NotActive.into(),
            ReplaceReject::ZeroQuantity => S1::ZeroQuantity.into(),
            ReplaceReject::QuantityOutOfRange => S1::QuantityOutOfRange.into(),
            ReplaceReject::ZeroPrice => S1::ZeroPrice.into(),
            ReplaceReject::Admission(a) => admission(a),
            // A replace refused by the book takes its inner reason's name.
            ReplaceReject::Book(inner) => inner.into(),
            ReplaceReject::SessionNotOpen => S1::SessionNotOpen.into(),
            ReplaceReject::PostOnlyWouldCross => S1::PostOnlyWouldCross.into(),
            ReplaceReject::ReduceOnlyWouldIncrease => S1::ReduceOnlyWouldIncrease.into(),
            ReplaceReject::PriceBand => S1::PriceBand.into(),
            ReplaceReject::DisplayQuantity => S1::InvalidDisplayQty.into(),
        }
    }
}

impl From<CancelReject> for Reason {
    fn from(r: CancelReject) -> Self {
        match r {
            CancelReject::UnknownOrder => S1::UnknownOrder.into(),
            CancelReject::NotOwner => S1::NotOwner.into(),
            CancelReject::SessionNotOpen => S1::SessionNotOpen.into(),
            CancelReject::UnknownInstrument => S1::UnknownInstrument.into(),
        }
    }
}

impl From<OpenReject> for Reason {
    fn from(r: OpenReject) -> Self {
        match r {
            OpenReject::UnknownAccount => S1::UnknownAccount.into(),
            OpenReject::NotExternal => S1::NotExternal.into(),
            OpenReject::SessionLimit => S1::SessionLimit.into(),
        }
    }
}

/// The suffix of `BookRefused`: the book's reject code by a pinned table of
/// `orderbook-rs` 0.15.2, not its `Debug` text, so a
/// rename in the crate cannot change what clients read. A code the table
/// does not know reads `Other`; the number is in [`book_code`].
#[must_use]
pub fn book_code_name(code: orderbook_rs::RejectReason) -> &'static str {
    use orderbook_rs::RejectReason as R;
    match code {
        R::KillSwitchActive => "KillSwitchActive",
        R::RiskMaxOpenOrders => "RiskMaxOpenOrders",
        R::RiskMaxNotional => "RiskMaxNotional",
        R::RiskPriceBand => "RiskPriceBand",
        R::PostOnlyWouldCross => "PostOnlyWouldCross",
        R::SelfTradePrevention => "SelfTradePrevention",
        R::InvalidPrice => "InvalidPrice",
        R::InvalidQuantity => "InvalidQuantity",
        R::InvalidPriceLevel => "InvalidPriceLevel",
        R::OrderSizeOutOfRange => "OrderSizeOutOfRange",
        R::MissingUserId => "MissingUserId",
        R::DuplicateOrderId => "DuplicateOrderId",
        R::InsufficientLiquidity => "InsufficientLiquidity",
        R::ReserveResidualWouldBeDiscarded => "ReserveResidualWouldBeDiscarded",
        R::MatchAborted => "MatchAborted",
        R::CapacityExceeded => "CapacityExceeded",
        R::CounterExhausted => "CounterExhausted",
        R::FeeOverflow => "FeeOverflow",
        R::NotionalOverflow => "NotionalOverflow",
        R::ModifyRolledBack => "ModifyRolledBack",
        R::ModifyOrderLost => "ModifyOrderLost",
        R::RiskRejectedAfterTrades => "RiskRejectedAfterTrades",
        R::StopOrdersUnsupported => "StopOrdersUnsupported",
        R::StopWouldTrigger => "StopWouldTrigger",
        R::InvalidStopTerms => "InvalidStopTerms",
        _ => "Other",
    }
}

/// The book's reject code as a number (SBE's `subCode`), the crate's own.
#[must_use]
pub fn book_code(code: orderbook_rs::RejectReason) -> u16 {
    code.as_u16()
}
