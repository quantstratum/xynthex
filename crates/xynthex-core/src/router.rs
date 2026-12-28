//! The router (CORE 8.1): one dense slot per `InstrumentId`.
//!
//! A slot holds a [`Book`]: a [`LinearBook`] on orderbook-rs for spot,
//! futures and perpetuals, or an [`OptionLeaf`] of the run's OCOB hierarchy
//! for an option. Every book reads the shared [`SimBookClock`] and gets a
//! run-derived trade namespace, `UUIDv5(run, symbol)` (CORE 7.1). The order
//! flow sees both through the same calls ([`Book`]), so admission, outputs,
//! L2 deltas and self-trade prevention are the same on both.
//!
//! Books use ticks as prices and lots as quantities, so the book has no
//! tick or lot of its own: the grid is the type. Fees belong to the ledger
//! (ECON), so books have no fee schedule. Every order carries a non-zero
//! `user_id` derived from its account, which self-trade prevention keys on;
//! the mode of each instrument comes from its listing.
//!
//! Each call is checked against what the book reported to its trade
//! listener (CORE 8.3.1), always, not only in debug builds: a linear book's
//! own listener counts the `TradeResult`s of the call and keeps the
//! `engine_seq` of the last one, and a leaf's armed trade capture holds the
//! one it saw. A result the call did not return, a second one or another
//! `engine_seq` is `Fatal`.
//!
//! # The OCOB hierarchy
//!
//! The router owns one `UnderlyingOrderBookManager`, configured before its
//! first node exists, because every node keeps the configuration it was
//! built with: the book clock, the run as trade-ID root namespace, state
//! tracking off (the tracker is a second order store the core does not
//! read), no fee schedule and no price band, and the STP mode of the
//! options. A leaf is reached by its spec, never by symbol lookup:
//! underlying, then `ExpirationDate::DateTime` of the expiry (never `Days`,
//! which is relative to the wall clock), then the strike, then the right.
//! Its symbol must equal the spec's canonical symbol, which pins the strike
//! units (integer quote currency) and the date.
//!
//! The core calls only these OCOB items: the manager's constructor and
//! setters (`set_clock`, `set_trade_id_namespace`, `set_state_tracking`,
//! `set_stp_mode`), `get_or_create`, `get_or_create_expiration`,
//! `get_or_create_strike`, `call_arc`/`put_arc`, and on a leaf `symbol`,
//! `stp_mode`, `fee_schedule`, `arm_trade_capture`, `clear_trade_capture`,
//! `take_trade_result`, `add_limit_order_with_tif_and_user_full`,
//! `cancel_order`, `best_bid` and `best_ask`. Through the leaf's inner
//! book, which never leaves this module, it reads `get_order`,
//! `visible_quantity_at_price`, `hidden_quantity_at_price`, `clock` and
//! `order_state_tracker`, and makes two writes: the size-down
//! `update_order(UpdateQuantity)` of a replace and the
//! `add_order_with_committed` of an iceberg order (ADR 0031).
//! Pricing, Greeks, expiry lifecycle, index feeds, symbol lookups and the
//! NATS and sequencer features are never used.
//!
//! Engine ids (trade UUIDs, `engine_seq`) never leave the router: they are
//! not in any output and not in any hash.

use crate::clock::SimBookClock;
use crate::orders::{Side, Tif};
use crate::outputs::{CancelReason, FatalReason, LeafRefusal, RejectReason};
use chrono::{DateTime, Utc};
use expiration_date::ExpirationDate;
use option_chain_orderbook::{OptionOrderBook, UnderlyingOrderBookManager};
use orderbook_rs::{
    Clock, InMemoryJournal, Journal, OrderBook, OrderBookError, OrderBookSnapshot, STPMode,
    SequencerCommand, SequencerEvent, SequencerResult, TradeListener, TradeResult,
};
use pricelevel::{Hash32, Id, OrderType, OrderUpdate, Price, Quantity, TimeInForce, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;
use xynthex_types::Decimal;
use xynthex_types::{
    AccountId, InstrumentId, InstrumentKind, Lots, OptionRight, OrderId, SimTime, Ticks,
    ValidatedSpec,
};

/// Trading status of an instrument (the full lifecycle is XM2-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstrumentStatus {
    /// Orders are accepted.
    Active,
    /// New orders are rejected; cancels are still accepted.
    Halted,
    /// Expiry `T` reached: trading has stopped and settlement runs
    /// (ECON 9 step 1).
    Settling,
    /// Settled and closed (ECON 9 step 5).
    Expired,
}

/// The trade namespace of a book: UUIDv5(`run`, symbol) (CORE 7.1). It
/// replaces orderbook-rs's default namespace, which mixes wall clock and
/// pid. Engine trade ids stay out of outputs and hashes either way.
#[must_use]
pub fn trade_namespace(run: Uuid, symbol: &str) -> Uuid {
    Uuid::new_v5(&run, symbol.as_bytes())
}

/// The book `user_id` of an account: the account id in little endian in the
/// first four bytes and a 1 in the last byte, so it is never zero (a zero
/// `user_id` bypasses self-trade prevention upstream).
#[must_use]
pub fn user_id(account: AccountId) -> Hash32 {
    let mut bytes = [0_u8; 32];
    bytes[..4].copy_from_slice(&account.get().to_le_bytes());
    bytes[31] = 1;
    Hash32(bytes)
}

/// The book side of a core side.
#[must_use]
pub const fn book_side(side: Side) -> pricelevel::Side {
    match side {
        Side::Buy => pricelevel::Side::Buy,
        Side::Sell => pricelevel::Side::Sell,
    }
}

/// The core side of a book side.
#[must_use]
pub const fn core_side(side: pricelevel::Side) -> Side {
    match side {
        pricelevel::Side::Buy => Side::Buy,
        pricelevel::Side::Sell => Side::Sell,
    }
}

/// Every book command and its result, for the differential book test
/// (CORE 9 item 8). Off in a normal run. It is read only: callers get the
/// events, or a fresh journal built from them, never the recording one.
#[derive(Debug, Default)]
pub struct BookJournal {
    events: Vec<SequencerEvent<()>>,
}

impl BookJournal {
    fn new() -> Self {
        Self::default()
    }

    /// The recorded events, in call order.
    #[must_use]
    pub fn events(&self) -> &[SequencerEvent<()>] {
        &self.events
    }

    /// A new in-memory journal with a copy of the events, to replay.
    ///
    /// # Errors
    ///
    /// The journal's append error.
    pub fn to_journal(&self) -> Result<InMemoryJournal<()>, orderbook_rs::JournalError> {
        let journal = InMemoryJournal::new();
        for event in &self.events {
            journal.append(event)?;
        }
        Ok(journal)
    }

