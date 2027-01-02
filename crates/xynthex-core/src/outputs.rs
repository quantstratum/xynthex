//! Core outputs of the order flow (CORE 8.3).
//!
//! The outputs of one order input come in this order:
//!
//! 1. [`CoreOutput::Accepted`] or [`CoreOutput::Rejected`];
//! 2. the fills, in match order, each match as a maker leg then a taker leg
//!    ([`CoreOutput::Fill`]), each leg with its own [`ExecId`];
//! 3. the trades ([`CoreOutput::Trade`]);
//! 4. the order's terminal state, if it does not rest ([`CoreOutput::Done`]);
//! 5. ledger postings ([`CoreOutput::Posting`], added by
//!    [`LedgeredExchange`](crate::posting::LedgeredExchange));
//! 6. L2 deltas ([`CoreOutput::Level`]): every touched price, bids then asks,
//!    each side by ascending price, with the quantity left (0 for a level
//!    that emptied).
//!
//! Self-trade prevention can cancel resting orders of the taker's account:
//! their [`CoreOutput::Done`] come after the fills and the filled makers,
//! in `OrderId` order, and before the taker's own terminal state.
//!
//! A replace produces [`CoreOutput::Replaced`] then, if it moved the order
//! through the book, the outputs of the re-added order from step 2, or
//! [`CoreOutput::ReplaceRejected`] (with a `Done` if the order was already
//! cancelled). A cancel produces [`CoreOutput::Done`] or
//! [`CoreOutput::CancelRejected`], then its L2 delta. A [`CoreOutput::Fatal`] ends the outputs of an input:
//! everything before it happened, nothing after it is emitted.

use crate::ledger::JournalEntry;
use crate::orders::{Owner, Side};
use xynthex_types::{AccountId, ClOrdId, ExecId, InstrumentId, Lots, OrderId, Ticks, TradeId};

/// Why a new order was rejected. A rejected order changes nothing: no book
/// call happened, or the book call failed before any fill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RejectReason {
    /// No such instrument.
    UnknownInstrument,
    /// The instrument is not `Active`.
    NotActive,
    /// The owner already used this `ClOrdId` in the run.
    DuplicateClOrdId,
    /// Quantity outside `[min_qty, max_qty]`.
    QuantityOutOfRange,
    /// A limit price of 0 ticks.
    ZeroPrice,
    /// Admission refused it (rate limits, collateral: XM2-11).
    Admission(AdmissionReject),
    /// A market order found no opposite price to collar from.
    NoOppositePrice,
    /// The collar limit does not fit in ticks.
    CollarOverflow,
    /// The `OrderId` counter is exhausted.
    OrderIdExhausted,
    /// The book refused the order before any fill (for example a FOK that
    /// cannot fill, or an IOC with nothing to match), with the book's typed
    /// reject code.
    Book(orderbook_rs::RejectReason),
    /// An option leaf refused the order before any fill for a reason of its
    /// own (not the engine's).
    Leaf(LeafRefusal),
    /// The sending session is not open (XM4-07b; gateway.md 5.4).
    SessionNotOpen,
    /// The order's account is not the sending session's account.
    SessionAccountMismatch,
    /// A post-only order would take liquidity: its limit reaches the best
    /// opposite price (issue #20). Nothing traded.
    PostOnlyWouldCross,
    /// A reduce-only order would not only reduce the account's position
    /// (issue #21): the position is flat or on the order's side, or the
    /// order's quantity with the open quantity of the account's other
    /// reduce-only orders on its side exceeds the position's size.
    ReduceOnlyWouldIncrease,
    /// The order is beyond the instrument's price band around its mark
    /// (ADR 0027): a resting order priced beyond it, or a market order, an
    /// IOC or a FOK that cannot trade inside it. Nothing traded.
    PriceBand,
    /// The order names a leg on a one way account or on spot, or names none
    /// on a derivative of a hedged account (ADR 0028).
    PositionSide,
    /// The display quantity of an iceberg order (ADR 0031): 0, under the
    /// instrument's minimum, over the order's quantity, under a hundredth
    /// of it ([`crate::orders::MAX_TRANCHES`]), or on an order that does
    /// not rest (a market order, an IOC or a FOK).
    DisplayQuantity,
}

