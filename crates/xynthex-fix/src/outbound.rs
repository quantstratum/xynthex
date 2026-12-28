//! Core outputs to FIX messages (`docs/design/gateway.md` 12.6, 12.7):
//! a pure function of the stored record (S7), so a live report and its
//! replay render the same; edge rejects to `8`, `9` or `j`.
//!
//! XM4-11b: `AdlClose` as an `8`, the liquidation `U3`, and recovery
//! (12.8): a replayed report with `PossResend` and `AccountReportReqID`,
//! and the `U2` gap and end markers.

use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::{PositionSide, Side};
use xynthex_core::outputs::{CancelReason, CoreOutput, Liquidity, Terminal};
use xynthex_core::triggers::{
    PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerEvent, TriggerOp, TriggerReject,
    TriggerSource,
};
use xynthex_core::venue::VenueOutput;
use xynthex_gateway::reports::{AsOf, OrderStatus, Record};
use xynthex_gateway::s1::{Reason, S1};
use xynthex_types::{Decimal, InstrumentId, SessionId, SimTime, Ticks};

use crate::dictionary::{
    ACCOUNT_REPORT_REQ_ID, ACCOUNT_REPORT_STATUS_TYPE, ACCOUNT_SEQ, ADL_AT_MARK, ADL_CASH,
    ADL_LOTS, ADL_POSITION, LATEST_ACCOUNT_SEQ, LIQUIDATION_OUTCOME, LIQUIDATION_STATUS, OCO_GROUP,
    OWNER_SESSION, TRIGGER_DIRECTION, TRIGGER_SOURCE,
};
use crate::inbound::{Catalog, EdgeS1, Rejected, ids_of};
use crate::numbers::ticks_to_price;

/// One outbound message: its type and its body fields, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// `MsgType (35)`.
    pub msg_type: &'static str,
    /// The body fields.
    pub fields: Vec<(u32, String)>,
}

impl Report {
    /// The value of `tag`, if present.
    #[must_use]
    pub fn get(&self, tag: u32) -> Option<&str> {
        self.fields
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, v)| v.as_str())
    }
}

/// `TransactTime (60)`: the simulated `t` in UTC with nine fractional
/// digits (12.9).
#[must_use]
pub fn transact_time(t: SimTime) -> String {
    let (y, m, d, rem, nanos) = civil(t);
    format!(
        "{y:04}{m:02}{d:02}-{:02}:{:02}:{:02}.{nanos:09}",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// The UTC calendar date of `t` (year, month, day), its seconds into the
/// day and its nanoseconds (H. Hinnant's civil-from-days).
#[must_use]
pub fn civil(t: SimTime) -> (i64, i64, i64, u64, u64) {
    let secs = t.0 / 1_000_000_000;
    let nanos = t.0 % 1_000_000_000;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let z = i64::try_from(days).unwrap_or(i64::MAX / 2) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem, nanos)
}

const fn cancel_reason_name(r: CancelReason) -> &'static str {
    match r {
        CancelReason::Requested => "Requested",
        CancelReason::IocRemainder => "IocRemainder",
        CancelReason::EngineAbort => "EngineAbort",
        CancelReason::ResidualRefused => "ResidualRefused",
        CancelReason::SelfTradePrevention => "SelfTradePrevention",
        CancelReason::MassCancel => "MassCancel",
        CancelReason::Liquidation => "Liquidation",
        CancelReason::AutoDeleverage => "AutoDeleverage",
        CancelReason::ReplaceRejected => "ReplaceRejected",
        CancelReason::SessionClose => "SessionClose",
        CancelReason::ReduceOnly => "ReduceOnly",
        CancelReason::PriceBand => "PriceBand",
    }
}

/// `OrdRejReason (103)` for an S1 name (12.6); the `Text` is authoritative.
const fn ord_rej_reason(name: S1) -> &'static str {
    match name {
        S1::UnknownInstrument => "1",
        S1::NotActive => "2",
        S1::DuplicateClOrdId => "6",
        S1::QuantityOutOfRange | S1::ZeroQuantity | S1::InvalidQuantity => "13",
        S1::InsufficientCollateral => "3",
        S1::UnknownOrderRef => "5",
        S1::Unsupported => "11",
        _ => "99",
    }
}

/// `CxlRejReason (102)` for an S1 name.
const fn cxl_rej_reason(name: S1) -> &'static str {
    match name {
        S1::UnknownOrder | S1::UnknownOrderRef => "1",
        S1::DuplicateClOrdId => "6",
        _ => "99",
    }
}

const fn side_code(side: Side) -> &'static str {
    match side {
        Side::Buy => "1",
        Side::Sell => "2",
    }
}

/// `PositionEffect (77)` of an order on a leg (ADR 0028): `C` when its side
/// closes the leg, `O` when it opens it. An order of no leg has no `77`.
fn position_effect(f: &mut Vec<(u32, String)>, side: Side, leg: Option<PositionSide>) {
    if let Some(leg) = leg {
        let effect = if leg.closed_by(matches!(side, Side::Buy)) {
            "C"
        } else {
            "O"
        };
        f.push((77, effect.into()));
    }
}