    fn record(
        &mut self,
        timestamp_ms: u64,
        command: SequencerCommand<()>,
        result: SequencerResult,
    ) {
        let sequence_num = u64::try_from(self.events.len()).unwrap_or(u64::MAX);
        self.events.push(SequencerEvent {
            sequence_num,
            timestamp_ns: timestamp_ms.saturating_mul(1_000_000),
            command,
            result,
        });
    }
}

/// What a book call returned, after its listener check.
pub(crate) enum Submitted {
    /// The order was taken: the trades of the call, if it traded.
    Taken(Option<TradeResult>),
    /// The book refused the order, after `committed` trades if any.
    Refused {
        /// Trades committed before the refusal.
        committed: Option<TradeResult>,
        /// Why.
        error: BookFailure,
    },
}

/// A book error: the engine's, or an option leaf's own.
pub(crate) enum BookFailure {
    /// From orderbook-rs, directly or wrapped by a leaf.
    Engine(OrderBookError),
    /// From an option leaf, before the engine.
    Leaf(option_chain_orderbook::Error),
}

impl BookFailure {
    fn engine(&self) -> Option<&OrderBookError> {
        match self {
            Self::Engine(error)
            | Self::Leaf(option_chain_orderbook::Error::OrderBookEngine(error)) => Some(error),
            Self::Leaf(_) => None,
        }
    }

    /// The leaf refusal of a leaf error. `Error` is `#[non_exhaustive]`, so
    /// a variant added upstream is [`LeafRefusal::Other`].
    fn leaf_refusal(&self) -> LeafRefusal {
        use option_chain_orderbook::Error as E;
        match self {
            Self::Leaf(E::InstrumentNotActive { .. }) => LeafRefusal::NotActive,
            Self::Leaf(E::ValidationError { .. }) => LeafRefusal::PriceBand,
            Self::Engine(_) | Self::Leaf(_) => LeafRefusal::Other,
        }
    }

    /// The reject reason of a refusal before any fill. A duplicate order id
    /// is `Fatal`: the core issues every id and reuses one only after the
    /// book dropped it (CORE 8.3.2).
    pub(crate) fn reject_reason(&self, order: OrderId) -> Result<RejectReason, FatalReason> {
        match self.engine() {
            Some(OrderBookError::DuplicateOrderId { .. }) => {
                Err(FatalReason::DuplicateOrderId(order))
            }
            Some(error) => Ok(RejectReason::Book(orderbook_rs::RejectReason::from(error))),
            None => Ok(RejectReason::Leaf(self.leaf_refusal())),
        }
    }

    /// The cancel reason of a refusal after trades, or the `Fatal` it is.
    pub(crate) fn cancel_reason(&self) -> Result<CancelReason, FatalReason> {
        match self.engine() {
            Some(error) => engine_cancel_reason(error).ok_or_else(|| {
                FatalReason::UnmappedErrorAfterFills(orderbook_rs::RejectReason::from(error))
            }),
            None => Err(FatalReason::UnmappedLeafErrorAfterFills(
                self.leaf_refusal(),
            )),
        }
    }
}

/// The cancel reason of an engine error that a book call returned after
/// trades, or `None` if it has none (the core then stops with `Fatal`).
///
/// Every known variant is listed. `OrderBookError` is `#[non_exhaustive]`,
/// so a wildcard is required for variants added upstream; it maps to `None`
/// too, never to a generic cancel.
pub(crate) fn engine_cancel_reason(error: &OrderBookError) -> Option<CancelReason> {
    use OrderBookError as E;
    match error {
        E::InsufficientLiquidity { .. } => Some(CancelReason::IocRemainder),
        E::MatchAborted { .. } => Some(CancelReason::EngineAbort),
        E::RiskRejectedAfterTrades { .. } => Some(CancelReason::ResidualRefused),
        E::SelfTradePrevented { .. } => Some(CancelReason::SelfTradePrevention),
        E::PriceLevelError { .. }
        | E::OrderNotFound { .. }
        | E::InvalidPriceLevel { .. }
        | E::PriceCrossing { .. }
        | E::InsufficientLiquidityNotional { .. }
        | E::InvalidOperation { .. }
        | E::KillSwitchActive
        | E::SerializationError { .. }
        | E::DeserializationError { .. }
        | E::ChecksumMismatch { .. }
        | E::InvalidTickSize { .. }
        | E::InvalidLotSize { .. }
        | E::OrderSizeOutOfRange { .. }
        | E::DuplicateOrderId { .. }
        | E::QuantityOverflow { .. }
        | E::MissingUserId { .. }
        | E::RiskMaxOpenOrders { .. }
        | E::RiskMaxNotional { .. }
        | E::ZeroVisibleTranche { .. }
        | E::ReserveResidualWouldBeDiscarded { .. }
        | E::RiskPriceBand { .. }
        | E::OrderRemovedWithLevelFault { .. }
        | E::ModifyRolledBack { .. }
        | E::ModifyOrderLost { .. }
        | E::OrderChangedDuringModify { .. }
        | E::FeeOverflow { .. }
        | E::NotionalOverflow { .. }
        | E::ArithmeticOverflow { .. }
        | E::AllocationFailed { .. }
        | E::EngineSeqExhausted { .. }
        | E::SnapshotCrossed { .. }
        | E::StopOrdersUnsupported { .. }
        | E::StopWouldTrigger { .. }
        | E::InvalidStopTerms { .. }
        | E::InvalidStopProtection { .. } => None,
        _ => None,
    }
}

/// A limit order as the books take it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BookOrder {
    /// Its id.
    pub(crate) id: OrderId,
    /// Side.
    pub(crate) side: Side,
    /// Limit in ticks.
    pub(crate) price: Ticks,
    /// Quantity in lots.
    pub(crate) qty: Lots,
    /// Time in force.
    pub(crate) tif: Tif,
    /// The account's STP identity ([`user_id`]).
    pub(crate) user: Hash32,
    /// The part of `qty` that does not show, if any (ADR 0031).
    pub(crate) iceberg: Option<Iceberg>,
}

/// The hidden part of an iceberg order as the books take it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Iceberg {
    /// Lots of the order that do not show.
    hidden: NonZeroU64,
    /// Lots that show again each time what shows is filled.
    display: NonZeroU64,
}

impl Iceberg {
    /// An order of `qty` lots that shows `display`; `None` when it shows
    /// whole.
    pub(crate) fn of(qty: Lots, display: Option<Lots>) -> Option<Self> {
        let display = display?;
        Self::resting(Lots(qty.0.saturating_sub(display.0)), display)
    }

    /// An order with `hidden` lots left to show, `display` at a time.
    pub(crate) fn resting(hidden: Lots, display: Lots) -> Option<Self> {
        Some(Self {
            hidden: NonZeroU64::new(hidden.0)?,
            display: NonZeroU64::new(display.0)?,
        })
    }
}

