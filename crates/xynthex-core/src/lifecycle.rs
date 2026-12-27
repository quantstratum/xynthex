//! Listing grid and expiry (XM2-13): the expiry grid of ECON 3.6, and the
//! settlement of an expiry in CORE 2.2 sub-step 2.6 (ECON 9 steps 1 to 5).
//!
//! [`expire`] runs at `T`, after the last fixing (2.2) and funding (2.5), and
//! before any arrival at `T`:
//!
//! 1. every instrument of expiry `T` goes to `Settling` and its resting
//!    orders are mass cancelled, in instrument id order;
//! 2. `A_T` is taken from the recorded fixings, with a settlement record;
//! 3. to 5. one ledger `Settle` input per instrument, in instrument id
//!    order, then `Expired`.
//!
//! The grid itself is [`crate::calendar`] and the listing at `t_0` is
//! [`crate::listing`] (XM3-06). Rolls (step 6) are XM3-07.

use crate::exchange::Admission;
use crate::ledger::{LedgerError, LedgerInput, LegSettlement, PositionSide, SettlementRecord};
use crate::outputs::{CancelReason, CoreOutput};
use crate::posting::LedgeredExchange;
use crate::reference::{ReferenceEngine, ReferenceError};
use crate::router::{InstrumentStatus, ReleaseError};
use xynthex_types::{AccountId, Decimal, InstrumentId, PublicationDecimals, Seq, SimTime};

/// Why an expiry step failed. It halts the run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleError {
    /// `t` is not the expiry, or the window is not complete.
    #[error("expiry {expiry} cannot settle at {t}: {reason}")]
    NotDue {
        /// The expiry.
        expiry: SimTime,
        /// The instant.
        t: SimTime,
        /// Why.
        reason: &'static str,
    },
    /// The reference engine failed.
    #[error(transparent)]
    Reference(#[from] ReferenceError),
    /// The ledger refused a settlement or a release.
    #[error(transparent)]
    Ledger(#[from] LedgerError),
    /// The router refused a release.
    #[error(transparent)]
    Release(#[from] ReleaseError),
    /// An order of a released instrument is still in the order table.
    #[error("instrument {0} has an order left at its release")]
    OrderLeft(InstrumentId),
}

/// The settlement of one expiry (ECON 9 step 2): `T`, `A_T`, `N`, the fixings
/// and the staleness counter, plus each instrument's ledger record.
#[derive(Clone, PartialEq, Eq)]
pub struct ExpiryRecord {
    /// `T`.
    pub expiry: SimTime,
    /// `A_T`.
    pub price: Decimal,
    /// `N`.
    pub samples: u64,
    /// The fixings of this run, in order; the tape hashes them (XM2-18).
    pub fixings: Vec<Decimal>,
    /// The samples earlier runs fixed (ADR 0025 addendum), before
    /// `fixings`: their count and exact sum; `None` for a window the run
    /// opened, so `fixings` holds all `N`.
    pub carried: Option<(u64, Decimal)>,
    /// Stale index updates of the run when it settled.
    pub stale_count: u64,
    /// The ledger record of each instrument, in instrument id order.
    pub settlements: Vec<SettlementRecord>,
    /// The legs of the hedged accounts it closed, by instrument, account
    /// and side (ADR 0028). In memory only: the ledger derives them, so the
    /// tape's bytes and hashes do not hold them.
    pub legs: Vec<LegSettlement>,
}

/// One position or leg an expiry closed, as its account is told of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettledPosition {
    /// The account.
    pub account: AccountId,
    /// The leg, for a hedged account's (ADR 0028).
    pub leg: Option<PositionSide>,
    /// The lots closed, signed.
    pub q: i64,
    /// What it settled for, in quanta: a future's realised amount, an
    /// option's exercise cash.
    pub amount: i128,
}

impl ExpiryRecord {
    /// What `settlement`, one of this record's, closed: a row per open leg
    /// of each hedged account, a matched pair's included, and the net row
    /// of every other account.
    pub fn closed<'a>(
        &'a self,
        settlement: &'a SettlementRecord,
    ) -> impl Iterator<Item = SettledPosition> + 'a {
        let legs = move || {
            self.legs
                .iter()
                .filter(move |l| l.instrument == settlement.instrument)
        };
        let net = settlement
            .rows
            .iter()
            .filter(move |r| !legs().any(|l| l.account == r.account))
            .map(|r| SettledPosition {
                account: r.account,
                leg: None,
                q: r.q,
                amount: r.transfer,
            });
        legs()
            .map(|l| SettledPosition {
                account: l.account,
                leg: Some(l.leg),
                q: l.q,
                amount: l.transfer,
            })
            .chain(net)
    }
}

