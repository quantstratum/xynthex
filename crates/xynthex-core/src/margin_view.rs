//! The read interface margin-rs uses (XM3-10, N-MG1, ADR 0009 and 0014).
//!
//! [`MarginView`] is one account at one input `seq`: its collateral view
//! (ECON 11.1: `im`, `mm`, `state`, `debt` among the rest), its positions
//! with their published marks and basis, and its resting orders. margin-rs
//! reads values only and never writes a balance (ADR 0009): every adapter
//! here takes the view by reference and returns margin-rs values.
//!
//! Identifiers cross as fixed-width decimal strings (ADR 0014 section 4),
//! so margin-rs's string order of ids is the core's numeric order.

use crate::ledger::collateral::CollateralView;
use crate::orders::Side;
use margin_rs::initial_margin::{ExposurePosition, ExposureView, InitialMarginModel, ProductKind};
use margin_rs::instrument::ContractSize;
use margin_rs::{Asset, MarginError};
use xynthex_types::{AccountId, Decimal, InstrumentId, InstrumentKind, Lots, OrderId, Seq, Ticks};

/// One open position as the core holds it (ECON 10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PositionLine {
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its kind.
    pub kind: InstrumentKind,
    /// Signed contracts `Qc = Q * lot`.
    pub contracts: Decimal,
    /// Contract size `M`.
    pub multiplier: Decimal,
    /// The published mark, if any (spot has the index).
    pub mark: Option<Decimal>,
    /// Basis in cash quanta.
    pub basis: i128,
}

/// One resting order (a reservation of ECON 11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    /// The order.
    pub order: OrderId,
    /// The instrument.
    pub instrument: InstrumentId,
    /// Its side.
    pub side: Side,
    /// Open quantity.
    pub leaves: Lots,
    /// Its limit.
    pub limit: Ticks,
}

/// One account at one input: the view, the positions and the reservations
/// all after input `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarginView {
    /// The input after which the view is taken.
    pub seq: Seq,
    /// The collateral view (ECON 11.1).
    pub view: CollateralView,
    /// Open positions, in instrument order.
    pub positions: Vec<PositionLine>,
    /// Resting orders, in order id order.
    pub reservations: Vec<Reservation>,
}

/// Width of a fixed-width identifier: every `u32` fits.
const ID_WIDTH: usize = 10;

/// An id as a fixed-width decimal string, so string order is numeric
/// order.
#[must_use]
pub fn id_string(id: u32) -> String {
    format!("{id:0ID_WIDTH$}")
}

/// The margin-rs instrument id of `id`.
///
/// # Errors
///
/// margin-rs's validation (never for a fixed-width decimal).
pub fn instrument_id(id: InstrumentId) -> Result<margin_rs::InstrumentId, MarginError> {
    margin_rs::InstrumentId::new(id_string(id.get()))
}

/// The margin-rs account id of `account`.
///
/// # Errors
///
/// margin-rs's validation (never for a fixed-width decimal).
pub fn account_id(account: AccountId) -> Result<margin_rs::AccountId, MarginError> {
    margin_rs::AccountId::new(id_string(account.get()))
}

/// The product kind margin-rs uses for a core kind; `None` for spot, which
/// carries no position margin.
#[must_use]
pub const fn product(kind: InstrumentKind) -> Option<ProductKind> {
    match kind {
        InstrumentKind::Spot => None,
        InstrumentKind::Future => Some(ProductKind::LinearFuture),
        InstrumentKind::Perpetual => Some(ProductKind::LinearPerpetual),
        InstrumentKind::Option { .. } => Some(ProductKind::Option),
    }
}

/// The margin-rs exposure of the view's positions of the kinds `keep`
/// accepts, settled in `usdc`, at venue `venue`.
///
/// # Errors
///
/// margin-rs's validation, or a position without a mark.
pub fn exposure(
    view: &MarginView,
    venue: &str,
    usdc: &Asset,
    keep: impl Fn(InstrumentKind) -> bool,
) -> Result<ExposureView, MarginError> {
    let mut positions = Vec::new();
    for p in &view.positions {
        let Some(product) = product(p.kind).filter(|_| keep(p.kind)) else {
            continue;
        };
        let mark = p.mark.ok_or_else(|| {
            MarginError::invalid_input("mark", "a position has no published mark")
        })?;
        positions.push(ExposurePosition {
            instrument: instrument_id(p.instrument)?,
            product,
            settlement: usdc.clone(),
            contracts: p.contracts,
            size: ContractSize::Multiplier(p.multiplier),
            mark,
        });
    }
    Ok(ExposureView {
        account: account_id(view.view.account)?,
        venue: margin_rs::VenueId::new(venue)?,
        positions,
    })
}

/// margin-rs `linear-im/1` on the futures and perpetuals of the view, with
/// requirements rounded to `scale` decimals (the cash quantum).
///
/// # Errors
///
/// margin-rs errors.
pub fn linear_im_v1(
    view: &MarginView,
    scale: u32,
) -> Result<margin_rs::initial_margin::MarginRequirement, MarginError> {
    let usdc = Asset::new("USDC")?;
    let rule = margin_rs::rules::TieredLinearIm::linear_v1(usdc.clone(), scale)?;
    let linear =
        |k: InstrumentKind| matches!(k, InstrumentKind::Future | InstrumentKind::Perpetual);
    rule.requirement(&exposure(view, "xvenue", &usdc, linear)?)
}
