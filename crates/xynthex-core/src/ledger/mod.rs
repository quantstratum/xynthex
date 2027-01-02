//! The ledger of record (ECON 10): accounts, the zero-sum journal,
//! positions and PnL counters, fees, endowments and flows with the CCP.
//!
//! # Contracts
//!
//! - **Zero sum.** Every movement is one balanced [`JournalEntry`]: the
//!   debit account pays `amount`, the credit account receives it. For each
//!   asset the balances of all accounts, system accounts included, sum to
//!   exactly zero after every input ([`Ledger::check_zero_sum`]).
//! - **Mandatory debits.** The ledger never rejects a real execution or a
//!   flow for lack of balance: it books it, and a negative participant
//!   balance is reported ([`Ledger::negative_balances`]). Collateral,
//!   `debt` and admission are XM2-08 and XM2-11.
//! - **Atomic inputs.** An input is staged in full (both counterparties,
//!   cash and base movements, fees, positions, counters and journal); the
//!   new balances are the exact wide sum of the old balance and the staged
//!   movements, converted once. Only then is anything written, so an error
//!   (for example an overflow, ECON 2.2 rule 5) leaves the ledger unchanged.
//! - **One application per fill.** A fill is keyed by its [`TradeId`].
//!   Within the current input an identical repeat is a no-op and the same
//!   id with different content is [`LedgerError::ConflictingFill`]; a fill
//!   at or below the applied watermark from an earlier input is
//!   [`LedgerError::StaleFill`].
//! - **Replay.** [`Ledger::replay`] rebuilds the whole state (balances,
//!   positions and counters) from the canonical inputs, and
//!   [`replay_journal`] rebuilds the balances from the journal.
//!
//! # Fills (ECON 10.3)
//!
//! `Q` is in lots; `Qc = Q * lot` is used only to value a position. For a
//! fill of `n` lots at `p` ticks the cash is `p * n * k_cash` quanta:
//!
//! - opening or extending subtracts the signed fill cash from `basis`
//!   (a buy raises it);
//! - reducing releases `round_half_even(basis * n / |Q|)`, or the whole
//!   basis on a full close; the realised amount is the fill cash minus the
//!   released basis;
//! - a fill that flips the sign is a close followed by an open;
//! - spot settles delivery versus payment (USDC buyer to seller, XYZ seller
//!   to buyer, `n` base quanta since the base quantum is the spot lot);
//!   options pay the premium buyer to seller; futures and perps move no cash
//!   at the fill and pay the realised amount of a reduction between the CCP
//!   and the account;
//! - each side's fee is computed once on the original fill
//!   ([`fees::FeeSchedule::fee`]): a positive fee goes to `FEES`, a negative
//!   one (a rebate) comes from it.
//!
//! The entries of a fill are emitted in this order: the trade cash and
//! delivery, the maker's realisation, the taker's realisation, the maker's
//! fee, the taker's fee.
//!
//! # Settlement (ECON 9)
//!
//! [`LedgerInput::Settle`] closes every open position of one dated
//! instrument against the CCP at the published settlement price `A_T`, in
//! account order, as one atomic input:
//!
//! - a future pays `round_half_even(Qc * M * A_T / c_q) - basis` between the
//!   CCP and the account (`FuturesSettlement`), the `upnl` formula at `A_T`;
//! - an option pays its exercise cash, `round_half_even(Qc * M * payoff /
//!   c_q)` with `payoff = max(A_T - K, 0)` for a call and `max(K - A_T, 0)`
//!   for a put, strictly in the money (`Exercise`); the holder receives it
//!   and the writer pays it. Its realised amount is that cash minus the
//!   basis: the premium moved at the fill, so no basis is transferred;
//! - each amount is rounded once per account (ECON 2.2 rule 4) and the CCP
//!   takes the opposite of each, so it absorbs the residual; there is no
//!   settlement fee;
//! - one `A_T` per underlying and expiry: the future and the options of `T`
//!   settle at the same price, and a different one is rejected;
//! - the realised amount is added to the position's counter, `Q` and
//!   `basis` become zero, and the closed position keeps its counters;
//! - the instrument is then settled: a later fill or a second settlement of
//!   it is [`LedgerError::InstrumentSettled`]. A fill of a dated instrument
//!   at or after its expiry is [`LedgerError::InstrumentExpired`] even
//!   before the settlement, since nothing trades at `T` (ECON 14).
//!
//! `A_T` is used as published (rounded to the declared index decimals); it
//! is not moved to the tick grid.

pub mod collateral;
pub mod fees;
mod legs;
mod memo;

use std::collections::{BTreeMap, BTreeSet};
use xynthex_types::{
    AccountId, AssetCode, BaseQ, CashQ, CashQuantum, Decimal, Exact, ExecId, Factor, InstrumentId,
    InstrumentKind, Lots, OptionRight, Rounding, Seq, SimTime, Ticks, TradeId, TypesError,
    ValidatedSpec, round_flow,
};

use fees::FeeSchedule;
pub use legs::{Legs, PositionSide};

/// Errors of the ledger.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LedgerError {
    /// Arithmetic or validation error from `xynthex-types`.
    #[error(transparent)]
    Types(#[from] TypesError),
    /// The account is not registered.
    #[error("unknown account {0}")]
    UnknownAccount(AccountId),
    /// The instrument is not registered.
    #[error("unknown instrument {0}")]
    UnknownInstrument(InstrumentId),
    /// An account or instrument is registered twice.
    #[error("duplicate registration: {what}")]
    Duplicate {
        /// What is duplicated.
        what: &'static str,
    },
    /// The maker and the taker of a fill are the same account.
    #[error("self trade in {0}")]
    SelfTrade(TradeId),
    /// A fill id was applied before with different content.
    #[error("trade {0} was applied with different content")]
    ConflictingFill(TradeId),
    /// A fill of an earlier input: its trade id is at or below the highest
    /// applied one and it is not a fill of the current input, so it can be
    /// neither applied nor compared (`docs/design/checkpoint.md`: trade ids increase, the guard keeps a watermark).
    #[error("trade {0} is below the applied watermark")]
    StaleFill(TradeId),
    /// A fee schedule breaks a rule of ECON 10.4.
    #[error("invalid fee schedule: {reason}")]
    InvalidFeeSchedule {
        /// The rule.
        reason: &'static str,
    },
    /// The instrument has been settled: it takes no fill and no second
    /// settlement.
    #[error("instrument {0} is settled")]
    InstrumentSettled(InstrumentId),
    /// A fill of a dated instrument at or after its expiry: nothing trades
    /// at `T` (ECON 14), and settlement at `T` runs before any arrival.
    #[error("instrument {0} has expired")]
    InstrumentExpired(InstrumentId),
    /// An input breaks a rule of the ledger.
    #[error("invalid input: {reason}")]
    InvalidInput {
        /// The rule.
        reason: &'static str,
    },
}

type Result<T> = core::result::Result<T, LedgerError>;

/// A ledger account (ECON 10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LedgerAccount {
    /// A participant.
    Participant(AccountId),
    /// The central counterparty.
    Ccp,
    /// Fee income; pays maker rebates.
    Fees,
    /// Source of the endowments.
    External,
    /// Reserved for liquidation (M3); unused in M2.
    Insurance,
}

/// An asset of the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Asset {
    /// USDC, in cash quanta.
    Quote,
    /// XYZ, in base quanta (the spot lot).
    Base,
}

/// Why a movement happened (ECON 10.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cause {
    /// An initial endowment.
    Endowment,
    /// The cash or delivery of a spot fill.
    SpotTrade,
    /// An option premium.
    Premium,
    /// A fee.
    Fee,
    /// A maker rebate.
    Rebate,
    /// The realised PnL of a reduced future or perp position.
    Realise,
    /// A funding payment.
    Funding,
    /// An option exercise payoff.
    Exercise,
    /// A futures settlement.
    FuturesSettlement,
    /// A draw of the insurance fund (ADR 0014 section 4).
    InsuranceDraw,
    /// An auto-deleveraging close, or its top-up from the CCP (ADR 0014
    /// section 5).
    Adl,
    /// An account adjustment against `EXTERNAL` (XM9-M4): an operator
    /// deposit, withdrawal or reset, or the driver's top up of an agent.
    Adjust,
}

/// What a movement refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Refs {
    /// A fill: its trade, the execution of the side concerned, the
    /// instrument.
    Fill {
        /// The trade.
        trade: TradeId,
        /// The execution of the side the entry belongs to.
        exec: ExecId,
        /// The instrument.
        instrument: InstrumentId,
    },
    /// A funding instant.
    FundingInstant(SimTime),
    /// The settlement of a dated instrument at its expiry.
    Settlement {
        /// The instrument settled.
        instrument: InstrumentId,
        /// Its expiry `T`.
        expiry: SimTime,
    },
    /// The endowments at `t_0`.
    Endowment,
    /// An auto-deleveraging close: the instrument and the execution of the
    /// side concerned.
    Adl {
        /// The instrument.
        instrument: InstrumentId,
        /// The execution of the side.
        exec: ExecId,
    },
    /// An account: an insurance draw or an ADL top-up.
    Account(AccountId),
}

/// One balanced movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JournalEntry {
    /// The input that produced it.
    pub seq: Seq,
    /// Its instant.
    pub t: SimTime,
    /// Why.
    pub cause: Cause,
    /// The asset moved.
    pub asset: Asset,
    /// The paying account.
    pub debit: LedgerAccount,
    /// The receiving account.
    pub credit: LedgerAccount,
    /// The amount in quanta of the asset, positive.
    pub amount: i128,
    /// What it refers to.
    pub refs: Refs,
}

/// A trade direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// Buy.
    Buy,
    /// Sell.
    Sell,
}

impl Side {
    /// The other side.
    #[must_use]
    pub fn opposite(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }
}

