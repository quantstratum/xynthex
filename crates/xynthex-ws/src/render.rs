//! A stored report (S7 record) as a WS order entry frame
//! (`docs/design/gateway.md` 13.6.4, 13.8.4): a pure function of the record,
//! so a replayed report equals the live one except `replayed` (S7
//! "Rendering").

use xynthex_core::ledger::PositionSide;
use xynthex_core::liquidation::{LiquidationRecord, Outcome};
use xynthex_core::orders::Side;
use xynthex_core::outputs::{CancelReason, CoreOutput, Liquidity, Terminal};
use xynthex_core::sessions::CloseReason;
use xynthex_core::triggers::{
    PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerEvent, TriggerId, TriggerOp,
    TriggerReject, TriggerSource,
};
use xynthex_core::venue::{PositionModeReject, VenueOutput};
use xynthex_gateway::reports::{AsOf, OrderStatus, Record};
use xynthex_types::InstrumentId;

use crate::reasons;
use crate::wire::{Digits, Digits128};
use crate::wire_orders::{OrderServer, Signed, SignedLots, TriggerRow};

/// The cash quanta per tick and lot of an instrument (`k_cash`, ECON 2.2
/// rule 1), to state `cumCash` in quanta.
pub trait CashScale {
    /// `k_cash` of `instrument`, if known.
    fn k_cash(&self, instrument: InstrumentId) -> Option<u128>;
}

impl<F: Fn(InstrumentId) -> Option<u128>> CashScale for F {
    fn k_cash(&self, instrument: InstrumentId) -> Option<u128> {
        self(instrument)
    }
}

/// `buy` or `sell`.
#[must_use]
pub const fn side(s: Side) -> &'static str {
    match s {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

/// `long` or `short`: a leg of a hedged account (ADR 0028).
#[must_use]
pub const fn position_side(s: PositionSide) -> &'static str {
    match s {
        PositionSide::Long => "long",
        PositionSide::Short => "short",
    }
}

fn leg_name(leg: Option<PositionSide>) -> Option<String> {
    leg.map(|s| position_side(s).to_owned())
}

/// The id of a leg's position: `"<instrument>:long"` (ADR 0028).
#[must_use]
pub fn leg_id(instrument: u32, leg: PositionSide) -> String {
    format!("{instrument}:{}", position_side(leg))
}

/// `oneWay` or `hedge`.
#[must_use]
pub const fn position_mode(hedge: bool) -> &'static str {
    if hedge { "hedge" } else { "oneWay" }
}

/// The reason a position mode was refused, as every S1 name in Pascal case.
#[must_use]
pub const fn position_mode_reject(r: PositionModeReject) -> &'static str {
    match r {
        PositionModeReject::UnknownAccount => "UnknownAccount",
        PositionModeReject::OpenPosition => "OpenPosition",
        PositionModeReject::LiveOrder => "LiveOrder",
        PositionModeReject::OpenTrigger => "OpenTrigger",
    }
}

const fn status(s: OrderStatus) -> &'static str {
    match s {
        OrderStatus::New => "new",
        OrderStatus::PartiallyFilled => "partiallyFilled",
        OrderStatus::Filled => "filled",
        OrderStatus::Cancelled(_) => "cancelled",
    }
}

/// The lower camel name of a cancel reason (13.8.4).
#[must_use]
pub const fn cancel_reason(r: CancelReason) -> &'static str {
    match r {
        CancelReason::Requested => "requested",
        CancelReason::IocRemainder => "iocRemainder",
        CancelReason::EngineAbort => "engineAbort",
        CancelReason::ResidualRefused => "residualRefused",
        CancelReason::SelfTradePrevention => "selfTradePrevention",
        CancelReason::MassCancel => "massCancel",
        CancelReason::Liquidation => "liquidation",
        CancelReason::AutoDeleverage => "autoDeleverage",
        CancelReason::ReplaceRejected => "replaceRejected",
        CancelReason::SessionClose => "sessionClose",
        CancelReason::ReduceOnly => "reduceOnly",
        CancelReason::PriceBand => "priceBand",
    }
}