/// Why an option leaf refused an order before the engine saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafRefusal {
    /// The leaf is not `Active`.
    NotActive,
    /// The price is outside the leaf's price band.
    PriceBand,
    /// Another leaf error.
    Other,
}

/// Why a replace was rejected. Nothing changes, except for
/// [`ReplaceReject::Book`]: the order was already cancelled to move it, so
/// it ends with `Done(Cancelled(ReplaceRejected))`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceReject {
    /// No live order with that id.
    UnknownOrder,
    /// The order belongs to another owner.
    NotOwner,
    /// The instrument is not `Active`.
    NotActive,
    /// A new open quantity of 0: cancel the order instead.
    ZeroQuantity,
    /// New open quantity outside `[min_qty, max_qty]`.
    QuantityOutOfRange,
    /// A price of 0 ticks.
    ZeroPrice,
    /// Admission refused the new shape (XM2-11).
    Admission(AdmissionReject),
    /// The book refused the re-added order before any fill.
    Book(RejectReason),
    /// The sending session is not open (XM4-07b).
    SessionNotOpen,
    /// A post-only order's new price would take liquidity (issue #20); the
    /// order stays as it was.
    PostOnlyWouldCross,
    /// A reduce-only order's new quantity, with the open quantity of the
    /// account's other reduce-only orders on its side, exceeds the
    /// position's size (issue #21); the order stays as it was.
    ReduceOnlyWouldIncrease,
    /// The new price is beyond the instrument's price band around its mark
    /// (ADR 0027); the order stays as it was.
    PriceBand,
    /// The new quantity of an iceberg order is over
    /// [`crate::orders::MAX_TRANCHES`] of its display quantity (ADR 0031);
    /// the order stays as it was.
    DisplayQuantity,
}

/// A typed admission refusal (XM2-11 fills it in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionReject {
    /// A rate limit.
    RateLimited,
    /// Not enough collateral.
    InsufficientCollateral,
    /// The account is in `ReduceOnly` or `Default` (ECON 11.1) and the
    /// order is not risk reducing (XM6-20).
    ReduceOnly,
    /// Another reason, named.
    Other(&'static str),
}

/// Why a cancel was rejected. Nothing changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReject {
    /// No live order with that id.
    UnknownOrder,
    /// The order belongs to another owner (for a session's cancel by
    /// `OrderId`: another account, or an owner that is not a session).
    NotOwner,
    /// The sending session is not open (XM4-07b).
    SessionNotOpen,
    /// A mass cancel's instrument is not listed (QA N27): refused as a
    /// new order on it is, never applied as a cancel of nothing.
    UnknownInstrument,
}

/// The answer to a mass cancel (issue #22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MassCancelReport {
    /// The command, as sent.
    pub command: crate::orders::MassCancel,
    /// Orders cancelled (each with its own `Done` before this).
    pub orders: u32,
    /// Triggers cancelled (each with its own trigger `Cancelled`).
    pub triggers: u32,
}

/// Why an order ended cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelReason {
    /// Its owner cancelled it.
    Requested,
    /// The unfilled remainder of an IOC (and of a collared market order).
    IocRemainder,
    /// The book aborted the sweep after some fills.
    EngineAbort,
    /// The book refused the residual after some fills.
    ResidualRefused,
    /// Self-trade prevention cancelled the order: a taker after other fills,
    /// or a resting order of the taker's account.
    SelfTradePrevention,
    /// A core-initiated cancel of every order of an instrument (halt,
    /// expiry). A session's close uses [`CancelReason::SessionClose`].
    MassCancel,
    /// A resting order of an account due for liquidation (sub-step 2.9,
    /// phase 1).
    Liquidation,
    /// A resting order of an ADL counterparty on the instrument closed
    /// (ADR 0014 section 5), cancelled before the close.
    AutoDeleverage,
    /// A replace cancelled the order to move it, then the book refused the
    /// re-added order before any fill.
    ReplaceRejected,
    /// Cancelled by the close of its session with cancel on disconnect
    /// (XM4-07a; gateway.md 5.5).
    SessionClose,
    /// A resting reduce-only order the account's position no longer
    /// covers (issue #21): the position shrank, closed or flipped. Under
    /// `xynthex-m2/3` also a resting order that is not risk-reducing of an
    /// account whose collateral view is not `Healthy` (QA N25, sub-step
    /// 2.8): the account may only reduce risk. Under `xynthex-m2/4` also a
    /// resting order whose loss against the mark its account can no longer
    /// pay (QA N32, sub-step 2.8).
    ReduceOnly,
    /// The unfilled remainder of a market order, an IOC or a FOK that the
    /// price band clipped (ADR 0027): it traded what the band allows.
    PriceBand,
}