/// A fill between a resting maker and an aggressing taker (the input
/// contract for the router, XM2-06).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Fill {
    /// The core input that produced it.
    pub seq: Seq,
    /// Its instant.
    pub t: SimTime,
    /// The match id; a fill is applied once per trade.
    pub trade: TradeId,
    /// The maker's execution.
    pub maker_exec: ExecId,
    /// The taker's execution.
    pub taker_exec: ExecId,
    /// The instrument.
    pub instrument: InstrumentId,
    /// The resting account.
    pub maker: AccountId,
    /// The aggressing account.
    pub taker: AccountId,
    /// The taker's side.
    pub aggressor: Side,
    /// Price in ticks.
    pub price: Ticks,
    /// Quantity in lots, positive.
    pub quantity: Lots,
    /// The index `I_t` published at the fill instant (ECON 10.4).
    pub index: Decimal,
    /// The instrument's mark published at the fill instant, kept for PnL
    /// analytics (ECON 10.3); `None` before the first mark.
    pub mark: Option<Decimal>,
    /// The leg the maker's order names (ADR 0028), read only for a hedged
    /// account.
    pub maker_leg: Option<PositionSide>,
    /// The leg the taker's order names, likewise.
    pub taker_leg: Option<PositionSide>,
}

// The derived form before ADR 0028, with the legs last and only when set:
// run goldens hash this text.
impl core::fmt::Debug for Fill {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("Fill");
        d.field("seq", &self.seq)
            .field("t", &self.t)
            .field("trade", &self.trade)
            .field("maker_exec", &self.maker_exec)
            .field("taker_exec", &self.taker_exec)
            .field("instrument", &self.instrument)
            .field("maker", &self.maker)
            .field("taker", &self.taker)
            .field("aggressor", &self.aggressor)
            .field("price", &self.price)
            .field("quantity", &self.quantity)
            .field("index", &self.index)
            .field("mark", &self.mark);
        if let Some(maker_leg) = &self.maker_leg {
            d.field("maker_leg", maker_leg);
        }
        if let Some(taker_leg) = &self.taker_leg {
            d.field("taker_leg", taker_leg);
        }
        d.finish()
    }
}

/// A per-account flow with the CCP, before rounding (ECON 2.2 rule 4).
#[derive(Clone, PartialEq, Eq)]
pub struct CcpFlow {
    /// The account; a positive amount is received from the CCP.
    pub account: AccountId,
    /// The position the flow belongs to, for its counters.
    pub instrument: Option<InstrumentId>,
    /// The exact amount in USDC.
    pub amount: Exact,
    /// For a hedged account, the exact part of its long leg (ADR 0028);
    /// the short leg takes the rest of the rounded `amount`.
    pub long: Option<Exact>,
}

// The derived form before ADR 0028, with the legs last and only when set:
// run goldens hash this text.
impl core::fmt::Debug for CcpFlow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("CcpFlow");
        d.field("account", &self.account)
            .field("instrument", &self.instrument)
            .field("amount", &self.amount);
        if let Some(long) = &self.long {
            d.field("long", long);
        }
        d.finish()
    }
}

/// One side of an auto-deleveraging close (ADR 0014 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdlLine {
    /// The account.
    pub account: AccountId,
    /// The execution of this side.
    pub exec: ExecId,
    /// Lots closed, toward a flat position.
    pub lots: u64,
    /// The gross cash of the close to the account, in quanta: positive
    /// when it receives (a long closed), negative when it pays.
    pub cash: i128,
}

/// The closes of one instrument in an ADL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdlClose {
    /// The future or perp.
    pub instrument: InstrumentId,
    /// The sides, the bankrupt account's first.
    pub lines: Vec<AdlLine>,
}

/// A canonical ledger input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerInput {
    /// Endowments from `EXTERNAL` at `t_0`.
    Endowment {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// Per account: USDC and XYZ, non-negative.
        grants: Vec<(AccountId, CashQ, BaseQ)>,
    },
    /// A fill.
    Fill(Fill),
    /// Funding flows with the CCP, each rounded half to even per account;
    /// the CCP takes the opposite side of each and so absorbs the residual.
    /// Exercise and futures settlement come only from
    /// [`LedgerInput::Settle`], which also closes the positions.
    CcpFlows {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// `Funding`.
        cause: Cause,
        /// The funding instant.
        refs: Refs,
        /// The flows.
        flows: Vec<CcpFlow>,
    },
    /// The settlement of one dated instrument at its expiry (ECON 9 steps 3
    /// to 5): every open position closes against the CCP at `price`.
    Settle {
        /// Input sequence.
        seq: Seq,
        /// Instant, not before `expiry`.
        t: SimTime,
        /// The future or option settled.
        instrument: InstrumentId,
        /// Its expiry `T`, as in its terms.
        expiry: SimTime,
        /// The published settlement price `A_T`, positive.
        price: Decimal,
    },
    /// `insurance.endowment_usdc`, from `EXTERNAL` to `INSURANCE` at `t_0`
    /// (ADR 0014 section 4).
    InsuranceEndowment {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// USDC, non-negative.
        amount: CashQ,
    },
    /// A draw of the insurance fund to an account, at most the balance.
    InsuranceDraw {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// The account drawn for.
        account: AccountId,
        /// Quanta, positive.
        amount: i128,
    },
    /// Auto-deleveraging (ADR 0014 section 5): the closes of each
    /// instrument against the CCP, then the top-up of the bankrupt account
    /// from the CCP, if any.
    Adl {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// The closes, by instrument.
        closes: Vec<AdlClose>,
        /// The bankrupt account and its top-up, non-negative.
        top_up: (AccountId, i128),
    },
    /// An account adjustment (XM9-M4): signed USDC and XYZ moved from
    /// `EXTERNAL` to a participant (negative: back to `EXTERNAL`). A
    /// withdrawal may not take a balance below zero.
    Adjust {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// The account.
        account: AccountId,
        /// USDC quanta, signed.
        cash: i128,
        /// XYZ base quanta, signed.
        base: i128,
    },
    /// A position carried from the previous run (ADR 0026): set on a
    /// flat position of a listed, unsettled instrument at the run's start,
    /// with its basis, so its entry price and its unrealised PnL are those
    /// of the previous run. Its counters (realised, fees, funding) start at
    /// zero: they count this run. No cash moves: the cash the position
    /// moved is in the account's carried balance, and the CCP holds the
    /// opposite position, as it absorbs a settlement.
    Carry {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// The position.
        position: CarriedPosition,
    },
    /// The legs of a hedged account carried from the previous run (ADR
    /// 0028), after the net position they add up to, if it is open. No cash
    /// moves and their counters start at zero.
    CarryLegs {
        /// Input sequence.
        seq: Seq,
        /// Instant.
        t: SimTime,
        /// The legs.
        legs: CarriedLegs,
    },
}

/// The legs of a hedged account carried from the previous run
/// ([`LedgerInput::CarryLegs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CarriedLegs {
    /// The account, in hedge mode.
    pub account: AccountId,
    /// The instrument, as listed in this run.
    pub instrument: InstrumentId,
    /// Signed lots and basis of the long leg: `q` is not negative.
    pub long: (i64, i128),
    /// Signed lots and basis of the short leg: `q` is not positive.
    pub short: (i64, i128),
}

/// A position carried from the previous run ([`LedgerInput::Carry`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CarriedPosition {
    /// The account.
    pub account: AccountId,
    /// The instrument, as listed in this run.
    pub instrument: InstrumentId,
    /// Signed lots, not zero.
    pub q: i64,
    /// Its basis in quanta (ECON 10.3), as at the previous run's end.
    pub basis: i128,
}

/// One account's line of a settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SettlementRow {
    /// The account.
    pub account: AccountId,
    /// Its position before the settlement, in lots.
    pub q: i64,
    /// Its basis before the settlement, in quanta.
    pub basis: i128,
    /// The amount transferred from the CCP (negative if paid to it), in
    /// quanta: the realised amount for a future, the exercise cash for an
    /// option.
    pub transfer: i128,
    /// The realised amount added to the position's counter, in quanta.
    pub realised: i128,
}

/// One leg of a hedged account closed by a settlement (ADR 0028), a matched
/// pair's included. The account's `transfer` and `realised` over both legs
/// are not its [`SettlementRow`]'s for a future: an opening fill that
/// crossed the other leg realised part of the net position already, and no
/// leg did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LegSettlement {
    /// The account.
    pub account: AccountId,
    /// The instrument.
    pub instrument: InstrumentId,
    /// The leg.
    pub leg: PositionSide,
    /// Its lots before the settlement, signed.
    pub q: i64,
    /// Its basis before the settlement, in quanta.
    pub basis: i128,
    /// What it is settled for, as [`SettlementRow::transfer`] of a position
    /// of its own: the realised amount for a future, the exercise cash for
    /// an option.
    pub transfer: i128,
    /// The realised amount added to its counter, in quanta.
    pub realised: i128,
}

/// The ledger's record of a settlement. The record of ECON 9 step 2
/// (fixing count, fixings hash, staleness) belongs to the driver.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SettlementRecord {
    /// The input that settled it.
    pub seq: Seq,
    /// Its instant.
    pub t: SimTime,
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its expiry `T`.
    pub expiry: SimTime,
    /// `A_T`.
    pub price: Decimal,
    /// The open positions closed, in account order.
    pub rows: Vec<SettlementRow>,
}

/// The record of an applied fill, for the tape and PnL analytics.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FillRecord {
    /// The fill as given.
    pub fill: Fill,
    /// Its cash `p * n * k_cash` in quanta.
    pub cash: i128,
    /// The maker's fee in quanta (negative is a rebate).
    pub maker_fee: i128,
    /// The taker's fee in quanta.
    pub taker_fee: i128,
    /// The maker's realised amount in quanta.
    pub maker_realised: i128,
    /// The taker's realised amount in quanta.
    pub taker_realised: i128,
}

/// What an input produced.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Applied {
    /// The journal entries, in emission order.
    pub entries: Vec<JournalEntry>,
    /// The fill record, for a fill.
    pub fill: Option<FillRecord>,
    /// The settlement record, for a settlement.
    pub settlement: Option<SettlementRecord>,
    /// The legs a settlement closed, in account order, the long one first;
    /// empty with no hedged account (ADR 0028).
    pub settled_legs: Vec<LegSettlement>,
    /// True if the input was an identical repeat and changed nothing.
    pub duplicate: bool,
}