const fn ord_status(s: OrderStatus) -> &'static str {
    match s.ord_status().to_fix_byte() {
        b'0' => "0",
        b'1' => "1",
        b'2' => "2",
        b'4' => "4",
        b'6' => "6",
        b'8' => "8",
        b'A' => "A",
        b'C' => "C",
        b'E' => "E",
        _ => "8",
    }
}

/// `AvgPx (6)`: the lot weighted mean of the fill ticks times the tick,
/// rounded half even to the tick's scale plus 4 places (informational).
fn avg_px(as_of: &AsOf, tick: Decimal) -> String {
    if as_of.cum_qty == 0 {
        return "0".into();
    }
    // mean ticks = cum_cash / cum_qty, kept to 4 extra decimal places plus
    // the tick's own, in integers.
    let scale = tick.normalize().scale() + 4;
    let Ok(m) = u128::try_from(tick.normalize().mantissa()) else {
        return "0".into();
    };
    // value * 10^scale = cum_cash * m * 10^4 / cum_qty
    let num = as_of
        .cum_cash
        .checked_mul(m)
        .and_then(|v| v.checked_mul(10_000));
    let Some(num) = num else {
        return "0".into();
    };
    let den = u128::from(as_of.cum_qty);
    let (q, r) = (num / den, num % den);
    let q = match (2 * r).cmp(&den) {
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal if q % 2 == 1 => q + 1,
        _ => q,
    };
    ticks_to_price(Ticks(q), Decimal::new(1, scale))
}

/// An amount in quanta as an exact USDC decimal string, or `None` if it
/// does not fit a `Decimal` (no fee comes near).
fn quanta_to_usdc(quanta: i128, cash_decimals: u32) -> Option<String> {
    Decimal::try_from_i128_with_scale(quanta, cash_decimals)
        .ok()
        .map(|d| d.normalize().to_string())
}

/// The instrument fields (S2: both names), when the view knows it.
fn instrument_fields(out: &mut Vec<(u32, String)>, id: InstrumentId, view: &impl Catalog) {
    out.push((48, id.0.to_string()));
    out.push((22, "8".into()));
    if let Some(l) = view.by_id(id) {
        out.push((55, l.symbol));
    }
}

/// The `ClOrdID (11)` an order is known by: `L<n>` for a venue order
/// (owner session 0, S3).
fn order_cl_ord_id(as_of: &AsOf) -> String {
    if as_of.owner_session == 0 {
        format!("L{}", as_of.cl_ord_id.0)
    } else {
        as_of.cl_ord_id.0.to_string()
    }
}

/// The instrument a record's FIX message names, if any: its price and
/// quantity fields are in that instrument's tick, and `55` is its symbol.
/// The connection task renders a record only once its catalog knows this
/// instrument.
#[must_use]
pub fn record_instrument(record: &Record) -> Option<InstrumentId> {
    if let VenueOutput::Trigger(e) = &record.output {
        return match e {
            TriggerEvent::Rejected { .. } => record.request_ref.as_ref().and_then(|r| r.instrument),
            _ => record.trigger.map(|t| t.trigger.instrument),
        };
    }
    let VenueOutput::Core(output) = &record.output else {
        return None;
    };
    match output {
        CoreOutput::Fill(fill) => Some(fill.instrument),
        CoreOutput::AdlClose(fill) => Some(fill.instrument),
        // A trigger child has no request: its trigger names the instrument.
        CoreOutput::Rejected { .. } => record
            .request_ref
            .as_ref()
            .and_then(|r| r.instrument)
            .or_else(|| record.trigger.map(|t| t.trigger.instrument)),
        CoreOutput::Accepted { .. } | CoreOutput::Done { .. } | CoreOutput::Replaced { .. } => {
            record.as_of.as_ref().map(|a| a.instrument)
        }
        CoreOutput::MassCancelled(r) => r.command.instrument,
        CoreOutput::MassCancelRejected { command, .. } => command.instrument,
        _ => None,
    }
}

/// True when the record's message can only be written with its instrument's
/// tick. A refusal carries no price, and the instrument it names may not
/// exist (an order sent by WS, SBE or REST on an unknown id): it is written
/// without the `Symbol (55)` once the hub does not know the instrument
/// either.
#[must_use]
pub const fn needs_tick(record: &Record) -> bool {
    !matches!(
        record.output,
        VenueOutput::Trigger(TriggerEvent::Rejected { .. })
            | VenueOutput::Core(
                CoreOutput::Rejected { .. } | CoreOutput::MassCancelRejected { .. }
            )
    )
}

