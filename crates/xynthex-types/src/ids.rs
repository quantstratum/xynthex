//! Identifiers of CORE 7.1.
//!
//! `RunId` and `ExecutionId` (UUIDs) belong to the manifest and the driver
//! and are not here. Every id is a plain integer newtype with a total order,
//! so containers keyed by ids iterate deterministically.

use core::fmt;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident, $inner:ty) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub $inner);

        impl $name {
            /// The raw value.
            #[must_use]
            pub const fn get(self) -> $inner {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }
    };
}

id!(
    /// Core input sequence, from 1, contiguous (assigned by the driver).
    Seq, u64
);
id!(
    /// An agent, declared in the scenario config.
    AgentId, u32
);
id!(
    /// A ledger account, declared in the scenario config.
    AccountId, u32
);
id!(
    /// A session, assigned by the core at a class 0 `SessionOpen` input.
    SessionId, u32
);
id!(
    /// An instrument, dense, assigned at listing in listing order
    /// (ECON 3.1).
    InstrumentId, u32
);
id!(
    /// An order, a global counter from 1 assigned by the core at acceptance.
    OrderId, u64
);
id!(
    /// A client order id, unique per agent or session.
    ClOrdId, u64
);
id!(
    /// A trade, a global counter, one per maker and taker match.
    TradeId, u64
);
id!(
    /// A market data feed, declared in the manifest (CORE 5.3).
    FeedId, u32
);
id!(
    /// A fee schedule (ECON 10.4).
    FeeScheduleId, u32
);

/// An execution: the input sequence number and the output index within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecId {
    /// The input that produced it.
    pub seq: Seq,
    /// Its index among that input's outputs.
    pub index: u32,
}

impl fmt::Display for ExecId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.seq, self.index)
    }
}