/// One account's position in one instrument (ECON 10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Position {
    /// Signed lots.
    pub q: i64,
    /// Signed cash value of the open position at entry prices, in quanta.
    pub basis: i128,
    /// Cumulative realised amount, in quanta.
    pub realised: i128,
    /// Cumulative fees, in quanta (negative for net rebates).
    pub fees: i128,
    /// Cumulative funding received (negative if paid), in quanta.
    pub funding: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Instrument {
    spec: ValidatedSpec,
    fees: FeeSchedule,
}

/// The ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    c_q: CashQuantum,
    /// Participant id to its dense slot (after the four system accounts).
    slots: BTreeMap<AccountId, usize>,
    /// `[quote, base]` per slot; slots 0 to 3 are CCP, FEES, EXTERNAL and
    /// INSURANCE.
    balances: Vec<[i128; 2]>,
    instruments: BTreeMap<InstrumentId, Instrument>,
    /// Written only through [`crate::dirty::Journaled`]'s methods, so every
    /// write reaches the incremental scenario figures' journal.
    positions: crate::dirty::Journaled<(AccountId, InstrumentId), Position>,
    /// Positions of released instruments (ECON 3.10): flat, kept with their
    /// counters to the end of the run.
    closed: BTreeMap<(AccountId, InstrumentId), Position>,
    /// The accounts in hedge mode (ADR 0028); every other one is one way.
    hedged: BTreeSet<AccountId>,
    /// The legs of the hedged accounts, per derivative traded since the
    /// mode was set. Empty when no account is hedged.
    legs: BTreeMap<(AccountId, InstrumentId), Legs>,
    /// Memoised pure terms of admission (XM3-18b); not part of the state.
    memo: memo::Memo,
    /// The highest trade id applied: trade ids increase, so every fill at
    /// or below it was applied (the duplicate guard's watermark).
    applied_high: Option<TradeId>,
    /// The fills of the current input, to tell a repeated fill from a
    /// conflicting one; cleared when a fill of another input commits.
    applied_now: BTreeMap<TradeId, Fill>,
    settled: BTreeMap<InstrumentId, SettlementRecord>,
    /// `A_T` per (underlying, expiry), once the first instrument of `T`
    /// settles.
    settle_prices: BTreeMap<(AssetCode, SimTime), Decimal>,
    /// The entries committed since the last [`Ledger::take_journal`], in
    /// emission order (ECON 10.2): the current segment's part of the
    /// journal, which the output stream carries; a checkpoint carries none.
    journal: Vec<JournalEntry>,
    /// Entries taken by [`Ledger::take_journal`] since the ledger was
    /// built or restored: `journal[i]` is entry `journal_base + i`.
    journal_base: u64,
    /// The taker rate, in basis points, of each account on a fee tier
    /// ([`Ledger::set_taker_tier`]); configuration, not state.
    taker_tiers: BTreeMap<AccountId, Decimal>,
}

const SYSTEM: [LedgerAccount; 4] = [
    LedgerAccount::Ccp,
    LedgerAccount::Fees,
    LedgerAccount::External,
    LedgerAccount::Insurance,
];

impl Ledger {
    /// A ledger for `participants` and `instruments` (each with its fee
    /// schedule), with every balance at zero.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Duplicate`] for a repeated account or instrument,
    /// [`LedgerError::InvalidFeeSchedule`] for a schedule that does not fit
    /// its instrument, and [`LedgerError::InvalidInput`] for an instrument
    /// validated against another cash quantum.
    pub fn new(
        c_q: CashQuantum,
        participants: &[AccountId],
        instruments: Vec<(ValidatedSpec, FeeSchedule)>,
    ) -> Result<Self> {
        let mut slots = BTreeMap::new();
        for (i, a) in participants.iter().enumerate() {
            if slots.insert(*a, SYSTEM.len() + i).is_some() {
                return Err(LedgerError::Duplicate { what: "account" });
            }
        }
        let mut map = BTreeMap::new();
        for (spec, fees) in instruments {
            if spec.cash_quantum() != c_q {
                return Err(LedgerError::InvalidInput {
                    reason: "an instrument was validated against another cash quantum",
                });
            }
            fees.validate(spec.spec().kind)?;
            if map
                .insert(spec.spec().id, Instrument { spec, fees })
                .is_some()
            {
                return Err(LedgerError::Duplicate { what: "instrument" });
            }
        }
        Ok(Self {
            c_q,
            balances: vec![[0; 2]; SYSTEM.len() + slots.len()],
            slots,
            instruments: map,
            positions: crate::dirty::Journaled::default(),
            closed: BTreeMap::new(),
            hedged: BTreeSet::new(),
            legs: BTreeMap::new(),
            memo: memo::Memo::default(),
            applied_high: None,
            applied_now: BTreeMap::new(),
            settled: BTreeMap::new(),
            settle_prices: BTreeMap::new(),
            journal: Vec::new(),
            journal_base: 0,
            taker_tiers: BTreeMap::new(),
        })
    }

    /// Puts `account` on a taker fee tier (feat/arb-packages): when it
    /// takes, it pays `bps` basis points in place of the instrument's
    /// taker rate if that is lower, on the instrument's own basis (an
    /// option's cap included). Its maker fees, and every other account's,
    /// are the schedule's. Configuration, as the participants: a host sets
    /// it on the genesis ledger and on the one a checkpoint is restored
    /// over.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownAccount`] for an account the ledger does not
    /// hold, and [`LedgerError::InvalidFeeSchedule`] for a rate outside
    /// `[0, 10_000]`.
    pub fn set_taker_tier(&mut self, account: AccountId, bps: Decimal) -> Result<()> {
        if !self.slots.contains_key(&account) {
            return Err(LedgerError::UnknownAccount(account));
        }
        if bps < Decimal::ZERO || bps > Decimal::from(10_000) {
            return Err(LedgerError::InvalidFeeSchedule {
                reason: "a tier's taker rate is outside [0, 10000] bps",
            });
        }
        self.taker_tiers.insert(account, bps);
        Ok(())
    }

    /// The taker rate of `account`'s fee tier, if it has one.
    #[must_use]
    pub fn taker_tier(&self, account: AccountId) -> Option<Decimal> {
        self.taker_tiers.get(&account).copied()
    }

    /// Puts `account` in hedge mode or back in one way mode (ADR 0028). The
    /// legs start flat, with their counters at zero, and leave with the
    /// mode. Setting the mode it has changes nothing.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownAccount`], and [`LedgerError::InvalidInput`]
    /// for a change with an open derivative position or leg.
    pub fn set_hedged(&mut self, account: AccountId, hedge: bool) -> Result<()> {
        if !self.slots.contains_key(&account) {
            return Err(LedgerError::UnknownAccount(account));
        }
        if self.is_hedged(account) == hedge {
            return Ok(());
        }
        if self.holds_derivatives(account) {
            return Err(LedgerError::InvalidInput {
                reason: "a position mode change with an open position",
            });
        }
        if hedge {
            self.hedged.insert(account);
        } else {
            self.hedged.remove(&account);
            self.legs.retain(|(a, _), _| *a != account);
        }
        Ok(())
    }

    /// Whether `account` is in hedge mode.
    #[must_use]
    pub fn is_hedged(&self, account: AccountId) -> bool {
        self.hedged.contains(&account)
    }

    /// The accounts in hedge mode.
    #[must_use]
    pub const fn hedged(&self) -> &BTreeSet<AccountId> {
        &self.hedged
    }

    /// The legs of the hedged accounts.
    #[must_use]
    pub const fn all_legs(&self) -> &BTreeMap<(AccountId, InstrumentId), Legs> {
        &self.legs
    }

    /// The legs of a hedged account in `instrument`, flat if it never
    /// traded it.
    #[must_use]
    pub fn legs(&self, account: AccountId, instrument: InstrumentId) -> Legs {
        self.legs
            .get(&(account, instrument))
            .copied()
            .unwrap_or_default()
    }

    /// Whether `account` has an open derivative position, or an open leg
    /// of a matched pair. A spot holding is a balance, not a position.
    #[must_use]
    pub fn holds_derivatives(&self, account: AccountId) -> bool {
        let all = (account, InstrumentId(u32::MIN))..=(account, InstrumentId(u32::MAX));
        self.positions.range(all.clone()).any(|((_, id), p)| {
            p.q != 0
                && self
                    .instruments
                    .get(id)
                    .is_none_or(|i| i.spec.spec().kind != InstrumentKind::Spot)
        }) || self.legs.range(all).any(|(_, l)| !l.is_flat())
    }

    /// The signed lots an order that names `leg` closes against: the leg's
    /// own size, or the net position when it names none.
    #[must_use]
    pub fn closable_q(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        leg: Option<PositionSide>,
    ) -> i64 {
        match leg {
            None => self.position(account, instrument).q,
            Some(side) => self.legs(account, instrument).leg(side).q,
        }
    }

    /// The positions written since the last call, `(account, instrument)`
    /// in key order (the incremental scenario figures' hook).
    pub(crate) fn take_dirty_positions(
        &self,
    ) -> std::collections::BTreeSet<(AccountId, InstrumentId)> {
        self.positions.take_dirty()
    }

    /// Releases the positions of an expired instrument (ECON 3.10): each
    /// must be flat (`q = 0`, `basis = 0`). They leave the open set, which
    /// collateral views and margin iterate, and keep their counters in the
    /// closed set. No balance changes and no journal entry is written.
    ///
    /// # Errors
    ///
    /// [`LedgerError::InvalidInput`] for a position that is not flat.
    pub fn release(&mut self, instrument: InstrumentId) -> Result<()> {
        let keys: Vec<(AccountId, InstrumentId)> = self
            .positions
            .keys()
            .copied()
            .filter(|(_, i)| *i == instrument)
            .collect();
        for key in &keys {
            if let Some(p) = self.positions.get(key)
                && (p.q != 0 || p.basis != 0)
            {
                return Err(LedgerError::InvalidInput {
                    reason: "a released instrument has an open position",
                });
            }
        }
        for key in keys {
            if let Some(p) = self.positions.remove(&key) {
                self.closed.insert(key, p);
            }
        }
        Ok(())
    }

