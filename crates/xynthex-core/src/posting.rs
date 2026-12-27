//! Ledger postings from the order flow's fills (XM2-07c, CORE 8.3.1).
//!
//! `post_fills` takes the outputs of one input, applies each committed
//! trade to the ledger once, and inserts the journal entries as
//! [`CoreOutput::Posting`] at step 5 of the output order: after the trades
//! and terminal states, before the L2 deltas or the [`CoreOutput::Fatal`] of
//! an error-after-fills prefix. So a prefix posts exactly its committed
//! trades.
//!
//! [`LedgeredExchange`] joins an exchange to its ledger. It refuses a book with
//! STP off, at construction and at listing, before any matching: the ledger
//! refuses a self-trade (XM2-07), and an agent's legal orders must not stop
//! the run.
//!
//! A trade the ledger refuses still leaves the ledger unchanged for that trade,
//! ends the outputs with [`FatalReason::LedgerRefused`], and drops what would
//! have followed. The trades posted before it stay.

use crate::exchange::{Admission, CoreInput, Exchange};
use crate::ledger::fees::FeeSchedule;
use crate::ledger::{self, Ledger, LedgerInput};
use crate::orders::Side;
use crate::outputs::{CoreOutput, FatalReason, Fill, Liquidity};
use crate::router::ListingError;
use orderbook_rs::STPMode;
use std::collections::BTreeMap;
use xynthex_types::{Decimal, ExecId, InstrumentId, Seq, SimTime, Ticks, TradeId, ValidatedSpec};

/// The prices published at the fill instant (ECON 10.3, 10.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FillPrices {
    /// The index `I_t`.
    pub index: Decimal,
    /// The instrument's mark; `None` before the first mark.
    pub mark: Option<Decimal>,
}

/// Posts the committed trades in `outputs`, the outputs of input `seq` at
/// `t`, and returns the outputs with their postings. `prices` gives the
/// published prices of an instrument.
#[must_use]
pub(crate) fn post_fills(
    ledger: &mut Ledger,
    seq: Seq,
    t: SimTime,
    mut outputs: Vec<CoreOutput>,
    prices: impl Fn(InstrumentId) -> FillPrices,
) -> Vec<CoreOutput> {
    let mut legs = BTreeMap::<TradeId, (Option<&Fill>, Option<&Fill>)>::new();
    for output in &outputs {
        if let CoreOutput::Fill(fill) = output {
            let entry = legs.entry(fill.trade).or_default();
            match fill.liquidity {
                Liquidity::Maker => entry.0 = Some(fill),
                Liquidity::Taker => entry.1 = Some(fill),
            }
        }
    }
    let mut postings = Vec::new();
    let mut fees = BTreeMap::<ExecId, i128>::new();
    let mut refused = None;
    for output in &outputs {
        let CoreOutput::Trade(trade) = output else {
            continue;
        };
        let input = match legs.get(&trade.id) {
            Some((Some(maker), Some(taker))) => {
                let published = prices(trade.instrument);
                LedgerInput::Fill(ledger::Fill {
                    seq,
                    t,
                    trade: trade.id,
                    maker_exec: maker.exec,
                    taker_exec: taker.exec,
                    instrument: trade.instrument,
                    maker: maker.account,
                    taker: taker.account,
                    aggressor: match trade.taker_side {
                        Side::Buy => ledger::Side::Buy,
                        Side::Sell => ledger::Side::Sell,
                    },
                    price: trade.price,
                    quantity: trade.qty,
                    index: published.index,
                    mark: published.mark,
                    maker_leg: maker.leg,
                    taker_leg: taker.leg,
                })
            }
            _ => {
                refused = Some(trade.id);
                break;
            }
        };
        match ledger.apply(&input) {
            Ok(applied) => {
                if let Some(record) = &applied.fill {
                    fees.insert(record.fill.maker_exec, record.maker_fee);
                    fees.insert(record.fill.taker_exec, record.taker_fee);
                }
                postings.extend(applied.entries.into_iter().map(CoreOutput::Posting));
            }
            Err(_) => {
                refused = Some(trade.id);
                break;
            }
        }
    }
    for output in &mut outputs {
        if let CoreOutput::Fill(fill) = output
            && let Some(fee) = fees.get(&fill.exec)
        {
            fill.fee = *fee;
        }
    }
    let at = outputs
        .iter()
        .position(|o| matches!(o, CoreOutput::Level(_) | CoreOutput::Fatal(_)))
        .unwrap_or(outputs.len());
    if let Some(trade) = refused {
        outputs.truncate(at);
        outputs.append(&mut postings);
        outputs.push(CoreOutput::Fatal(FatalReason::LedgerRefused(trade)));
        return outputs;
    }
    outputs.splice(at..at, postings);
    outputs
}

