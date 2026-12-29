//! SBE order entry requests to core commands, sans IO
//! (`docs/design/gateway.md` 13.6.3, 12.1 S2 to S5; XM4-13b). Every
//! enumerated field is checked by hand (13.5: no SBE enum); a value not
//! listed is an edge reject naming the field's S1 reason, untaped. Owner,
//! session and account come from the session, never from the message.

use std::collections::BTreeMap;

use ironsbe_core::decoder::SbeDecoder;
use ironsbe_core::header::MessageHeader;
use xynthex_core::orders::{
    CancelOrder, MassCancel, NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, PositionSide,
    ReplaceOrder, Side, Tif,
};
use xynthex_core::triggers::{
    CancelTrigger, PlaceTrigger, TriggerChild, TriggerCommand, TriggerOp, TriggerSource,
};
use xynthex_gateway::RequestRef;
use xynthex_gateway::reports::Record;
use xynthex_gateway::s1::S1;
use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, OrderId, SessionId, Ticks};

use crate::codec;
use crate::encode::ticks_of;

/// The opaque reference the SBE edge stores with a command: `sbe:` and the
/// FIXP inbound sequence number (13.6.3 `reqRef`).
#[must_use]
pub fn sbe_ref(req_ref: u64) -> Vec<u8> {
    format!("sbe:{req_ref}").into_bytes()
}

/// The SBE `reqRef` of a record's request, 0 when it came over another
/// dialect (13.6.4).
#[must_use]
pub fn req_ref_of(r: &Record) -> u64 {
    r.request_ref
        .as_ref()
        .and_then(|q| std::str::from_utf8(&q.opaque).ok())
        .and_then(|s| s.strip_prefix("sbe:"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// What the edge refused, as an `EdgeReject` (118).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeRefusal {
    /// The request's template id.
    pub ref_template: u16,
    /// Its `reqRef`.
    pub req_ref: u64,
    /// The `ClOrdId` it named, or 0.
    pub cl_ord_id: u64,
    /// The `OrderId` it named, or 0.
    pub order_id: u64,
    /// The S1 reason.
    pub reason: S1,
}

/// A decoded client request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// 101 to 103, and 107 (schema version 4, issue #22): one core
    /// command, with its reference.
    Command(OrderCommand, RequestRef),
    /// 105 and 106 (schema version 3, XM8-15b): one trigger command, with
    /// its reference.
    Trigger(TriggerCommand, RequestRef),
    /// 104: a recovery from `from`.
    Replay {
        /// The first `acctSeq` wanted.
        from: u64,
    },
}

/// One session's `ClOrdId` map, from its own reports (S5): an order is in
/// it while it is live. A terminal record (filled, cancelled) drops its
/// entry, so the map stays bounded by the session's live orders, and a
/// dead `ClOrdId` then gets the edge's `UnknownOrderRef`.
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
            if matches!(
                a.status,
                xynthex_gateway::reports::OrderStatus::Filled
                    | xynthex_gateway::reports::OrderStatus::Cancelled(_)
            ) {
                self.accepted.remove(&a.cl_ord_id.0);
            } else {
                self.accepted.insert(a.cl_ord_id.0, a.order);
            }
        }
    }

    /// The live orders it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.accepted.len()
    }

    /// True when it holds no live order.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.accepted.is_empty()
    }

    /// The order a `ClOrdId` of this session got.
    #[must_use]
    pub fn order_of(&self, cl_ord_id: u64) -> Option<OrderId> {
        self.accepted.get(&cl_ord_id).copied()
    }
}

const fn side(v: u8) -> Option<Side> {
    match v {
        0 => Some(Side::Buy),
        1 => Some(Side::Sell),
        _ => None,
    }
}

/// `positionSide` of `PlaceTrigger` (105), since version 5: 0 no leg, 1
/// long, 2 short; absent from an older frame, which names none.
const fn position_side(v: Option<u8>) -> Option<Option<PositionSide>> {
    match v {
        None | Some(0) => Some(None),
        Some(1) => Some(Some(PositionSide::Long)),
        Some(2) => Some(Some(PositionSide::Short)),
        Some(_) => None,
    }
}