    /// Positions of released instruments, with their counters.
    #[must_use]
    pub const fn closed_positions(&self) -> &BTreeMap<(AccountId, InstrumentId), Position> {
        &self.closed
    }

    /// Registers an instrument listed during the run (ECON 3.8, sub-step
    /// 2.7). It changes no balance and writes no journal entry.
    ///
    /// # Errors
    ///
    /// [`LedgerError::InvalidInput`] for another cash quantum,
    /// [`LedgerError::Duplicate`] for a known id, and the fee checks.
    pub fn add_instrument(&mut self, spec: ValidatedSpec, fees: FeeSchedule) -> Result<()> {
        if spec.cash_quantum() != self.c_q {
            return Err(LedgerError::InvalidInput {
                reason: "an instrument was validated against another cash quantum",
            });
        }
        fees.validate(spec.spec().kind)?;
        let id = spec.spec().id;
        if self.instruments.contains_key(&id) {
            return Err(LedgerError::Duplicate { what: "instrument" });
        }
        self.instruments.insert(id, Instrument { spec, fees });
        Ok(())
    }

    /// Rebuilds a ledger by applying `inputs` in order to a new one.
    ///
    /// # Errors
    ///
    /// As [`Ledger::new`] and [`Ledger::apply`].
    pub fn replay(
        c_q: CashQuantum,
        participants: &[AccountId],
        instruments: Vec<(ValidatedSpec, FeeSchedule)>,
        inputs: &[LedgerInput],
    ) -> Result<Self> {
        let mut ledger = Self::new(c_q, participants, instruments)?;
        for input in inputs {
            ledger.apply(input)?;
        }
        Ok(ledger)
    }

    /// The balance of `account` in `asset`, in quanta.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownAccount`].
    pub fn balance(&self, account: LedgerAccount, asset: Asset) -> Result<i128> {
        Ok(self.balances[self.slot(account)?][asset_index(asset)])
    }

    /// Every journal entry committed since the ledger was built or
    /// restored, or since the last [`Ledger::take_journal`], in emission
    /// order, endowments included (ECON 10.2).
    #[must_use]
    pub fn journal(&self) -> &[JournalEntry] {
        &self.journal
    }

    /// Takes the journal entries committed so far, leaving none: a host
    /// drains them into the segment's output stream at its boundary, so
    /// the ledger keeps only the current segment's part (`docs/design/checkpoint.md`).
    pub fn take_journal(&mut self) -> Vec<JournalEntry> {
        let taken = std::mem::take(&mut self.journal);
        self.journal_base = self
            .journal_base
            .saturating_add(u64::try_from(taken.len()).unwrap_or(u64::MAX));
        taken
    }

    /// The position after the last entry committed since the ledger was
    /// built or restored, taken entries included: a host's cursor.
    #[must_use]
    pub fn journal_end(&self) -> u64 {
        self.journal_base
            .saturating_add(u64::try_from(self.journal.len()).unwrap_or(u64::MAX))
    }

    /// The entries from position `cursor` (of [`Self::journal_end`]) on
    /// that are still held: a cursor before entries already taken starts
    /// at the first entry held, one past the end gives none. It never
    /// panics, whoever took the journal.
    #[must_use]
    pub fn journal_from(&self, cursor: u64) -> &[JournalEntry] {
        let skip = usize::try_from(cursor.saturating_sub(self.journal_base)).unwrap_or(usize::MAX);
        self.journal.get(skip..).unwrap_or_default()
    }

    /// Whether `other` holds the same class A state (the checkpoint's
    /// fields): unlike `==`, it ignores the journal and the current
    /// input's fills, so a restored ledger equals the writer's.
    #[must_use]
    pub fn same_state(&self, other: &Self) -> bool {
        let mut a = Vec::new();
        let mut b = Vec::new();
        self.put_state(&mut a, true).is_ok() && other.put_state(&mut b, true).is_ok() && a == b
    }

    /// The highest trade id applied, the duplicate guard's watermark.
    #[must_use]
    pub const fn applied_watermark(&self) -> Option<TradeId> {
        self.applied_high
    }