/// Why an exchange cannot run with a ledger, or an instrument cannot be
/// listed on one.
#[derive(Debug, thiserror::Error)]
pub enum VenueError {
    /// A book with STP off could trade an account with itself.
    #[error("instrument {0} has STP off, and the ledger refuses a self-trade")]
    StpOff(InstrumentId),
    /// The router refused the listing.
    #[error(transparent)]
    Listing(#[from] ListingError),
    /// The ledger refused to register the instrument.
    #[error(transparent)]
    Ledger(#[from] ledger::LedgerError),
}

/// An exchange and its ledger: every committed trade is posted.
pub struct LedgeredExchange<A> {
    exchange: Exchange<A>,
    ledger: Ledger,
}

impl<A: Admission> LedgeredExchange<A> {
    /// Joins `exchange` to `ledger`.
    ///
    /// # Errors
    ///
    /// [`VenueError::StpOff`] if a listed book has STP off.
    pub fn new(exchange: Exchange<A>, ledger: Ledger) -> Result<Self, VenueError> {
        for id in (0..exchange.router().len()).filter_map(|n| u32::try_from(n).ok()) {
            let id = InstrumentId(id);
            if exchange
                .router()
                .slot(id)
                .is_some_and(|s| s.book.stp_mode() == STPMode::None)
            {
                return Err(VenueError::StpOff(id));
            }
        }
        Ok(Self { exchange, ledger })
    }

    /// Lists an instrument.
    ///
    /// # Errors
    ///
    /// [`VenueError::StpOff`] for `STPMode::None`, before the router sees it,
    /// and the router's errors.
    pub fn list(
        &mut self,
        spec: ValidatedSpec,
        collar_ticks: Ticks,
        stp: STPMode,
    ) -> Result<InstrumentId, VenueError> {
        if stp == STPMode::None {
            return Err(VenueError::StpOff(spec.spec().id));
        }
        Ok(self.exchange.router_mut().list(spec, collar_ticks, stp)?)
    }

    /// Lists an instrument that the ledger does not know yet, registering
    /// it there first with its fee schedule (a listing during the run,
    /// ECON 3.8).
    ///
    /// # Errors
    ///
    /// As [`Self::list`], and the ledger's registration errors.
    pub fn list_new(
        &mut self,
        spec: ValidatedSpec,
        fees: FeeSchedule,
        collar_ticks: Ticks,
        stp: STPMode,
    ) -> Result<InstrumentId, VenueError> {
        if stp == STPMode::None {
            return Err(VenueError::StpOff(spec.spec().id));
        }
        self.ledger.add_instrument(spec.clone(), fees)?;
        self.list(spec, collar_ticks, stp)
    }

    /// Applies input `seq` at `t` and posts its committed trades. The driver
    /// has set the book clock to `t` already.
    pub fn apply(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &CoreInput,
        prices: impl Fn(InstrumentId) -> FillPrices,
    ) -> Vec<CoreOutput> {
        self.apply_from(seq, t, input, 0, prices)
    }

    /// [`LedgeredExchange::apply`] with execution indices from `base`
    /// ([`Exchange::apply_from`]).
    pub fn apply_from(
        &mut self,
        seq: Seq,
        t: SimTime,
        input: &CoreInput,
        base: u32,
        prices: impl Fn(InstrumentId) -> FillPrices,
    ) -> Vec<CoreOutput> {
        let outputs = self.exchange.apply_from(seq, t, input, base);
        post_fills(&mut self.ledger, seq, t, outputs, prices)
    }

    /// The exchange, to set statuses and cancel at expiry (XM2-13).
    /// The exchange, mutably, and the ledger.
    pub(crate) fn parts(&mut self) -> (&mut Exchange<A>, &Ledger) {
        (&mut self.exchange, &self.ledger)
    }

    /// The exchange, mutably (XM2-11: the admission hook's verdict).
    pub(crate) fn exchange_mut(&mut self) -> &mut Exchange<A> {
        &mut self.exchange
    }

    /// The ledger, to settle at expiry (XM2-13).
    pub(crate) fn ledger_mut(&mut self) -> &mut Ledger {
        &mut self.ledger
    }

    /// The exchange.
    #[must_use]
    pub const fn exchange(&self) -> &Exchange<A> {
        &self.exchange
    }

    /// The ledger.
    #[must_use]
    pub const fn ledger(&self) -> &Ledger {
        &self.ledger
    }
}
