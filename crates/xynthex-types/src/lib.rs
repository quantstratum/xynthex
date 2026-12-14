//! # xynthex-types
//!
//! Shared types of the Xynthex core: identifiers (CORE 7.1), simulated time
//! (CORE 3.1), integer units and quanta (ECON 2.1), instrument specs and
//! their validation (ECON 3.1 and 2.2 rule 1), and the rounding rules of
//! ECON 2.2.
//!
//! Core rules (CORE 2.4) hold in this crate: no wall clock, no unordered
//! containers, no floating point, no unsafe code. Arithmetic is checked and
//! exact: an out-of-range result is an error and nothing is rounded except
//! by the helpers of [`rounding`], each of which rounds once from the exact
//! value.

// Float free crate (CORE 2.4 rule 5): clippy.toml bans the f64 and f32
// types by path; these lints catch arithmetic and comparisons on inferred
// floats, and scripts/float-literal-gate.sh rejects float literals.
#![forbid(clippy::float_arithmetic, clippy::float_cmp, clippy::float_cmp_const)]

pub mod error;
pub mod ids;
pub mod instrument;
pub mod rounding;
pub mod time;
pub mod units;
pub mod wide;
pub mod xenc;

pub use error::{Result, TypesError};
pub use ids::{
    AccountId, AgentId, ClOrdId, ExecId, FeeScheduleId, FeedId, InstrumentId, OrderId, Seq,
    SessionId, TradeId,
};
pub use instrument::{
    AssetCode, CashQuantum, DatedTerms, InstrumentKind, InstrumentSpec, OptionRight, ValidatedSpec,
};
pub use rounding::{
    PublicationDecimals, PublishedValue, publish, publish_mean, round_fee, round_flow,
    round_margin_up, round_option_mm_up,
};
pub use rust_decimal::Decimal;
pub use time::{SimDuration, SimTime};
pub use units::{BaseQ, CashQ, Lots, PosLots, Ticks};
pub use wide::{Exact, Factor, Rounding};
pub use xenc::{Decode, Decoder, Encode, SortedVec, XENC_VERSION, XencError};