    /// Appends the ledger's checkpoint section: every class A field
    /// (`docs/design/checkpoint.md`). The cash quantum is
    /// configuration and is checked on restore; the memo, the fills of the
    /// current input and the journal are not carried.
    /// `with_legs` is whether the section ends with the hedged accounts
    /// (schema 3 and later).
    pub(crate) fn put_state(
        &self,
        out: &mut Vec<u8>,
        with_legs: bool,
    ) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::Ck;
        // Every field, named: a new one breaks the build here until it is
        // classed (`docs/design/checkpoint.md` 1).
        let Self {
            c_q,
            slots,
            balances,
            instruments,
            positions,
            closed,
            hedged,
            legs,
            memo: _,
            applied_high,
            applied_now: _,
            settled,
            settle_prices,
            journal: _,
            journal_base: _,
            taker_tiers: _,
        } = self;
        c_q.put(out)?;
        slots.put(out)?;
        balances.put(out)?;
        let instruments: BTreeMap<InstrumentId, (ValidatedSpec, FeeSchedule)> = instruments
            .iter()
            .map(|(id, i)| (*id, (i.spec.clone(), i.fees)))
            .collect();
        instruments.put(out)?;
        positions.map().put(out)?;
        closed.put(out)?;
        settled.put(out)?;
        settle_prices.put(out)?;
        applied_high.put(out)?;
        // Schema 3 (ADR 0028): a state of an earlier one keeps its bytes.
        if with_legs {
            hedged.put(out)?;
            legs.put(out)?;
        }
        Ok(())
    }

    /// Restores the section of [`Self::put_state`] over this ledger, which
    /// must have the same cash quantum and participants. Every position is
    /// written through the journaled map, so the incremental records
    /// rebuild from scratch; the journal is empty after it. `with_legs`
    /// is whether the section ends with the hedged accounts (schema 3 and
    /// later; only schema 3 needs one, which the caller checks).
    pub(crate) fn get_state(
        &mut self,
        d: &mut xynthex_types::xenc::Decoder<'_>,
        with_legs: bool,
    ) -> crate::checkpoint::codec::R<()> {
        use crate::checkpoint::codec::{Ck, invalid};
        if <CashQuantum as Ck>::get(d)? != self.c_q {
            return Err(invalid("ledger cash quantum"));
        }
        let slots: BTreeMap<AccountId, usize> = Ck::get(d)?;
        if slots.len() < self.slots.len()
            || !self
                .slots
                .iter()
                .all(|(acc, idx)| slots.get(acc) == Some(idx))
        {
            return Err(invalid("ledger participants"));
        }
        let balances: Vec<[i128; 2]> = Ck::get(d)?;
        let expected_len = 4_usize
            .checked_add(slots.len())
            .ok_or_else(|| invalid("ledger participants"))?;
        if balances.len() != expected_len {
            return Err(invalid("ledger balances"));
        }
        let mut seen = vec![false; slots.len()];
        for &idx in slots.values() {
            let Some(rel) = idx.checked_sub(4) else {
                return Err(invalid("ledger participants"));
            };
            let Some(slot_seen) = seen.get_mut(rel) else {
                return Err(invalid("ledger participants"));
            };
            if *slot_seen {
                return Err(invalid("ledger participants"));
            }
            *slot_seen = true;
        }
        let instruments: BTreeMap<InstrumentId, (ValidatedSpec, FeeSchedule)> = Ck::get(d)?;
        let mut map = BTreeMap::new();
        for (id, (spec, fees)) in instruments {
            if spec.spec().id != id || spec.cash_quantum() != self.c_q {
                return Err(invalid("ledger instrument"));
            }
            map.insert(id, Instrument { spec, fees });
        }
        let positions: BTreeMap<(AccountId, InstrumentId), Position> = Ck::get(d)?;
        let closed = Ck::get(d)?;
        let settled = Ck::get(d)?;
        let settle_prices = Ck::get(d)?;
        let applied_high: Option<TradeId> = Ck::get(d)?;
        let mut hedged = BTreeSet::new();
        let mut legs: BTreeMap<(AccountId, InstrumentId), Legs> = BTreeMap::new();
        if with_legs {
            hedged = Ck::get(d)?;
            legs = Ck::get(d)?;
            if !hedged.iter().all(|a| slots.contains_key(a)) {
                return Err(invalid("hedged accounts"));
            }
            let adds_up = |(key, l): (&(AccountId, InstrumentId), &Legs)| {
                let net = positions.get(key).map_or(0, |p| p.q);
                hedged.contains(&key.0)
                    && l.long.q >= 0
                    && l.short.q <= 0
                    && l.long.q.checked_add(l.short.q) == Some(net)
            };
            let derivative = |id: &InstrumentId| {
                map.get(id)
                    .is_some_and(|i: &Instrument| i.spec.spec().kind != InstrumentKind::Spot)
            };
            // And every open derivative of a hedged account has its legs.
            let kept = |(key, p): (&(AccountId, InstrumentId), &Position)| {
                p.q == 0
                    || !hedged.contains(&key.0)
                    || !derivative(&key.1)
                    || legs.contains_key(key)
            };
            if !legs.iter().all(adds_up)
                || !legs.keys().all(|(_, id)| derivative(id))
                || !positions.iter().all(kept)
            {
                return Err(invalid("hedged legs"));
            }
        }
        let mut journaled = crate::dirty::Journaled::default();
        for (key, p) in positions {
            journaled.insert(key, p);
        }
        // The old map's keys are marked too, so a record that held one of
        // them drops it.
        for key in self.positions.keys() {
            if !journaled.contains_key(key) {
                journaled.mark(*key);
            }
        }
        self.slots = slots;
        self.balances = balances;
        self.instruments = map;
        self.positions = journaled;
        self.closed = closed;
        self.hedged = hedged;
        self.legs = legs;
        self.settled = settled;
        self.settle_prices = settle_prices;
        self.applied_high = applied_high;
        self.applied_now.clear();
        self.memo = memo::Memo::default();
        self.journal.clear();
        self.journal_base = 0;
        Ok(())
    }

    /// Every account with its `[quote, base]` balances, in account order.
    #[must_use]
    pub fn balances(&self) -> BTreeMap<LedgerAccount, [i128; 2]> {
        let mut out = BTreeMap::new();
        for (i, a) in SYSTEM.iter().enumerate() {
            out.insert(*a, self.balances[i]);
        }
        for (id, slot) in &self.slots {
            out.insert(LedgerAccount::Participant(*id), self.balances[*slot]);
        }
        out
    }

    /// The position of `account` in `instrument` (zero if none).
    #[must_use]
    pub fn position(&self, account: AccountId, instrument: InstrumentId) -> Position {
        self.positions
            .get(&(account, instrument))
            .copied()
            .unwrap_or_default()
    }

    /// Every position, in `(account, instrument)` order.
    #[must_use]
    pub fn positions(&self) -> &BTreeMap<(AccountId, InstrumentId), Position> {
        self.positions.map()
    }

    /// The settlement of `instrument`, if it has been settled.
    #[must_use]
    pub fn settlement(&self, instrument: InstrumentId) -> Option<&SettlementRecord> {
        self.settled.get(&instrument)
    }

    /// Participant balances below zero, `(account, asset, balance)`, in
    /// order. Mandatory debits are booked even when they make a balance
    /// negative; this reports them.
    #[must_use]
    pub fn negative_balances(&self) -> Vec<(AccountId, Asset, i128)> {
        let mut out = Vec::new();
        for (id, slot) in &self.slots {
            for asset in [Asset::Quote, Asset::Base] {
                let b = self.balances[*slot][asset_index(asset)];
                if b < 0 {
                    out.push((*id, asset, b));
                }
            }
        }
        out
    }

    /// Checks that, for each asset, the balances of all accounts sum to zero
    /// exactly (ECON 10.1).
    ///
    /// # Errors
    ///
    /// [`LedgerError::InvalidInput`] if a sum is not zero (a ledger bug).
    pub fn check_zero_sum(&self) -> Result<()> {
        for asset in 0..2 {
            // The sum in `i128`, exact while it does not overflow: it runs
            // after every input of a run (QA N116). Past it, the wide sum.
            let plain = self
                .balances
                .iter()
                .try_fold(0_i128, |sum, b| sum.checked_add(b[asset]));
            if plain == Some(0) {
                continue;
            }
            let terms: Vec<[Factor; 1]> = self
                .balances
                .iter()
                .map(|b| [Factor::Int(b[asset])])
                .collect();
            let refs: Vec<&[Factor]> = terms.iter().map(|t| t.as_slice()).collect();
            if !Exact::sum_of_products(&refs, "check_zero_sum")?.is_zero() {
                return Err(LedgerError::InvalidInput {
                    reason: "the balances of an asset do not sum to zero",
                });
            }
        }
        Ok(())
    }

    /// The larger of the maker and taker fee of a fill of `n` lots at `p`
    /// ticks, and at least 0 (ECON 11.2: the order's maximum fee).
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownInstrument`] and arithmetic errors.
    pub fn max_fee(
        &self,
        instrument: InstrumentId,
        p: Ticks,
        n: Lots,
        index: Decimal,
    ) -> Result<CashQ> {
        let fee = self.memo.fee((instrument, p.0, n.0, index), || {
            let inst = self.instrument(instrument)?;
            let maker = inst.fees.fee(true, &inst.spec, p, n, index)?;
            let taker = inst.fees.fee(false, &inst.spec, p, n, index)?;
            Ok::<i128, LedgerError>(maker.max(taker).max(0))
        })?;
        Ok(CashQ(fee))
    }

    /// The fill cash `p * n * k_cash` of `n` lots of `instrument` at `p`,
    /// memoised (XM3-18b).
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownInstrument`] and arithmetic errors.
    pub fn order_cash(&self, instrument: InstrumentId, p: Ticks, n: Lots) -> Result<i128> {
        self.memo.cash((instrument, p.0, n.0), || {
            Ok(self.instrument(instrument)?.spec.cash(p, n)?.get())
        })
    }

    /// The fee schedule of a listed instrument.
    #[must_use]
    pub fn fee_schedule(&self, id: InstrumentId) -> Option<FeeSchedule> {
        self.instruments.get(&id).map(|i| i.fees)
    }

    /// The cash quantum `c_q`.
    #[must_use]
    pub const fn cash_quantum(&self) -> CashQuantum {
        self.c_q
    }

    /// The number of instruments the ledger holds (a measurement).
    #[must_use]
    pub fn instrument_specs_len(&self) -> usize {
        self.instruments.len()
    }

    /// The number of settled instruments (a measurement).
    #[must_use]
    pub fn settled_len(&self) -> usize {
        self.settled.len()
    }

    /// Every instrument the ledger holds, with its spec (a restored ledger
    /// is checked against the listing).
    pub(crate) fn instrument_specs(&self) -> impl Iterator<Item = (InstrumentId, &ValidatedSpec)> {
        self.instruments.iter().map(|(id, i)| (*id, &i.spec))
    }

    /// The spec of a listed instrument.
    #[must_use]
    pub fn instrument_spec(&self, id: InstrumentId) -> Option<&ValidatedSpec> {
        self.instruments.get(&id).map(|i| &i.spec)
    }

    /// Unrealised PnL of a position at the published mark `mark`:
    /// `round_half_even(Qc * M * mark / c_q) - basis`, with `Qc = Q * lot`.
    ///
    /// # Errors
    ///
    /// [`LedgerError::UnknownInstrument`] and arithmetic errors.
    pub fn upnl(
        &self,
        account: AccountId,
        instrument: InstrumentId,
        mark: Decimal,
    ) -> Result<CashQ> {
        let inst = self
            .instruments
            .get(&instrument)
            .ok_or(LedgerError::UnknownInstrument(instrument))?;
        upnl_of(
            &self.position(account, instrument),
            inst.spec.spec(),
            mark,
            self.c_q,
        )
    }

    /// Applies one input atomically and returns what it produced.
    ///
    /// # Errors
    ///
    /// Unknown accounts or instruments, a self trade, a conflicting repeat
    /// of a fill, a fill or second settlement of a settled instrument, an
    /// invalid input, or an arithmetic error. On error the ledger is
    /// unchanged.
    pub fn apply(&mut self, input: &LedgerInput) -> Result<Applied> {
        let mut stage = Stage::default();
        let mut record = None;
        match input {
            LedgerInput::Endowment { seq, t, grants } => {
                for (account, usdc, xyz) in grants {
                    self.slot(LedgerAccount::Participant(*account))?;
                    if usdc.is_negative() || xyz.is_negative() {
                        return Err(LedgerError::InvalidInput {
                            reason: "an endowment is negative",
                        });
                    }
                    for (asset, amount) in [(Asset::Quote, usdc.get()), (Asset::Base, xyz.get())] {
                        stage.transfer(
                            *seq,
                            *t,
                            Cause::Endowment,
                            asset,
                            LedgerAccount::External,
                            LedgerAccount::Participant(*account),
                            amount,
                            Refs::Endowment,
                        );
                    }
                }
            }
            LedgerInput::Fill(fill) => {
                if let Some(seen) = self.applied_now.get(&fill.trade) {
                    return if seen == fill {
                        Ok(Applied {
                            duplicate: true,
                            ..Applied::default()
                        })
                    } else {
                        Err(LedgerError::ConflictingFill(fill.trade))
                    };
                }
                if self.applied_high.is_some_and(|high| fill.trade <= high) {
                    return Err(LedgerError::StaleFill(fill.trade));
                }
                record = Some(self.stage_fill(fill, &mut stage)?);
            }
            LedgerInput::CcpFlows {
                seq,
                t,
                cause,
                refs,
                flows,
            } => {
                if *cause != Cause::Funding {
                    return Err(LedgerError::InvalidInput {
                        reason: "CCP flows are funding; settlement is a Settle input",
                    });
                }
                for flow in flows {
                    let account = LedgerAccount::Participant(flow.account);
                    self.slot(account)?;
                    let amount = round_flow(&flow.amount, self.c_q)?.get();
                    stage.signed_transfer(
                        *seq,
                        *t,
                        *cause,
                        Asset::Quote,
                        LedgerAccount::Ccp,
                        account,
                        amount,
                        *refs,
                    )?;
                    if let Some(instrument) = flow.instrument {
                        if !self.instruments.contains_key(&instrument) {
                            return Err(LedgerError::UnknownInstrument(instrument));
                        }
                        let key = (flow.account, instrument);
                        let mut pos = stage.position(self, key);
                        pos.funding = add(pos.funding, amount)?;
                        stage.positions.insert(key, pos);
                        if self.is_hedged(flow.account)
                            && let Some(exact) = &flow.long
                        {
                            let long = round_flow(exact, self.c_q)?.get();
                            let mut legs = stage.legs(self, key);
                            legs.long.funding = add(legs.long.funding, long)?;
                            legs.short.funding = add(
                                legs.short.funding,
                                amount
                                    .checked_sub(long)
                                    .ok_or(TypesError::Overflow { op: "funding" })?,
                            )?;
                            stage.legs.insert(key, legs);
                        }
                    }
                }
            }
            LedgerInput::Settle {
                seq,
                t,
                instrument,
                expiry,
                price,
            } => {
                stage.settlement =
                    Some(self.stage_settle(*seq, *t, *instrument, *expiry, *price, &mut stage)?);
            }
            LedgerInput::InsuranceEndowment { seq, t, amount } => {
                if amount.is_negative() {
                    return Err(LedgerError::InvalidInput {
                        reason: "an endowment is negative",
                    });
                }
                stage.transfer(
                    *seq,
                    *t,
                    Cause::Endowment,
                    Asset::Quote,
                    LedgerAccount::External,
                    LedgerAccount::Insurance,
                    amount.get(),
                    Refs::Endowment,
                );
            }
            LedgerInput::InsuranceDraw {
                seq,
                t,
                account,
                amount,
            } => {
                let to = LedgerAccount::Participant(*account);
                self.slot(to)?;
                let fund = self.balance(LedgerAccount::Insurance, Asset::Quote)?;
                if *amount <= 0 || *amount > fund {
                    return Err(LedgerError::InvalidInput {
                        reason: "an insurance draw outside (0, INSURANCE]",
                    });
                }
                stage.transfer(
                    *seq,
                    *t,
                    Cause::InsuranceDraw,
                    Asset::Quote,
                    LedgerAccount::Insurance,
                    to,
                    *amount,
                    Refs::Account(*account),
                );
            }
            LedgerInput::Adl {
                seq,
                t,
                closes,
                top_up,
            } => self.stage_adl(*seq, *t, closes, *top_up, &mut stage)?,
            LedgerInput::Adjust {
                seq,
                t,
                account,
                cash,
                base,
            } => {
                let to = LedgerAccount::Participant(*account);
                self.slot(to)?;
                for (asset, amount) in [(Asset::Quote, *cash), (Asset::Base, *base)] {
                    if amount == 0 {
                        continue;
                    }
                    if amount < 0
                        && self
                            .balance(to, asset)?
                            .checked_add(amount)
                            .is_none_or(|b| b < 0)
                    {
                        return Err(LedgerError::InvalidInput {
                            reason: "an adjustment takes a balance below zero",
                        });
                    }
                    stage.signed_transfer(
                        *seq,
                        *t,
                        Cause::Adjust,
                        asset,
                        LedgerAccount::External,
                        to,
                        amount,
                        Refs::Account(*account),
                    )?;
                }
            }
            LedgerInput::Carry { position: c, .. } => {
                self.slot(LedgerAccount::Participant(c.account))?;
                self.instrument(c.instrument)?;
                if self.settled.contains_key(&c.instrument) {
                    return Err(LedgerError::InstrumentSettled(c.instrument));
                }
                if c.q == 0 {
                    return Err(LedgerError::InvalidInput {
                        reason: "a carried position is flat",
                    });
                }
                let key = (c.account, c.instrument);
                if stage.position(self, key).q != 0 {
                    return Err(LedgerError::InvalidInput {
                        reason: "a carried position over an open one",
                    });
                }
                stage.positions.insert(
                    key,
                    Position {
                        q: c.q,
                        basis: c.basis,
                        ..Position::default()
                    },
                );
            }
            LedgerInput::CarryLegs { legs: c, .. } => {
                let invalid = |reason| Err(LedgerError::InvalidInput { reason });
                if self.instrument(c.instrument)?.spec.spec().kind == InstrumentKind::Spot {
                    return invalid("carried legs of a spot instrument");
                }
                if self.settled.contains_key(&c.instrument) {
                    return Err(LedgerError::InstrumentSettled(c.instrument));
                }
                if !self.is_hedged(c.account) {
                    return invalid("carried legs of a one way account");
                }
                let key = (c.account, c.instrument);
                if c.long.0 < 0 || c.short.0 > 0 || (c.long.0 == 0 && c.short.0 == 0) {
                    return invalid("carried legs with no open leg or a leg of the other sign");
                }
                if !self.legs(c.account, c.instrument).is_flat() {
                    return invalid("carried legs over open ones");
                }
                if c.long.0.checked_add(c.short.0) != Some(self.position(key.0, key.1).q) {
                    return invalid("carried legs that do not add up to the position");
                }
                let leg = |(q, basis)| Position {
                    q,
                    basis,
                    ..Position::default()
                };
                stage.legs.insert(
                    key,
                    Legs {
                        long: leg(c.long),
                        short: leg(c.short),
                    },
                );
            }
        }
        let settlement = stage.settlement.clone();
        let settled_legs = std::mem::take(&mut stage.settled_legs);
        let entries = self.commit(stage, input, record.as_ref())?;
        Ok(Applied {
            entries,
            fill: record,
            settlement,
            settled_legs,
            duplicate: false,
        })
    }

    fn instrument(&self, id: InstrumentId) -> Result<&Instrument> {
        self.instruments
            .get(&id)
            .ok_or(LedgerError::UnknownInstrument(id))
    }

    /// Registers a new participant account with zero initial balances.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerError::InvalidInput`] if `account` already exists.
    pub fn add_participant(&mut self, account: AccountId) -> Result<()> {
        if self.slots.contains_key(&account) {
            return Err(LedgerError::InvalidInput {
                reason: "account already exists",
            });
        }
        let slot = self.balances.len();
        self.slots.insert(account, slot);
        self.balances.push([0, 0]);
        Ok(())
    }

    /// Every participant account currently registered in this ledger.
    pub fn participants(&self) -> impl Iterator<Item = AccountId> + '_ {
        self.slots.keys().copied()
    }

    fn slot(&self, account: LedgerAccount) -> Result<usize> {
        match account {
            LedgerAccount::Participant(id) => self
                .slots
                .get(&id)
                .copied()
                .ok_or(LedgerError::UnknownAccount(id)),
            LedgerAccount::Ccp => Ok(0),
            LedgerAccount::Fees => Ok(1),
            LedgerAccount::External => Ok(2),
            LedgerAccount::Insurance => Ok(3),
        }
    }

    fn stage_fill(&self, fill: &Fill, stage: &mut Stage) -> Result<FillRecord> {
        if fill.maker == fill.taker {
            return Err(LedgerError::SelfTrade(fill.trade));
        }
        if fill.quantity.get() == 0 {
            return Err(LedgerError::InvalidInput {
                reason: "a fill quantity is zero",
            });
        }
        let maker = LedgerAccount::Participant(fill.maker);
        let taker = LedgerAccount::Participant(fill.taker);
        self.slot(maker)?;
        self.slot(taker)?;
        let inst = self
            .instruments
            .get(&fill.instrument)
            .ok_or(LedgerError::UnknownInstrument(fill.instrument))?;
        if self.settled.contains_key(&fill.instrument) {
            return Err(LedgerError::InstrumentSettled(fill.instrument));
        }
        if let Some(d) = inst.spec.spec().dated
            && fill.t >= d.expiry
        {
            return Err(LedgerError::InstrumentExpired(fill.instrument));
        }
        let kind = inst.spec.spec().kind;
        let cash = inst.spec.cash(fill.price, fill.quantity)?.get();
        let (p, n) = (fill.price, fill.quantity);
        let maker_fee = inst.fees.fee(true, &inst.spec, p, n, fill.index)?;
        let taker_fee = match self.taker_tiers.get(&fill.taker) {
            Some(bps) if *bps < inst.fees.taker_bps => FeeSchedule {
                taker_bps: *bps,
                ..inst.fees
            }
            .fee(false, &inst.spec, p, n, fill.index)?,
            _ => inst.fees.fee(false, &inst.spec, p, n, fill.index)?,
        };
        let taker_side = fill.aggressor;
        let maker_side = taker_side.opposite();
        let (buyer, seller, buyer_exec, seller_exec) = match taker_side {
            Side::Buy => (taker, maker, fill.taker_exec, fill.maker_exec),
            Side::Sell => (maker, taker, fill.maker_exec, fill.taker_exec),
        };
        let refs = |exec| Refs::Fill {
            trade: fill.trade,
            exec,
            instrument: fill.instrument,
        };
        let (seq, t) = (fill.seq, fill.t);

        // Trade cash and delivery.
        match kind {
            InstrumentKind::Spot => {
                stage.transfer(
                    seq,
                    t,
                    Cause::SpotTrade,
                    Asset::Quote,
                    buyer,
                    seller,
                    cash,
                    refs(buyer_exec),
                );
                stage.transfer(
                    seq,
                    t,
                    Cause::SpotTrade,
                    Asset::Base,
                    seller,
                    buyer,
                    i128::from(n.get()),
                    refs(seller_exec),
                );
            }
            InstrumentKind::Option { .. } => {
                stage.transfer(
                    seq,
                    t,
                    Cause::Premium,
                    Asset::Quote,
                    buyer,
                    seller,
                    cash,
                    refs(buyer_exec),
                );
            }
            InstrumentKind::Future | InstrumentKind::Perpetual => {}
        }

        // Positions and realisations, maker then taker.
        let mut realised = [0i128; 2];
        for (i, (id, side, exec, fee, leg)) in [
            (
                fill.maker,
                maker_side,
                fill.maker_exec,
                maker_fee,
                fill.maker_leg,
            ),
            (
                fill.taker,
                taker_side,
                fill.taker_exec,
                taker_fee,
                fill.taker_leg,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let key = (id, fill.instrument);
            let mut pos = stage.position(self, key);
            let r = apply_to_position(&mut pos, side, p, n, &inst.spec)?;
            pos.realised = add(pos.realised, r)?;
            pos.fees = add(pos.fees, fee)?;
            stage.positions.insert(key, pos);
            if kind != InstrumentKind::Spot && self.is_hedged(id) {
                let mut legs = stage.legs(self, key);
                legs.apply_fill(leg, side, p, n, fee, &inst.spec)?;
                stage.legs.insert(key, legs);
            }
            realised[i] = r;
            if matches!(kind, InstrumentKind::Future | InstrumentKind::Perpetual) {
                stage.signed_transfer(
                    seq,
                    t,
                    Cause::Realise,
                    Asset::Quote,
                    LedgerAccount::Ccp,
                    LedgerAccount::Participant(id),
                    r,
                    refs(exec),
                )?;
            }
        }

        // Fees, maker then taker.
        for (id, exec, fee) in [
            (fill.maker, fill.maker_exec, maker_fee),
            (fill.taker, fill.taker_exec, taker_fee),
        ] {
            let account = LedgerAccount::Participant(id);
            if fee > 0 {
                stage.transfer(
                    seq,
                    t,
                    Cause::Fee,
                    Asset::Quote,
                    account,
                    LedgerAccount::Fees,
                    fee,
                    refs(exec),
                );
            } else if fee < 0 {
                let rebate = fee
                    .checked_neg()
                    .ok_or(TypesError::Overflow { op: "rebate" })?;
                stage.transfer(
                    seq,
                    t,
                    Cause::Rebate,
                    Asset::Quote,
                    LedgerAccount::Fees,
                    account,
                    rebate,
                    refs(exec),
                );
            }
        }

        Ok(FillRecord {
            fill: fill.clone(),
            cash,
            maker_fee,
            taker_fee,
            maker_realised: realised[0],
            taker_realised: realised[1],
        })
    }

    /// Stages an ADL (ADR 0014 section 5): each line closes `lots` of the
    /// account's position toward flat at its gross `cash`; a future or perp
    /// realises that cash less the released basis, against the CCP.
    fn stage_adl(
        &self,
        seq: Seq,
        t: SimTime,
        closes: &[AdlClose],
        top_up: (AccountId, i128),
        stage: &mut Stage,
    ) -> Result<()> {
        let invalid = |reason| Err(LedgerError::InvalidInput { reason });
        for close in closes {
            let inst = self.instrument(close.instrument)?;
            let option = match inst.spec.spec().kind {
                InstrumentKind::Future | InstrumentKind::Perpetual => false,
                InstrumentKind::Option { .. } => true,
                InstrumentKind::Spot => return invalid("ADL of a spot instrument"),
            };
            if self.settled.contains_key(&close.instrument) {
                return invalid("ADL of a settled instrument");
            }
            for line in &close.lines {
                self.slot(LedgerAccount::Participant(line.account))?;
                let key = (line.account, close.instrument);
                let mut pos = stage.position(self, key);
                let q_abs = pos.q.unsigned_abs();
                if line.lots == 0 || line.lots > q_abs {
                    return invalid("an ADL close larger than the position");
                }
                if self.is_hedged(line.account) {
                    let mut legs = stage.legs(self, key);
                    legs.apply_adl(pos.q, line.lots, line.cash)?;
                    stage.legs.insert(key, legs);
                }
                let realised = apply_adl_to_position(&mut pos, line.lots, line.cash)?;
                stage.positions.insert(key, pos);
                // A future or perp pays the cash less the released basis;
                // an option pays the cash in full, as a premium (ECON 10.3).
                let paid = if option { line.cash } else { realised };
                stage.signed_transfer(
                    seq,
                    t,
                    Cause::Adl,
                    Asset::Quote,
                    LedgerAccount::Ccp,
                    LedgerAccount::Participant(line.account),
                    paid,
                    Refs::Adl {
                        instrument: close.instrument,
                        exec: line.exec,
                    },
                )?;
            }
        }
        let (account, amount) = top_up;
        if amount < 0 {
            return invalid("a negative ADL top-up");
        }
        let to = LedgerAccount::Participant(account);
        self.slot(to)?;
        stage.transfer(
            seq,
            t,
            Cause::Adl,
            Asset::Quote,
            LedgerAccount::Ccp,
            to,
            amount,
            Refs::Account(account),
        );
        Ok(())
    }

    /// Stages the settlement of `instrument` at `price` (ECON 9 steps 3 to
    /// 5): every open position, in account order.
    fn stage_settle(
        &self,
        seq: Seq,
        t: SimTime,
        instrument: InstrumentId,
        expiry: SimTime,
        price: Decimal,
        stage: &mut Stage,
    ) -> Result<SettlementRecord> {
        let invalid = |reason| Err(LedgerError::InvalidInput { reason });
        let inst = self
            .instruments
            .get(&instrument)
            .ok_or(LedgerError::UnknownInstrument(instrument))?;
        if self.settled.contains_key(&instrument) {
            return Err(LedgerError::InstrumentSettled(instrument));
        }
        let s = inst.spec.spec();
        if !s.kind.is_dated() {
            return invalid("only futures and options settle");
        }
        if s.dated.map(|d| d.expiry) != Some(expiry) {
            return invalid("the expiry is not the instrument's");
        }
        if t < expiry {
            return invalid("a settlement comes before its expiry");
        }
        if price <= Decimal::ZERO {
            return invalid("the settlement price is not positive");
        }
        if self
            .settle_prices
            .get(&(s.underlying, expiry))
            .is_some_and(|a_t| *a_t != price)
        {
            return invalid("another instrument of this expiry settled at another price");
        }
        let (cause, payoff) = match s.kind {
            InstrumentKind::Option { strike, right } => {
                let k = Decimal::from(strike);
                // Strictly in the money; the payoff is A_T - K for a call and
                // K - A_T for a put, kept as two exact terms.
                let itm = match right {
                    OptionRight::Call => price > k,
                    OptionRight::Put => price < k,
                };
                let payoff = itm.then_some(match right {
                    OptionRight::Call => (price, k),
                    OptionRight::Put => (k, price),
                });
                (Cause::Exercise, Some(payoff))
            }
            _ => (Cause::FuturesSettlement, None),
        };
        let (lot, m) = (Factor::Dec(s.lot), Factor::Dec(s.contract_size));
        // The value of `q` lots at `A_T`, rounded once: a future's at the
        // price, an option's exercise cash.
        let value_of = |q: i64| -> Result<i128> {
            let (long, short) = (Factor::Int(i128::from(q)), Factor::Int(-i128::from(q)));
            let exact = match payoff {
                None => Exact::product(&[long, lot, m, Factor::Dec(price)], "settle")?,
                Some(None) => return Ok(0),
                Some(Some((high, low))) => Exact::sum_of_products(
                    &[
                        &[long, lot, m, Factor::Dec(high)],
                        &[short, lot, m, Factor::Dec(low)],
                    ],
                    "exercise",
                )?,
            };
            Ok(round_flow(&exact, self.c_q)?.get())
        };
        let refs = Refs::Settlement { instrument, expiry };
        let mut rows = Vec::new();
        for (&(account, _), pos) in self.positions.iter().filter(|((_, i), _)| *i == instrument) {
            if pos.q == 0 {
                // A flat position has released its whole basis.
                if pos.basis != 0 {
                    return invalid("a flat position has a basis (a ledger bug)");
                }
                continue;
            }
            // The basis is released: a future pays its value less it, an
            // option its exercise cash.
            let value = value_of(pos.q)?;
            let realised = value
                .checked_sub(pos.basis)
                .ok_or(TypesError::Overflow { op: "settle" })?;
            let cash = if payoff.is_none() { realised } else { value };
            stage.signed_transfer(
                seq,
                t,
                cause,
                Asset::Quote,
                LedgerAccount::Ccp,
                LedgerAccount::Participant(account),
                cash,
                refs,
            )?;
            let mut closed = *pos;
            closed.realised = add(closed.realised, realised)?;
            closed.q = 0;
            closed.basis = 0;
            stage.positions.insert((account, instrument), closed);
            rows.push(SettlementRow {
                account,
                q: pos.q,
                basis: pos.basis,
                transfer: cash,
                realised,
            });
        }
        // The legs of the hedged accounts (ADR 0028), a matched pair's
        // included: the long one at its own value, the short one at the rest
        // of the net position's.
        for (key, held) in self.legs.iter().filter(|((_, i), _)| *i == instrument) {
            if held.is_flat() {
                continue;
            }
            let over = || TypesError::Overflow { op: "settle" };
            let net = value_of(held.long.q.checked_add(held.short.q).ok_or_else(over)?)?;
            let long = value_of(held.long.q)?;
            let short = net.checked_sub(long).ok_or_else(over)?;
            let mut legs = *held;
            for (side, value) in [(PositionSide::Long, long), (PositionSide::Short, short)] {
                let leg = legs.leg_mut(side);
                let realised = value.checked_sub(leg.basis).ok_or_else(over)?;
                if leg.q != 0 {
                    stage.settled_legs.push(LegSettlement {
                        account: key.0,
                        instrument,
                        leg: side,
                        q: leg.q,
                        basis: leg.basis,
                        transfer: if payoff.is_none() { realised } else { value },
                        realised,
                    });
                }
                leg.realised = add(leg.realised, realised)?;
                leg.q = 0;
                leg.basis = 0;
            }
            stage.legs.insert(*key, legs);
        }
        Ok(SettlementRecord {
            seq,
            t,
            instrument,
            expiry,
            price,
            rows,
        })
    }

    /// Writes a staged input: new balances as one exact sum per account and
    /// asset, then positions, the fill key and the settlement.
    fn commit(
        &mut self,
        stage: Stage,
        input: &LedgerInput,
        record: Option<&FillRecord>,
    ) -> Result<Vec<JournalEntry>> {
        // Every movement per (slot, asset), summed exactly with the old
        // balance and converted once.
        let mut movements: BTreeMap<(usize, usize), Vec<i128>> = BTreeMap::new();
        for e in &stage.entries {
            let a = asset_index(e.asset);
            movements.entry((self.slot(e.debit)?, a)).or_default().push(
                e.amount
                    .checked_neg()
                    .ok_or(TypesError::Overflow { op: "debit" })?,
            );
            movements
                .entry((self.slot(e.credit)?, a))
                .or_default()
                .push(e.amount);
        }
        let mut new_balances = Vec::with_capacity(movements.len());
        for ((slot, a), deltas) in &movements {
            let value = wide_sum(self.balances[*slot][*a], deltas, "balance")?;
            new_balances.push((*slot, *a, value));
        }
        // Nothing has been written yet; from here nothing fails.
        for (slot, a, value) in new_balances {
            self.balances[slot][a] = value;
        }
        for (key, pos) in stage.positions {
            self.positions.insert(key, pos);
        }
        self.legs.extend(stage.legs);
        if let (LedgerInput::Fill(fill), Some(_)) = (input, record) {
            if self
                .applied_now
                .values()
                .next()
                .is_some_and(|f| f.seq != fill.seq)
            {
                self.applied_now.clear();
            }
            self.applied_now.insert(fill.trade, fill.clone());
            self.applied_high = self.applied_high.max(Some(fill.trade));
        }
        if let Some(settlement) = stage.settlement {
            let underlying = self
                .instruments
                .get(&settlement.instrument)
                .map(|i| i.spec.spec().underlying);
            if let Some(underlying) = underlying {
                self.settle_prices
                    .insert((underlying, settlement.expiry), settlement.price);
            }
            self.settled.insert(settlement.instrument, settlement);
        }
        self.journal.extend_from_slice(&stage.entries);
        Ok(stage.entries)
    }
}

