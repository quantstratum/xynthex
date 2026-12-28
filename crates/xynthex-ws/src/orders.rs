//! WS order entry, sans IO (`docs/design/gateway.md` 13.8.4, 13.6.3, 12.1
//! S3 to S5): client requests to core commands, edge rejects, and the
//! session's `ClOrdId` map for references by `ClOrdId` (S5).
//!
//! Each accepted request is exactly one ingress item, pushed through the
//! gateway's `GatewaySession` by the server; a request refused here is an
//! `edgeReject`, untaped (I25).

use std::collections::BTreeMap;

use xynthex_core::ledger::PositionSide;
use xynthex_core::orders::{
    CancelOrder, MassCancel, NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, ReplaceOrder,
    Side, Tif,
};
use xynthex_core::triggers::{
    CancelTrigger, PlaceTrigger, TriggerChild, TriggerCommand, TriggerOp, TriggerSource,
};
use xynthex_gateway::RequestRef;
use xynthex_gateway::reports::Record;
use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, OrderId, SessionId, Ticks};

use crate::render::ws_ref;
use crate::wire::Digits;
use crate::wire_orders::{OrderClient, OrderServer};

/// What the edge refused, as an `edgeReject` (13.6.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRefusal {
    /// The request's `type`.
    pub ref_template: &'static str,
    /// Its `reqId`.
    pub req_id: u64,
    /// The `ClOrdId` it named, or 0.
    pub cl_ord_id: u64,
    /// The `OrderId` it named, or 0.
    pub order_id: u64,
    /// The S1 name.
    pub reason: &'static str,
}

impl EdgeRefusal {
    /// The frame.
    #[must_use]
    pub fn frame(&self) -> OrderServer {
        OrderServer::EdgeReject {
            ref_template: self.ref_template.to_owned(),
            req_ref: Digits(self.req_id),
            cl_ord_id: Digits(self.cl_ord_id),
            order_id: Digits(self.order_id),
            reason: self.reason.to_owned(),
            text: String::new(),
        }
    }
}

/// One session's edge state: the `ClOrdId`s it used and the orders they
/// got, from the session's own `Accepted` reports (S5).
#[derive(Debug, Default)]
pub struct OrderBookOfSession {
    accepted: BTreeMap<u64, OrderId>,
}

impl OrderBookOfSession {
    /// Learns from a report routed to the session.
    pub fn learn(&mut self, session: SessionId, r: &Record) {
        if let Some(a) = &r.as_of
            && a.owner_session == session.0
        {
            self.accepted.insert(a.cl_ord_id.0, a.order);
        }
    }

    /// The order a `ClOrdId` of this session got.
    #[must_use]
    pub fn order_of(&self, cl_ord_id: u64) -> Option<OrderId> {
        self.accepted.get(&cl_ord_id).copied()
    }
}

fn side(s: &str) -> Option<Side> {
    match s {
        "buy" => Some(Side::Buy),
        "sell" => Some(Side::Sell),
        _ => None,
    }
}

/// The leg a request names: none, or `None` for a name that is not one.
fn leg(s: Option<&str>) -> Option<Option<PositionSide>> {
    match s {
        None => Some(None),
        Some("long") => Some(Some(PositionSide::Long)),
        Some("short") => Some(Some(PositionSide::Short)),
        Some(_) => None,
    }
}

/// A `setPositionMode` as the mode asked for and its request reference, or
/// the edge's refusal (ADR 0028).
///
/// # Errors
///
/// [`EdgeRefusal`] for a mode that is not `oneWay` or `hedge`, untaped.
pub fn position_mode(req_id: u64, mode: &str) -> Result<(bool, RequestRef), EdgeRefusal> {
    let hedge = match mode {
        "oneWay" => false,
        "hedge" => true,
        _ => {
            return Err(EdgeRefusal {
                ref_template: "setPositionMode",
                req_id,
                cl_ord_id: 0,
                order_id: 0,
                reason: "Unsupported",
            });
        }
    };
    Ok((
        hedge,
        RequestRef {
            opaque: ws_ref(req_id),
            ..RequestRef::default()
        },
    ))
}

fn tif(s: &str) -> Option<Tif> {
    match s {
        "gtc" => Some(Tif::Gtc),
        "ioc" => Some(Tif::Ioc),
        "fok" => Some(Tif::Fok),
        _ => None,
    }
}