impl BookOrder {
    /// The order as orderbook-rs takes it. An iceberg order is its
    /// `ReserveOrder`, which shows the same quantity at every refill; its
    /// `IcebergOrder` refills with what showed before the last fill, so a
    /// partial fill would shrink every later tranche (pricelevel
    /// `match_against`).
    fn order_type(&self, timestamp_ms: u64) -> OrderType<()> {
        let id = book_id(self.id);
        let price = Price::new(self.price.0);
        let side = book_side(self.side);
        let timestamp = TimestampMs::new(timestamp_ms);
        let time_in_force = book_tif(self.tif);
        match self.iceberg {
            None => OrderType::Standard {
                id,
                price,
                quantity: Quantity::new(self.qty.0),
                side,
                user_id: self.user,
                timestamp,
                time_in_force,
                extra_fields: (),
            },
            Some(Iceberg { hidden, display }) => OrderType::ReserveOrder {
                id,
                price,
                visible_quantity: Quantity::new(self.qty.0.saturating_sub(hidden.get())),
                hidden_quantity: Quantity::new(hidden.get()),
                side,
                user_id: self.user,
                timestamp,
                time_in_force,
                replenish_threshold: Quantity::new(1),
                replenish_amount: Some(display),
                auto_replenish: true,
                extra_fields: (),
            },
        }
    }
}

const fn book_tif(tif: Tif) -> TimeInForce {
    match tif {
        Tif::Gtc => TimeInForce::Gtc,
        Tif::Ioc => TimeInForce::Ioc,
        Tif::Fok => TimeInForce::Fok,
    }
}

const fn book_id(id: OrderId) -> Id {
    Id::Sequential(id.get())
}

/// A resting order of `book`: its limit and open quantity (visible plus
/// hidden).
fn resting(book: &OrderBook<()>, id: OrderId) -> Option<(Ticks, Lots)> {
    book.get_order(book_id(id)).map(|order| {
        let open = order
            .visible_quantity()
            .as_u64()
            .saturating_add(order.hidden_quantity().as_u64());
        (Ticks(order.price().as_u128()), Lots(open))
    })
}

/// Quantity showing at `price` on `side` of `book`, 0 if no level: the
/// hidden part of an iceberg order is left out (ADR 0031).
fn resting_at(book: &OrderBook<()>, side: Side, price: Ticks) -> Lots {
    Lots(
        book.visible_quantity_at_price(price.0, book_side(side))
            .unwrap_or(0),
    )
}

/// What a linear book's listener saw in one call.
#[derive(Debug, Default)]
struct CallRecord {
    results: AtomicU64,
    last_seq: AtomicU64,
}

/// A linear book (spot, futures, perp) and its call accounting.
///
/// The orderbook-rs book mutates through `&self`, so it is never handed out:
/// only the core calls it. Readers get queries ([`Book::level`],
/// [`Self::order`], [`Self::snapshot`]). This does not compile:
///
/// ```compile_fail,E0616
/// fn escape(book: &xynthex_core::router::LinearBook) {
///     let _ = &book.book;
/// }
/// ```
pub struct LinearBook {
    book: OrderBook<()>,
    record: Arc<CallRecord>,
    journal: Option<BookJournal>,
    /// Test only: the installed listener, and whether each add calls it a
    /// second time through the same counter, to show that a second
    /// `TradeResult` is `Fatal`.
    #[cfg(test)]
    listener: TradeListener,
    #[cfg(test)]
    pub(crate) double_listener: bool,
}

impl LinearBook {
    fn new(symbol: &str, clock: Arc<SimBookClock>, run: Uuid, stp: STPMode, journal: bool) -> Self {
        let clock: Arc<dyn Clock> = clock;
        let mut book =
            OrderBook::with_clock_and_namespace(symbol, clock, trade_namespace(run, symbol));
        book.set_stp_mode(stp);
        let record = Arc::new(CallRecord::default());
        let seen = Arc::clone(&record);
        let listener: TradeListener = Arc::new(move |result: &TradeResult| {
            // Counts results; it never wraps (a count at u64::MAX stays).
            let _ = seen
                .results
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1));
            seen.last_seq.store(result.engine_seq, Ordering::Release);
        });
        book.set_trade_listener(Arc::clone(&listener));
        Self {
            book,
            record,
            journal: journal.then(BookJournal::new),
            #[cfg(test)]
            listener,
            #[cfg(test)]
            double_listener: false,
        }
    }

    /// A resting order: its limit and its open quantity (visible plus
    /// hidden).
    #[must_use]
    pub fn order(&self, id: OrderId) -> Option<(Ticks, Lots)> {
        resting(&self.book, id)
    }

    /// A snapshot of `depth` levels per side.
    ///
    /// # Errors
    ///
    /// The book's typed reject code.
    pub fn snapshot(&self, depth: usize) -> Result<OrderBookSnapshot, orderbook_rs::RejectReason> {
        self.book
            .create_snapshot(depth)
            .map_err(|error| orderbook_rs::RejectReason::from(&error))
    }

    /// The diagnostic journal, if enabled.
    #[must_use]
    pub const fn journal(&self) -> Option<&BookJournal> {
        self.journal.as_ref()
    }

    /// Its self-trade prevention mode.
    #[must_use]
    pub fn stp_mode(&self) -> STPMode {
        self.book.stp_mode()
    }

    fn begin_call(&self) {
        self.record.results.store(0, Ordering::Release);
    }

    /// Checks the listener against the result the call returned: exactly
    /// that one `TradeResult`, with its `engine_seq`, or none.
    fn check_call(
        &self,
        returned: Option<&TradeResult>,
        order: OrderId,
    ) -> Result<(), FatalReason> {
        let seen = self.record.results.load(Ordering::Acquire);
        match returned {
            None if seen == 0 => Ok(()),
            Some(result) if seen == 1 => {
                if self.record.last_seq.load(Ordering::Acquire) == result.engine_seq {
                    Ok(())
                } else {
                    Err(FatalReason::CaptureMismatch(order))
                }
            }
            _ => Err(FatalReason::TradeResultCount { seen }),
        }
    }

    fn record(
        &mut self,
        timestamp_ms: u64,
        command: SequencerCommand<()>,
        result: SequencerResult,
    ) {
        if let Some(journal) = self.journal.as_mut() {
            journal.record(timestamp_ms, command, result);
        }
    }

    fn add(&mut self, timestamp_ms: u64, order: &BookOrder) -> Result<Submitted, FatalReason> {
        let submitted = order.order_type(timestamp_ms);
        self.begin_call();
        let result = self.book.add_order_with_committed(submitted);
        #[cfg(test)]
        if let (true, Ok((_, Some(trades)))) = (self.double_listener, &result) {
            (self.listener)(trades);
        }
        let recorded = match &result {
            Ok((_, Some(trade_result))) => SequencerResult::TradeExecuted {
                trade_result: trade_result.clone(),
            },
            Ok((_, None)) => SequencerResult::OrderAdded {
                order_id: book_id(order.id),
            },
            Err(failure) => SequencerResult::from_submit_failure(failure)
                .unwrap_or_else(|error| SequencerResult::from(&error)),
        };
        self.record(
            timestamp_ms,
            SequencerCommand::AddOrder(submitted),
            recorded,
        );
        let submitted = match result {
            Ok((_, trades)) => Submitted::Taken(trades),
            Err(failure) => Submitted::Refused {
                committed: failure.committed.map(|committed| *committed),
                error: BookFailure::Engine(failure.error),
            },
        };
        let returned = match &submitted {
            Submitted::Taken(trades) => trades.as_ref(),
            Submitted::Refused { committed, .. } => committed.as_ref(),
        };
        self.check_call(returned, order.id)?;
        Ok(submitted)
    }

    fn cancel(&mut self, timestamp_ms: u64, id: OrderId) -> Result<(), FatalReason> {
        self.begin_call();
        let result = self.book.cancel_order(book_id(id));
        let recorded = match &result {
            Ok(_) => SequencerResult::OrderCancelled {
                order_id: book_id(id),
            },
            Err(error) => SequencerResult::from(error),
        };
        self.record(
            timestamp_ms,
            SequencerCommand::CancelOrder(book_id(id)),
            recorded,
        );
        self.check_call(None, id)?;
        match result {
            Ok(Some(_)) => Ok(()),
            _ => Err(FatalReason::TableMismatch(id)),
        }
    }

    fn size_down(&mut self, timestamp_ms: u64, id: OrderId, qty: Lots) -> Result<(), FatalReason> {
        let update = OrderUpdate::UpdateQuantity {
            order_id: book_id(id),
            new_quantity: Quantity::new(qty.0),
        };
        self.begin_call();
        let result = self.book.update_order(update);
        let recorded = match &result {
            Ok(_) => SequencerResult::OrderUpdated {
                order_id: book_id(id),
            },
            Err(error) => SequencerResult::from(error),
        };
        self.record(
            timestamp_ms,
            SequencerCommand::UpdateOrder(update),
            recorded,
        );
        self.check_call(None, id)?;
        match result {
            Ok(Some(_)) => Ok(()),
            _ => Err(FatalReason::TableMismatch(id)),
        }
    }
}