/// Rebuilds the balances from a journal: every account named in it, with
/// `[quote, base]` balances.
///
/// The entries of one input (consecutive entries with the same `seq`) are
/// applied together, as the ledger does: each balance becomes the exact
/// wide sum of its old value and the input's movements, converted once, so
/// a valid input whose movements pass the range of an `i128` one by one
/// replays as it was applied.
///
/// # Errors
///
/// [`LedgerError::Types`] if a balance after an input overflows.
pub fn replay_journal(entries: &[JournalEntry]) -> Result<BTreeMap<LedgerAccount, [i128; 2]>> {
    let mut out: BTreeMap<LedgerAccount, [i128; 2]> = BTreeMap::new();
    let mut start = 0;
    while start < entries.len() {
        let seq = entries[start].seq;
        let end = entries[start..]
            .iter()
            .position(|e| e.seq != seq)
            .map_or(entries.len(), |k| start + k);
        let mut movements: BTreeMap<(LedgerAccount, usize), Vec<i128>> = BTreeMap::new();
        for e in &entries[start..end] {
            let a = asset_index(e.asset);
            let debit = e.amount.checked_neg().ok_or(TypesError::Overflow {
                op: "replay_journal",
            })?;
            movements.entry((e.debit, a)).or_default().push(debit);
            movements.entry((e.credit, a)).or_default().push(e.amount);
        }
        let mut updates = Vec::with_capacity(movements.len());
        for ((account, a), deltas) in &movements {
            let old = out.get(account).map_or(0, |b| b[*a]);
            updates.push((*account, *a, wide_sum(old, deltas, "replay_journal")?));
        }
        for (account, a, value) in updates {
            out.entry(account).or_default()[a] = value;
        }
        start = end;
    }
    Ok(out)
}