/// The `8` or `9` of a stored record, or `None` for a record FIX has no
/// message for (`Done { Filled }`, session records), that is XM4-11b's, or
/// whose instrument `view` does not know: a price is never rendered with a
/// guessed tick (the caller keeps such a record and retries).
#[must_use]
///
/// `viewer` is the session the report goes to, live; `None` for a replay.
/// The response form of a record (the request's own ids, S6 item 1) goes
/// live to the requesting session only, and in a replay to any session of
/// the account (S7); every other live session sees the order's form, an
/// unsolicited cancel with its reason (12.7).
///
/// `cash_decimals` is the run's cash scale (`CashDecimals (20017)`): a
/// fill's fee goes out as `Commission (12)` in USDC, exact, with
/// `CommType (13) = 3` (absolute; XM8-14).
pub fn render(
    record: &Record,
    view: &impl Catalog,
    viewer: Option<SessionId>,
    cash_decimals: u32,
) -> Option<Report> {
    let output = match &record.output {
        VenueOutput::Trigger(e) => return trigger_report(record, e, view, viewer),
        VenueOutput::Core(output) => output,
        VenueOutput::Liquidation(LiquidationRecord::Started(v)) => {
            return Some(liquidation_report(record, v.account.0, "0", None));
        }
        VenueOutput::Liquidation(LiquidationRecord::Ended { account, outcome }) => {
            return Some(liquidation_report(
                record,
                account.0,
                // A pass that left work: still started, with its outcome.
                if outcome.ends() { "1" } else { "0" },
                Some(outcome_name(*outcome).to_owned()),
            ));
        }
        _ => return None,
    };
    // The tick of the record's one instrument; a record with none renders
    // no price.
    let tick = match record_instrument(record) {
        Some(id) if needs_tick(record) => view.by_id(id)?.tick,
        _ => Decimal::ONE,
    };
    let exec_id = format!("{}.{}", record.seq, record.index);
    let (req_cl, req_orig) = record.request_ref.as_ref().map_or((None, None), ids_of);
    let response = req_cl.is_some()
        && record.requesting_session.is_some()
        && (viewer.is_none() || viewer == record.requesting_session);
    let mut f: Vec<(u32, String)> = Vec::new();
    let tail = |f: &mut Vec<(u32, String)>| {
        f.push((60, transact_time(record.t)));
        f.push((20002, record.acct_seq.to_string()));
        f.push((20006, record.owner_session.to_string()));
    };
    let order_fields = |f: &mut Vec<(u32, String)>, a: &AsOf| {
        f.push((54, side_code(a.side).into()));
        position_effect(f, a.side, a.leg);
        if let Some(display) = a.display {
            f.push((111, display.0.to_string()));
        }
        f.push((151, a.leaves.0.to_string()));
        f.push((14, a.cum_qty.to_string()));
        f.push((6, avg_px(a, tick)));
    };
    match output {
        CoreOutput::Accepted { order, limit, .. } => {
            let a = record.as_of.as_ref()?;
            f.push((37, order.0.to_string()));
            f.push((11, order_cl_ord_id(a)));
            f.push((17, exec_id));
            f.push((150, "0".into()));
            f.push((39, ord_status(a.status).into()));
            instrument_fields(&mut f, a.instrument, view);
            f.push((44, ticks_to_price(*limit, tick)));
            order_fields(&mut f, a);
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        CoreOutput::Rejected {
            cl_ord_id, reason, ..
        } => {
            let reason = record.reject_reason(reason);
            f.push((37, "NONE".into()));
            f.push((11, cl_ord_id.0.to_string()));
            f.push((17, exec_id));
            f.push((150, "8".into()));
            f.push((39, "8".into()));
            // A refused trigger child has no request: its instrument and
            // side are the trigger's (XM8-15b).
            let r = record.request_ref.as_ref();
            let t = record.trigger.map(|t| t.trigger);
            if let Some(id) = r.and_then(|r| r.instrument).or(t.map(|t| t.instrument)) {
                instrument_fields(&mut f, id, view);
            }
            if let Some(side) = r.and_then(|r| r.side).or(t.map(|t| t.side)) {
                f.push((54, side_code(side).into()));
                position_effect(&mut f, side, record.requested_leg());
            }
            f.push((151, "0".into()));
            f.push((14, "0".into()));
            f.push((6, "0".into()));
            f.push((103, ord_rej_reason(reason.name).into()));
            f.push((58, reason.text()));
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        CoreOutput::Fill(fill) => {
            let a = record.as_of.as_ref()?;
            f.push((37, fill.order.0.to_string()));
            f.push((11, order_cl_ord_id(a)));
            f.push((17, exec_id));
            f.push((150, "F".into()));
            f.push((39, if fill.leaves.0 == 0 { "2" } else { "1" }.into()));
            instrument_fields(&mut f, fill.instrument, view);
            f.push((31, ticks_to_price(fill.price, tick)));
            f.push((32, fill.qty.0.to_string()));
            f.push((
                851,
                match fill.liquidity {
                    Liquidity::Maker => "1",
                    Liquidity::Taker => "2",
                }
                .into(),
            ));
            f.push((527, fill.trade.0.to_string()));
            if let Some(fee) = quanta_to_usdc(fill.fee, cash_decimals) {
                f.push((12, fee));
                f.push((13, "3".into()));
            }
            order_fields(&mut f, a);
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        CoreOutput::Done {
            terminal: Terminal::Filled,
            ..
        } => None,
        CoreOutput::Done {
            order,
            terminal: Terminal::Cancelled(reason),
        } => {
            let a = record.as_of.as_ref()?;
            f.push((37, order.0.to_string()));
            // The response to a session's F carries the request's ids (S6
            // item 1); an unsolicited cancel carries the order's and the
            // reason's name.
            match (&req_cl, response) {
                (Some(cl), true) => {
                    f.push((11, cl.clone()));
                    f.push((41, req_orig.clone().unwrap_or_else(|| order_cl_ord_id(a))));
                }
                _ => f.push((11, order_cl_ord_id(a))),
            }
            f.push((17, exec_id));
            f.push((150, "4".into()));
            f.push((39, "4".into()));
            instrument_fields(&mut f, a.instrument, view);
            order_fields(&mut f, a);
            if !response {
                // ADR 0025: the settlement's cancel of a resting order.
                let name = if record.expired {
                    "Expired"
                } else {
                    cancel_reason_name(*reason)
                };
                f.push((58, name.into()));
            }
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        CoreOutput::Replaced { order, price, .. } => {
            let a = record.as_of.as_ref()?;
            f.push((37, order.0.to_string()));
            // As for a cancel (12.7, S6 item 1): the request's ids go to the
            // requesting session only; a sibling sees the order's.
            match (&req_cl, response) {
                (Some(cl), true) => {
                    f.push((11, cl.clone()));
                    if let Some(orig) = &req_orig {
                        f.push((41, orig.clone()));
                    }
                }
                _ => f.push((11, order_cl_ord_id(a))),
            }
            f.push((17, exec_id));
            f.push((150, "5".into()));
            f.push((39, if a.cum_qty > 0 { "1" } else { "0" }.into()));
            instrument_fields(&mut f, a.instrument, view);
            f.push((44, ticks_to_price(*price, tick)));
            order_fields(&mut f, a);
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        // 12.6: no price (the close has none, and dividing its cash is not
        // exact); the lots, the position after, the gross cash and whether
        // it closed at the mark in the ADL fields; the side of the position
        // before the close from the record. For a hedged account that side is
        // the leg closed (1 long, 2 short), so there is no `77`, which with
        // the side of an order would name the other one.
        CoreOutput::AdlClose(fill) => {
            let Some(side) = record.position_side else {
                // The hub always stores the side before an `AdlClose`
                // (S7); a record without it is a hub defect, which the
                // connection task counts per edge (`FixEdge::adl_without_side`).
                return None;
            };
            f.push((37, "NONE".into()));
            f.push((11, "NONE".into()));
            f.push((17, exec_id));
            f.push((150, "F".into()));
            f.push((39, "2".into()));
            instrument_fields(&mut f, fill.instrument, view);
            f.push((54, side_code(side).into()));
            f.push((32, fill.lots.0.to_string()));
            f.push((151, "0".into()));
            f.push((14, "0".into()));
            f.push((6, "0".into()));
            f.push((ADL_LOTS, fill.lots.0.to_string()));
            f.push((ADL_POSITION, fill.position.to_string()));
            f.push((ADL_CASH, fill.cash.to_string()));
            f.push((ADL_AT_MARK, if fill.at_mark { "Y" } else { "N" }.into()));
            f.push((58, "AutoDeleverage".into()));
            tail(&mut f);
            Some(Report {
                msg_type: "8",
                fields: f,
            })
        }
        CoreOutput::ReplaceRejected { order, reason, .. } => Some(cancel_reject(
            record,
            order.0,
            &Reason::from(reason),
            "2",
            req_cl,
            req_orig,
        )),
        CoreOutput::CancelRejected { order, reason, .. } => Some(cancel_reject(
            record,
            order.0,
            &Reason::from(*reason),
            "1",
            req_cl,
            req_orig,
        )),
        // Issue #22: the `r` answers the requester only; every other
        // session saw the cancels themselves.
        CoreOutput::MassCancelled(r) if response => Some(mass_cancel_report(
            record,
            &r.command,
            req_cl,
            Ok(r.orders.saturating_add(r.triggers)),
            view,
        )),
        CoreOutput::MassCancelRejected { command, reason } if response => Some(mass_cancel_report(
            record,
            command,
            req_cl,
            Err(Reason::from(*reason)),
            view,
        )),
        _ => None,
    }
}

/// The `OrderMassCancelReport (r)` of a mass cancel (issue #22):
/// `MassCancelResponse (531)` repeats the request type and
/// `TotalAffectedOrders (533)` counts the orders and triggers cancelled,
/// or `531 = 0` with the reason in `Text (58)`.
fn mass_cancel_report(
    record: &Record,
    m: &xynthex_core::orders::MassCancel,
    req_cl: Option<String>,
    outcome: Result<u32, Reason>,
    view: &impl Catalog,
) -> Report {
    let request_type = if m.instrument.is_some() { "1" } else { "7" };
    let mut f = vec![
        (11, req_cl.unwrap_or_else(|| "NONE".into())),
        (37, "NONE".into()),
        (530, request_type.into()),
    ];
    match &outcome {
        Ok(n) => {
            f.push((531, request_type.into()));
            f.push((533, n.to_string()));
        }
        Err(reason) => {
            f.push((531, "0".into()));
            // `1` (unknown security) as the edge's own refusal of an
            // unknown instrument (QA N27), else `99`.
            let why = if reason.name == S1::UnknownInstrument {
                "1"
            } else {
                "99"
            };
            f.push((532, why.into()));
        }
    }
    if let Some(id) = m.instrument {
        instrument_fields(&mut f, id, view);
    }
    if let Some(s) = m.side {
        f.push((54, side_code(s).into()));
    }
    f.push((60, transact_time(record.t)));
    if let Err(reason) = outcome {
        f.push((58, reason.text()));
    }
    f.push((ACCOUNT_SEQ, record.acct_seq.to_string()));
    f.push((OWNER_SESSION, record.owner_session.to_string()));
    Report {
        msg_type: "r",
        fields: f,
    }
}

const fn trigger_reject_name(r: TriggerReject) -> &'static str {
    match r {
        TriggerReject::UnknownAccount => "UnknownAccount",
        TriggerReject::UnknownInstrument => "UnknownInstrument",
        TriggerReject::Invalid => "Invalid",
        TriggerReject::DuplicateClOrdId => "DuplicateClOrdId",
        TriggerReject::UnknownTrigger => "UnknownTrigger",
        TriggerReject::NotOwner => "NotOwner",
        TriggerReject::Session => "Session",
        TriggerReject::QuantityOutOfRange => "QuantityOutOfRange",
        TriggerReject::PositionSide => "PositionSide",
    }
}

const fn trigger_cancel_name(r: TriggerCancelReason) -> &'static str {
    match r {
        TriggerCancelReason::Requested => "Requested",
        TriggerCancelReason::Liquidation => "Liquidation",
        TriggerCancelReason::ReduceOnly => "ReduceOnly",
        TriggerCancelReason::Oco => "Oco",
        TriggerCancelReason::Expired => "Expired",
        TriggerCancelReason::SessionClosed => "SessionClosed",
    }
}

/// `OrdType (40)` of a trigger, from its comparison and side (12.4,
/// decision (a)): `4` for a limit child; for a market child `3` when it
/// is a stop (a buy at or above, a sell at or below), else `J`. A limit
/// if touched (WS, SBE) is a `4` too: `TriggerDirection` says which way.
const fn trigger_ord_type(t: &PlaceTrigger) -> &'static str {
    match (t.child, t.op, t.side) {
        (TriggerChild::Limit { .. }, _, _) => "4",
        (TriggerChild::Market, TriggerOp::AtOrAbove, Side::Buy)
        | (TriggerChild::Market, TriggerOp::AtOrBelow, Side::Sell) => "3",
        (TriggerChild::Market, _, _) => "J",
    }
}

const fn trigger_source_code(s: TriggerSource) -> &'static str {
    match s {
        TriggerSource::Last => "1",
        TriggerSource::Mark => "2",
        TriggerSource::Index => "3",
    }
}

/// The `8` (or the `9` of a refused cancel) of a trigger record (12.6,
/// XM8-15b). `OrderID (37)` is `T<id>`; `ClOrdID (11)` the trigger's,
/// which its child order then carries: the child's own `8`s follow with
/// its `OrderID` and the same `ClOrdID`. `Accepted` is `ExecType 0`,
/// `Fired` `L` (triggered) with the child's quantity in `LeavesQty`,
/// `Cancelled` `4` with the reason's name in `Text` unless it answers the
/// session's own `F`, `Deferred` `D` (restated) with `Text` `Deferred`; a
/// refused `D` is `ExecType 8`, a refused `F` a `9`.
fn trigger_report(
    record: &Record,
    e: &TriggerEvent,
    view: &impl Catalog,
    viewer: Option<SessionId>,
) -> Option<Report> {
    let exec_id = format!("{}.{}", record.seq, record.index);
    let (req_cl, req_orig) = record.request_ref.as_ref().map_or((None, None), ids_of);
    let response = req_cl.is_some()
        && record.requesting_session.is_some()
        && (viewer.is_none() || viewer == record.requesting_session);
    let tail = |f: &mut Vec<(u32, String)>| {
        f.push((60, transact_time(record.t)));
        f.push((20002, record.acct_seq.to_string()));
        f.push((20006, record.owner_session.to_string()));
    };
    let report = |fields| {
        Some(Report {
            msg_type: "8",
            fields,
        })
    };
    if let TriggerEvent::Rejected {
        cl_ord_id, reason, ..
    } = e
    {
        // As a refused order (`Record::reject_reason`): a trigger that named
        // no leg reads what it always did.
        let text = match reason {
            TriggerReject::PositionSide if record.requested_leg().is_none() => {
                trigger_reject_name(TriggerReject::Invalid)
            }
            other => trigger_reject_name(*other),
        };
        // The answer to an `F` (its request carries `OrigClOrdID`), for
        // any reason: an `OrderCancelReject`, never an `8` that would read
        // as the trigger itself rejected.
        if req_orig.is_some()
            || matches!(
                reason,
                TriggerReject::UnknownTrigger | TriggerReject::NotOwner
            )
        {
            // A trigger still open (a cancel refused `NotOwner` or
            // `Session`) is named with its id and state, as an order's `9`.
            let open = record.trigger;
            let mut f = vec![
                (
                    37,
                    open.map_or_else(
                        || "NONE".to_owned(),
                        |t| crate::inbound::trigger_order_id(t.id),
                    ),
                ),
                (11, req_cl.unwrap_or_else(|| "NONE".into())),
                (41, req_orig.unwrap_or_else(|| cl_ord_id.0.to_string())),
                (39, if open.is_some() { "0" } else { "8" }.into()),
                (434, "1".into()),
                (
                    102,
                    if *reason == TriggerReject::UnknownTrigger {
                        "1"
                    } else {
                        "99"
                    }
                    .into(),
                ),
                (58, text.to_owned()),
            ];
            tail(&mut f);
            return Some(Report {
                msg_type: "9",
                fields: f,
            });
        }
        let mut f = vec![
            (37, "NONE".to_owned()),
            (11, cl_ord_id.0.to_string()),
            (17, exec_id),
            (150, "8".into()),
            (39, "8".into()),
        ];
        let r = record.request_ref.as_ref();
        if let Some(id) = r.and_then(|r| r.instrument) {
            instrument_fields(&mut f, id, view);
        }
        if let Some(side) = r.and_then(|r| r.side) {
            f.push((54, side_code(side).into()));
            position_effect(&mut f, side, record.requested_leg());
        }
        f.extend([(151, "0".into()), (14, "0".into()), (6, "0".into())]);
        f.push((
            103,
            match reason {
                TriggerReject::UnknownInstrument => "1",
                TriggerReject::DuplicateClOrdId => "6",
                // Incorrect quantity, as an order's QuantityOutOfRange.
                TriggerReject::QuantityOutOfRange => "13",
                _ => "99",
            }
            .into(),
        ));
        f.push((58, text.to_owned()));
        tail(&mut f);
        return report(f);
    }
    let t = record.trigger?.trigger;
    let tick = view.by_id(t.instrument)?.tick;
    let (id, exec_type, status, leaves, text) = match e {
        TriggerEvent::Accepted { id, .. } => (*id, "0", "0", t.qty.0, None),
        TriggerEvent::Fired { id, qty, .. } => (*id, "L", "0", qty.0, None),
        TriggerEvent::Cancelled { id, reason, .. } => {
            let own = response && *reason == TriggerCancelReason::Requested;
            (
                *id,
                "4",
                "4",
                0,
                (!own).then(|| trigger_cancel_name(*reason)),
            )
        }
        TriggerEvent::Deferred { id } => (*id, "D", "0", t.qty.0, Some("Deferred")),
        TriggerEvent::Rejected { .. } => return None,
    };
    let mut f = vec![(37, crate::inbound::trigger_order_id(id))];
    match (e, &req_cl, response) {
        (TriggerEvent::Cancelled { .. }, Some(cl), true) => {
            f.push((11, cl.clone()));
            f.push((41, req_orig.unwrap_or_else(|| t.cl_ord_id.0.to_string())));
        }
        _ => f.push((11, t.cl_ord_id.0.to_string())),
    }
    f.extend([(17, exec_id), (150, exec_type.into()), (39, status.into())]);
    instrument_fields(&mut f, t.instrument, view);
    f.push((54, side_code(t.side).into()));
    position_effect(&mut f, t.side, t.leg);
    // A fire restates `OrderQty` to the child's (clipped) quantity, so
    // `38 = 14 + 151` holds on the last report of `T<id>`.
    let order_qty = match e {
        TriggerEvent::Fired { qty, .. } => qty.0,
        _ => t.qty.0,
    };
    f.push((38, order_qty.to_string()));
    f.push((40, trigger_ord_type(&t).into()));
    if let TriggerChild::Limit { price, tif } = t.child {
        f.push((44, ticks_to_price(price, tick)));
        f.push((
            59,
            match tif {
                xynthex_core::orders::Tif::Gtc => "1",
                xynthex_core::orders::Tif::Ioc => "3",
                xynthex_core::orders::Tif::Fok => "4",
            }
            .into(),
        ));
    }
    f.push((99, ticks_to_price(t.level, tick)));
    if t.reduce_only {
        f.push((18, "E".into()));
    }
    f.push((TRIGGER_SOURCE, trigger_source_code(t.source).into()));
    f.push((
        TRIGGER_DIRECTION,
        match t.op {
            TriggerOp::AtOrAbove => "1",
            TriggerOp::AtOrBelow => "2",
        }
        .into(),
    ));
    // Issue #23: the group, on every report of a grouped trigger (placed
    // over FIX, WS or SBE alike).
    if let Some(g) = t.oco {
        f.push((OCO_GROUP, g.to_string()));
    }
    if exec_type == "D" {
        // `ExecRestatementReason`, required with `ExecType D`: other.
        f.push((378, "99".into()));
    }
    f.extend([(151, leaves.to_string()), (14, "0".into()), (6, "0".into())]);
    if let Some(text) = text {
        f.push((58, text.into()));
    }
    tail(&mut f);
    report(f)
}

/// A `U3` (12.8): a liquidation in progress (`0`, with the outcome's name
/// after a pass that left work) or ended (`1`, with the outcome's name).
fn liquidation_report(
    record: &Record,
    account: u32,
    status: &str,
    outcome: Option<String>,
) -> Report {
    let mut fields = vec![
        (1, account.to_string()),
        (LIQUIDATION_STATUS, status.to_owned()),
    ];
    if let Some(o) = outcome {
        fields.push((LIQUIDATION_OUTCOME, o));
    }
    fields.extend([
        (ACCOUNT_SEQ, record.acct_seq.to_string()),
        (OWNER_SESSION, record.owner_session.to_string()),
        (60, transact_time(record.t)),
    ]);
    Report {
        msg_type: "U3",
        fields,
    }
}

/// A report replayed for `U1` `req_id` (12.8): `PossResend (97) = Y` and
/// `AccountReportReqID`. The body is the record's own rendering (S7).
#[must_use]
pub fn replayed(mut report: Report, req_id: &str) -> Report {
    report.fields.push((97, "Y".into()));
    report
        .fields
        .push((ACCOUNT_REPORT_REQ_ID, req_id.to_owned()));
    report
}

/// The `U2` gap marker (12.8): records before `oldest` are gone.
#[must_use]
pub fn gap_marker(req_id: &str, oldest: u64) -> Report {
    Report {
        msg_type: "U2",
        fields: vec![
            (ACCOUNT_REPORT_REQ_ID, req_id.to_owned()),
            (ACCOUNT_REPORT_STATUS_TYPE, "0".into()),
            (ACCOUNT_SEQ, oldest.to_string()),
        ],
    }
}

/// The `U2` end marker (12.8): the answer went through `through`; the
/// store's latest is `latest`.
#[must_use]
pub fn end_marker(req_id: &str, through: u64, latest: u64) -> Report {
    Report {
        msg_type: "U2",
        fields: vec![
            (ACCOUNT_REPORT_REQ_ID, req_id.to_owned()),
            (ACCOUNT_REPORT_STATUS_TYPE, "1".into()),
            (ACCOUNT_SEQ, through.to_string()),
            (LATEST_ACCOUNT_SEQ, latest.to_string()),
        ],
    }
}

/// A `9` (12.6): no instrument and no side in FIX 4.4.
fn cancel_reject(
    record: &Record,
    order: u64,
    reason: &Reason,
    response_to: &str,
    req_cl: Option<String>,
    req_orig: Option<String>,
) -> Report {
    let known = record.as_of.as_ref();
    let fallback = known.map_or_else(|| "NONE".to_owned(), order_cl_ord_id);
    let mut f = vec![
        (
            37,
            if known.is_some() {
                order.to_string()
            } else {
                "NONE".into()
            },
        ),
        (11, req_cl.unwrap_or_else(|| fallback.clone())),
        (41, req_orig.unwrap_or(fallback)),
        (39, known.map_or("8", |a| ord_status(a.status)).into()),
        (434, response_to.into()),
        (102, cxl_rej_reason(reason.name).into()),
        (58, reason.text()),
        (60, transact_time(record.t)),
        (20002, record.acct_seq.to_string()),
        (20006, record.owner_session.to_string()),
    ];
    f.sort_by_key(|(t, _)| *t == 58);
    Report {
        msg_type: "9",
        fields: f,
    }
}

/// The answer to an edge reject (12.6): `8` rejected for `D`, `9` for `F`
/// and `G`, `j` otherwise. No `AccountSeq`: it is not in the store.
#[must_use]
pub fn render_edge_reject(r: &Rejected, owner_session: u32, ref_seq_num: u64) -> Report {
    let name = r.s1.name();
    let s1 = r.s1;
    let none = || "NONE".to_owned();
    match &*r.msg_type {
        "D" => Report {
            msg_type: "8",
            fields: [
                vec![
                    (37, none()),
                    (11, r.cl_ord_id.clone().unwrap_or_else(none)),
                    (17, format!("E{ref_seq_num}")),
                    (150, "8".into()),
                    (39, "8".into()),
                ],
                echo_with_side(&r.echo),
                vec![
                    (151, "0".into()),
                    (14, "0".into()),
                    (6, "0".into()),
                    (103, ord_rej_reason(s1).into()),
                    (58, name.into()),
                    (20006, owner_session.to_string()),
                ],
            ]
            .concat(),
        },
        "F" | "G" => Report {
            msg_type: "9",
            fields: vec![
                (37, r.order_id.clone().unwrap_or_else(none)),
                (11, r.cl_ord_id.clone().unwrap_or_else(none)),
                (41, r.orig_cl_ord_id.clone().unwrap_or_else(none)),
                (39, "8".into()),
                (434, if &*r.msg_type == "F" { "1" } else { "2" }.into()),
                (102, cxl_rej_reason(s1).into()),
                (58, name.into()),
                (20006, owner_session.to_string()),
            ],
        },
        // Issue #22: a refused `q` gets an `r` with `531 = 0`;
        // `MassCancelRejectReason (532)` `1` for an unknown instrument,
        // `0` for a request type other than 1 or 7, else `99`.
        "q" => {
            let request_type = r
                .echo
                .iter()
                .find(|(t, _)| *t == 530)
                .map_or_else(|| "7".to_owned(), |(_, v)| v.clone());
            let why = match s1 {
                S1::UnknownInstrument => "1",
                S1::Unsupported => "0",
                _ => "99",
            };
            let mut fields = vec![
                (11, r.cl_ord_id.clone().unwrap_or_else(none)),
                (37, none()),
                (530, request_type),
                (531, "0".into()),
                (532, why.into()),
            ];
            fields.extend(
                r.echo
                    .iter()
                    .filter(|(t, _)| !matches!(t, 77 | 530))
                    .cloned(),
            );
            fields.push((58, name.into()));
            fields.push((OWNER_SESSION, owner_session.to_string()));
            Report {
                msg_type: "r",
                fields,
            }
        }
        other => business_reject(ref_seq_num, other, EdgeS1::Unsupported),
    }
}

/// The `Side (54)` a rejected `D`'s `8` carries when the `D` had none or
/// one FIX 4.4 does not define: `7` (Undisclosed), a defined value, since
/// FIX 4.4 requires `Side` on every `8` (12.3).
pub const UNDISCLOSED_SIDE: &str = "7";

/// The echoed fields of a rejected `D`, with a `Side` FIX 4.4 accepts.
fn echo_with_side(echo: &[(u32, String)]) -> Vec<(u32, String)> {
    const DEFINED: &[&str] = &[
        "1", "2", "3", "4", "5", "6", "7", "8", "9", "A", "B", "C", "D", "E", "F", "G",
    ];
    let mut out: Vec<(u32, String)> = echo
        .iter()
        .filter(|(t, _)| !matches!(t, 54 | 77))
        .cloned()
        .collect();
    let side = echo
        .iter()
        .find(|(t, _)| *t == 54)
        .map(|(_, v)| v.as_str())
        .filter(|v| DEFINED.contains(v))
        .unwrap_or(UNDISCLOSED_SIDE);
    out.push((54, side.to_owned()));
    // The leg it named (ADR 0028); a value that names none is not repeated.
    out.extend(
        echo.iter()
            .find(|(t, v)| *t == 77 && matches!(v.as_str(), "O" | "C"))
            .cloned(),
    );
    out
}

/// `j` BusinessMessageReject refusing a supported message (`380 = 0`,
/// other) with `text`, an S1 text (12.8: `SessionLimit:recovery`).
#[must_use]
pub fn business_reject_text(ref_seq_num: u64, ref_msg_type: &str, text: &str) -> Report {
    Report {
        msg_type: "j",
        fields: vec![
            (45, ref_seq_num.to_string()),
            (372, ref_msg_type.into()),
            (380, "0".into()),
            (58, text.into()),
        ],
    }
}

/// `LiquidationOutcome (20009)`: the name of each outcome (12.8), pinned
/// here, not taken from `Debug`.
#[must_use]
pub const fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Recovered => "Recovered",
        Outcome::Open => "Open",
        Outcome::Uncovered => "Uncovered",
        Outcome::PlanUnavailable => "PlanUnavailable",
        Outcome::ClosedCovered => "ClosedCovered",
        Outcome::ClosedByAdl => "ClosedByAdl",
    }
}

/// `j` BusinessMessageReject for a message type the edge does not offer.
#[must_use]
pub fn business_reject(ref_seq_num: u64, ref_msg_type: &str, s1: EdgeS1) -> Report {
    Report {
        msg_type: "j",
        fields: vec![
            (45, ref_seq_num.to_string()),
            (372, ref_msg_type.into()),
            (380, "3".into()),
            (58, s1.name().into()),
        ],
    }
}

#[cfg(test)]
mod ordstate_tests {
    use super::*;
    use xynthex_core::outputs::CancelReason;

    #[test]
    fn ord_status_matches_ordstate_fix_bytes() {
        let cases = [
            OrderStatus::New,
            OrderStatus::PartiallyFilled,
            OrderStatus::Filled,
            OrderStatus::Cancelled(CancelReason::Requested),
            OrderStatus::Cancelled(CancelReason::SessionClose),
        ];
        for status in cases {
            let expected = char::from(status.ord_status().to_fix_byte()).to_string();
            assert_eq!(ord_status(status), expected.as_str());
        }
    }
}