/// An option leaf of the run's OCOB hierarchy.
///
/// The leaf and its inner book mutate through `&self`, so neither is handed
/// out: the inner book is read only inside this module, and its only writes
/// are the size-down of a replace and the add of an iceberg order. This does not compile:
///
/// ```compile_fail,E0616
/// fn escape(leaf: &xynthex_core::router::OptionLeaf) {
///     let _ = &leaf.leaf;
/// }
/// ```
pub struct OptionLeaf {
    leaf: Arc<OptionOrderBook>,
}

impl OptionLeaf {
    /// The aggregated depth snapshot, up to `depth` levels per side.
    ///
    /// # Errors
    ///
    /// The book's typed reject code.
    pub fn snapshot(&self, depth: usize) -> Result<OrderBookSnapshot, orderbook_rs::RejectReason> {
        self.leaf
            .inner()
            .create_snapshot(depth)
            .map_err(|error| orderbook_rs::RejectReason::from(&error))
    }

    /// A resting order: its limit and its open quantity.
    #[must_use]
    pub fn order(&self, id: OrderId) -> Option<(Ticks, Lots)> {
        resting(self.leaf.inner(), id)
    }

    /// Its symbol.
    #[must_use]
    pub fn symbol(&self) -> &str {
        self.leaf.symbol()
    }

    /// Its self-trade prevention mode.
    #[must_use]
    pub fn stp_mode(&self) -> STPMode {
        self.leaf.stp_mode()
    }

    /// Checks that the capture slot holds nothing, then empties it.
    fn expect_no_capture(&self, order: OrderId) -> Result<(), FatalReason> {
        match self.leaf.take_trade_result() {
            None => Ok(()),
            Some(_) => Err(FatalReason::CaptureMismatch(order)),
        }
    }

    /// An iceberg order goes to the inner book: the leaf's own iceberg call
    /// submits an `IcebergOrder` ([`BookOrder::order_type`]). The capture
    /// is the inner book's listener, so it sees this call too.
    fn add_iceberg(&self, timestamp_ms: u64, order: &BookOrder) -> Result<Submitted, FatalReason> {
        self.leaf.clear_trade_capture();
        let result = self
            .leaf
            .inner()
            .add_order_with_committed(order.order_type(timestamp_ms));
        let captured = self.leaf.take_trade_result().map(|seen| seen.engine_seq);
        let submitted = match result {
            Ok((_, trades)) => Submitted::Taken(trades),
            Err(failure) => Submitted::Refused {
                committed: failure.committed.map(|committed| *committed),
                error: BookFailure::Engine(failure.error),
            },
        };
        let returned = match &submitted {
            Submitted::Taken(trades) => trades.as_ref(),
            Submitted::Refused { committed, .. } => committed.as_ref(),
        };
        if returned.map(|result| result.engine_seq) == captured {
            Ok(submitted)
        } else {
            Err(FatalReason::CaptureMismatch(order.id))
        }
    }

    fn add(&self, timestamp_ms: u64, order: &BookOrder) -> Result<Submitted, FatalReason> {
        if order.iceberg.is_some() {
            return self.add_iceberg(timestamp_ms, order);
        }
        self.leaf.clear_trade_capture();
        let result = self.leaf.add_limit_order_with_tif_and_user_full(
            book_id(order.id),
            book_side(order.side),
            order.price.0,
            order.qty.0,
            book_tif(order.tif),
            order.user,
        );
        let captured = self.leaf.take_trade_result();
        match result {
            Ok(returned) if returned.match_result.trades().is_empty() => match captured {
                None => Ok(Submitted::Taken(None)),
                Some(_) => Err(FatalReason::CaptureMismatch(order.id)),
            },
            Ok(returned) => match captured {
                Some(seen)
                    if seen.engine_seq == returned.engine_seq
                        && seen.match_result.order_id() == returned.match_result.order_id() =>
                {
                    Ok(Submitted::Taken(Some(returned)))
                }
                _ => Err(FatalReason::CaptureMismatch(order.id)),
            },
            Err(error) => match captured {
                None => Ok(Submitted::Refused {
                    committed: None,
                    error: BookFailure::Leaf(error),
                }),
                Some(seen) if seen.match_result.order_id() == book_id(order.id) => {
                    Ok(Submitted::Refused {
                        committed: Some(seen),
                        error: BookFailure::Leaf(error),
                    })
                }
                Some(_) => Err(FatalReason::CaptureMismatch(order.id)),
            },
        }
    }

