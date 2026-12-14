//! The account side of an agent's delivered view (XM6-17a): the reports
//! a view reads, in one form whichever host delivered them, and the
//! lifecycle events of an account (XM6-23). Lockstep hosts and in process
//! agents both convert their reports into [`ViewReport`].

use rust_decimal::Decimal;
use xynthex_core::ledger::{CcpFlow, SettlementRow};
use xynthex_core::liquidation::{AdlRecordLine, LiquidationRecord};
use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_types::{InstrumentId, Lots, SimTime, Ticks, ValidatedSpec};

/// A lifecycle event of a controlled account (XM6-23; ADR 0016 sections 12
/// and 17): what the account view needs to follow settlement, exercise,
/// liquidation and ADL at their delayed delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lifecycle {
    /// The settlement of one instrument at its expiry (a future's
    /// settlement or an option's exercise): the account's row.
    Settlement {
        /// The instant of the settling input.
        t: SimTime,
        /// The instrument.
        instrument: InstrumentId,
        /// Its expiry `T`.
        expiry: SimTime,
        /// `A_T`.
        price: Decimal,
        /// The account's row: position and basis before, cash transferred
        /// and realised amount.
        row: SettlementRow,
    },
    /// A liquidation record of the account's own (ECON 11, ADR 0014): due
    /// (a `Due` list cut to the account alone), started, its plan, an
    /// earmark or its end. Never another account's record (ADR 0016
    /// section 4: an agent reads its own account's reports only).
    Liquidation {
        /// The instant of the input.
        t: SimTime,
        /// The record, cut to the account.
        record: LiquidationRecord,
    },
    /// An ADL in which the account is the bankrupt side or a counterparty,
    /// cut to what that side may see.
    Adl {
        /// The instant of the input.
        t: SimTime,
        /// The integers of the ADL (ADR 0014 section 5), which set the
        /// close prices.
        figures: AdlFigures,
        /// The account's side of it.
        side: AdlSide,
    },
}

/// The integers of an ADL (ADR 0014 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdlFigures {
    /// `Y`, the shortfall the fund cannot cover.
    pub y: i128,
    /// `Y'`, the part carried by shifted prices.
    pub y_prime: i128,
    /// `N`, the closed value against counterparties that are not bankrupt.
    pub n: i128,
    /// `N_all`, the whole closed value.
    pub n_all: i128,
}

/// A controlled account's side of an ADL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdlSide {
    /// The account is the bankrupt one: the lots closed per instrument,
    /// ascending, without the counterparties.
    Bankrupt {
        /// `(instrument, lots)`.
        closes: Vec<(InstrumentId, Lots)>,
    },
    /// The account is a counterparty: its own close lines only.
    Counterparty {
        /// Its lines, in record order.
        lines: Vec<AdlRecordLine>,
    },
}

/// A public trade as an agent's feed delivers it (XM6-17b0): what every
/// participant sees, without the order ids of either side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicTrade {
    /// The instant of the input that matched it.
    pub t: SimTime,
    /// The instrument.
    pub instrument: InstrumentId,
    /// The price, in ticks.
    pub price: Ticks,
    /// The quantity, in lots.
    pub qty: Lots,
    /// The taker's side.
    pub taker_side: Side,
}

/// One delivered report, in the form the account view reads, whichever
/// host delivered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewReport {
    /// An execution report of the agent's account.
    Order(CoreOutput),
    /// Published marks: the index after them (R-FULL) and each series'
    /// venue mark, in output order (XM6-17b).
    Marks(Option<Decimal>, Vec<(InstrumentId, Decimal)>),
    /// A funding flow of its account, booked at `t`.
    Funding {
        /// The funding instant.
        t: SimTime,
        /// The flow.
        flow: CcpFlow,
    },
    /// Instruments listed (R-FULL).
    Listed(Vec<ValidatedSpec>),
    /// Instruments settled, their delisting (R-FULL).
    Expired(Vec<InstrumentId>),
    /// A lifecycle event of its account (R-FULL, XM6-23).
    Lifecycle(Lifecycle),
    /// The public trades of one input, with the feed delivery that
    /// carries its levels (R-FULL, XM6-17b0).
    Trades(Vec<PublicTrade>),
}

impl From<&Self> for ViewReport {
    fn from(r: &Self) -> Self {
        r.clone()
    }
}