/// The terminal state of an order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    /// Fully filled.
    Filled,
    /// Cancelled, with the reason.
    Cancelled(CancelReason),
}

/// Maker or taker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liquidity {
    /// The resting order.
    Maker,
    /// The incoming order.
    Taker,
}

/// One leg of a match.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Fill {
    /// This leg's execution id: the input and this output's index.
    pub exec: ExecId,
    /// The match.
    pub trade: TradeId,
    /// The order.
    pub order: OrderId,
    /// Its account.
    pub account: AccountId,
    /// Its instrument.
    pub instrument: InstrumentId,
    /// Its side.
    pub side: Side,
    /// Maker or taker.
    pub liquidity: Liquidity,
    /// Match price in ticks.
    pub price: Ticks,
    /// Match quantity in lots.
    pub qty: Lots,
    /// The order's open quantity after this fill.
    pub leaves: Lots,
    /// This side's fee in cash quanta, as the ledger charged it (ECON
    /// 10.4): truncated toward zero, negative for a rebate, 0 on a venue
    /// with no ledger. Derived from the ledger fill, so it is left out of
    /// the stable output encoding and never moves an output hash.
    pub fee: i128,
    /// The leg the order names (ADR 0028), `None` for a one way account and
    /// for the core's own orders. Derived from the order's flags, so it is
    /// left out of the stable output encoding, as the fee is.
    pub leg: Option<crate::ledger::PositionSide>,
}

/// The fields of the derived `Debug` before XM8-14, without `fee`, and
/// `leg` only when set: run
/// goldens hash outputs' `Debug` text, and the fee, derived from the
/// ledger, must not change them (as `stable.rs` leaves it out).
///
/// `PartialEq` still compares `fee`, so two fills that differ only in it
/// are unequal yet print alike: a test that pins a fee compares `fee`
/// itself (`a_fills_debug_is_the_derived_one_without_the_fee`).
impl core::fmt::Debug for Fill {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut d = f.debug_struct("Fill");
        d.field("exec", &self.exec)
            .field("trade", &self.trade)
            .field("order", &self.order)
            .field("account", &self.account)
            .field("instrument", &self.instrument)
            .field("side", &self.side)
            .field("liquidity", &self.liquidity)
            .field("price", &self.price)
            .field("qty", &self.qty)
            .field("leaves", &self.leaves);
        if let Some(leg) = &self.leg {
            d.field("leg", leg);
        }
        d.finish()
    }
}

/// One match, as public trade data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trade {
    /// Its id.
    pub id: TradeId,
    /// Instrument.
    pub instrument: InstrumentId,
    /// Price in ticks.
    pub price: Ticks,
    /// Quantity in lots.
    pub qty: Lots,
    /// The taker's side.
    pub taker_side: Side,
    /// The resting order.
    pub maker: OrderId,
    /// The incoming order.
    pub taker: OrderId,
}

/// The quantity resting at one price after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelDelta {
    /// Instrument.
    pub instrument: InstrumentId,
    /// Bid (`Buy`) or ask (`Sell`).
    pub side: Side,
    /// Price in ticks.
    pub price: Ticks,
    /// Quantity resting there now, 0 if the level emptied.
    pub qty: Lots,
}