    fn cancel(&self, id: OrderId) -> Result<(), FatalReason> {
        self.leaf.clear_trade_capture();
        let result = self.leaf.cancel_order(book_id(id));
        self.expect_no_capture(id)?;
        match result {
            Ok(true) => Ok(()),
            _ => Err(FatalReason::TableMismatch(id)),
        }
    }

    fn size_down(&self, id: OrderId, qty: Lots) -> Result<(), FatalReason> {
        self.leaf.clear_trade_capture();
        let result = self.leaf.inner().update_order(OrderUpdate::UpdateQuantity {
            order_id: book_id(id),
            new_quantity: Quantity::new(qty.0),
        });
        self.expect_no_capture(id)?;
        match result {
            Ok(Some(_)) => Ok(()),
            _ => Err(FatalReason::TableMismatch(id)),
        }
    }
}

/// The book of one instrument.
pub enum Book {
    /// Spot, futures and perpetuals (boxed: a linear book is far larger
    /// than a leaf handle).
    Linear(Box<LinearBook>),
    /// Options.
    Leaf(OptionLeaf),
    /// The book of an expired instrument, dropped at its release (ECON
    /// 3.10). The slot keeps the id, the spec and the status.
    Released(InstrumentId),
}

impl Book {
    /// Its self-trade prevention mode.
    #[must_use]
    pub fn stp_mode(&self) -> STPMode {
        match self {
            Self::Linear(book) => book.stp_mode(),
            Self::Leaf(leaf) => leaf.stp_mode(),
            Self::Released(_) => STPMode::CancelTaker,
        }
    }

    fn inner(&self) -> Option<&OrderBook<()>> {
        match self {
            Self::Linear(book) => Some(&book.book),
            Self::Leaf(leaf) => Some(leaf.leaf.inner()),
            Self::Released(_) => None,
        }
    }

    /// A resting order: its limit and its open quantity.
    #[must_use]
    pub fn order(&self, id: OrderId) -> Option<(Ticks, Lots)> {
        self.inner().and_then(|book| resting(book, id))
    }

    /// Every level of the book with the quantity it shows, bids then asks,
    /// each by price ascending; empty for a released book. A read for
    /// replicas and their differential test (XM4-09); it changes nothing.
    ///
    /// # Errors
    ///
    /// The book's typed reject code.
    pub fn levels(&self) -> Result<Vec<(Side, Ticks, Lots)>, orderbook_rs::RejectReason> {
        let Some(book) = self.inner() else {
            return Ok(Vec::new());
        };
        let snapshot = book
            .create_snapshot(usize::MAX)
            .map_err(|error| orderbook_rs::RejectReason::from(&error))?;
        let mut out = Vec::new();
        for (side, levels) in [(Side::Buy, &snapshot.bids), (Side::Sell, &snapshot.asks)] {
            let mut prices: Vec<Ticks> =
                levels.iter().map(|l| Ticks(l.price().as_u128())).collect();
            prices.sort_unstable();
            prices.dedup();
            for price in prices {
                let qty = resting_at(book, side, price);
                if qty.0 != 0 {
                    out.push((side, price, qty));
                }
            }
        }
        Ok(out)
    }

    /// Quantity showing at `price` on `side`, 0 if no level.
    #[must_use]
    pub fn level(&self, side: Side, price: Ticks) -> Lots {
        self.inner()
            .map_or(Lots(0), |book| resting_at(book, side, price))
    }

    /// The volume-weighted price, in ticks, of a market order of `qty` lots
    /// on `side`, from the book's integer fills (ECON 5); `None` only without
    /// enough depth. Only what shows counts, so the mark tells nothing of a
    /// hidden quantity (ADR 0031). A fraction is rounded by `Decimal` division.
    ///
    /// # Errors
    ///
    /// [`ImpactError::Book`] with the book's typed reject code, and
    /// [`ImpactError::Overflow`] if the exact value does not fit, which halts
    /// the run (ECON 2.2 rule 5).
    pub fn impact_ticks(&self, side: Side, qty: Lots) -> Result<Option<Decimal>, ImpactError> {
        let Some(book) = self.inner() else {
            return Ok(None);
        };
        let simulation = book
            .simulate_market_order(qty.0, book_side(side))
            .map_err(|error| ImpactError::Book(orderbook_rs::RejectReason::from(&error)))?;
        let maker = book_side(match side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        });
        let hides = simulation.fills.iter().any(|(price, _)| {
            book.hidden_quantity_at_price(*price, maker)
                .is_some_and(|hidden| hidden > 0)
        });
        let (fills, total_filled) = if hides {
            self.shown_fills(side, qty).map_err(ImpactError::Book)?
        } else if simulation.remaining_quantity > 0 {
            return Ok(None);
        } else {
            (simulation.fills, simulation.total_filled)
        };
        if total_filled == 0 || (hides && total_filled < qty.0) {
            return Ok(None);
        }
        let mut notional = 0_u128;
        for (price, filled) in fills {
            notional = price
                .checked_mul(u128::from(filled))
                .and_then(|value| notional.checked_add(value))
                .ok_or(ImpactError::Overflow)?;
        }
        let total = u128::from(total_filled);
        let whole = i128::try_from(notional / total).map_err(|_| ImpactError::Overflow)?;
        let rest = i128::try_from(notional % total).map_err(|_| ImpactError::Overflow)?;
        let whole =
            Decimal::try_from_i128_with_scale(whole, 0).map_err(|_| ImpactError::Overflow)?;
        let rest = Decimal::try_from_i128_with_scale(rest, 0).map_err(|_| ImpactError::Overflow)?;
        rest.checked_div(Decimal::from(total_filled))
            .and_then(|fraction| whole.checked_add(fraction))
            .map(Some)
            .ok_or(ImpactError::Overflow)
    }

    /// The fills of a market order of `qty` lots on `side` against what
    /// shows, best price first, and their sum.
    fn shown_fills(
        &self,
        side: Side,
        qty: Lots,
    ) -> Result<(Vec<(u128, u64)>, u64), orderbook_rs::RejectReason> {
        let maker = match side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        };
        // Both sides come by price ascending.
        let mut levels: Vec<(Ticks, Lots)> = self
            .levels()?
            .into_iter()
            .filter(|(s, _, _)| *s == maker)
            .map(|(_, price, shown)| (price, shown))
            .collect();
        if maker == Side::Buy {
            levels.reverse();
        }
        let mut left = qty.0;
        let mut fills = Vec::new();
        for (price, shown) in levels {
            if left == 0 {
                break;
            }
            let filled = left.min(shown.0);
            fills.push((price.0, filled));
            left = left.saturating_sub(filled);
        }
        Ok((fills, qty.0.saturating_sub(left)))
    }

    /// Best bid in ticks.
    #[must_use]
    pub fn best_bid(&self) -> Option<Ticks> {
        match self {
            Self::Linear(book) => book.book.best_bid(),
            Self::Leaf(leaf) => leaf.leaf.best_bid(),
            Self::Released(_) => None,
        }
        .map(Ticks)
    }

    /// Best ask in ticks.
    #[must_use]
    pub fn best_ask(&self) -> Option<Ticks> {
        match self {
            Self::Linear(book) => book.book.best_ask(),
            Self::Leaf(leaf) => leaf.leaf.best_ask(),
            Self::Released(_) => None,
        }
        .map(Ticks)
    }

    /// The linear book, if this is one (journal, snapshots).
    #[must_use]
    pub fn linear(&self) -> Option<&LinearBook> {
        match self {
            Self::Linear(book) => Some(book),
            Self::Leaf(_) | Self::Released(_) => None,
        }
    }

    /// The option leaf, if this is one.
    #[must_use]
    pub const fn leaf(&self) -> Option<&OptionLeaf> {
        match self {
            Self::Linear(_) | Self::Released(_) => None,
            Self::Leaf(leaf) => Some(leaf),
        }
    }

    /// The diagnostic journal of a linear book, if enabled.
    #[must_use]
    pub fn journal(&self) -> Option<&BookJournal> {
        match self {
            Self::Linear(book) => book.journal(),
            Self::Leaf(_) | Self::Released(_) => None,
        }
    }

    /// Submits a limit order on the committed path, checked against the
    /// book's trade listener.
    pub(crate) fn add(
        &mut self,
        timestamp_ms: u64,
        order: &BookOrder,
    ) -> Result<Submitted, FatalReason> {
        match self {
            Self::Linear(book) => book.add(timestamp_ms, order),
            Self::Leaf(leaf) => leaf.add(timestamp_ms, order),
            Self::Released(id) => Err(FatalReason::Released(*id)),
        }
    }

    /// Cancels one resting order; anything but a cancel is `Fatal`.
    pub(crate) fn cancel(&mut self, timestamp_ms: u64, id: OrderId) -> Result<(), FatalReason> {
        match self {
            Self::Linear(book) => book.cancel(timestamp_ms, id),
            Self::Leaf(leaf) => leaf.cancel(id),
            Self::Released(id) => Err(FatalReason::Released(*id)),
        }
    }

    /// Lowers the open quantity of a resting order in place, keeping its
    /// queue priority; anything else is `Fatal`.
    pub(crate) fn size_down(
        &mut self,
        timestamp_ms: u64,
        id: OrderId,
        qty: Lots,
    ) -> Result<(), FatalReason> {
        match self {
            Self::Linear(book) => book.size_down(timestamp_ms, id, qty),
            Self::Leaf(leaf) => leaf.size_down(id, qty),
            Self::Released(id) => Err(FatalReason::Released(*id)),
        }
    }
}

