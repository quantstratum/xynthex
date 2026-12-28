//! A stored report (S7 record) as an SBE order entry frame
//! (`docs/design/gateway.md` 13.6.4; XM4-13b): a pure function of the
//! record, so a replayed report equals the live one byte for byte except
//! `replayed`. Reasons are S1 numbers from `xynthex_gateway::s1`.

use ironsbe_core::error::EncodeError;
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::{PositionSide, Side};
use xynthex_core::outputs::{CancelReason, CoreOutput, Liquidity, Terminal};
use xynthex_core::sessions::CloseReason;
use xynthex_core::triggers::{
    TriggerCancelReason, TriggerChild, TriggerEvent, TriggerOp, TriggerReject, TriggerSource,
};
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::reports::{AsOf, OrderStatus, Record};
use xynthex_gateway::s1;
use xynthex_types::{Decimal, InstrumentId, Ticks};

use crate::codec;
use crate::encode::MAX_FRAME;
use crate::orders::req_ref_of;
use crate::values;

/// `k_cash` of an instrument, to state `cumCash` in quanta.
pub trait CashScale {
    /// `k_cash` of `instrument`, if known.
    fn k_cash(&self, instrument: InstrumentId) -> Option<u128>;
}

impl<F: Fn(InstrumentId) -> Option<u128>> CashScale for F {
    fn k_cash(&self, instrument: InstrumentId) -> Option<u128> {
        self(instrument)
    }
}

/// `status`: 0 `New`, 1 `PartiallyFilled`, 2 `Filled`, 3 `Cancelled`,
/// 4 `Rejected`, 5 `Replaced` (13.6.4).
const fn status(s: OrderStatus) -> u8 {
    match s {
        OrderStatus::New => 0,
        OrderStatus::PartiallyFilled => 1,
        OrderStatus::Filled => 2,
        OrderStatus::Cancelled(_) => 3,
    }
}

/// `cancelReason`, numbered from 0 in the core order plus `SessionClose`
/// (13.1).
#[must_use]
pub const fn cancel_reason(r: CancelReason) -> u8 {
    match r {
        CancelReason::Requested => 0,
        CancelReason::IocRemainder => 1,
        CancelReason::EngineAbort => 2,
        CancelReason::ResidualRefused => 3,
        CancelReason::SelfTradePrevention => 4,
        CancelReason::MassCancel => 5,
        CancelReason::Liquidation => 6,
        CancelReason::AutoDeleverage => 7,
        CancelReason::ReplaceRejected => 8,
        CancelReason::SessionClose => 9,
        CancelReason::ReduceOnly => 10,
        CancelReason::PriceBand => CANCEL_PRICE_BAND,
    }
}

/// `cancelReason` 11, `Expired`: a resting order cancelled by the
/// settlement of its instrument's expiry (ADR 0025). The core records it
/// as a mass cancel of the expiry input; the record says so
/// (`Record::expired`).
pub const CANCEL_EXPIRED: u8 = 11;

/// `cancelReason` 12, `PriceBand`: the unfilled remainder of a market
/// order, an IOC or a FOK that the price band clipped (ADR 0027).
pub const CANCEL_PRICE_BAND: u8 = 12;

/// `closeReason`, numbered from 0 in the core order.
#[must_use]
pub const fn close_reason(r: CloseReason) -> u8 {
    match r {
        CloseReason::Logout => 0,
        CloseReason::Disconnect => 1,
        CloseReason::HeartbeatTimeout => 2,
        CloseReason::SlowConsumer => 3,
        CloseReason::Operator => 4,
    }
}

/// `outcome`: 0 none (`Started`), then the core `Outcome` variants from 1.
#[must_use]
pub const fn outcome(o: Outcome) -> u8 {
    match o {
        Outcome::Recovered => 1,
        Outcome::Open => 2,
        Outcome::Uncovered => 3,
        Outcome::PlanUnavailable => 4,
        Outcome::ClosedCovered => 5,
        Outcome::ClosedByAdl => 6,
    }
}

/// The book's code of a `BookRefused` (its `subCode`), else 0.
fn sub_code(r: &xynthex_core::outputs::RejectReason) -> u16 {
    match r {
        xynthex_core::outputs::RejectReason::Book(b) => b.as_u16(),
        _ => 0,
    }
}

/// The as-of fields on the wire.
#[derive(Clone, Copy)]
struct Wire {
    order: u64,
    cl: u64,
    instrument: u32,
    side: u8,
    position_side: u8,
    cum_qty: u64,
    cum_cash: i128,
    leaves: u64,
    status: u8,
}

/// Why a report was not rendered.
#[derive(Debug)]
pub enum RenderError {
    /// The frame does not fit (never for these templates).
    Encode(EncodeError),
    /// The order has fills but its instrument's `k_cash` is not known (or
    /// `cumCash` in quanta overflows): the report is refused, never sent
    /// with a made-up `cumCash`.
    UnknownScale(InstrumentId),
}

impl From<EncodeError> for RenderError {
    fn from(e: EncodeError) -> Self {
        Self::Encode(e)
    }
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Encode(e) => write!(f, "encode: {e}"),
            Self::UnknownScale(i) => write!(f, "no k_cash for instrument {}", i.0),
        }
    }
}

impl std::error::Error for RenderError {}