/// The wire name of a trigger source.
#[must_use]
pub const fn trigger_source(s: TriggerSource) -> &'static str {
    match s {
        TriggerSource::Last => "last",
        TriggerSource::Mark => "mark",
        TriggerSource::Index => "index",
    }
}

/// The wire name of a trigger comparison.
#[must_use]
pub const fn trigger_op(o: TriggerOp) -> &'static str {
    match o {
        TriggerOp::AtOrAbove => "atOrAbove",
        TriggerOp::AtOrBelow => "atOrBelow",
    }
}

/// The wire name of a trigger cancel reason.
#[must_use]
pub const fn trigger_cancel_reason(r: TriggerCancelReason) -> &'static str {
    match r {
        TriggerCancelReason::Requested => "requested",
        TriggerCancelReason::Liquidation => "liquidation",
        TriggerCancelReason::ReduceOnly => "reduceOnly",
        TriggerCancelReason::Oco => "oco",
        TriggerCancelReason::Expired => "expired",
        TriggerCancelReason::SessionClosed => "sessionClosed",
    }
}

/// The wire name of a trigger reject reason.
#[must_use]
pub const fn trigger_reject(r: TriggerReject) -> &'static str {
    match r {
        TriggerReject::UnknownAccount => "unknownAccount",
        TriggerReject::UnknownInstrument => "unknownInstrument",
        TriggerReject::Invalid => "invalid",
        TriggerReject::DuplicateClOrdId => "duplicateClOrdId",
        TriggerReject::UnknownTrigger => "unknownTrigger",
        TriggerReject::NotOwner => "notOwner",
        TriggerReject::Session => "session",
        TriggerReject::QuantityOutOfRange => "quantityOutOfRange",
        TriggerReject::PositionSide => "positionSide",
    }
}

/// A trigger as its wire row.
#[must_use]
pub fn trigger_row(id: TriggerId, owner_session: u32, p: &PlaceTrigger) -> TriggerRow {
    let (ord_type, price, tif) = match p.child {
        TriggerChild::Market => ("market", 0, ""),
        TriggerChild::Limit { price, tif } => ("limit", price.0, tif_name(tif)),
    };
    TriggerRow {
        trigger_id: Digits(id.0),
        cl_ord_id: Digits(p.cl_ord_id.0),
        session: owner_session,
        instrument: p.instrument.0,
        side: side(p.side).to_owned(),
        position_side: leg_name(p.leg),
        qty: Digits(p.qty.0),
        source: trigger_source(p.source).to_owned(),
        op: trigger_op(p.op).to_owned(),
        level: Digits128(p.level.0),
        ord_type: ord_type.to_owned(),
        price: Digits128(price),
        tif: tif.to_owned(),
        reduce_only: p.reduce_only,
        oco: Digits(p.oco.unwrap_or(0)),
    }
}

const fn tif_name(t: xynthex_core::orders::Tif) -> &'static str {
    match t {
        xynthex_core::orders::Tif::Gtc => "gtc",
        xynthex_core::orders::Tif::Ioc => "ioc",
        xynthex_core::orders::Tif::Fok => "fok",
    }
}

/// The lower camel name of a close reason.
#[must_use]
pub const fn close_reason(r: CloseReason) -> &'static str {
    match r {
        CloseReason::Logout => "logout",
        CloseReason::Disconnect => "disconnect",
        CloseReason::HeartbeatTimeout => "heartbeatTimeout",
        CloseReason::SlowConsumer => "slowConsumer",
        CloseReason::Operator => "operator",
    }
}

/// The lower camel name of a liquidation outcome.
#[must_use]
pub const fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::Recovered => "recovered",
        Outcome::Open => "open",
        Outcome::Uncovered => "uncovered",
        Outcome::PlanUnavailable => "planUnavailable",
        Outcome::ClosedCovered => "closedCovered",
        Outcome::ClosedByAdl => "closedByAdl",
    }
}