/// One resting order of a book as a checkpoint carries it (`docs/design/checkpoint.md`): the book holds its priority, the order
/// table everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resting {
    /// Its id.
    pub id: OrderId,
    /// Its side.
    pub side: Side,
    /// Its limit, in ticks.
    pub price: Ticks,
    /// Its visible open quantity, in lots.
    pub visible: Lots,
    /// Its hidden open quantity, in lots (0 but for an iceberg order).
    pub hidden: Lots,
}

impl Book {
    /// Every resting order in priority order: the bids from the best price
    /// down, then the asks from the best price up, and within a level from
    /// the front of the queue to its back. Both backends keep a level's
    /// queue by insertion sequence, which a same-price size-down keeps
    /// (orderbook-rs #203), and the book's level snapshot lists the orders
    /// in that sequence (pricelevel `snapshot_by_insertion_seq`): the order
    /// in which matching consumes them. Empty for a released book.
    ///
    /// # Errors
    ///
    /// The book's refusal of the snapshot, or an order without a
    /// sequential id, as text.
    pub fn queue(&self) -> Result<Vec<Resting>, String> {
        let Some(book) = self.inner() else {
            return Ok(Vec::new());
        };
        let snapshot = book
            .create_snapshot(usize::MAX)
            .map_err(|error| error.to_string())?;
        let mut out = Vec::new();
        for level in snapshot.bids.iter().chain(snapshot.asks.iter()) {
            for order in level.orders() {
                let Id::Sequential(id) = order.id() else {
                    return Err(format!("a resting order without a core id: {}", order.id()));
                };
                out.push(Resting {
                    id: OrderId(id),
                    side: core_side(order.side()),
                    price: Ticks(order.price().as_u128()),
                    visible: Lots(order.visible_quantity().as_u64()),
                    hidden: Lots(order.hidden_quantity().as_u64()),
                });
            }
        }
        Ok(out)
    }
}

/// Why an impact price could not be computed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImpactError {
    /// The book refused the query.
    #[error("the book refused the impact query: {0:?}")]
    Book(orderbook_rs::RejectReason),
    /// The exact value does not fit.
    #[error("the impact price overflowed")]
    Overflow,
}

/// One instrument's slot.
pub struct BookSlot {
    /// Its spec.
    pub spec: ValidatedSpec,
    /// Its status.
    pub status: InstrumentStatus,
    /// Collar of a market order, in ticks from the best opposite price.
    pub collar_ticks: Ticks,
    /// Its self-trade prevention mode.
    pub stp: STPMode,
    /// Its book.
    pub book: Book,
}

/// Why a book cannot be released (ECON 3.10). Each is a broken invariant
/// and halts the run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReleaseError {
    /// No such instrument.
    #[error("instrument {0} is not listed")]
    Unknown(InstrumentId),
    /// The instrument is not `Expired`.
    #[error("instrument {0} is not expired")]
    NotExpired(InstrumentId),
    /// An order still rests in the book.
    #[error("instrument {0} still has a resting order")]
    Resting(InstrumentId),
    /// The book was released already.
    #[error("instrument {0} was released already")]
    AlreadyReleased(InstrumentId),
    /// An option leaf with no expiry, or none in the instant range.
    #[error("option {0} has no usable expiry")]
    Undated(InstrumentId),
    /// The live leaf count of an option's expiration is missing.
    #[error("option {0} is not counted under its expiration")]
    Uncounted(InstrumentId),
}