/// The as-of fields; `None` when the order has fills and its `cumCash` in
/// quanta cannot be stated (no `k_cash`, or an overflow). With no fills
/// `cumCash` is 0 whatever the scale.
fn as_of(a: &AsOf, scale: &dyn CashScale) -> Option<Wire> {
    let quanta = if a.cum_cash == 0 {
        0
    } else {
        scale
            .k_cash(a.instrument)
            .and_then(|k| a.cum_cash.checked_mul(k))
            .and_then(|q| i128::try_from(q).ok())?
    };
    Some(Wire {
        order: a.order.0,
        cl: a.cl_ord_id.0,
        instrument: a.instrument.0,
        side: values::side(a.side),
        position_side: values::position_side(a.leg),
        cum_qty: a.cum_qty,
        // A buy pays: negative cash.
        cum_cash: if matches!(a.side, Side::Buy) {
            -quanta
        } else {
            quanta
        },
        leaves: a.leaves.0,
        status: status(a.status),
    })
}

/// A rejected new order or a reject with no order: from the request.
fn no_order(r: &Record, order: u64, cl: u64) -> Wire {
    let q = r.request_ref.as_ref();
    // A refused trigger child has no request: its trigger names both.
    let t = r.trigger.map(|t| t.trigger);
    Wire {
        order,
        cl,
        instrument: q
            .and_then(|q| q.instrument)
            .or(t.map(|t| t.instrument))
            .map_or(0, |i| i.0),
        side: q
            .and_then(|q| q.side)
            .or(t.map(|t| t.side))
            .map_or(0, values::side),
        position_side: values::position_side(r.requested_leg()),
        cum_qty: 0,
        cum_cash: 0,
        leaves: 0,
        status: 4,
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const fn split(v: i128) -> (u64, i64) {
    (v as u64, (v >> 64) as i64)
}

#[allow(clippy::cast_possible_truncation)]
const fn split_ticks(t: Ticks) -> (u64, u64) {
    (t.0 as u64, (t.0 >> 64) as u64)
}

/// Writes the common and as-of fields of a report on an order.
macro_rules! common {
    ($e:expr, $r:expr, $replayed:expr) => {{
        $e.set_acct_seq($r.acct_seq)
            .set_seq($r.seq)
            .set_index($r.index)
            .set_t($r.t.0)
            .set_session($r.owner_session)
            .set_replayed(u8::from($replayed));
    }};
}

macro_rules! order {
    ($e:expr, $w:expr) => {{
        let w = $w;
        $e.set_order_id(w.order)
            .set_cl_ord_id(w.cl)
            .set_instrument(w.instrument)
            .set_side(w.side)
            .set_position_side(w.position_side)
            .set_cum_qty(w.cum_qty)
            .set_leaves(w.leaves)
            .set_status(w.status);
        let (lo, hi) = split(w.cum_cash);
        $e.set_cum_cash().set_lo(lo).set_hi(hi);
    }};
}

macro_rules! response {
    ($e:expr, $r:expr) => {{
        $e.set_req_ref(req_ref_of($r))
            .set_req_session($r.requesting_session.map_or(0, |s| s.0));
    }};
}

/// The frame of `r`, or `None` for an output SBE order entry does not
/// carry (a posting, a level, a trade, a session open).
///
/// # Errors
///
/// [`RenderError::UnknownScale`] for an order with fills whose `k_cash`
/// is not known; [`RenderError::Encode`] if the frame does not fit (never
/// for these templates).
#[allow(clippy::too_many_lines)] // one arm per output, as in 13.6.4
pub fn record(
    r: &Record,
    replayed: bool,
    scale: &dyn CashScale,
) -> Result<Option<Vec<u8>>, RenderError> {
    let mut b = vec![0u8; MAX_FRAME];
    let a = match r.as_of.as_ref() {
        Some(a) => Some(as_of(a, scale).ok_or(RenderError::UnknownScale(a.instrument))?),
        None => None,
    };
    let n = match &r.output {
        VenueOutput::Core(CoreOutput::Accepted { limit, .. }) => {
            let Some(w) = a else { return Ok(None) };
            let mut e = codec::OrderAcceptedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            response!(e, r);
            let (lo, hi) = split_ticks(*limit);
            e.set_limit().set_lo(lo).set_hi(hi);
            e.set_display_qty(r.as_of.as_ref().and_then(|a| a.display).map_or(0, |d| d.0));
            e.finish()
        }
        VenueOutput::Core(CoreOutput::Rejected {
            cl_ord_id, reason, ..
        }) => {
            let why = r.reject_reason(reason);
            let w = a.unwrap_or_else(|| no_order(r, 0, cl_ord_id.0));
            let mut e = codec::OrderRejectedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            response!(e, r);
            e.set_reason(why.name.number())
                .set_sub_code(sub_code(reason));
            e.try_set_text(why.suffix.unwrap_or_default().as_bytes())?;
            e.finish()?
        }
        VenueOutput::Core(CoreOutput::Fill(f)) => {
            let Some(w) = a else { return Ok(None) };
            let mut e = codec::FillEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            e.set_trade_id(f.trade.0)
                .set_liquidity(match f.liquidity {
                    Liquidity::Maker => 0,
                    Liquidity::Taker => 1,
                })
                .set_qty(f.qty.0);
            let (lo, hi) = split_ticks(f.price);
            e.set_price().set_lo(lo).set_hi(hi);
            let (lo, hi) = split(f.fee);
            e.set_fee().set_lo(lo).set_hi(hi);
            e.finish()
        }
        VenueOutput::Core(CoreOutput::Done { terminal, .. }) => {
            let Some(w) = a else { return Ok(None) };
            let mut e = codec::OrderDoneEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            // Since version 5: the request that ended the order, both 0
            // when none did.
            response!(e, r);
            match terminal {
                Terminal::Filled => e.set_terminal(0).set_cancel_reason(0),
                // ADR 0025: the settlement's cancel of a resting order.
                Terminal::Cancelled(_) if r.expired => {
                    e.set_terminal(1).set_cancel_reason(CANCEL_EXPIRED)
                }
                Terminal::Cancelled(c) => e.set_terminal(1).set_cancel_reason(cancel_reason(*c)),
            };
            e.finish()
        }
        VenueOutput::Core(CoreOutput::Replaced { price, qty, .. }) => {
            let Some(w) = a else { return Ok(None) };
            let mut e = codec::OrderReplacedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            response!(e, r);
            let (lo, hi) = split_ticks(*price);
            e.set_price().set_lo(lo).set_hi(hi);
            e.set_qty(qty.0);
            e.finish()
        }
        VenueOutput::Core(CoreOutput::ReplaceRejected { order, reason, .. }) => {
            let why = s1::Reason::from(reason);
            let code = match reason {
                xynthex_core::outputs::ReplaceReject::Book(inner) => sub_code(inner),
                _ => 0,
            };
            let w = a.unwrap_or_else(|| no_order(r, order.0, 0));
            let mut e = codec::ReplaceRejectedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            response!(e, r);
            e.set_reason(why.name.number()).set_sub_code(code);
            e.finish()
        }
        VenueOutput::Core(CoreOutput::CancelRejected { order, reason, .. }) => {
            let why = s1::Reason::from(*reason);
            let w = a.unwrap_or_else(|| no_order(r, order.0, 0));
            let mut e = codec::CancelRejectedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            order!(e, w);
            response!(e, r);
            e.set_reason(why.name.number());
            e.finish()
        }
        // Issue #22: one `MassCancelReport` (130) for both outcomes;
        // `outcome` 0 applied (with the counts), 1 rejected (with the S1
        // `reason`).
        VenueOutput::Core(
            o @ (CoreOutput::MassCancelled(_) | CoreOutput::MassCancelRejected { .. }),
        ) => {
            let (m, outcome, orders, triggers, reason) = match o {
                CoreOutput::MassCancelled(x) => (&x.command, 0, x.orders, x.triggers, 0),
                CoreOutput::MassCancelRejected { command, reason } => {
                    (command, 1, 0, 0, s1::Reason::from(*reason).name.number())
                }
                _ => return Ok(None),
            };
            let mut e = codec::MassCancelReportEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            response!(e, r);
            e.set_scope(u8::from(m.instrument.is_some()))
                .set_instrument(m.instrument.map_or(0, |i| i.0))
                .set_side(m.side.map_or(2, values::side))
                .set_triggers(u8::from(m.triggers))
                .set_outcome(outcome)
                .set_orders(orders)
                .set_triggers_cancelled(triggers)
                .set_reason(reason);
            e.finish()
        }
        VenueOutput::Core(CoreOutput::AdlClose(adl)) => {
            let mut e = codec::AdlCloseEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            // A hedged account's close is of the leg on the net side.
            let leg = r.legs.and(r.position_side).map(|s| match s {
                Side::Buy => PositionSide::Long,
                Side::Sell => PositionSide::Short,
            });
            e.set_position_side(values::position_side(leg));
            e.set_instrument(adl.instrument.0)
                .set_side(values::side(r.position_side.unwrap_or(Side::Buy)))
                .set_lots(adl.lots.0)
                .set_position(adl.position)
                .set_at_mark(u8::from(adl.at_mark));
            let (lo, hi) = split(adl.cash);
            e.set_cash().set_lo(lo).set_hi(hi);
            e.finish()
        }
        VenueOutput::SessionClosed {
            reason, cancelled, ..
        } => {
            let mut e = codec::SessionClosedEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            e.set_close_reason(close_reason(*reason))
                .set_cancelled(*cancelled);
            e.finish()
        }
        VenueOutput::Liquidation(l) => {
            let (state, out) = match l {
                LiquidationRecord::Started(_) => (0, 0),
                // A pass that left work: still started, with its outcome.
                LiquidationRecord::Ended { outcome: o, .. } => (u8::from(o.ends()), outcome(*o)),
                #[allow(unreachable_patterns)]
                _ => return Ok(None),
            };
            let mut e = codec::LiquidationStatusEncoder::wrap(&mut b, 0)?;
            common!(e, r, replayed);
            e.set_state(state).set_outcome(out);
            e.finish()
        }
        VenueOutput::Trigger(event) => trigger(&mut b, r, replayed, event)?,
        _ => return Ok(None),
    };
    b.truncate(n);
    Ok(Some(b))
}

/// `source` on the wire (13.6.3): 0 last, 1 mark, 2 index.
#[must_use]
pub const fn trigger_source(s: TriggerSource) -> u8 {
    match s {
        TriggerSource::Last => 0,
        TriggerSource::Mark => 1,
        TriggerSource::Index => 2,
    }
}

/// `op` on the wire: 0 at or above, 1 at or below.
#[must_use]
pub const fn trigger_op(o: TriggerOp) -> u8 {
    match o {
        TriggerOp::AtOrAbove => 0,
        TriggerOp::AtOrBelow => 1,
    }
}

/// `TriggerCancelled.reason`: 0 requested, 1 liquidation, 2 reduce only,
/// 3 OCO, 4 expired, 5 session closed.
#[must_use]
pub const fn trigger_cancel_reason(r: TriggerCancelReason) -> u8 {
    match r {
        TriggerCancelReason::Requested => 0,
        TriggerCancelReason::Liquidation => 1,
        TriggerCancelReason::ReduceOnly => 2,
        TriggerCancelReason::Oco => 3,
        TriggerCancelReason::Expired => 4,
        TriggerCancelReason::SessionClosed => 5,
    }
}

/// `TriggerRejected.reason`: 0 unknown account, 1 unknown instrument,
/// 2 invalid, 3 duplicate client id, 4 unknown trigger, 5 not owner,
/// 6 the session's checks, 7 the quantity, 8 the leg the position mode
/// refuses (ADR 0028; a trigger that named none is 2, see `trigger`).
#[must_use]
pub const fn trigger_reject(r: TriggerReject) -> u8 {
    match r {
        TriggerReject::UnknownAccount => 0,
        TriggerReject::UnknownInstrument => 1,
        TriggerReject::Invalid => 2,
        TriggerReject::DuplicateClOrdId => 3,
        TriggerReject::UnknownTrigger => 4,
        TriggerReject::NotOwner => 5,
        TriggerReject::Session => 6,
        TriggerReject::QuantityOutOfRange => 7,
        TriggerReject::PositionSide => 8,
    }
}

/// The frame of a trigger report (templates 125 to 129, schema version 3):
/// its length.
fn trigger(
    b: &mut [u8],
    r: &Record,
    replayed: bool,
    event: &TriggerEvent,
) -> Result<usize, RenderError> {
    Ok(match event {
        TriggerEvent::Accepted { id, trigger: p } => {
            let mut e = codec::TriggerAcceptedEncoder::wrap(b, 0)?;
            common!(e, r, replayed);
            response!(e, r);
            let (ord_type, price, tif) = match p.child {
                TriggerChild::Market => (1, Ticks(0), 0),
                TriggerChild::Limit { price, tif } => (0, price, values::tif(tif)),
            };
            e.set_trigger_id(id.0)
                .set_cl_ord_id(p.cl_ord_id.0)
                .set_instrument(p.instrument.0)
                .set_side(values::side(p.side))
                .set_position_side(values::position_side(p.leg))
                .set_qty(p.qty.0)
                .set_source(trigger_source(p.source))
                .set_op(trigger_op(p.op))
                .set_ord_type(ord_type)
                .set_tif(tif)
                .set_reduce_only(u8::from(p.reduce_only))
                .set_oco(p.oco.unwrap_or(0));
            let (lo, hi) = split_ticks(p.level);
            e.set_level().set_lo(lo).set_hi(hi);
            let (lo, hi) = split_ticks(price);
            e.set_price().set_lo(lo).set_hi(hi);
            e.finish()
        }
        TriggerEvent::Rejected {
            cl_ord_id, reason, ..
        } => {
            let mut e = codec::TriggerRejectedEncoder::wrap(b, 0)?;
            common!(e, r, replayed);
            response!(e, r);
            // As a refused order (`Record::reject_reason`): a trigger that
            // named no leg reads what it always did.
            let why = match reason {
                TriggerReject::PositionSide if r.requested_leg().is_none() => {
                    TriggerReject::Invalid
                }
                other => *other,
            };
            e.set_cl_ord_id(cl_ord_id.0).set_reason(trigger_reject(why));
            e.finish()
        }
        TriggerEvent::Fired { id, child, qty, .. } => {
            let mut e = codec::TriggerFiredEncoder::wrap(b, 0)?;
            common!(e, r, replayed);
            e.set_trigger_id(id.0).set_cl_ord_id(child.0).set_qty(qty.0);
            e.finish()
        }
        TriggerEvent::Cancelled { id, reason, .. } => {
            let mut e = codec::TriggerCancelledEncoder::wrap(b, 0)?;
            common!(e, r, replayed);
            response!(e, r);
            e.set_trigger_id(id.0)
                .set_reason(trigger_cancel_reason(*reason));
            e.finish()
        }
        TriggerEvent::Deferred { id } => {
            let mut e = codec::TriggerDeferredEncoder::wrap(b, 0)?;
            common!(e, r, replayed);
            e.set_trigger_id(id.0);
            e.finish()
        }
    })
}

/// `SessionInfo` (110).
///
/// # Errors
///
/// As [`record`].
pub fn session_info(
    session: u32,
    account: u32,
    cod: u8,
    cash_decimals: u32,
    xyz_quantum: Decimal,
) -> Result<Vec<u8>, EncodeError> {
    let mut b = vec![0u8; 256];
    let mut e = codec::SessionInfoEncoder::wrap(&mut b, 0)?;
    e.set_session(session)
        .set_account(account)
        .set_cod(cod)
        .set_cash_decimals(cash_decimals);
    let m = xyz_quantum.mantissa();
    let (lo, hi) = split(m);
    e.set_xyz_quantum()
        .set_lo(lo)
        .set_hi(hi)
        .set_scale(u8::try_from(xyz_quantum.scale()).unwrap_or(28));
    let n = e.finish();
    b.truncate(n);
    Ok(b)
}

/// `EdgeReject` (118) of a refusal.
///
/// # Errors
///
/// As [`record`].
pub fn edge_reject(r: &crate::orders::EdgeRefusal) -> Result<Vec<u8>, EncodeError> {
    let mut b = vec![0u8; 256];
    let mut e = codec::EdgeRejectEncoder::wrap(&mut b, 0)?;
    e.set_ref_template(r.ref_template)
        .set_req_ref(r.req_ref)
        .set_cl_ord_id(r.cl_ord_id)
        .set_order_id(r.order_id)
        .set_reason(r.reason.number());
    e.try_set_text(b"")?;
    let n = e.finish()?;
    b.truncate(n);
    Ok(b)
}

/// `ReplayGap` (119).
///
/// # Errors
///
/// As [`record`].
pub fn replay_gap(oldest: u64) -> Result<Vec<u8>, EncodeError> {
    let mut b = vec![0u8; 64];
    let mut e = codec::ReplayGapEncoder::wrap(&mut b, 0)?;
    e.set_oldest(oldest);
    let n = e.finish();
    b.truncate(n);
    Ok(b)
}

/// `ReplayComplete` (120).
///
/// # Errors
///
/// As [`record`].
pub fn replay_complete(through: u64, latest: u64) -> Result<Vec<u8>, EncodeError> {
    let mut b = vec![0u8; 64];
    let mut e = codec::ReplayCompleteEncoder::wrap(&mut b, 0)?;
    e.set_through(through).set_latest(latest);
    let n = e.finish();
    b.truncate(n);
    Ok(b)
}

/// `RunEnded` (124, `OrderRunEnded` in the schema).
///
/// # Errors
///
/// As [`record`].
pub fn run_ended(feed_seq: u64) -> Result<Vec<u8>, EncodeError> {
    let mut b = vec![0u8; 64];
    let mut e = codec::OrderRunEndedEncoder::wrap(&mut b, 0)?;
    e.set_feed_seq(feed_seq);
    let n = e.finish();
    b.truncate(n);
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_core::orders::Owner;
    use xynthex_types::{ClOrdId, Lots, OrderId, SessionId, SimTime};

    /// An `OrderAccepted` record of an order with `cum_cash` ticks times
    /// lots filled.
    fn accepted(cum_cash: u128) -> Record {
        let instrument = InstrumentId(7);
        Record {
            acct_seq: 1,
            seq: 1,
            index: 0,
            t: SimTime(0),
            output: VenueOutput::Core(CoreOutput::Accepted {
                order: OrderId(1),
                owner: Owner::Session(SessionId(1)),
                cl_ord_id: ClOrdId(1),
                instrument,
                limit: Ticks(100),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            }),
            owner_session: 1,
            requesting_session: Some(SessionId(1)),
            request_ref: None,
            as_of: Some(AsOf {
                order: OrderId(1),
                owner_session: 1,
                instrument,
                side: Side::Buy,
                leg: None,
                display: None,
                cl_ord_id: ClOrdId(1),
                cum_qty: u64::from(cum_cash > 0),
                cum_cash,
                leaves: Lots(1),
                status: OrderStatus::New,
            }),
            position_side: None,
            legs: None,
            trigger: None,
            expired: false,
        }
    }

    /// An order with fills whose `k_cash` is not known is
    /// refused, never rendered with a made-up `cumCash`; with no fills the
    /// scale is not needed; with the scale the report renders.
    #[test]
    fn an_unknown_scale_refuses_a_report_with_fills() {
        let unknown = |_: InstrumentId| None;
        assert!(matches!(
            record(&accepted(5), false, &unknown),
            Err(RenderError::UnknownScale(InstrumentId(7)))
        ));
        assert!(matches!(record(&accepted(0), false, &unknown), Ok(Some(_))));
        let known = |_: InstrumentId| Some(10);
        let f = record(&accepted(5), false, &known)
            .expect("rendered")
            .expect("a frame");
        let d = <codec::OrderAcceptedDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        let c = d.cum_cash();
        assert_eq!((c.lo(), c.hi()), (u64::MAX - 49, -1), "a buy pays 5 x 10");
    }

    /// The request reference of a `NewOrder` or a `PlaceTrigger` on `leg`.
    fn asked(leg: Option<PositionSide>) -> Option<xynthex_gateway::RequestRef> {
        Some(xynthex_gateway::RequestRef {
            opaque: crate::orders::sbe_ref(9),
            instrument: Some(InstrumentId(7)),
            side: Some(Side::Sell),
            leg,
        })
    }

    /// ADR 0028: an order the position mode refuses is `PositionSide` when
    /// it named a leg and `Unsupported` when it named none, as a client
    /// older than version 5 has always read it. A trigger likewise: 8 or
    /// `Invalid` (2).
    #[test]
    fn a_refusal_of_the_position_mode_depends_on_the_leg_named() {
        use ironsbe_core::decoder::SbeDecoder;
        let known = |_: InstrumentId| Some(10);
        for (leg, reason, trigger, side) in [
            (None, s1::S1::Unsupported, 2, 0),
            (Some(PositionSide::Long), s1::S1::PositionSide, 8, 1),
            (Some(PositionSide::Short), s1::S1::PositionSide, 8, 2),
        ] {
            let mut r = accepted(0);
            r.as_of = None;
            r.request_ref = asked(leg);
            r.output = VenueOutput::Core(CoreOutput::Rejected {
                owner: Owner::Session(SessionId(1)),
                cl_ord_id: ClOrdId(1),
                reason: xynthex_core::outputs::RejectReason::PositionSide,
            });
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let d = codec::OrderRejectedDecoder::decode(&f).expect("decode");
            assert_eq!(
                (d.reason(), d.position_side()),
                (reason.number(), Some(side))
            );
            assert_eq!(d.text().expect("text"), b"", "after the longer block");
            r.output = VenueOutput::Trigger(TriggerEvent::Rejected {
                account: xynthex_types::AccountId(1),
                cl_ord_id: ClOrdId(1),
                reason: TriggerReject::PositionSide,
            });
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let d = codec::TriggerRejectedDecoder::decode(&f).expect("decode");
            assert_eq!(d.reason(), trigger);
        }
    }

    /// ADR 0028, version 5: every report on an order and the ADL close tell
    /// the leg, 0 for an account in one way mode, at the end of the block,
    /// so the fields of version 4 stay where they were. `OrderDone` also
    /// names the request that ended the order, 0 and 0 when none did.
    #[test]
    fn the_reports_tell_the_leg_and_the_request() {
        use ironsbe_core::decoder::SbeDecoder;
        use xynthex_core::outputs::{AdlFill, CancelReject, ReplaceReject};
        use xynthex_types::AccountId;
        let known = |_: InstrumentId| Some(10);
        let (order, owner) = (OrderId(1), Owner::Session(SessionId(1)));
        for (leg, side) in [
            (None, 0),
            (Some(PositionSide::Long), 1),
            (Some(PositionSide::Short), 2),
        ] {
            let frame = |output: CoreOutput, requested: bool| {
                let mut r = accepted(0);
                r.output = VenueOutput::Core(output);
                r.request_ref = requested.then(|| asked(None)).flatten();
                r.requesting_session = requested.then_some(SessionId(4));
                if let Some(a) = &mut r.as_of {
                    a.leg = leg;
                }
                record(&r, false, &known)
                    .expect("rendered")
                    .expect("a frame")
            };
            let VenueOutput::Core(new) = accepted(0).output else {
                panic!("a core output")
            };
            let f = frame(new, true);
            let d = codec::OrderAcceptedDecoder::decode(&f).expect("decode");
            assert_eq!((d.req_ref(), d.position_side()), (9, Some(side)));
            assert_eq!((f.len(), f[8 + 115]), (8 + 124, side));
            let done = CoreOutput::Done {
                order,
                terminal: Terminal::Cancelled(CancelReason::Requested),
            };
            for (requested, want) in [(true, (9, 4)), (false, (0, 0))] {
                let f = frame(done.clone(), requested);
                let d = codec::OrderDoneDecoder::decode(&f).expect("decode");
                assert_eq!((d.req_ref(), d.req_session()), (Some(want.0), Some(want.1)));
                assert_eq!((d.position_side(), d.cancel_reason()), (Some(side), 0));
                assert_eq!((f.len(), f[8 + 101]), (8 + 102, side));
            }
            let f = frame(
                CoreOutput::Replaced {
                    order,
                    owner,
                    price: Ticks(5),
                    qty: Lots(6),
                },
                true,
            );
            let d = codec::OrderReplacedDecoder::decode(&f).expect("decode");
            assert_eq!((d.qty(), d.position_side()), (6, Some(side)));
            let f = frame(
                CoreOutput::ReplaceRejected {
                    owner,
                    order,
                    reason: ReplaceReject::NotOwner,
                },
                true,
            );
            let d = codec::ReplaceRejectedDecoder::decode(&f).expect("decode");
            assert_eq!(d.position_side(), Some(side));
            let f = frame(
                CoreOutput::CancelRejected {
                    owner,
                    order,
                    reason: CancelReject::NotOwner,
                },
                true,
            );
            let d = codec::CancelRejectedDecoder::decode(&f).expect("decode");
            assert_eq!(d.position_side(), Some(side));
        }
        // The ADL close of a hedged account is of the leg on the net side;
        // that of a one way account names none.
        for (legs, side) in [
            (None, 0),
            (Some(xynthex_gateway::positions::LegLots::default()), 2),
        ] {
            let mut r = accepted(0);
            r.as_of = None;
            r.legs = legs;
            r.position_side = Some(Side::Sell);
            r.output = VenueOutput::Core(CoreOutput::AdlClose(AdlFill {
                exec: xynthex_types::ExecId {
                    seq: xynthex_types::Seq(1),
                    index: 0,
                },
                account: AccountId(1),
                instrument: InstrumentId(7),
                lots: Lots(2),
                position: -1,
                cash: 3,
                at_mark: true,
            }));
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let d = codec::AdlCloseDecoder::decode(&f).expect("decode");
            assert_eq!((d.side(), d.position_side()), (1, Some(side)));
        }
    }

    /// ADR 0031, version 6: an accepted iceberg order tells what it shows;
    /// 0 for one that shows whole.
    #[test]
    fn an_accepted_iceberg_tells_what_it_shows() {
        use ironsbe_core::decoder::SbeDecoder;
        for (display, told) in [(None, 0), (Some(Lots(4)), 4)] {
            let mut r = accepted(0);
            r.as_of = r.as_of.map(|a| AsOf { display, ..a });
            let f = record(&r, false, &|_: InstrumentId| Some(10))
                .expect("rendered")
                .expect("a frame");
            let d = codec::OrderAcceptedDecoder::decode(&f).expect("decode");
            assert_eq!(d.display_qty(), Some(told));
        }
    }

    /// A reader of version 4 finds its fields in a version 5 report: they
    /// did not move, and the variable part starts after the wire's block
    /// length. The reader of version 5 reads an older frame as naming none.
    #[test]
    fn a_version_4_frame_has_no_leg() {
        use ironsbe_core::decoder::SbeDecoder;
        let mut f = record(&accepted(0), false, &|_: InstrumentId| Some(10))
            .expect("rendered")
            .expect("a frame");
        f.truncate(8 + 115);
        f[0..2].copy_from_slice(&115_u16.to_le_bytes());
        f[6..8].copy_from_slice(&4_u16.to_le_bytes());
        let d = codec::OrderAcceptedDecoder::decode(&f).expect("decode");
        assert_eq!((d.limit().lo(), d.position_side()), (100, None));
    }

    /// ADR 0025: a settlement's cancel (a core `MassCancel` of the expiry
    /// input, marked `expired`) is `cancelReason` 11; another mass cancel
    /// keeps 5.
    #[test]
    fn a_settlement_cancel_is_expired() {
        use xynthex_core::outputs::{CancelReason, Terminal};
        let known = |_: InstrumentId| Some(10);
        for (expired, want) in [(true, CANCEL_EXPIRED), (false, 5)] {
            let mut r = accepted(0);
            r.output = VenueOutput::Core(CoreOutput::Done {
                order: OrderId(1),
                terminal: Terminal::Cancelled(CancelReason::MassCancel),
            });
            r.expired = expired;
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let d = <codec::OrderDoneDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
                .expect("decode");
            assert_eq!(d.cancel_reason(), want);
        }
    }

    /// ADR 0027: the remainder of an order the price band clipped is
    /// `cancelReason` 12.
    #[test]
    fn a_price_band_cancel_is_12() {
        use xynthex_core::outputs::{CancelReason, Terminal};
        assert_eq!(cancel_reason(CancelReason::PriceBand), CANCEL_PRICE_BAND);
        let known = |_: InstrumentId| Some(10);
        let mut r = accepted(0);
        r.output = VenueOutput::Core(CoreOutput::Done {
            order: OrderId(1),
            terminal: Terminal::Cancelled(CancelReason::PriceBand),
        });
        let f = record(&r, false, &known)
            .expect("rendered")
            .expect("a frame");
        let d = <codec::OrderDoneDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        assert_eq!(d.cancel_reason(), 12);
    }

    /// XM8-14: a fill report carries the fee the ledger charged that side,
    /// a rebate negative, in the `fee` field of schema version 2.
    #[test]
    fn a_fill_carries_its_fee() {
        use xynthex_core::outputs::{Fill, Liquidity};
        use xynthex_types::{AccountId, ExecId, Seq, TradeId};
        let known = |_: InstrumentId| Some(10);
        for fee in [5_042_i128, -100, 0] {
            let mut r = accepted(5);
            r.output = VenueOutput::Core(CoreOutput::Fill(Fill {
                exec: ExecId {
                    seq: Seq(1),
                    index: 0,
                },
                trade: TradeId(1),
                order: OrderId(1),
                account: AccountId(1),
                instrument: InstrumentId(7),
                side: Side::Buy,
                liquidity: Liquidity::Maker,
                price: Ticks(100),
                qty: Lots(1),
                leaves: Lots(0),
                fee,
                leg: None,
            }));
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let d = <codec::FillDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
                .expect("decode");
            assert_eq!(d.position_side(), Some(0), "a one way account");
            let got = d.fee().expect("a version 2 frame carries the fee");
            assert_eq!(
                i128::from(got.hi()) << 64 | i128::from(got.lo()),
                fee,
                "the fee round trips"
            );
        }
    }

    /// XM6-20: a `ReduceOnly` refusal carries `reason` 31 and no sub-code
    /// on `OrderRejected` and on `ReplaceRejected`.
    #[test]
    fn a_reduce_only_refusal_is_reason_31() {
        use xynthex_core::outputs::{AdmissionReject, RejectReason, ReplaceReject};
        let known = |_: InstrumentId| Some(10);
        let mut new = accepted(0);
        new.output = VenueOutput::Core(CoreOutput::Rejected {
            owner: Owner::Session(SessionId(1)),
            cl_ord_id: ClOrdId(1),
            reason: RejectReason::Admission(AdmissionReject::ReduceOnly),
        });
        let f = record(&new, false, &known)
            .expect("rendered")
            .expect("a frame");
        let d = <codec::OrderRejectedDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        assert_eq!((d.reason(), d.sub_code()), (31, 0));
        let mut rep = accepted(0);
        rep.output = VenueOutput::Core(CoreOutput::ReplaceRejected {
            owner: Owner::Session(SessionId(1)),
            order: OrderId(1),
            reason: ReplaceReject::Admission(AdmissionReject::ReduceOnly),
        });
        let f = record(&rep, false, &known)
            .expect("rendered")
            .expect("a frame");
        let d = <codec::ReplaceRejectedDecoder as ironsbe_core::decoder::SbeDecoder>::decode(&f)
            .expect("decode");
        assert_eq!((d.reason(), d.sub_code()), (31, 0));
    }

    /// Issue #22: both outcomes of a mass cancel render as one
    /// `MassCancelReport` (130) with the request's filters.
    #[test]
    fn a_mass_cancel_renders_as_one_report() {
        use ironsbe_core::decoder::SbeDecoder;
        use xynthex_core::orders::MassCancel;
        use xynthex_core::outputs::{CancelReject, MassCancelReport};
        use xynthex_types::AccountId;
        let known = |_: InstrumentId| Some(10);
        let command = MassCancel {
            owner: Owner::Session(SessionId(1)),
            account: AccountId(1),
            instrument: Some(InstrumentId(7)),
            side: None,
            triggers: true,
        };
        let frame = |output: CoreOutput| {
            let mut r = accepted(0);
            r.output = VenueOutput::Core(output);
            r.as_of = None;
            record(&r, false, &known)
                .expect("rendered")
                .expect("a frame")
        };
        let f = frame(CoreOutput::MassCancelled(MassCancelReport {
            command,
            orders: 3,
            triggers: 1,
        }));
        let d = codec::MassCancelReportDecoder::decode(&f).expect("decode");
        assert_eq!(
            (
                d.scope(),
                d.instrument(),
                d.side(),
                d.triggers(),
                d.outcome(),
                d.orders(),
                d.triggers_cancelled(),
                d.reason()
            ),
            (1, 7, 2, 1, 0, 3, 1, 0)
        );
        let f = frame(CoreOutput::MassCancelRejected {
            command: MassCancel {
                instrument: None,
                side: Some(Side::Sell),
                ..command
            },
            reason: CancelReject::SessionNotOpen,
        });
        let d = codec::MassCancelReportDecoder::decode(&f).expect("decode");
        assert_eq!((d.scope(), d.side(), d.outcome(), d.orders()), (0, 1, 1, 0));
        assert_eq!(d.reason(), s1::S1::SessionNotOpen.number());
    }

    /// XM8-15b: the trigger reports are templates 125 to 129 of schema
    /// version 3; `TriggerFired` carries the child's id and its (clipped)
    /// quantity, `TriggerCancelled` the reason's code.
    #[test]
    fn the_trigger_reports_render_in_version_3() {
        use ironsbe_core::decoder::SbeDecoder;
        use xynthex_core::triggers::{
            PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerEvent, TriggerId, TriggerOp,
            TriggerReject, TriggerSource,
        };
        use xynthex_types::AccountId;
        let known = |_: InstrumentId| Some(10);
        let p = PlaceTrigger {
            owner: Owner::Session(SessionId(1)),
            account: AccountId(1),
            cl_ord_id: ClOrdId(5),
            instrument: InstrumentId(7),
            side: Side::Sell,
            qty: Lots(4),
            source: TriggerSource::Index,
            op: TriggerOp::AtOrBelow,
            level: Ticks(90),
            child: TriggerChild::Market,
            reduce_only: true,
            oco: Some(3),
            leg: Some(PositionSide::Long),
        };
        let frame = |output: TriggerEvent| {
            let mut r = accepted(0);
            r.output = VenueOutput::Trigger(output);
            r.as_of = None;
            r.trigger = Some(xynthex_gateway::reports::OpenTrigger {
                id: TriggerId(9),
                owner_session: 1,
                trigger: p,
            });
            let f = record(&r, false, &known)
                .expect("rendered")
                .expect("a frame");
            let h = ironsbe_core::header::MessageHeader::wrap(&f, 0);
            let version = h.version;
            // Version 3 or later (4 since issue #20).
            assert!(version >= 3, "{version}");
            f
        };
        let f = frame(TriggerEvent::Accepted {
            id: TriggerId(9),
            trigger: p,
        });
        let d = codec::TriggerAcceptedDecoder::decode(&f).expect("decode");
        assert_eq!(
            (
                d.trigger_id(),
                d.cl_ord_id(),
                d.side(),
                d.qty(),
                d.source(),
                d.op()
            ),
            (9, 5, 1, 4, 2, 1)
        );
        assert_eq!(
            (
                d.level().lo(),
                d.ord_type(),
                d.price().lo(),
                d.reduce_only(),
                d.oco()
            ),
            (90, 1, 0, 1, 3)
        );
        assert_eq!(d.position_side(), Some(1));
        let f = frame(TriggerEvent::Rejected {
            account: p.account,
            cl_ord_id: ClOrdId(5),
            reason: TriggerReject::NotOwner,
        });
        let d = codec::TriggerRejectedDecoder::decode(&f).expect("decode");
        assert_eq!((d.cl_ord_id(), d.reason()), (5, 5));
        // The size limits at placement (XM8-18): reason 7.
        let f = frame(TriggerEvent::Rejected {
            account: p.account,
            cl_ord_id: ClOrdId(6),
            reason: TriggerReject::QuantityOutOfRange,
        });
        let d = codec::TriggerRejectedDecoder::decode(&f).expect("decode");
        assert_eq!((d.cl_ord_id(), d.reason()), (6, 7));
        let f = frame(TriggerEvent::Fired {
            id: TriggerId(9),
            account: p.account,
            child: ClOrdId(5),
            qty: Lots(2),
        });
        let d = codec::TriggerFiredDecoder::decode(&f).expect("decode");
        assert_eq!((d.trigger_id(), d.cl_ord_id(), d.qty()), (9, 5, 2));
        let f = frame(TriggerEvent::Cancelled {
            id: TriggerId(9),
            account: p.account,
            reason: TriggerCancelReason::Oco,
        });
        let d = codec::TriggerCancelledDecoder::decode(&f).expect("decode");
        assert_eq!((d.trigger_id(), d.reason()), (9, 3));
        let f = frame(TriggerEvent::Deferred { id: TriggerId(9) });
        assert_eq!(
            codec::TriggerDeferredDecoder::decode(&f)
                .expect("decode")
                .trigger_id(),
            9
        );
    }
}