/// The `state` after a pass that ended with `o`: `started` while the venue
/// keeps working on the account, `ended` once it is done (QA N35).
#[must_use]
pub const fn liquidation_state(o: Outcome) -> &'static str {
    if o.ends() { "ended" } else { "started" }
}

/// The WS request id of a record's request, or 0 when it came over another
/// dialect (13.6.4).
fn req_ref(r: &Record) -> Digits {
    r.request_ref
        .as_ref()
        .and_then(|q| std::str::from_utf8(&q.opaque).ok())
        .and_then(|s| s.strip_prefix("ws:"))
        .and_then(|s| s.parse().ok())
        .map_or(Digits(0), Digits)
}

/// The opaque reference the WS edge stores with a command (`ws:<reqId>`).
#[must_use]
pub fn ws_ref(req_id: u64) -> Vec<u8> {
    format!("ws:{req_id}").into_bytes()
}

struct Common {
    acct_seq: Digits,
    seq: Digits,
    index: u32,
    t: Digits,
    session: u32,
    replayed: bool,
}

fn common(r: &Record, replayed: bool) -> Common {
    Common {
        acct_seq: Digits(r.acct_seq),
        seq: Digits(r.seq),
        index: r.index,
        t: Digits(r.t.0),
        session: r.owner_session,
        replayed,
    }
}

/// The as-of fields, `cumCash` in signed quanta (a buy pays).
struct AsOfWire {
    order_id: Digits,
    cl_ord_id: Digits,
    instrument: u32,
    side: String,
    position_side: Option<String>,
    cum_qty: Digits,
    cum_cash: Signed,
    leaves: Digits,
    status: String,
}

fn as_of(a: &AsOf, scale: &dyn CashScale) -> AsOfWire {
    let quanta = scale
        .k_cash(a.instrument)
        .and_then(|k| a.cum_cash.checked_mul(k))
        .and_then(|q| i128::try_from(q).ok())
        .unwrap_or(0);
    AsOfWire {
        order_id: Digits(a.order.0),
        cl_ord_id: Digits(a.cl_ord_id.0),
        instrument: a.instrument.0,
        side: side(a.side).to_owned(),
        position_side: leg_name(a.leg),
        cum_qty: Digits(a.cum_qty),
        cum_cash: Signed(if matches!(a.side, Side::Buy) {
            -quanta
        } else {
            quanta
        }),
        leaves: Digits(a.leaves.0),
        status: status(a.status).to_owned(),
    }
}

/// A rejected new order has no order: the fields come from the request, and
/// for a refused trigger child, which has none, from its trigger (QA N164).
fn no_order(r: &Record, cl_ord_id: u64) -> AsOfWire {
    let q = r.request_ref.as_ref();
    let t = r.trigger.map(|t| t.trigger);
    AsOfWire {
        order_id: Digits(0),
        cl_ord_id: Digits(cl_ord_id),
        instrument: q
            .and_then(|q| q.instrument)
            .or(t.map(|t| t.instrument))
            .map_or(0, |i| i.0),
        side: q
            .and_then(|q| q.side)
            .or(t.map(|t| t.side))
            .map_or("buy", side)
            .to_owned(),
        position_side: leg_name(q.and_then(|q| q.leg).or(t.and_then(|t| t.leg))),
        cum_qty: Digits(0),
        cum_cash: Signed(0),
        leaves: Digits(0),
        status: "rejected".to_owned(),
    }
}

/// The requester's session (0 when none).
fn req_session(r: &Record) -> u32 {
    r.requesting_session.map_or(0, |s| s.0)
}