/// A listing that the router refused. Every check runs before any book or
/// hierarchy node is created, except [`ListingError::LeafConfig`], which is
/// a broken invariant of the hierarchy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ListingError {
    /// Ids are dense and assigned in listing order: the spec must carry the
    /// next one.
    #[error("instrument id {got} is not the next id {expected}")]
    NotNextId {
        /// The next id.
        expected: InstrumentId,
        /// The spec's id.
        got: InstrumentId,
    },
    /// An option without dated terms.
    #[error("option {0} has no expiry")]
    Undated(InstrumentId),
    /// The expiry does not fit a UTC instant in `i64` nanoseconds.
    #[error("option {0} has an expiry out of range")]
    ExpiryOutOfRange(InstrumentId),
    /// The leaf symbol is already listed.
    #[error("option {0} duplicates a listed leaf symbol")]
    DuplicateLeaf(InstrumentId),
    /// Another expiry of the same underlying falls on the same date: the
    /// leaves would share symbols and trade namespaces.
    #[error("option {0} has another expiry on a listed expiry date of its underlying")]
    SameDayExpiry(InstrumentId),
    /// The underlying's options are listed with another STP mode (a mode
    /// is fixed per underlying when its first option is listed).
    #[error("option {0} asks for another STP mode than its underlying's options")]
    StpMismatch(InstrumentId),
    /// The leaf's symbol is not the spec's canonical symbol.
    #[error("option {0}: the leaf symbol differs from the spec symbol")]
    SymbolMismatch(InstrumentId),
    /// A leaf came out without the configuration the router set.
    #[error("option {0}: the leaf does not have the router's configuration")]
    LeafConfig(InstrumentId),
}

/// The router: a dense `Vec<BookSlot>` indexed by `InstrumentId`.
pub struct Router {
    slots: Vec<BookSlot>,
    clock: Arc<SimBookClock>,
    run: Uuid,
    journal_books: bool,
    options: UnderlyingOrderBookManager,
    /// Listed leaf symbols.
    leaf_symbols: BTreeSet<String>,
    /// `(underlying, YYYYMMDD)` of every listed expiry, with its instant.
    expiry_dates: BTreeMap<(String, String), SimTime>,
    /// STP mode of each underlying's options.
    option_stp: BTreeMap<String, STPMode>,
    /// Live leaves per (underlying, expiration key): the expiration node is
    /// removed when its last leaf is released (ECON 3.10).
    live_leaves: BTreeMap<(String, SimTime), u32>,
}

impl Router {
    /// An empty router for run `run`. Every book it lists reads `clock`.
    /// With `journal_books`, each linear book records its commands for the
    /// differential test.
    #[must_use]
    pub fn new(clock: Arc<SimBookClock>, run: Uuid, journal_books: bool) -> Self {
        let options = UnderlyingOrderBookManager::new();
        let book_clock: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
        options.set_clock(book_clock);
        options.set_trade_id_namespace(run);
        options.set_state_tracking(false);
        Self {
            slots: Vec::new(),
            clock,
            run,
            journal_books,
            options,
            leaf_symbols: BTreeSet::new(),
            expiry_dates: BTreeMap::new(),
            option_stp: BTreeMap::new(),
            live_leaves: BTreeMap::new(),
        }
    }

    /// Lists an instrument, `Active`, with self-trade prevention `stp`: a
    /// linear book, or the option leaf of the spec.
    ///
    /// # Errors
    ///
    /// [`ListingError`]; nothing is listed.
    pub fn list(
        &mut self,
        spec: ValidatedSpec,
        collar_ticks: Ticks,
        stp: STPMode,
    ) -> Result<InstrumentId, ListingError> {
        let expected = InstrumentId(u32::try_from(self.slots.len()).unwrap_or(u32::MAX));
        let got = spec.spec().id;
        if got != expected {
            return Err(ListingError::NotNextId { expected, got });
        }
        let book = match spec.spec().kind {
            InstrumentKind::Option { strike, right } => {
                Book::Leaf(self.list_leaf(&spec, strike, right, stp)?)
            }
            InstrumentKind::Spot | InstrumentKind::Future | InstrumentKind::Perpetual => {
                Book::Linear(Box::new(LinearBook::new(
                    &spec.spec().symbol,
                    Arc::clone(&self.clock),
                    self.run,
                    stp,
                    self.journal_books,
                )))
            }
        };
        self.slots.push(BookSlot {
            spec,
            status: InstrumentStatus::Active,
            collar_ticks,
            stp,
            book,
        });
        Ok(got)
    }

    /// The leaf of an option spec. Every check runs before any node exists.
    fn list_leaf(
        &mut self,
        spec: &ValidatedSpec,
        strike: u64,
        right: OptionRight,
        stp: STPMode,
    ) -> Result<OptionLeaf, ListingError> {
        let spec = spec.spec();
        let id = spec.id;
        let terms = spec.dated.ok_or(ListingError::Undated(id))?;
        let nanos = i64::try_from(terms.key().as_nanos())
            .map_err(|_| ListingError::ExpiryOutOfRange(id))?;
        let expiry: DateTime<Utc> = DateTime::from_timestamp_nanos(nanos);
        let underlying = spec.underlying.as_str().to_owned();
        let (call, put) =
            option_chain_orderbook::utils::contract_symbols_at(&underlying, expiry, strike);
        let symbol = match right {
            OptionRight::Call => call,
            OptionRight::Put => put,
        };
        if symbol != spec.symbol {
            return Err(ListingError::SymbolMismatch(id));
        }
        if self.leaf_symbols.contains(&symbol) {
            return Err(ListingError::DuplicateLeaf(id));
        }
        let date = (underlying.clone(), terms.key().yyyymmdd());
        if self
            .expiry_dates
            .get(&date)
            .is_some_and(|&t| t != terms.expiry)
        {
            return Err(ListingError::SameDayExpiry(id));
        }
        if self
            .option_stp
            .get(&underlying)
            .is_some_and(|&mode| mode != stp)
        {
            return Err(ListingError::StpMismatch(id));
        }

        self.options.set_stp_mode(stp);
        let strike_book = self
            .options
            .get_or_create(underlying.as_str())
            .get_or_create_expiration(ExpirationDate::DateTime(expiry))
            .get_or_create_strike(strike);
        let leaf = match right {
            OptionRight::Call => strike_book.call_arc(),
            OptionRight::Put => strike_book.put_arc(),
        };
        // The leaf must read the book clock: compare data pointers only.
        let reads_book_clock =
            Arc::as_ptr(leaf.inner().clock()).cast::<()>() == Arc::as_ptr(&self.clock).cast::<()>();
        if leaf.symbol() != symbol
            || leaf.stp_mode() != stp
            || leaf.fee_schedule().is_some()
            || leaf.inner().order_state_tracker().is_some()
            || !reads_book_clock
        {
            return Err(ListingError::LeafConfig(id));
        }
        leaf.arm_trade_capture(true);
        *self
            .live_leaves
            .entry((underlying.clone(), terms.key()))
            .or_insert(0) += 1;
        self.leaf_symbols.insert(symbol);
        self.expiry_dates.insert(date, terms.expiry);
        self.option_stp.insert(underlying, stp);
        Ok(OptionLeaf { leaf })
    }