/// A client order request as one core command and its request reference
/// (S7 `request_ref`), or the edge's refusal. `owner` and `account` come
/// from the session, never from the message (gateway.md 4.1).
///
/// # Errors
///
/// [`EdgeRefusal`] for a request the edge refuses, untaped.
#[allow(clippy::too_many_lines)] // one arm per request, as in 13.6.3
pub fn command(
    req: &OrderClient,
    session: SessionId,
    account: AccountId,
    book: &OrderBookOfSession,
) -> Result<(OrderCommand, RequestRef), EdgeRefusal> {
    let owner = Owner::Session(session);
    match req {
        OrderClient::NewOrder {
            req_id,
            cl_ord_id,
            instrument,
            side: s,
            qty,
            ord_type,
            price,
            tif: t,
            post_only,
            reduce_only,
            position_side,
            display_qty,
        } => {
            let refuse = |reason| EdgeRefusal {
                ref_template: "newOrder",
                req_id: req_id.0,
                cl_ord_id: cl_ord_id.0,
                order_id: 0,
                reason,
            };
            if cl_ord_id.0 == 0 {
                return Err(refuse("InvalidClOrdId"));
            }
            let s = side(s).ok_or_else(|| refuse("Unsupported"))?;
            if qty.0 == 0 {
                return Err(refuse("InvalidQuantity"));
            }
            if display_qty.is_some_and(|d| d.0 == 0) {
                return Err(refuse("InvalidDisplayQty"));
            }
            let kind = match ord_type.as_str() {
                "limit" => OrderKind::Limit {
                    price: Ticks(price.0),
                    tif: tif(t).ok_or_else(|| refuse("Unsupported"))?,
                },
                "market" => {
                    if price.0 != 0 {
                        return Err(refuse("InvalidPrice"));
                    }
                    OrderKind::Market
                }
                _ => return Err(refuse("Unsupported")),
            };
            let leg = leg(position_side.as_deref()).ok_or_else(|| refuse("Unsupported"))?;
            let instrument = InstrumentId(*instrument);
            Ok((
                OrderCommand::New(NewOrder {
                    flags: OrderFlags {
                        post_only: *post_only,
                        reduce_only: *reduce_only,
                        leg,
                        display: display_qty.map(|d| Lots(d.0)),
                    },
                    owner,
                    account,
                    cl_ord_id: ClOrdId(cl_ord_id.0),
                    instrument,
                    side: s,
                    qty: Lots(qty.0),
                    kind,
                }),
                RequestRef {
                    opaque: ws_ref(req_id.0),
                    instrument: Some(instrument),
                    side: Some(s),
                    leg,
                },
            ))
        }
        OrderClient::CancelOrder {
            req_id,
            by,
            order_id,
            cl_ord_id,
        } => {
            let order = resolve("cancelOrder", req_id.0, by, order_id.0, cl_ord_id.0, book)?;
            Ok((
                OrderCommand::Cancel(CancelOrder { owner, order }),
                RequestRef {
                    opaque: ws_ref(req_id.0),
                    instrument: None,
                    side: None,
                    leg: None,
                },
            ))
        }
        OrderClient::ReplaceOrder {
            req_id,
            by,
            order_id,
            cl_ord_id,
            price,
            qty,
        } => {
            let order = resolve("replaceOrder", req_id.0, by, order_id.0, cl_ord_id.0, book)?;
            Ok((
                OrderCommand::Replace(ReplaceOrder {
                    owner,
                    order,
                    price: Ticks(price.0),
                    qty: Lots(qty.0),
                }),
                RequestRef {
                    opaque: ws_ref(req_id.0),
                    instrument: None,
                    side: None,
                    leg: None,
                },
            ))
        }
        OrderClient::MassCancel {
            req_id,
            instrument,
            side: s,
            triggers,
        } => {
            let side = match s.as_deref() {
                None => None,
                Some(name) => Some(side(name).ok_or(EdgeRefusal {
                    ref_template: "massCancel",
                    req_id: req_id.0,
                    cl_ord_id: 0,
                    order_id: 0,
                    reason: "Unsupported",
                })?),
            };
            let instrument = instrument.map(InstrumentId);
            Ok((
                OrderCommand::MassCancel(MassCancel {
                    owner,
                    account,
                    instrument,
                    side,
                    triggers: *triggers,
                }),
                RequestRef {
                    opaque: ws_ref(req_id.0),
                    instrument,
                    side,
                    leg: None,
                },
            ))
        }
        _ => Err(EdgeRefusal {
            ref_template: "unknown",
            req_id: 0,
            cl_ord_id: 0,
            order_id: 0,
            reason: "Unsupported",
        }),
    }
}

