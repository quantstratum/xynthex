//! `xynthex-core`: router, books, order table, admission, reference prices, lifecycle, funding, ledger and Black-76.
//!
//! Core rules apply (CORE 2.4): no wall clock, no thread scheduling, no
//! iteration over unordered containers, no randomness, checked integer
//! arithmetic, and `f64` transcendentals only through the pinned `libm`.
//! `clippy.toml` in this crate bans the wall clock, threads, random
//! sources and hashed containers (CORE 9 item 1), and the `f64` grep gate
//! (`scripts/f64-gate.sh`) rejects `std` transcendental calls.
//!
//! Built in X-M2 (`docs/plan/x-m2.md`). XM2-03 adds the book clock
//! ([`clock::SimBookClock`], CORE 3.2). XM2-06a adds the [`router`] with
//! linear books, the [`orders`] table and the order flow of [`exchange`],
//! with its [`outputs`]. XM2-07c posts the fills to the [`ledger`] through
//! [`posting`].

// Float free crate (CORE 2.4 rule 5): clippy.toml bans the f64 and f32
// types by path; these lints catch arithmetic and comparisons on inferred
// floats, and scripts/float-literal-gate.sh rejects float literals.
#![forbid(clippy::float_arithmetic, clippy::float_cmp, clippy::float_cmp_const)]

pub mod book_vol;
pub mod calendar;
pub mod checkpoint;
pub mod clock;
mod dirty;
pub mod exchange;
pub mod funding;
pub mod lifecycle;
pub mod liquidation;
pub mod listing;
pub mod m2_aggregates;
pub mod margin_view;
pub mod orders;
pub mod outputs;
mod plan_margin;
pub mod posting;
pub mod reference;
pub mod risk;
pub mod roll;
pub mod router;
pub mod scenario_exact;
pub mod scenario_incremental;
pub mod scenario_margin;
#[cfg(test)]
mod scenario_props;
pub mod scenario_terms;
pub mod sessions;
pub mod triggers;
pub(crate) mod valuation;
#[cfg(test)]
mod valuation_props;
pub mod venue;

pub use clock::{BookClockSetter, ClockBackwards, SimBookClock};
pub mod ledger;