/// Why the core stopped: an invariant broke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FatalReason {
    /// The ledger refused a committed trade.
    LedgerRefused(TradeId),
    /// One book call produced more than one `TradeResult`, or a result
    /// that the call did not return.
    TradeResultCount {
        /// Results the listener saw.
        seen: u64,
    },
    /// The book reported an error after fills that has no cancel reason,
    /// with its typed reject code.
    UnmappedErrorAfterFills(orderbook_rs::RejectReason),
    /// A book id that the core did not issue.
    ForeignBookId,
    /// The book and the order table disagree.
    TableMismatch(OrderId),
    /// A counter (trade id, output index) or a quantity overflowed after
    /// trades were committed.
    Exhausted(&'static str),
    /// A book query failed, with the book's typed reject code.
    BookQuery(orderbook_rs::RejectReason),
    /// An option leaf's captured `TradeResult` does not match the call: a
    /// result the call did not return, a different `engine_seq`, or one of
    /// another taker.
    CaptureMismatch(OrderId),
    /// An option leaf reported an error of its own after fills.
    UnmappedLeafErrorAfterFills(LeafRefusal),
    /// The book reported an order id the core issued as already in use
    /// (CORE 8.3.2: the core reuses an id only after the book dropped it).
    DuplicateOrderId(OrderId),
    /// A book operation reached an instrument whose book was released at
    /// its expiry (ECON 3.10); the slot status rejects orders first, so
    /// this is a broken invariant.
    Released(InstrumentId),
}

/// One core output.
#[derive(Clone, PartialEq, Eq)]
pub enum CoreOutput {
    /// A ledger movement of a committed trade.
    Posting(JournalEntry),
    /// A new order was accepted.
    Accepted {
        /// The id it got.
        order: OrderId,
        /// Sender.
        owner: Owner,
        /// Client order id.
        cl_ord_id: ClOrdId,
        /// Instrument.
        instrument: InstrumentId,
        /// The limit submitted to the book (the collar limit for a market
        /// order).
        limit: Ticks,
        /// Its side. This and the two after it are the order's own, for the
        /// book by orders (ADR 0032): left out of the stable output encoding
        /// and of `Debug`, as a fill's fee is.
        side: crate::orders::Side,
        /// Its quantity.
        qty: Lots,
        /// The lots it shows at a time, for an iceberg order (ADR 0031).
        display: Option<Lots>,
    },
    /// A new order was rejected.
    Rejected {
        /// Sender.
        owner: Owner,
        /// Client order id.
        cl_ord_id: ClOrdId,
        /// Why.
        reason: RejectReason,
    },
    /// A replace was applied: the order now rests (or traded) at `price`
    /// with open quantity `qty` before any fill of this input.
    Replaced {
        /// The order.
        order: OrderId,
        /// Sender.
        owner: Owner,
        /// The new limit.
        price: Ticks,
        /// The new open quantity.
        qty: Lots,
    },
    /// A replace was rejected.
    ReplaceRejected {
        /// Sender.
        owner: Owner,
        /// The order named.
        order: OrderId,
        /// Why.
        reason: ReplaceReject,
    },
    /// A cancel was rejected.
    CancelRejected {
        /// Sender.
        owner: Owner,
        /// The order named.
        order: OrderId,
        /// Why.
        reason: CancelReject,
    },
    /// A fill leg.
    Fill(Fill),
    /// A trade.
    Trade(Trade),
    /// An order reached a terminal state and left the table.
    Done {
        /// The order.
        order: OrderId,
        /// How it ended.
        terminal: Terminal,
    },
    /// An L2 change.
    Level(LevelDelta),
    /// One side of an auto-deleveraging close, addressed to its account
    /// (ADR 0014 section 5): not a book trade. Its postings follow.
    AdlClose(AdlFill),
    /// A mass cancel was applied (issue #22), after its own cancels.
    MassCancelled(MassCancelReport),
    /// A mass cancel was rejected (issue #22): nothing was cancelled.
    MassCancelRejected {
        /// The command, as sent.
        command: crate::orders::MassCancel,
        /// Why.
        reason: CancelReject,
    },
    /// A broken invariant: the run stops.
    Fatal(FatalReason),
}

/// One side of an ADL close: what the account's agent reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdlFill {
    /// Its execution id.
    pub exec: ExecId,
    /// The account.
    pub account: AccountId,
    /// The future or perp.
    pub instrument: InstrumentId,
    /// Lots closed, toward flat.
    pub lots: Lots,
    /// The position after the close, in lots.
    pub position: i64,
    /// The gross cash of the close to the account, in quanta.
    pub cash: i128,
    /// True if closed at the mark: against a bankrupt counterparty, or when
    /// the fund pays the whole shortfall (`liq.bankrupt_wait`).
    pub at_mark: bool,
}