/// `old + sum(deltas)` as one exact wide sum, converted once.
fn wide_sum(old: i128, deltas: &[i128], op: &'static str) -> Result<i128> {
    let mut terms: Vec<[Factor; 1]> = vec![[Factor::Int(old)]];
    terms.extend(deltas.iter().map(|d| [Factor::Int(*d)]));
    let refs: Vec<&[Factor]> = terms.iter().map(|t| t.as_slice()).collect();
    Ok(Exact::sum_of_products(&refs, op)?.round_to_units(0, Rounding::TowardZero, op)?)
}

fn asset_index(asset: Asset) -> usize {
    match asset {
        Asset::Quote => 0,
        Asset::Base => 1,
    }
}

fn add(a: i128, b: i128) -> Result<i128> {
    a.checked_add(b)
        .ok_or(LedgerError::Types(TypesError::Overflow { op: "counter" }))
}

/// Unrealised PnL of `pos` in an instrument of spec `s` at the published
/// mark `mark` (ECON 10.3): `round_half_even(Qc * M * mark / c_q) - basis`,
/// with `Qc = Q * lot`. The ledger's [`Ledger::upnl`], for an edge that
/// follows a position from the outputs (ADR 0024).
///
/// # Errors
///
/// Arithmetic errors.
pub fn upnl_of(
    pos: &Position,
    s: &xynthex_types::InstrumentSpec,
    mark: Decimal,
    c_q: CashQuantum,
) -> Result<CashQ> {
    let value = Exact::product(
        &[
            Factor::Int(i128::from(pos.q)),
            Factor::Dec(s.lot),
            Factor::Dec(s.contract_size),
            Factor::Dec(mark),
        ],
        "upnl",
    )?;
    let value = round_flow(&value, c_q)?;
    Ok(value.checked_sub(CashQ(pos.basis))?)
}