/// A client trigger request (XM8-15b) as one trigger command and its
/// request reference, or the edge's refusal. `owner` and `account` come
/// from the session; the core checks the rest (8.3.5).
///
/// # Errors
///
/// [`EdgeRefusal`] for a request the edge refuses, untaped.
pub fn trigger(
    req: &OrderClient,
    session: SessionId,
    account: AccountId,
) -> Result<(TriggerCommand, RequestRef), EdgeRefusal> {
    let owner = Owner::Session(session);
    let (template, req_id, cl) = match req {
        OrderClient::PlaceTrigger {
            req_id, cl_ord_id, ..
        } => ("placeTrigger", req_id.0, cl_ord_id.0),
        OrderClient::CancelTrigger { req_id, cl_ord_id } => {
            ("cancelTrigger", req_id.0, cl_ord_id.0)
        }
        _ => ("unknown", 0, 0),
    };
    let refuse = |reason| EdgeRefusal {
        ref_template: template,
        req_id,
        cl_ord_id: cl,
        order_id: 0,
        reason,
    };
    if cl == 0 {
        return Err(refuse("InvalidClOrdId"));
    }
    let context = |instrument, side, leg| RequestRef {
        opaque: ws_ref(req_id),
        instrument,
        side,
        leg,
    };
    match req {
        OrderClient::PlaceTrigger {
            instrument,
            side: s,
            qty,
            source,
            op,
            level,
            ord_type,
            price,
            tif: t,
            reduce_only,
            oco,
            position_side,
            ..
        } => {
            let s = side(s).ok_or_else(|| refuse("Unsupported"))?;
            if qty.0 == 0 {
                return Err(refuse("InvalidQuantity"));
            }
            let source = match source.as_str() {
                "last" => TriggerSource::Last,
                "mark" => TriggerSource::Mark,
                "index" => TriggerSource::Index,
                _ => return Err(refuse("Unsupported")),
            };
            let op = match op.as_str() {
                "atOrAbove" => TriggerOp::AtOrAbove,
                "atOrBelow" => TriggerOp::AtOrBelow,
                _ => return Err(refuse("Unsupported")),
            };
            if level.0 == 0 {
                return Err(refuse("InvalidPrice"));
            }
            let child = match ord_type.as_str() {
                "limit" => {
                    if price.0 == 0 {
                        return Err(refuse("InvalidPrice"));
                    }
                    TriggerChild::Limit {
                        price: Ticks(price.0),
                        tif: tif(t).ok_or_else(|| refuse("Unsupported"))?,
                    }
                }
                "market" => {
                    if price.0 != 0 {
                        return Err(refuse("InvalidPrice"));
                    }
                    // A market child has no time in force: the field is
                    // empty (13.8.4), or refused as an unknown tif is.
                    if !t.is_empty() {
                        return Err(refuse("Unsupported"));
                    }
                    TriggerChild::Market
                }
                _ => return Err(refuse("Unsupported")),
            };
            let leg = leg(position_side.as_deref()).ok_or_else(|| refuse("Unsupported"))?;
            let instrument = InstrumentId(*instrument);
            Ok((
                TriggerCommand::Place(PlaceTrigger {
                    owner,
                    account,
                    cl_ord_id: ClOrdId(cl),
                    instrument,
                    side: s,
                    qty: Lots(qty.0),
                    source,
                    op,
                    level: Ticks(level.0),
                    child,
                    reduce_only: *reduce_only,
                    oco: (oco.0 != 0).then_some(oco.0),
                    leg,
                }),
                context(Some(instrument), Some(s), leg),
            ))
        }
        OrderClient::CancelTrigger { .. } => Ok((
            TriggerCommand::Cancel(CancelTrigger {
                owner,
                account,
                cl_ord_id: ClOrdId(cl),
            }),
            context(None, None, None),
        )),
        _ => Err(refuse("Unsupported")),
    }
}

