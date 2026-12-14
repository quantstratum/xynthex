//! The standard metrics of a run (DES-METRICS, `docs/design/metrics.md`;
//! XM5-13).
//!
//! Xynthex defines no participant metric of its own (ADR 0010, D9 option
//! (a)): [`pnl`] adapts the tape to the records of market-maker-rs
//! `backtest::evaluation` and reconciles its attribution against the
//! ledger side rebuilt from the journal. [`parity`] keeps the parity
//! sampling of the X-M2 plan section 6.1, moved here from
//! `xynthex-scenarios::gate`, and [`tape::parity`] runs it on the tape. The
//! [`results`] file is framed `xenc/1` with a BLAKE3 hash.
//!
//! Every metric is computed from the run's [`tape::Step`]s alone: the input
//! tape (the listing and the `New` commands) and the output tape, its
//! journal included. No core or agent state is read.

pub mod parity;
pub mod pnl;
pub mod results;
pub mod tape;

use market_maker_rs::backtest::evaluation::EvaluationError;
use xynthex_types::{InstrumentId, SimTime};

/// Why the metrics of a run cannot be computed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MetricsError {
    /// A sum or product would round or overflow.
    #[error("{what} is not exact")]
    Inexact {
        /// The quantity.
        what: &'static str,
    },
    /// A record names an instrument the run never listed.
    #[error("instrument {0:?} is not listed")]
    UnknownInstrument(InstrumentId),
    /// A base endowment with no spot instrument.
    #[error("a base endowment with no spot instrument")]
    NoSpot,
    /// A funding posting with no funding record at its instant.
    #[error("a funding posting at {0:?} has no funding record")]
    FundingWithoutRecord(SimTime),
    /// Funding at an instant that the records do not tie to one lane of
    /// the account: an entry with no flow of the account left to match in
    /// record order, an entry whose amount is not that flow's rounded
    /// amount, or an account with no flow and several records.
    #[error("funding at {0:?} for account {1:?} does not match its flows")]
    AmbiguousFunding(SimTime, xynthex_types::AccountId),
    /// The run lists instruments with different cash quanta.
    #[error("the run lists instruments with different cash quanta")]
    MixedCashQuantum,
    /// A journal entry follows the last input.
    #[error("a journal entry follows the last input")]
    JournalAfterLastInput,
    /// A cash amount before any listing names the cash quantum.
    #[error("a cash amount before any listing")]
    NoCashQuantum,
    /// A results frame passes the frame length limit.
    #[error("a results frame passes the frame length limit")]
    Frame,
    /// Two parity chains of one expiry.
    #[error("two parity chains of one expiry")]
    ChainOrder,
    /// The run has no input.
    #[error("the run has no input")]
    EmptyRun,
    /// A markout horizon below `option_mark_interval` on an option lane
    /// (DES-METRICS 4, "Sampling").
    #[error("horizon {horizon} ns is below the option mark interval {interval} ns")]
    HorizonBelowOptionMarkInterval {
        /// The horizon.
        horizon: u64,
        /// The lane's `option_mark_interval`.
        interval: u64,
    },
    /// An open lane has no reference price at the end of the window.
    #[error("instrument {0:?} has no closing price")]
    NoClosingPrice(InstrumentId),
    /// The resting and never rested orders of a lane do not add up to its
    /// orders.
    #[error("instrument {0:?}: the resting split does not add up")]
    RestingSplit(InstrumentId),
    /// A lane with an opening position has no reference price.
    #[error("instrument {0:?} has no opening price")]
    NoOpeningPrice(InstrumentId),
    /// market-maker-rs refused the records.
    #[error("evaluation: {0}")]
    Evaluation(#[from] EvaluationError),
    /// The results file does not encode.
    #[error("encoding: {0}")]
    Encoding(#[from] xynthex_types::xenc::XencError),
    /// A results file that does not read back (`results::read_accounts`).
    #[error("results.xr: {0}")]
    Read(String),
}