// `carried` and `legs` are printed only when set, so the debug text of a record of a
// window the run opened, which test fingerprints hash, is the text before
// it existed.
impl std::fmt::Debug for ExpiryRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("ExpiryRecord");
        d.field("expiry", &self.expiry)
            .field("price", &self.price)
            .field("samples", &self.samples)
            .field("fixings", &self.fixings);
        if let Some(carried) = self.carried {
            d.field("carried", &carried);
        }
        d.field("stale_count", &self.stale_count)
            .field("settlements", &self.settlements);
        if !self.legs.is_empty() {
            d.field("legs", &self.legs);
        }
        d.finish()
    }
}

/// What [`expire`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiryOutcome {
    /// The instruments of the expiry, in id order, now `Expired`.
    pub instruments: Vec<InstrumentId>,
    /// The mass cancels, with their L2 deltas.
    pub outputs: Vec<CoreOutput>,
    /// The record.
    pub record: ExpiryRecord,
}

/// Settles expiry `T = t` (sub-step 2.6). `seq` is the input of the step.
///
/// # Errors
///
/// [`LifecycleError::NotDue`] unless `t` is the expiry and every fixing is
/// recorded; ledger and reference errors.
pub fn expire<A: Admission>(
    venue: &mut LedgeredExchange<A>,
    refs: &ReferenceEngine,
    decimals: &PublicationDecimals,
    seq: Seq,
    t: SimTime,
) -> Result<ExpiryOutcome, LifecycleError> {
    let not_due = |reason| LifecycleError::NotDue {
        expiry: t,
        t,
        reason,
    };
    let window = refs
        .fixings(t)
        .ok_or(not_due("no window has this expiry"))?;
    let price = window
        .settlement(decimals)?
        .ok_or(not_due("a fixing is still open"))?;
    let router = venue.exchange().router();
    let ids: Vec<InstrumentId> = (0..router.len())
        .filter_map(|n| u32::try_from(n).ok().map(InstrumentId))
        .filter(|id| {
            router.slot(*id).is_some_and(|slot| {
                slot.status != InstrumentStatus::Expired
                    && slot.spec.spec().dated.is_some_and(|d| d.expiry == t)
            })
        })
        .collect();
    let mut outputs = Vec::new();
    for id in &ids {
        let exchange = venue.exchange_mut();
        exchange
            .router_mut()
            .set_status(*id, InstrumentStatus::Settling);
        outputs.extend(exchange.cancel_all(seq, *id, CancelReason::MassCancel));
    }
    let mut settlements = Vec::new();
    let mut legs = Vec::new();
    for id in &ids {
        let applied = venue.ledger_mut().apply(&LedgerInput::Settle {
            seq,
            t,
            instrument: *id,
            expiry: t,
            price,
        })?;
        if let Some(record) = applied.settlement {
            settlements.push(record);
        }
        legs.extend(applied.settled_legs);
        venue
            .exchange_mut()
            .router_mut()
            .set_status(*id, InstrumentStatus::Expired);
    }
    Ok(ExpiryOutcome {
        instruments: ids,
        outputs,
        record: ExpiryRecord {
            expiry: t,
            price,
            samples: window.samples(),
            fixings: window.fixed().to_vec(),
            carried: Some(window.carried()).filter(|c| c.0 > 0),
            stale_count: refs.stale_count(),
            settlements,
            legs,
        },
    })
}

/// Releases the state of a settled expiry at the end of sub-step 2.6
/// (ECON 3.10), in id order: the order table must hold no order of the
/// instrument, the book is dropped, the flat positions move to the closed
/// set, and the reference state of the expiry is dropped. It emits no
/// output and changes no balance.
///
/// # Errors
///
/// [`LifecycleError::OrderLeft`], [`LifecycleError::Release`] and
/// [`LifecycleError::Ledger`]; each halts the run.
pub fn release<A: Admission>(
    venue: &mut LedgeredExchange<A>,
    refs: &mut ReferenceEngine,
    expiry: SimTime,
    ids: &[InstrumentId],
) -> Result<(), LifecycleError> {
    for id in ids {
        if !venue.exchange().table().of_instrument(*id).is_empty() {
            return Err(LifecycleError::OrderLeft(*id));
        }
        venue.exchange_mut().router_mut().release(*id)?;
        venue.ledger_mut().release(*id)?;
    }
    refs.release(expiry, ids);
    Ok(())
}