/// S5: an `OrderId` is used as is (the core decides `UnknownOrder` or
/// `NotOwner`); a `ClOrdId` resolves through the session's own map, and
/// one it does not hold is `UnknownOrderRef` at the edge.
fn resolve(
    template: &'static str,
    req_id: u64,
    by: &str,
    order_id: u64,
    cl_ord_id: u64,
    book: &OrderBookOfSession,
) -> Result<OrderId, EdgeRefusal> {
    let refuse = |reason| EdgeRefusal {
        ref_template: template,
        req_id,
        cl_ord_id,
        order_id,
        reason,
    };
    match by {
        "orderId" => Ok(OrderId(order_id)),
        "clOrdId" => book
            .order_of(cl_ord_id)
            .ok_or_else(|| refuse("UnknownOrderRef")),
        _ => Err(refuse("Unsupported")),
    }
}

/// The request id of a request, for an edge reject of a refused push.
#[must_use]
pub const fn req_id_of(req: &OrderClient) -> (&'static str, u64, u64, u64) {
    match req {
        OrderClient::NewOrder {
            req_id, cl_ord_id, ..
        } => ("newOrder", req_id.0, cl_ord_id.0, 0),
        OrderClient::CancelOrder {
            req_id,
            cl_ord_id,
            order_id,
            ..
        } => ("cancelOrder", req_id.0, cl_ord_id.0, order_id.0),
        OrderClient::ReplaceOrder {
            req_id,
            cl_ord_id,
            order_id,
            ..
        } => ("replaceOrder", req_id.0, cl_ord_id.0, order_id.0),
        OrderClient::ReportReplayRequest { req_id, .. } => ("reportReplayRequest", req_id.0, 0, 0),
        OrderClient::MassCancel { req_id, .. } => ("massCancel", req_id.0, 0, 0),
        OrderClient::PlaceTrigger {
            req_id, cl_ord_id, ..
        } => ("placeTrigger", req_id.0, cl_ord_id.0, 0),
        OrderClient::CancelTrigger { req_id, cl_ord_id } => {
            ("cancelTrigger", req_id.0, cl_ord_id.0, 0)
        }
        OrderClient::SetPositionMode { req_id, .. } => ("setPositionMode", req_id.0, 0, 0),
        OrderClient::OpenSession { .. } => ("openSession", 0, 0, 0),
        OrderClient::CloseSession {} => ("closeSession", 0, 0, 0),
        OrderClient::Subscribe { .. } => ("subscribe", 0, 0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Digits128;

    fn new_order(cl: u64, ord_type: &str, price: u128) -> OrderClient {
        OrderClient::NewOrder {
            req_id: Digits(7),
            cl_ord_id: Digits(cl),
            instrument: 42,
            side: "buy".to_owned(),
            qty: Digits(10),
            ord_type: ord_type.to_owned(),
            price: Digits128(price),
            tif: "gtc".to_owned(),
            post_only: false,
            reduce_only: false,
            position_side: None,
            display_qty: None,
        }
    }

    fn place_trigger(
        cl: u64,
        ord_type: &str,
        price: u128,
        level: u128,
        source: &str,
    ) -> OrderClient {
        OrderClient::PlaceTrigger {
            req_id: Digits(8),
            cl_ord_id: Digits(cl),
            instrument: 42,
            side: "sell".to_owned(),
            qty: Digits(10),
            source: source.to_owned(),
            op: "atOrBelow".to_owned(),
            level: Digits128(level),
            ord_type: ord_type.to_owned(),
            price: Digits128(price),
            tif: if ord_type == "market" {
                String::new()
            } else {
                "gtc".to_owned()
            },
            reduce_only: true,
            oco: Digits(5),
            position_side: None,
        }
    }

    #[test]
    fn trigger_requests_become_one_trigger_command_with_the_session_as_owner() {
        let (cmd, r) = trigger(
            &place_trigger(4, "limit", 2799, 2800, "mark"),
            SessionId(3),
            AccountId(9),
        )
        .unwrap();
        let TriggerCommand::Place(p) = cmd else {
            panic!("{cmd:?}")
        };
        assert_eq!(
            (p.owner, p.account),
            (Owner::Session(SessionId(3)), AccountId(9))
        );
        assert_eq!(
            (p.source, p.op, p.level),
            (TriggerSource::Mark, TriggerOp::AtOrBelow, Ticks(2800))
        );
        assert_eq!(
            p.child,
            TriggerChild::Limit {
                price: Ticks(2799),
                tif: Tif::Gtc
            }
        );
        assert_eq!((p.reduce_only, p.oco), (true, Some(5)));
        assert_eq!(
            (r.instrument, r.side),
            (Some(InstrumentId(42)), Some(Side::Sell))
        );
        let (cmd, _) = trigger(
            &OrderClient::CancelTrigger {
                req_id: Digits(9),
                cl_ord_id: Digits(4),
            },
            SessionId(3),
            AccountId(9),
        )
        .unwrap();
        assert!(matches!(cmd, TriggerCommand::Cancel(c) if c.cl_ord_id == ClOrdId(4)));
    }

    #[test]
    fn the_edge_refuses_malformed_triggers() {
        let reason = |req: &OrderClient| {
            trigger(req, SessionId(3), AccountId(9))
                .map(|_| ())
                .unwrap_err()
                .reason
        };
        assert_eq!(
            reason(&place_trigger(0, "market", 0, 1, "last")),
            "InvalidClOrdId"
        );
        assert_eq!(
            reason(&place_trigger(1, "market", 0, 0, "last")),
            "InvalidPrice"
        );
        assert_eq!(
            reason(&place_trigger(1, "market", 3, 1, "last")),
            "InvalidPrice"
        );
        assert_eq!(
            reason(&place_trigger(1, "limit", 0, 1, "last")),
            "InvalidPrice"
        );
        assert_eq!(
            reason(&place_trigger(1, "market", 0, 1, "bid")),
            "Unsupported"
        );
        assert_eq!(
            reason(&place_trigger(1, "stop", 0, 1, "last")),
            "Unsupported"
        );
        let mut with_tif = place_trigger(1, "market", 0, 1, "last");
        if let OrderClient::PlaceTrigger { tif, .. } = &mut with_tif {
            "gtc".clone_into(tif);
        }
        assert_eq!(reason(&with_tif), "Unsupported");
    }

    #[test]
    fn requests_become_one_command_with_the_session_as_owner() {
        let book = OrderBookOfSession::default();
        let (cmd, r) = command(
            &new_order(1, "limit", 3001),
            SessionId(3),
            AccountId(9),
            &book,
        )
        .unwrap();
        match cmd {
            OrderCommand::New(n) => {
                assert_eq!(n.owner, Owner::Session(SessionId(3)));
                assert_eq!(n.account, AccountId(9));
                assert_eq!(
                    n.kind,
                    OrderKind::Limit {
                        price: Ticks(3001),
                        tif: Tif::Gtc
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(r.opaque, b"ws:7");
        assert_eq!(r.instrument, Some(InstrumentId(42)));
    }

    #[test]
    fn edge_refusals_name_their_s1_reason() {
        let book = OrderBookOfSession::default();
        let e = |req| {
            command(&req, SessionId(1), AccountId(1), &book)
                .unwrap_err()
                .reason
        };
        assert_eq!(e(new_order(0, "limit", 1)), "InvalidClOrdId");
        assert_eq!(e(new_order(1, "market", 5)), "InvalidPrice");
        assert_eq!(e(new_order(1, "stop", 5)), "Unsupported");
        let by_cl = OrderClient::CancelOrder {
            req_id: Digits(2),
            by: "clOrdId".to_owned(),
            order_id: Digits(0),
            cl_ord_id: Digits(99),
        };
        assert_eq!(e(by_cl), "UnknownOrderRef");
        // By OrderId: any order of the account, the core decides (S5).
        let by_id = OrderClient::CancelOrder {
            req_id: Digits(2),
            by: "orderId".to_owned(),
            order_id: Digits(4000),
            cl_ord_id: Digits(0),
        };
        let (cmd, _) = command(&by_id, SessionId(1), AccountId(1), &book).unwrap();
        assert!(matches!(cmd, OrderCommand::Cancel(c) if c.order == OrderId(4000)));
    }
}