/// The frame of `record`, or `None` for an output WS order entry does not
/// carry (a posting, a level, a trade, a session open).
#[must_use]
#[allow(clippy::too_many_lines)] // one arm per output, read side by side with 13.6.4
pub fn record(record: &Record, replayed: bool, scale: &dyn CashScale) -> Option<OrderServer> {
    let c = common(record, replayed);
    let a = record.as_of.as_ref().map(|a| as_of(a, scale));
    let rr = req_ref(record);
    let rs = req_session(record);
    macro_rules! with_as_of {
        ($a:expr, $variant:ident { $($f:ident: $v:expr),* $(,)? }) => {{
            let a = $a;
            OrderServer::$variant {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                order_id: a.order_id,
                cl_ord_id: a.cl_ord_id,
                instrument: a.instrument,
                side: a.side,
                position_side: a.position_side,
                cum_qty: a.cum_qty,
                cum_cash: a.cum_cash,
                leaves: a.leaves,
                status: a.status,
                $($f: $v),*
            }
        }};
    }
    Some(match &record.output {
        VenueOutput::Core(CoreOutput::Accepted { limit, .. }) => {
            with_as_of!(
                a?,
                OrderAccepted {
                    req_ref: rr,
                    req_session: rs,
                    limit: Digits128(limit.0),
                    display_qty: record
                        .as_of
                        .as_ref()
                        .and_then(|a| a.display)
                        .map(|d| Digits(d.0)),
                }
            )
        }
        VenueOutput::Core(CoreOutput::Rejected {
            cl_ord_id, reason, ..
        }) => {
            let why = reasons::reject(reason);
            with_as_of!(
                a.unwrap_or_else(|| no_order(record, cl_ord_id.0)),
                OrderRejected {
                    req_ref: rr,
                    req_session: rs,
                    reason: why.name.to_owned(),
                    sub_code: why.sub_code,
                    text: why.text,
                }
            )
        }
        VenueOutput::Core(CoreOutput::Fill(f)) => with_as_of!(
            a?,
            Fill {
                trade_id: Digits(f.trade.0),
                liquidity: match f.liquidity {
                    Liquidity::Maker => "maker",
                    Liquidity::Taker => "taker",
                }
                .to_owned(),
                price: Digits128(f.price.0),
                qty: Digits(f.qty.0),
                fee: Some(Signed(f.fee)),
            }
        ),
        VenueOutput::Core(CoreOutput::Done { terminal, .. }) => with_as_of!(
            a?,
            OrderDone {
                terminal: match terminal {
                    Terminal::Filled => "filled",
                    Terminal::Cancelled(_) => "cancelled",
                }
                .to_owned(),
                cancel_reason: match terminal {
                    Terminal::Filled => None,
                    // ADR 0025: the settlement's cancel of a resting order.
                    Terminal::Cancelled(_) if record.expired => Some("expired".to_owned()),
                    Terminal::Cancelled(r) => Some(cancel_reason(*r).to_owned()),
                },
                req_ref: record.requesting_session.map(|_| rr),
                req_session: record.requesting_session.map(|_| rs),
            }
        ),
        VenueOutput::Core(CoreOutput::Replaced { price, qty, .. }) => with_as_of!(
            a?,
            OrderReplaced {
                req_ref: rr,
                req_session: rs,
                price: Digits128(price.0),
                qty: Digits(qty.0),
            }
        ),
        VenueOutput::Core(CoreOutput::ReplaceRejected { order, reason, .. }) => {
            let why = reasons::replace(reason);
            with_as_of!(
                a.unwrap_or_else(|| AsOfWire {
                    order_id: Digits(order.0),
                    ..no_order(record, 0)
                }),
                ReplaceRejected {
                    req_ref: rr,
                    req_session: rs,
                    reason: why.name.to_owned(),
                    sub_code: why.sub_code,
                }
            )
        }
        VenueOutput::Core(CoreOutput::CancelRejected { order, reason, .. }) => {
            let why = reasons::cancel(*reason);
            with_as_of!(
                a.unwrap_or_else(|| AsOfWire {
                    order_id: Digits(order.0),
                    ..no_order(record, 0)
                }),
                CancelRejected {
                    req_ref: rr,
                    req_session: rs,
                    reason: why.name.to_owned(),
                }
            )
        }
        VenueOutput::Core(CoreOutput::MassCancelled(r)) => OrderServer::MassCancelReport {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            req_ref: rr,
            req_session: rs,
            instrument: r.command.instrument.map(|i| i.0),
            side: r.command.side.map(|s| side(s).to_owned()),
            triggers: r.command.triggers,
            orders: r.orders,
            triggers_cancelled: r.triggers,
        },
        VenueOutput::Core(CoreOutput::MassCancelRejected { command, reason }) => {
            OrderServer::MassCancelRejected {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                req_ref: rr,
                req_session: rs,
                instrument: command.instrument.map(|i| i.0),
                side: command.side.map(|s| side(s).to_owned()),
                triggers: command.triggers,
                reason: reasons::cancel(*reason).name.to_owned(),
            }
        }
        VenueOutput::Core(CoreOutput::AdlClose(adl)) => OrderServer::AdlClose {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            instrument: adl.instrument.0,
            side: side(record.position_side.unwrap_or(Side::Buy)).to_owned(),
            // A hedged account's close is of the leg on the net side.
            position_side: record
                .legs
                .and(leg_name(record.position_side.map(|s| match s {
                    Side::Buy => PositionSide::Long,
                    Side::Sell => PositionSide::Short,
                }))),
            lots: Digits(adl.lots.0),
            position: SignedLots(adl.position),
            cash: Signed(adl.cash),
            at_mark: adl.at_mark,
        },
        VenueOutput::PositionModeChanged(change) => OrderServer::PositionModeChanged {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            req_ref: rr,
            req_session: rs,
            mode: position_mode(change.hedge).to_owned(),
        },
        VenueOutput::PositionModeRejected { reason, .. } => OrderServer::PositionModeRejected {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            req_ref: rr,
            req_session: rs,
            reason: position_mode_reject(*reason).to_owned(),
        },
        VenueOutput::SessionClosed {
            reason, cancelled, ..
        } => OrderServer::SessionClosed {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            close_reason: close_reason(*reason).to_owned(),
            cancelled: *cancelled,
        },
        VenueOutput::Liquidation(LiquidationRecord::Started(_)) => OrderServer::LiquidationStatus {
            acct_seq: c.acct_seq,
            seq: c.seq,
            index: c.index,
            t: c.t,
            session: c.session,
            replayed: c.replayed,
            state: "started".to_owned(),
            outcome: "none".to_owned(),
        },
        VenueOutput::Liquidation(LiquidationRecord::Ended { outcome: o, .. }) => {
            OrderServer::LiquidationStatus {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                state: liquidation_state(*o).to_owned(),
                outcome: outcome(*o).to_owned(),
            }
        }
        VenueOutput::Trigger(e) => match e {
            TriggerEvent::Accepted { id, trigger } => OrderServer::TriggerAccepted {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                replayed: c.replayed,
                req_ref: rr,
                req_session: rs,
                trigger: trigger_row(*id, c.session, trigger),
            },
            TriggerEvent::Rejected {
                cl_ord_id, reason, ..
            } => OrderServer::TriggerRejected {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                req_ref: rr,
                req_session: rs,
                cl_ord_id: Digits(cl_ord_id.0),
                reason: trigger_reject(*reason).to_owned(),
            },
            TriggerEvent::Fired { id, child, qty, .. } => OrderServer::TriggerFired {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                trigger_id: Digits(id.0),
                cl_ord_id: Digits(child.0),
                qty: Digits(qty.0),
            },
            TriggerEvent::Cancelled { id, reason, .. } => OrderServer::TriggerCancelled {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                req_ref: rr,
                req_session: rs,
                trigger_id: Digits(id.0),
                reason: trigger_cancel_reason(*reason).to_owned(),
            },
            TriggerEvent::Deferred { id } => OrderServer::TriggerDeferred {
                acct_seq: c.acct_seq,
                seq: c.seq,
                index: c.index,
                t: c.t,
                session: c.session,
                replayed: c.replayed,
                trigger_id: Digits(id.0),
            },
        },
        _ => return None,
    })
}