/// Applies an ADL close of `lots` toward flat at the gross `cash` to `pos`
/// (ADR 0014 section 5) and returns the realised amount, also added to its
/// counter: the cash less the released basis. The caller checks that
/// `lots` is positive and at most the position.
///
/// # Errors
///
/// [`LedgerError::InvalidInput`] for a close larger than the position, and
/// arithmetic errors.
pub fn apply_adl_to_position(pos: &mut Position, lots: u64, cash: i128) -> Result<i128> {
    let overflow = |op| LedgerError::Types(TypesError::Overflow { op });
    let q_abs = pos.q.unsigned_abs();
    if lots == 0 || lots > q_abs {
        return Err(LedgerError::InvalidInput {
            reason: "an ADL close larger than the position",
        });
    }
    let released = if lots == q_abs {
        pos.basis
    } else {
        Exact::product(
            &[Factor::Int(pos.basis), Factor::UInt(u128::from(lots))],
            "released",
        )?
        .round_quotient_to_units(u128::from(q_abs), 0, Rounding::HalfEven, "released")?
    };
    let realised = cash
        .checked_sub(released)
        .ok_or_else(|| overflow("realised"))?;
    pos.basis = pos
        .basis
        .checked_sub(released)
        .ok_or_else(|| overflow("basis"))?;
    let dir = if pos.q > 0 { -1 } else { 1 };
    pos.q = shift_q(pos.q, dir, lots)?;
    pos.realised = add(pos.realised, realised)?;
    Ok(realised)
}

/// Applies a fill of `n` lots at `p` ticks on `side` to `pos` and returns
/// the realised amount (ECON 10.3). The caller adds it to `pos.realised`,
/// with the fee to `pos.fees`, as the ledger does; public for an edge that
/// follows a position from the outputs (ADR 0024).
///
/// # Errors
///
/// Arithmetic errors.
pub fn apply_to_position(
    pos: &mut Position,
    side: Side,
    p: Ticks,
    n: Lots,
    spec: &ValidatedSpec,
) -> Result<i128> {
    let overflow = |op| LedgerError::Types(TypesError::Overflow { op });
    let dir: i64 = match side {
        Side::Buy => 1,
        Side::Sell => -1,
    };
    // Signed fill cash: a buy pays, a sell receives.
    let signed_cash = |lots: u64| -> Result<i128> {
        let c = spec.cash(p, Lots(lots))?.get();
        Ok(if dir > 0 { -c } else { c })
    };
    let n = n.get();
    let q_abs = pos.q.unsigned_abs();
    let reducing = pos.q != 0 && (pos.q > 0) != (dir > 0);
    if !reducing {
        // Open or extend: basis -= signed cash.
        pos.basis = pos
            .basis
            .checked_sub(signed_cash(n)?)
            .ok_or_else(|| overflow("basis"))?;
        pos.q = shift_q(pos.q, dir, n)?;
        return Ok(0);
    }
    let close = n.min(q_abs);
    let released = if close == q_abs {
        pos.basis
    } else {
        Exact::product(
            &[Factor::Int(pos.basis), Factor::UInt(u128::from(close))],
            "released",
        )?
        .round_quotient_to_units(u128::from(q_abs), 0, Rounding::HalfEven, "released")?
    };
    let realised = signed_cash(close)?
        .checked_sub(released)
        .ok_or_else(|| overflow("realised"))?;
    pos.basis = pos
        .basis
        .checked_sub(released)
        .ok_or_else(|| overflow("basis"))?;
    pos.q = shift_q(pos.q, dir, close)?;
    let open = n - close;
    if open > 0 {
        // The flip opens the rest on the other side, from a flat position.
        pos.basis = pos
            .basis
            .checked_sub(signed_cash(open)?)
            .ok_or_else(|| overflow("basis"))?;
        pos.q = shift_q(pos.q, dir, open)?;
    }
    Ok(realised)
}

/// `q + dir * lots` computed in `i128`, so a delta that does not fit an
/// `i64` on its own (closing `i64::MIN` buys `2^63` lots) is fine when the
/// resulting position does.
fn shift_q(q: i64, dir: i64, lots: u64) -> Result<i64> {
    let delta = i128::from(dir) * i128::from(lots);
    i64::try_from(i128::from(q) + delta)
        .map_err(|_| LedgerError::Types(TypesError::Overflow { op: "position" }))
}

/// The staged effects of one input.
#[derive(Debug, Default)]
struct Stage {
    entries: Vec<JournalEntry>,
    positions: BTreeMap<(AccountId, InstrumentId), Position>,
    legs: BTreeMap<(AccountId, InstrumentId), Legs>,
    settlement: Option<SettlementRecord>,
    settled_legs: Vec<LegSettlement>,
}

impl Stage {
    /// The position as staged so far, or as in the ledger.
    fn position(&self, ledger: &Ledger, key: (AccountId, InstrumentId)) -> Position {
        self.positions
            .get(&key)
            .copied()
            .unwrap_or_else(|| ledger.position(key.0, key.1))
    }

    /// The legs as staged so far, or as in the ledger.
    fn legs(&self, ledger: &Ledger, key: (AccountId, InstrumentId)) -> Legs {
        self.legs
            .get(&key)
            .copied()
            .unwrap_or_else(|| ledger.legs(key.0, key.1))
    }

    /// `amount` (non-negative) from `debit` to `credit`; zero is not booked.
    #[allow(clippy::too_many_arguments)]
    fn transfer(
        &mut self,
        seq: Seq,
        t: SimTime,
        cause: Cause,
        asset: Asset,
        debit: LedgerAccount,
        credit: LedgerAccount,
        amount: i128,
        refs: Refs,
    ) {
        if amount != 0 {
            self.entries.push(JournalEntry {
                seq,
                t,
                cause,
                asset,
                debit,
                credit,
                amount,
                refs,
            });
        }
    }

    /// A signed amount from `from` to `to`: negative moves the other way.
    #[allow(clippy::too_many_arguments)]
    fn signed_transfer(
        &mut self,
        seq: Seq,
        t: SimTime,
        cause: Cause,
        asset: Asset,
        from: LedgerAccount,
        to: LedgerAccount,
        amount: i128,
        refs: Refs,
    ) -> Result<()> {
        if amount >= 0 {
            self.transfer(seq, t, cause, asset, from, to, amount, refs);
        } else {
            let a = amount
                .checked_neg()
                .ok_or(TypesError::Overflow { op: "transfer" })?;
            self.transfer(seq, t, cause, asset, to, from, a, refs);
        }
        Ok(())
    }
}