    /// Releases the book of an expired instrument (ECON 3.10): the slot
    /// keeps its id, spec and status, the book is dropped, and an option's
    /// expiration node leaves the leaf hierarchy with its last leaf. The
    /// node is removed by `ExpirationOrderBookManager::remove`, which keys
    /// the map by the structural `ExpirationKey` of OCOB 0.15
    /// (`orderbook/expiration_key.rs`: "never calls `Utc::now()`"), so the
    /// removal reads no clock.
    ///
    /// # Errors
    ///
    /// [`ReleaseError`] for an unknown id, a status other than `Expired`,
    /// a book with a resting order, or a book already released.
    pub fn release(&mut self, id: InstrumentId) -> Result<(), ReleaseError> {
        let slot = self.slot_mut(id).ok_or(ReleaseError::Unknown(id))?;
        if slot.status != InstrumentStatus::Expired {
            return Err(ReleaseError::NotExpired(id));
        }
        if matches!(slot.book, Book::Released(_)) {
            return Err(ReleaseError::AlreadyReleased(id));
        }
        if slot.book.best_bid().is_some() || slot.book.best_ask().is_some() {
            return Err(ReleaseError::Resting(id));
        }
        let leaf = matches!(slot.book, Book::Leaf(_));
        slot.book = Book::Released(id);
        let spec = slot.spec.spec().clone();
        if leaf {
            let terms = spec.dated.ok_or(ReleaseError::Undated(id))?;
            let underlying = spec.underlying.as_str().to_owned();
            let key = (underlying.clone(), terms.key());
            let left = self
                .live_leaves
                .get_mut(&key)
                .ok_or(ReleaseError::Uncounted(id))?;
            *left = left.saturating_sub(1);
            if *left == 0 {
                self.live_leaves.remove(&key);
                let nanos =
                    i64::try_from(terms.key().as_nanos()).map_err(|_| ReleaseError::Undated(id))?;
                let expiry: DateTime<Utc> = DateTime::from_timestamp_nanos(nanos);
                if let Ok(node) = self.options.get(underlying.as_str()) {
                    node.expirations().remove(&ExpirationDate::DateTime(expiry));
                }
            }
        }
        Ok(())
    }

    /// The number of expiration nodes of `underlying` in the leaf
    /// hierarchy.
    #[must_use]
    pub fn expiration_nodes(&self, underlying: &str) -> usize {
        self.options
            .get(underlying)
            .map_or(0, |u| u.expirations().len())
    }

    /// The number of books not released.
    #[must_use]
    pub fn live_books(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| !matches!(s.book, Book::Released(_)))
            .count()
    }

    /// The slot of `id`.
    #[must_use]
    pub fn slot(&self, id: InstrumentId) -> Option<&BookSlot> {
        usize::try_from(id.get())
            .ok()
            .and_then(|i| self.slots.get(i))
    }

    pub(crate) fn slot_mut(&mut self, id: InstrumentId) -> Option<&mut BookSlot> {
        usize::try_from(id.get())
            .ok()
            .and_then(|i| self.slots.get_mut(i))
    }

    /// Sets the status of `id`; false if there is no such instrument.
    pub fn set_status(&mut self, id: InstrumentId, status: InstrumentStatus) -> bool {
        self.slot_mut(id).map(|slot| slot.status = status).is_some()
    }

    /// Number of listed instruments.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True if nothing is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The shared book clock.
    #[must_use]
    pub fn clock(&self) -> &Arc<SimBookClock> {
        &self.clock
    }

    /// The run, the trade namespace's root.
    #[must_use]
    pub const fn run(&self) -> Uuid {
        self.run
    }

    /// Every slot, in id order.
    pub fn slots(&self) -> impl Iterator<Item = &BookSlot> {
        self.slots.iter()
    }

    /// Lists a slot of a checkpoint, in id order: the listing of
    /// [`Self::list`] (which rebuilds the leaf hierarchy and the maps of
    /// listed symbols and expiries as the run built them), its status, and
    /// for a released book its release.
    ///
    /// # Errors
    ///
    /// The listing's or the release's refusal, as text.
    pub(crate) fn restore_slot(
        &mut self,
        spec: ValidatedSpec,
        status: InstrumentStatus,
        collar: Ticks,
        stp: STPMode,
        released: bool,
    ) -> Result<(), String> {
        // The venue never lists with STP off (`LedgeredExchange::list`).
        if stp == STPMode::None {
            return Err(format!("instrument {} with STP off", spec.spec().id));
        }
        let id = self.list(spec, collar, stp).map_err(|e| e.to_string())?;
        if released {
            self.set_status(id, InstrumentStatus::Expired);
            self.release(id).map_err(|e| e.to_string())?;
        }
        self.set_status(id, status);
        Ok(())
    }

    /// Rests one order of a checkpoint on an empty level's back: called in
    /// the priority order of [`Book::queue`], so each level's queue is the
    /// original's. The order must not trade.
    ///
    /// # Errors
    ///
    /// Text for an unknown or released instrument, a refusal, or a trade.
    pub(crate) fn restore_order(
        &mut self,
        instrument: InstrumentId,
        order: &BookOrder,
    ) -> Result<(), String> {
        let timestamp = self.clock.millis();
        let slot = self
            .slot_mut(instrument)
            .ok_or_else(|| format!("instrument {instrument} is not listed"))?;
        match slot.book.add(timestamp, order) {
            Ok(Submitted::Taken(None)) => Ok(()),
            Ok(Submitted::Taken(Some(_))) => Err(format!("order {} traded", order.id)),
            Ok(Submitted::Refused { .. }) => Err(format!("order {} was refused", order.id)),
            Err(fatal) => Err(format!("order {}: {fatal:?}", order.id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trade_namespace_is_uuid_v5_of_the_run_and_symbol() {
        // Golden from RFC 4122 UUIDv5 (SHA-1), computed independently.
        let run = Uuid::from_u128(1);
        assert_eq!(
            trade_namespace(run, "BTC-PERP").to_string(),
            "1216456a-69c7-5a34-b59a-de2e0939c158"
        );
        assert_ne!(
            trade_namespace(run, "BTC-PERP"),
            trade_namespace(run, "BTC-SPOT")
        );
    }

    #[test]
    fn user_ids_are_never_zero_and_differ_by_account() {
        assert_ne!(user_id(AccountId(0)), Hash32([0; 32]));
        assert_ne!(user_id(AccountId(1)), user_id(AccountId(2)));
        assert_eq!(&user_id(AccountId(0x0403_0201)).0[..4], &[1, 2, 3, 4]);
    }
}