/// The derived `Debug` without the `side`, `qty` and `display` of
/// `Accepted`: run goldens hash this text (see [`Fill`]).
impl core::fmt::Debug for CoreOutput {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut one =
            |name: &str, inner: &dyn core::fmt::Debug| f.debug_tuple(name).field(inner).finish();
        match self {
            Self::Posting(x) => one("Posting", x),
            Self::Fill(x) => one("Fill", x),
            Self::Trade(x) => one("Trade", x),
            Self::Level(x) => one("Level", x),
            Self::AdlClose(x) => one("AdlClose", x),
            Self::MassCancelled(x) => one("MassCancelled", x),
            Self::Fatal(x) => one("Fatal", x),
            Self::Accepted {
                order,
                owner,
                cl_ord_id,
                instrument,
                limit,
                ..
            } => f
                .debug_struct("Accepted")
                .field("order", order)
                .field("owner", owner)
                .field("cl_ord_id", cl_ord_id)
                .field("instrument", instrument)
                .field("limit", limit)
                .finish(),
            Self::Rejected {
                owner,
                cl_ord_id,
                reason,
            } => f
                .debug_struct("Rejected")
                .field("owner", owner)
                .field("cl_ord_id", cl_ord_id)
                .field("reason", reason)
                .finish(),
            Self::Replaced {
                order,
                owner,
                price,
                qty,
            } => f
                .debug_struct("Replaced")
                .field("order", order)
                .field("owner", owner)
                .field("price", price)
                .field("qty", qty)
                .finish(),
            Self::ReplaceRejected {
                owner,
                order,
                reason,
            } => f
                .debug_struct("ReplaceRejected")
                .field("owner", owner)
                .field("order", order)
                .field("reason", reason)
                .finish(),
            Self::CancelRejected {
                owner,
                order,
                reason,
            } => f
                .debug_struct("CancelRejected")
                .field("owner", owner)
                .field("order", order)
                .field("reason", reason)
                .finish(),
            Self::Done { order, terminal } => f
                .debug_struct("Done")
                .field("order", order)
                .field("terminal", terminal)
                .finish(),
            Self::MassCancelRejected { command, reason } => f
                .debug_struct("MassCancelRejected")
                .field("command", command)
                .field("reason", reason)
                .finish(),
        }
    }
}

impl CoreOutput {
    /// True for [`CoreOutput::Fatal`].
    #[must_use]
    pub const fn is_fatal(&self) -> bool {
        matches!(self, Self::Fatal(_))
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;
    use crate::orders::Side;
    use xynthex_types::{AccountId, ExecId, InstrumentId, Lots, OrderId, Seq, Ticks, TradeId};

    /// XM8-14: `Fill`'s `Debug` is the derived one of the ten fields
    /// before the fee, in declaration order, pinned as text; the fee never
    /// shows, so the goldens that hash it stay unchanged.
    #[test]
    fn a_fills_debug_is_the_derived_one_without_the_fee() {
        let fill = |fee| Fill {
            exec: ExecId {
                seq: Seq(7),
                index: 1,
            },
            trade: TradeId(3),
            order: OrderId(9),
            account: AccountId(2),
            instrument: InstrumentId(4),
            side: Side::Sell,
            liquidity: Liquidity::Taker,
            price: Ticks(1_005),
            qty: Lots(6),
            leaves: Lots(0),
            fee,
            leg: None,
        };
        let a = fill(5_042);
        let b = fill(-100);
        assert_eq!(
            format!("{a:?}"),
            format!(
                "Fill {{ exec: {:?}, trade: {:?}, order: {:?}, account: {:?}, instrument: {:?}, side: {:?}, liquidity: {:?}, price: {:?}, qty: {:?}, leaves: {:?} }}",
                a.exec,
                a.trade,
                a.order,
                a.account,
                a.instrument,
                a.side,
                a.liquidity,
                a.price,
                a.qty,
                a.leaves
            )
        );
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "the fee never shows");
        assert_eq!(format!("{a:#?}"), format!("{b:#?}"));
        // Equality still sees the fee: compare it explicitly.
        assert_ne!(a, b);
        assert_eq!((a.fee, b.fee), (5_042, -100));
    }
}