/// `source` of `PlaceTrigger` (105): 0 last, 1 mark, 2 index.
const fn trigger_source(v: u8) -> Option<TriggerSource> {
    match v {
        0 => Some(TriggerSource::Last),
        1 => Some(TriggerSource::Mark),
        2 => Some(TriggerSource::Index),
        _ => None,
    }
}

/// `op` of `PlaceTrigger` (105): 0 at or above, 1 at or below.
const fn trigger_op(v: u8) -> Option<TriggerOp> {
    match v {
        0 => Some(TriggerOp::AtOrAbove),
        1 => Some(TriggerOp::AtOrBelow),
        _ => None,
    }
}

const fn tif(v: u8) -> Option<Tif> {
    match v {
        0 => Some(Tif::Gtc),
        1 => Some(Tif::Ioc),
        2 => Some(Tif::Fok),
        _ => None,
    }
}

/// One client application message, with the FIXP inbound sequence number
/// as its `reqRef`, to a request or the edge's refusal.
///
/// # Errors
///
/// [`EdgeRefusal`] for a request the edge refuses (untaped).
#[allow(clippy::too_many_lines)] // one arm per template, as in 13.6.3
pub fn request(
    payload: &[u8],
    req_ref: u64,
    session: SessionId,
    account: AccountId,
    book: &OrderBookOfSession,
) -> Result<Request, EdgeRefusal> {
    let (template, version) = if payload.len() >= MessageHeader::ENCODED_LENGTH {
        let h = MessageHeader::wrap(payload, 0);
        (h.template_id, h.version)
    } else {
        (0, 0)
    };
    let refuse = |cl: u64, order: u64, reason: S1| EdgeRefusal {
        ref_template: template,
        req_ref,
        cl_ord_id: cl,
        order_id: order,
        reason,
    };
    let owner = Owner::Session(session);
    let context = |instrument: Option<InstrumentId>,
                   side: Option<Side>,
                   leg: Option<PositionSide>| RequestRef {
        opaque: sbe_ref(req_ref),
        instrument,
        side,
        leg,
    };
    match template {
        codec::NewOrderDecoder::TEMPLATE_ID => {
            let d = codec::NewOrderDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let cl = d.cl_ord_id();
            if cl == 0 {
                return Err(refuse(cl, 0, S1::InvalidClOrdId));
            }
            let s = side(d.side()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?;
            if d.qty() == 0 {
                return Err(refuse(cl, 0, S1::InvalidQuantity));
            }
            let price = ticks_of(&d.price());
            let kind = match d.ord_type() {
                0 => OrderKind::Limit {
                    price: Ticks(price),
                    tif: tif(d.tif()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?,
                },
                1 => {
                    if price != 0 {
                        return Err(refuse(cl, 0, S1::InvalidPrice));
                    }
                    OrderKind::Market
                }
                _ => return Err(refuse(cl, 0, S1::Unsupported)),
            };
            // `execInst` since version 4 (issue #20): a frame of an older
            // version has no flag. The leg's bits (2 long, 3 short) since
            // version 5 (ADR 0028): to a version 4 client they stay unknown.
            let mut flags = match d.exec_inst() {
                None => OrderFlags::NONE,
                Some(bits) => OrderFlags::from_bits(bits)
                    .filter(|f| f.leg.is_none() || version >= 5)
                    .ok_or_else(|| refuse(cl, 0, S1::Unsupported))?,
            };
            // `displayQty` since version 6 (ADR 0031): 0 shows whole.
            flags.display = d.display_qty().filter(|q| *q > 0).map(Lots);
            let instrument = InstrumentId(d.instrument());
            Ok(Request::Command(
                OrderCommand::New(NewOrder {
                    flags,
                    owner,
                    account,
                    cl_ord_id: ClOrdId(cl),
                    instrument,
                    side: s,
                    qty: Lots(d.qty()),
                    kind,
                }),
                context(Some(instrument), Some(s), flags.leg),
            ))
        }
        codec::CancelOrderDecoder::TEMPLATE_ID => {
            let d = codec::CancelOrderDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let order = resolve(d.by(), d.order_id(), d.cl_ord_id(), book)
                .map_err(|r| refuse(d.cl_ord_id(), d.order_id(), r))?;
            Ok(Request::Command(
                OrderCommand::Cancel(CancelOrder { owner, order }),
                context(None, None, None),
            ))
        }
        codec::ReplaceOrderDecoder::TEMPLATE_ID => {
            let d = codec::ReplaceOrderDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let order = resolve(d.by(), d.order_id(), d.cl_ord_id(), book)
                .map_err(|r| refuse(d.cl_ord_id(), d.order_id(), r))?;
            Ok(Request::Command(
                OrderCommand::Replace(ReplaceOrder {
                    owner,
                    order,
                    price: Ticks(ticks_of(&d.price())),
                    qty: Lots(d.qty()),
                }),
                context(None, None, None),
            ))
        }
        // Version gating (13.5): the trigger templates are `sinceVersion`
        // 3; a frame whose header names an older version is not one.
        codec::PlaceTriggerDecoder::TEMPLATE_ID | codec::CancelTriggerDecoder::TEMPLATE_ID
            if version < 3 =>
        {
            Err(refuse(0, 0, S1::Unsupported))
        }
        codec::PlaceTriggerDecoder::TEMPLATE_ID => {
            let d = codec::PlaceTriggerDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let cl = d.cl_ord_id();
            if cl == 0 {
                return Err(refuse(cl, 0, S1::InvalidClOrdId));
            }
            let s = side(d.side()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?;
            if d.qty() == 0 {
                return Err(refuse(cl, 0, S1::InvalidQuantity));
            }
            let source =
                trigger_source(d.source()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?;
            let op = trigger_op(d.op()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?;
            let level = ticks_of(&d.level());
            if level == 0 {
                return Err(refuse(cl, 0, S1::InvalidPrice));
            }
            let price = ticks_of(&d.price());
            // As `NewOrder`: a market child ignores `tif` and needs price 0.
            let child = match d.ord_type() {
                0 => {
                    if price == 0 {
                        return Err(refuse(cl, 0, S1::InvalidPrice));
                    }
                    TriggerChild::Limit {
                        price: Ticks(price),
                        tif: tif(d.tif()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?,
                    }
                }
                1 => {
                    if price != 0 {
                        return Err(refuse(cl, 0, S1::InvalidPrice));
                    }
                    TriggerChild::Market
                }
                _ => return Err(refuse(cl, 0, S1::Unsupported)),
            };
            let reduce_only = match d.reduce_only() {
                0 => false,
                1 => true,
                _ => return Err(refuse(cl, 0, S1::Unsupported)),
            };
            let leg =
                position_side(d.position_side()).ok_or_else(|| refuse(cl, 0, S1::Unsupported))?;
            let instrument = InstrumentId(d.instrument());
            Ok(Request::Trigger(
                TriggerCommand::Place(PlaceTrigger {
                    owner,
                    account,
                    cl_ord_id: ClOrdId(cl),
                    instrument,
                    side: s,
                    qty: Lots(d.qty()),
                    source,
                    op,
                    level: Ticks(level),
                    child,
                    reduce_only,
                    oco: (d.oco() != 0).then_some(d.oco()),
                    leg,
                }),
                context(Some(instrument), Some(s), leg),
            ))
        }
        codec::CancelTriggerDecoder::TEMPLATE_ID => {
            let d = codec::CancelTriggerDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let cl = d.cl_ord_id();
            if cl == 0 {
                return Err(refuse(cl, 0, S1::InvalidClOrdId));
            }
            Ok(Request::Trigger(
                TriggerCommand::Cancel(CancelTrigger {
                    owner,
                    account,
                    cl_ord_id: ClOrdId(cl),
                }),
                context(None, None, None),
            ))
        }
        // Issue #22: `MassCancel` (107) is `sinceVersion` 4. `scope` 0 all
        // instruments, 1 `instrument` only; `side` 0 buy, 1 sell, 2 both;
        // `triggers` 0 or 1.
        codec::MassCancelDecoder::TEMPLATE_ID if version < 4 => Err(refuse(0, 0, S1::Unsupported)),
        codec::MassCancelDecoder::TEMPLATE_ID => {
            let d = codec::MassCancelDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            let instrument = match d.scope() {
                0 => None,
                1 => Some(InstrumentId(d.instrument())),
                _ => return Err(refuse(0, 0, S1::Unsupported)),
            };
            let side = match d.side() {
                2 => None,
                v => Some(side(v).ok_or_else(|| refuse(0, 0, S1::Unsupported))?),
            };
            let triggers = match d.triggers() {
                0 => false,
                1 => true,
                _ => return Err(refuse(0, 0, S1::Unsupported)),
            };
            Ok(Request::Command(
                OrderCommand::MassCancel(MassCancel {
                    owner,
                    account,
                    instrument,
                    side,
                    triggers,
                }),
                context(instrument, side, None),
            ))
        }
        codec::ReportReplayRequestDecoder::TEMPLATE_ID => {
            let d = codec::ReportReplayRequestDecoder::decode(payload)
                .map_err(|_| refuse(0, 0, S1::Unsupported))?;
            Ok(Request::Replay { from: d.from() })
        }
        // An unknown template, or a server template sent by the client.
        _ => Err(refuse(0, 0, S1::Unsupported)),
    }
}

/// The refusal of `payload` for a `reason` that is not its content (a rate
/// limit, a full ingress, an ended run): it names the request's `clOrdId`
/// and `orderId` as given, 0 for one it does not carry or a frame that does
/// not decode (QA P37).
#[must_use]
pub fn refusal(payload: &[u8], req_ref: u64, reason: S1) -> EdgeRefusal {
    let (template, version) = if payload.len() >= MessageHeader::ENCODED_LENGTH {
        let h = MessageHeader::wrap(payload, 0);
        (h.template_id, h.version)
    } else {
        (0, 0)
    };
    let named = match template {
        codec::NewOrderDecoder::TEMPLATE_ID => codec::NewOrderDecoder::decode(payload)
            .ok()
            .map(|d| (d.cl_ord_id(), 0)),
        codec::CancelOrderDecoder::TEMPLATE_ID => codec::CancelOrderDecoder::decode(payload)
            .ok()
            .map(|d| (d.cl_ord_id(), d.order_id())),
        codec::ReplaceOrderDecoder::TEMPLATE_ID => codec::ReplaceOrderDecoder::decode(payload)
            .ok()
            .map(|d| (d.cl_ord_id(), d.order_id())),
        codec::PlaceTriggerDecoder::TEMPLATE_ID if version >= 3 => {
            codec::PlaceTriggerDecoder::decode(payload)
                .ok()
                .map(|d| (d.cl_ord_id(), 0))
        }
        codec::CancelTriggerDecoder::TEMPLATE_ID if version >= 3 => {
            codec::CancelTriggerDecoder::decode(payload)
                .ok()
                .map(|d| (d.cl_ord_id(), 0))
        }
        _ => None,
    };
    let (cl_ord_id, order_id) = named.unwrap_or((0, 0));
    EdgeRefusal {
        ref_template: template,
        req_ref,
        cl_ord_id,
        order_id,
        reason,
    }
}

/// S5: by `OrderId` (0) as is, the core decides; by `ClOrdId` (1) through
/// the session's own map, `UnknownOrderRef` when it does not hold it.
fn resolve(
    by: u8,
    order_id: u64,
    cl_ord_id: u64,
    book: &OrderBookOfSession,
) -> Result<OrderId, S1> {
    match by {
        0 => Ok(OrderId(order_id)),
        1 => book.order_of(cl_ord_id).ok_or(S1::UnknownOrderRef),
        _ => Err(S1::Unsupported),
    }
}

/// The client's `cod` of `Credentials` (100): `None` for the account's
/// default.
///
/// The outer `None` is a value not listed.
#[must_use]
pub const fn cod(v: u8) -> Option<Option<bool>> {
    match v {
        0 => Some(None),
        1 => Some(Some(true)),
        2 => Some(Some(false)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_order(cl: u64, side: u8, ord_type: u8, price: u128, tif: u8) -> Vec<u8> {
        let mut b = vec![0u8; 256];
        let mut e = codec::NewOrderEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_cl_ord_id(cl)
            .set_instrument(42)
            .set_side(side)
            .set_qty(10)
            .set_ord_type(ord_type)
            .set_tif(tif);
        #[allow(clippy::cast_possible_truncation)]
        e.set_price()
            .set_lo(price as u64)
            .set_hi((price >> 64) as u64);
        let n = e.finish();
        b.truncate(n);
        b
    }

    fn reason(payload: &[u8]) -> S1 {
        request(
            payload,
            9,
            SessionId(3),
            AccountId(7),
            &OrderBookOfSession::default(),
        )
        .expect_err("refused")
        .reason
    }

    #[test]
    fn a_new_order_becomes_one_command_owned_by_the_session() {
        let r = request(
            &new_order(5, 0, 0, 3001, 0),
            9,
            SessionId(3),
            AccountId(7),
            &OrderBookOfSession::default(),
        )
        .expect("accepted");
        let Request::Command(OrderCommand::New(n), ctx) = r else {
            panic!("a new order")
        };
        assert_eq!(n.owner, Owner::Session(SessionId(3)));
        assert_eq!(n.account, AccountId(7));
        assert_eq!(
            n.kind,
            OrderKind::Limit {
                price: Ticks(3001),
                tif: Tif::Gtc
            }
        );
        assert_eq!(ctx.opaque, b"sbe:9");
    }

    /// 13.5, plan XM4-13b: one test per enumerated inbound field at an
    /// out of range value: an edge reject, nothing pushed.
    #[test]
    fn every_enumerated_field_out_of_range_is_an_edge_reject() {
        assert_eq!(reason(&new_order(5, 2, 0, 1, 0)), S1::Unsupported, "side");
        assert_eq!(
            reason(&new_order(5, 0, 2, 1, 0)),
            S1::Unsupported,
            "ordType"
        );
        assert_eq!(reason(&new_order(5, 0, 0, 1, 3)), S1::Unsupported, "tif");
        assert_eq!(reason(&new_order(0, 0, 0, 1, 0)), S1::InvalidClOrdId);
        assert_eq!(reason(&new_order(5, 0, 1, 7, 0)), S1::InvalidPrice);
        let mut b = vec![0u8; 64];
        let mut e = codec::CancelOrderEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_by(2).set_order_id(4).set_cl_ord_id(0);
        let n = e.finish();
        b.truncate(n);
        assert_eq!(reason(&b), S1::Unsupported, "by");
        assert_eq!(cod(3), None, "cod");
        assert_eq!(cod(0), Some(None));
    }

    fn place_trigger(fill: impl FnOnce(&mut codec::PlaceTriggerEncoder<'_>)) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        let mut e = codec::PlaceTriggerEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_cl_ord_id(8)
            .set_instrument(2)
            .set_side(1)
            .set_qty(3)
            .set_source(1)
            .set_op(1)
            .set_ord_type(0)
            .set_tif(1)
            .set_reduce_only(1)
            .set_oco(77);
        e.set_level().set_lo(90).set_hi(0);
        e.set_price().set_lo(89).set_hi(0);
        fill(&mut e);
        let n = e.finish();
        b.truncate(n);
        b
    }

    fn trigger_request(b: &[u8]) -> Result<Request, EdgeRefusal> {
        request(
            b,
            6,
            SessionId(3),
            AccountId(7),
            &OrderBookOfSession::default(),
        )
    }

    /// XM8-15b: `PlaceTrigger` (105) and `CancelTrigger` (106) of schema
    /// version 3 become one trigger command owned by the session.
    #[test]
    fn a_place_trigger_becomes_one_trigger_command() {
        let Request::Trigger(TriggerCommand::Place(p), ctx) =
            trigger_request(&place_trigger(|_| {})).expect("accepted")
        else {
            panic!("a trigger")
        };
        assert_eq!(
            p,
            PlaceTrigger {
                owner: Owner::Session(SessionId(3)),
                account: AccountId(7),
                cl_ord_id: ClOrdId(8),
                instrument: InstrumentId(2),
                side: Side::Sell,
                qty: Lots(3),
                source: TriggerSource::Mark,
                op: TriggerOp::AtOrBelow,
                level: Ticks(90),
                child: TriggerChild::Limit {
                    price: Ticks(89),
                    tif: Tif::Ioc
                },
                reduce_only: true,
                oco: Some(77),
                leg: None,
            }
        );
        assert_eq!(ctx.opaque, b"sbe:6");
        let mut b = vec![0u8; 64];
        let mut e = codec::CancelTriggerEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_cl_ord_id(8);
        let n = e.finish();
        b.truncate(n);
        assert!(matches!(
            trigger_request(&b),
            Ok(Request::Trigger(TriggerCommand::Cancel(c), _)) if c.cl_ord_id == ClOrdId(8)
        ));
    }

    /// Issue #22: `MassCancel` (107) becomes one mass cancel of the session;
    /// a bad `scope`, `side` or `triggers`, or a header older than version
    /// 4, is `Unsupported`.
    #[test]
    fn a_mass_cancel_becomes_one_command() {
        let frame = |f: fn(&mut codec::MassCancelEncoder<'_>)| {
            let mut b = vec![0u8; 64];
            let mut e = codec::MassCancelEncoder::wrap(&mut b, 0).expect("wrap");
            e.set_scope(1).set_instrument(2).set_side(1).set_triggers(1);
            f(&mut e);
            let n = e.finish();
            b.truncate(n);
            b
        };
        let Ok(Request::Command(OrderCommand::MassCancel(m), ctx)) =
            trigger_request(&frame(|_| {}))
        else {
            panic!("a mass cancel")
        };
        assert_eq!(
            m,
            MassCancel {
                owner: Owner::Session(SessionId(3)),
                account: AccountId(7),
                instrument: Some(InstrumentId(2)),
                side: Some(Side::Sell),
                triggers: true,
            }
        );
        assert_eq!(ctx.opaque, b"sbe:6");
        let Ok(Request::Command(OrderCommand::MassCancel(all), _)) = trigger_request(&frame(|e| {
            e.set_scope(0).set_side(2).set_triggers(0);
        })) else {
            panic!("a mass cancel")
        };
        assert_eq!(
            (all.instrument, all.side, all.triggers),
            (None, None, false)
        );
        for bad in [
            frame(|e| {
                e.set_scope(2);
            }),
            frame(|e| {
                e.set_side(3);
            }),
            frame(|e| {
                e.set_triggers(2);
            }),
        ] {
            assert_eq!(
                trigger_request(&bad).expect_err("refused").reason,
                S1::Unsupported
            );
        }
        let mut old = frame(|_| {});
        old[6..8].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(
            trigger_request(&old).expect_err("refused").reason,
            S1::Unsupported
        );
    }

    /// Each enumerated or bounded field out of range is an edge reject; a
    /// trigger template under a header of version 2 is `Unsupported`.
    #[test]
    fn a_bad_place_trigger_is_an_edge_reject() {
        let r = |f: fn(&mut codec::PlaceTriggerEncoder<'_>)| {
            trigger_request(&place_trigger(f))
                .expect_err("refused")
                .reason
        };
        assert_eq!(
            r(|e| {
                e.set_side(2);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_source(3);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_op(2);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_ord_type(2);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_tif(3);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_reduce_only(2);
            }),
            S1::Unsupported
        );
        assert_eq!(
            r(|e| {
                e.set_cl_ord_id(0);
            }),
            S1::InvalidClOrdId
        );
        assert_eq!(
            r(|e| {
                e.set_qty(0);
            }),
            S1::InvalidQuantity
        );
        assert_eq!(
            r(|e| {
                e.set_level().set_lo(0);
            }),
            S1::InvalidPrice
        );
        assert_eq!(
            r(|e| {
                e.set_price().set_lo(0);
            }),
            S1::InvalidPrice
        );
        assert_eq!(
            r(|e| {
                e.set_ord_type(1);
            }),
            S1::InvalidPrice,
            "a market child has no price"
        );
        let mut v2 = place_trigger(|_| {});
        v2[6..8].copy_from_slice(&2_u16.to_le_bytes());
        assert_eq!(
            trigger_request(&v2).expect_err("refused").reason,
            S1::Unsupported
        );
    }

    /// Issues #20, #21: `execInst` bit 0 is post only and bit 1 reduce
    /// only (since version 4); an
    /// unknown bit is `Unsupported`; a version 3 frame with the old block
    /// length (39) has no flag.
    #[test]
    fn exec_inst_carries_the_order_flags() {
        let flags_of = |b: &[u8]| match trigger_request(b) {
            Ok(Request::Command(OrderCommand::New(n), _)) => Ok(n.flags),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.reason),
        };
        let mut b = new_order(5, 0, 0, 3001, 0);
        assert_eq!(flags_of(&b), Ok(OrderFlags::NONE));
        b[MessageHeader::ENCODED_LENGTH + 39] = 1;
        assert_eq!(flags_of(&b), Ok(OrderFlags::POST_ONLY));
        b[MessageHeader::ENCODED_LENGTH + 39] = 2;
        assert_eq!(flags_of(&b), Ok(OrderFlags::REDUCE_ONLY));
        b[MessageHeader::ENCODED_LENGTH + 39] = 0x80;
        assert_eq!(flags_of(&b), Err(S1::Unsupported));
        // A version 3 client: block length 39, no `execInst`.
        let mut old = new_order(5, 0, 0, 3001, 0);
        old.truncate(MessageHeader::ENCODED_LENGTH + 39);
        old[0..2].copy_from_slice(&39_u16.to_le_bytes());
        old[6..8].copy_from_slice(&3_u16.to_le_bytes());
        assert_eq!(flags_of(&old), Ok(OrderFlags::NONE));
    }

    /// ADR 0031: `NewOrder.displayQty` since version 6: 0 shows whole, and
    /// so does the frame of a version 5 client, of block length 40.
    #[test]
    fn an_order_names_what_it_shows_since_version_6() {
        let display = |b: &[u8]| match trigger_request(b) {
            Ok(Request::Command(OrderCommand::New(n), _)) => n.flags.display,
            other => panic!("{other:?}"),
        };
        let mut b = new_order(5, 0, 0, 3001, 0);
        assert_eq!(display(&b), None);
        b[MessageHeader::ENCODED_LENGTH + 40] = 7;
        assert_eq!(display(&b), Some(Lots(7)));
        let mut old = b.clone();
        old.truncate(MessageHeader::ENCODED_LENGTH + 40);
        old[0..2].copy_from_slice(&40_u16.to_le_bytes());
        old[6..8].copy_from_slice(&5_u16.to_le_bytes());
        assert_eq!(display(&old), None);
    }

    /// ADR 0028: since version 5 bit 2 of `execInst` names the long leg and
    /// bit 3 the short one, never both; the request's reference carries the
    /// leg. From a version 4 frame both are unknown bits, as they were.
    #[test]
    fn exec_inst_names_the_leg_since_version_5() {
        let ask = |bits: u8, version: u16| {
            let mut b = new_order(5, 1, 0, 3001, 0);
            assert_eq!(b[6..8], 6_u16.to_le_bytes(), "this schema's version");
            b[MessageHeader::ENCODED_LENGTH + 39] = bits;
            b[6..8].copy_from_slice(&version.to_le_bytes());
            match trigger_request(&b) {
                Ok(Request::Command(OrderCommand::New(n), ctx)) => {
                    assert_eq!(ctx.leg, n.flags.leg);
                    Ok(n.flags)
                }
                Ok(other) => panic!("{other:?}"),
                Err(e) => Err(e.reason),
            }
        };
        let on = |leg| OrderFlags {
            leg: Some(leg),
            ..OrderFlags::NONE
        };
        assert_eq!(ask(0, 5), Ok(OrderFlags::NONE));
        assert_eq!(ask(4, 5), Ok(on(PositionSide::Long)));
        assert_eq!(ask(8, 5), Ok(on(PositionSide::Short)));
        assert_eq!(
            ask(4 | 2, 5),
            Ok(OrderFlags {
                reduce_only: true,
                ..on(PositionSide::Long)
            })
        );
        assert_eq!(ask(4 | 8, 5), Err(S1::Unsupported), "both legs");
        assert_eq!(ask(16, 5), Err(S1::Unsupported));
        for bits in [4, 8] {
            assert_eq!(ask(bits, 4), Err(S1::Unsupported), "version 4");
        }
        assert_eq!(ask(3, 4).map(OrderFlags::bits), Ok(3), "version 4");
    }

    /// ADR 0028: `PlaceTrigger.positionSide` since version 5; the frame of a
    /// version 3 or 4 client, of block length 66, names no leg.
    #[test]
    fn a_trigger_names_its_leg_since_version_5() {
        let leg = |b: &[u8]| match trigger_request(b) {
            Ok(Request::Trigger(TriggerCommand::Place(p), ctx)) => {
                assert_eq!(ctx.leg, p.leg);
                Ok(p.leg)
            }
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.reason),
        };
        for (v, want) in [
            (0, Ok(None)),
            (1, Ok(Some(PositionSide::Long))),
            (2, Ok(Some(PositionSide::Short))),
            (3, Err(S1::Unsupported)),
        ] {
            let b = place_trigger(|e| {
                e.set_position_side(v);
            });
            assert_eq!(leg(&b), want, "{v}");
        }
        for version in [3_u16, 4] {
            let mut old = place_trigger(|_| {});
            old.truncate(MessageHeader::ENCODED_LENGTH + 66);
            old[0..2].copy_from_slice(&66_u16.to_le_bytes());
            old[6..8].copy_from_slice(&version.to_le_bytes());
            assert_eq!(leg(&old), Ok(None), "version {version}");
        }
    }

    /// Version 3 adds templates only: a client of version 2 (or 1) that
    /// never sends a trigger is served as before; its `NewOrder` passes.
    #[test]
    fn an_older_header_still_places_orders() {
        for v in [1_u16, 2] {
            let mut b = new_order(5, 0, 0, 3001, 0);
            b[6..8].copy_from_slice(&v.to_le_bytes());
            assert!(matches!(
                trigger_request(&b),
                Ok(Request::Command(OrderCommand::New(_), _))
            ));
        }
    }

    #[test]
    fn a_cancel_by_an_unknown_clordid_is_unknown_order_ref() {
        let mut b = vec![0u8; 64];
        let mut e = codec::CancelOrderEncoder::wrap(&mut b, 0).expect("wrap");
        e.set_by(1).set_order_id(0).set_cl_ord_id(99);
        let n = e.finish();
        b.truncate(n);
        let r = request(
            &b,
            4,
            SessionId(1),
            AccountId(1),
            &OrderBookOfSession::default(),
        )
        .expect_err("refused");
        assert_eq!(
            (r.reason, r.req_ref, r.cl_ord_id),
            (S1::UnknownOrderRef, 4, 99)
        );
    }

    /// QA P37: a refusal that is not about the content (a rate limit, a full
    /// ingress) names the request's ids as given, and 0 for a frame that
    /// carries none or does not decode.
    #[test]
    fn a_refusal_names_the_ids_the_request_gave() {
        let frame = |fill: &dyn Fn(&mut [u8]) -> usize| {
            let mut b = vec![0u8; 256];
            let n = fill(&mut b);
            b.truncate(n);
            b
        };
        let cancel = frame(&|b| {
            let mut e = codec::CancelOrderEncoder::wrap(b, 0).expect("wrap");
            e.set_by(0).set_order_id(7).set_cl_ord_id(99);
            e.finish()
        });
        let replace = frame(&|b| {
            let mut e = codec::ReplaceOrderEncoder::wrap(b, 0).expect("wrap");
            e.set_by(1).set_order_id(0).set_cl_ord_id(98);
            e.finish()
        });
        let cancel_trigger = frame(&|b| {
            let mut e = codec::CancelTriggerEncoder::wrap(b, 0).expect("wrap");
            e.set_cl_ord_id(97);
            e.finish()
        });
        let mass = frame(&|b| {
            let mut e = codec::MassCancelEncoder::wrap(b, 0).expect("wrap");
            e.set_scope(0).set_side(2).set_triggers(0);
            e.finish()
        });
        let order = new_order(5, 0, 0, 3001, 0);
        let mut cut = order.clone();
        cut.truncate(MessageHeader::ENCODED_LENGTH);
        for (b, ids) in [
            (&order, (5, 0)),
            (&cancel, (99, 7)),
            (&replace, (98, 0)),
            (&place_trigger(|_| {}), (8, 0)),
            (&cancel_trigger, (97, 0)),
            (&mass, (0, 0)),
            (&cut, (0, 0)),
        ] {
            let r = refusal(b, 4, S1::IngressFull);
            assert_eq!((r.cl_ord_id, r.order_id), ids, "{r:?}");
            assert_eq!(
                (r.ref_template, r.req_ref, r.reason),
                (MessageHeader::wrap(b, 0).template_id, 4, S1::IngressFull)
            );
        }
        assert_eq!(refusal(&[], 4, S1::RateLimited).ref_template, 0);
    }
}
