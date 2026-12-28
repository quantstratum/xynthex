//! Inbound order messages to core commands (`docs/design/gateway.md`
//! 12.4, 12.1 S2 to S5). A pure function of the message, the session and
//! the released view of the account's feed: an edge reject is decided here
//! and never reaches ingress.

use std::collections::{BTreeMap, BTreeSet};

use xynthex_core::orders::{
    CancelOrder, MassCancel, NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, PositionSide,
    ReplaceOrder, Side, Tif,
};
use xynthex_core::triggers::{
    CancelTrigger, PlaceTrigger, TriggerChild, TriggerCommand, TriggerId, TriggerOp, TriggerSource,
};
use xynthex_gateway::registry::RequestRef;
use xynthex_gateway::reports::SessionCommand;
use xynthex_types::{AccountId, ClOrdId, Decimal, InstrumentId, Lots, OrderId, SessionId};

use crate::numbers::{cl_ord_id, price_to_ticks, qty_to_lots};

pub use xynthex_gateway::s1::S1 as EdgeS1;

/// Read access to a message's fields.
pub trait Fields {
    /// The value of `tag`, if present.
    fn get(&self, tag: u32) -> Option<&str>;
}

impl Fields for BTreeMap<u32, String> {
    fn get(&self, tag: u32) -> Option<&str> {
        BTreeMap::get(self, &tag).map(String::as_str)
    }
}

impl Fields for ironfix_core::message::RawMessage<'_> {
    fn get(&self, tag: u32) -> Option<&str> {
        self.get_field_str(tag)
    }
}

/// An instrument of the released feed view, as the edge needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// Its id.
    pub id: InstrumentId,
    /// Its canonical symbol.
    pub symbol: String,
    /// Its tick.
    pub tick: Decimal,
}

/// The released view of the account's feed (S2).
pub trait Catalog {
    /// The instrument with id `id`.
    fn by_id(&self, id: InstrumentId) -> Option<Listed>;
    /// The instrument with symbol `symbol`.
    fn by_symbol(&self, symbol: &str) -> Option<Listed>;
}

impl Catalog for BTreeMap<InstrumentId, Listed> {
    fn by_id(&self, id: InstrumentId) -> Option<Listed> {
        BTreeMap::get(self, &id).cloned()
    }
    fn by_symbol(&self, symbol: &str) -> Option<Listed> {
        self.values().find(|l| l.symbol == symbol).cloned()
    }
}

/// One of the session's own orders, from its `Accepted` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnOrder {
    /// The core's id.
    pub order: OrderId,
    /// Its instrument.
    pub instrument: InstrumentId,
    /// Its side.
    pub side: Side,
    /// The leg it trades, for a hedged account's (ADR 0028).
    pub leg: Option<PositionSide>,
}

/// The session's own live orders and their names (S5). Strict FIX 4.4
/// chaining: each order has one name, the `ClOrdID` of its `D` until an
/// accepted replace the session requested renames it to that `G`'s
/// `ClOrdID`; `OrderID (37)` always resolves. A name is never reused while
/// its order lives, nor while a `D` or `G` that carries it waits for the
/// core's answer (pending).
#[derive(Debug, Clone, Default)]
pub struct OwnOrders {
    pending: BTreeSet<ClOrdId>,
    by_name: BTreeMap<ClOrdId, OrderId>,
    by_order: BTreeMap<OrderId, (ClOrdId, OwnOrder, bool)>,
    /// The session's open triggers by `ClOrdID`, from its `Accepted`
    /// reports until they fire or are cancelled (XM8-15b).
    triggers: BTreeMap<ClOrdId, TriggerId>,
    /// The flags each `D` asked for, by its `ClOrdID`, until its order is
    /// accepted (a trigger's: until its child is).
    asked: BTreeMap<ClOrdId, OrderFlags>,
    /// The flags of the live orders the session's `D`s placed.
    flags: BTreeMap<OrderId, OrderFlags>,
}

impl OwnOrders {
    /// An accepted trigger of the session.
    pub fn trigger_accepted(&mut self, name: ClOrdId, id: TriggerId) {
        self.pending.remove(&name);
        self.triggers.insert(name, id);
    }

    /// A trigger fired or was cancelled: its name leaves (the child order,
    /// if any, takes it as an order name on its `Accepted`).
    pub fn trigger_ended(&mut self, id: TriggerId) {
        self.triggers.retain(|_, t| *t != id);
    }

    /// A trigger was cancelled: it leaves with the flags of the child it
    /// will not have.
    pub fn trigger_cancelled(&mut self, id: TriggerId) {
        if let Some(name) = self.trigger_name(id) {
            self.asked.remove(&name);
        }
        self.trigger_ended(id);
    }

    /// The `D` carrying `name` asks for `flags`.
    pub fn ask(&mut self, name: ClOrdId, flags: OrderFlags) {
        if !self.by_name.contains_key(&name) {
            self.asked.insert(name, flags);
        }
    }

    /// The flags of the live order `order`, when a `D` of the session
    /// placed it.
    #[must_use]
    pub fn flags_of(&self, order: OrderId) -> Option<OrderFlags> {
        self.flags.get(&order).copied()
    }

    /// Whether `name` is an open trigger of the session.
    #[must_use]
    pub fn is_trigger(&self, name: &ClOrdId) -> bool {
        self.triggers.contains_key(name)
    }

    /// The name of the session's open trigger `id`.
    #[must_use]
    pub fn trigger_name(&self, id: TriggerId) -> Option<ClOrdId> {
        self.triggers
            .iter()
            .find(|(_, t)| **t == id)
            .map(|(name, _)| *name)
    }

    /// The order a live name names.
    #[must_use]
    pub fn by_name(&self, name: &ClOrdId) -> Option<OwnOrder> {
        let id = self.by_name.get(name)?;
        self.by_order.get(id).map(|(_, o, _)| *o)
    }

    /// The order with the core's id `order`, if it is one of the session's.
    #[must_use]
    pub fn by_order(&self, order: OrderId) -> Option<OwnOrder> {
        self.by_order.get(&order).map(|(_, o, _)| *o)
    }

    /// Whether `name` is a live name; `replaced` is true when it came from
    /// a replace (the core never saw it on a `New`).
    #[must_use]
    pub fn name_of_live(&self, name: &ClOrdId) -> Option<bool> {
        let id = self.by_name.get(name)?;
        self.by_order.get(id).map(|(_, _, r)| *r)
    }

    /// Whether a `D` or `G` carrying `name` waits for the core's answer.
    #[must_use]
    pub fn is_pending(&self, name: &ClOrdId) -> bool {
        self.pending.contains(name)
    }

    /// A `D` or `G` carrying `name` is pushed: the name is reserved until
    /// the core answers. A live name is not reserved (a `D` reusing a live
    /// `D`'s name goes to the core, which refuses it).
    pub fn reserve(&mut self, name: ClOrdId) {
        if !self.by_name.contains_key(&name) {
            self.pending.insert(name);
        }
    }

    /// The core answered the command carrying `name`, or it was never
    /// pushed: the reservation ends (a bound name stays live).
    pub fn release(&mut self, name: &ClOrdId) {
        self.pending.remove(name);
        // An accepted trigger keeps them for its child.
        if !self.triggers.contains_key(name) {
            self.asked.remove(name);
        }
    }

    /// An accepted `New`: the order by its `D`'s `ClOrdID`. A name already
    /// live is never overwritten (the edge refuses such a `D`).
    pub fn accepted(&mut self, name: ClOrdId, own: OwnOrder) {
        if self.by_name.contains_key(&name) || self.by_order.contains_key(&own.order) {
            return;
        }
        self.pending.remove(&name);
        if let Some(flags) = self.asked.remove(&name) {
            self.flags.insert(own.order, flags);
        }
        self.by_name.insert(name, own.order);
        self.by_order.insert(own.order, (name, own, false));
    }

    /// An accepted replace the session requested: the order's only name
    /// becomes `name`. A name live for another order is never overwritten
    /// (the edge refuses such a `G`); the order then keeps its name.
    pub fn replaced(&mut self, order: OrderId, name: ClOrdId) {
        if self.by_name.contains_key(&name) {
            return;
        }
        if let Some((old, _, replaced)) = self.by_order.get_mut(&order) {
            self.pending.remove(&name);
            self.by_name.remove(old);
            *old = name;
            *replaced = true;
            self.by_name.insert(name, order);
        }
    }

    /// A terminal `Done`: the order and its name leave.
    pub fn done(&mut self, order: OrderId) {
        if let Some((name, _, _)) = self.by_order.remove(&order) {
            self.by_name.remove(&name);
        }
        self.flags.remove(&order);
    }
}

/// What the edge knows of the session.
#[derive(Debug, Clone, Copy)]
pub struct SessionCx<'a> {
    /// The core's session id.
    pub session: SessionId,
    /// Its account.
    pub account: AccountId,
    /// Its live orders and their names (S5).
    pub orders: &'a OwnOrders,
}

/// An edge reject: the S1 name and the ids the client sent, for its `8`,
/// `9` or `j`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    /// The S1 name.
    pub s1: EdgeS1,
    /// The message type (`D`, `F` or `G`).
    pub msg_type: Box<str>,
    /// `ClOrdID (11)` as sent.
    pub cl_ord_id: Option<String>,
    /// `OrigClOrdID (41)` as sent.
    pub orig_cl_ord_id: Option<String>,
    /// `OrderID (37)` as sent.
    pub order_id: Option<String>,
    /// The instrument and side fields as sent (`55`, `48`, `22`, `54`,
    /// and `77`), echoed on the `8` that FIX 4.4 requires them on.
    pub echo: Vec<(u32, String)>,
}

/// The instrument and side fields of `m`, to echo on a reject.
pub fn echo(m: &impl Fields) -> Vec<(u32, String)> {
    [
        tag::SYMBOL,
        tag::SECURITY_ID,
        tag::SECURITY_ID_SOURCE,
        tag::SIDE,
        tag::POSITION_EFFECT,
    ]
    .into_iter()
    .filter_map(|t| m.get(t).map(|v| (t, v.to_owned())))
    .collect()
}

/// FIX tags read here.
mod tag {
    pub const ACCOUNT: u32 = 1;
    pub const CL_ORD_ID: u32 = 11;
    pub const CURRENCY: u32 = 15;
    pub const EXEC_INST: u32 = 18;
    pub const SECURITY_ID_SOURCE: u32 = 22;
    pub const MAX_FLOOR: u32 = 111;
    pub const ORDER_ID: u32 = 37;
    pub const ORDER_QTY: u32 = 38;
    pub const ORD_TYPE: u32 = 40;
    pub const ORIG_CL_ORD_ID: u32 = 41;
    pub const PRICE: u32 = 44;
    pub const SECURITY_ID: u32 = 48;
    pub const SIDE: u32 = 54;
    pub const SYMBOL: u32 = 55;
    pub const TIME_IN_FORCE: u32 = 59;
    pub const POSITION_EFFECT: u32 = 77;
    pub const STOP_PX: u32 = 99;
    pub const PRICE_TYPE: u32 = 423;
    pub const QTY_TYPE: u32 = 854;
    pub const MASS_CANCEL_REQUEST_TYPE: u32 = 530;
    pub const TRIGGER_SOURCE: u32 = crate::dictionary::TRIGGER_SOURCE;
    pub const OCO_GROUP: u32 = crate::dictionary::OCO_GROUP;
}

/// A trigger's `OrderID (37)`: `T` and the venue's trigger id, apart from
/// the order ids (12.4, XM8-15b).
#[must_use]
pub fn trigger_order_id(id: TriggerId) -> String {
    format!("T{}", id.0)
}

/// The trigger id of an `OrderID (37)` of the `T` form.
#[must_use]
pub fn trigger_of_order_id(text: &str) -> Option<TriggerId> {
    let digits = text.strip_prefix('T')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().map(TriggerId)
}

/// Fields of a `D` or `G` that would change when, how much or at what
/// price it trades, none of which the venue applies (QA P26): `MinQty`,
/// `ExpireTime`, `CashOrderQty`, `EffectiveTime`, `MaxShow`,
/// `PegOffsetValue`, `DiscretionInst`, `DiscretionOffsetValue`,
/// `ExpireDate`, `OrderPercent`, `TargetStrategy` and `ParticipationRate`.
const NOT_APPLIED: [u32; 12] = [110, 126, 152, 168, 210, 211, 388, 389, 432, 516, 847, 849];

/// Refuses a `D` or `G` that asks for what the venue would not do: a field
/// of [`NOT_APPLIED`], a `PriceType (423)` other than `2` (per unit), a
/// `QtyType (854)` other than `0` or `1`, a `Currency (15)` other than
/// `USDC`, or `ExecInst (18)` `G` (all or none).
fn only_what_is_applied(m: &impl Fields) -> Result<(), EdgeS1> {
    let differs = |t: u32, taken: &[&str]| m.get(t).is_some_and(|v| !taken.contains(&v));
    if NOT_APPLIED.iter().any(|t| m.get(*t).is_some())
        || differs(tag::PRICE_TYPE, &["2"])
        || differs(tag::QTY_TYPE, &["0", "1"])
        || differs(tag::CURRENCY, &["USDC"])
        || exec_inst(m).contains(&"G")
    {
        return Err(EdgeS1::Unsupported);
    }
    Ok(())
}

/// `MaxFloor (111)`: the lots an iceberg order shows at a time (ADR 0031);
/// absent for an order that shows whole.
fn max_floor(m: &impl Fields) -> Result<Option<Lots>, EdgeS1> {
    m.get(tag::MAX_FLOOR)
        .map(|v| {
            qty_to_lots(v)
                .filter(|q| q.0 > 0)
                .ok_or(EdgeS1::InvalidDisplayQty)
        })
        .transpose()
}

/// The values of `ExecInst (18)`, space separated.
fn exec_inst(m: &impl Fields) -> Vec<&str> {
    m.get(tag::EXEC_INST)
        .map(|v| v.split(' ').collect())
        .unwrap_or_default()
}

/// `TriggerSource (20019)`: absent or 1 last, 2 mark, 3 index.
fn trigger_source(m: &impl Fields) -> Result<TriggerSource, EdgeS1> {
    match m.get(tag::TRIGGER_SOURCE) {
        None | Some("1") => Ok(TriggerSource::Last),
        Some("2") => Ok(TriggerSource::Mark),
        Some("3") => Ok(TriggerSource::Index),
        _ => Err(EdgeS1::Unsupported),
    }
}

/// A `D` with `OrdType (40)` 3 (stop), 4 (stop limit) or J (take profit,
/// market if touched) as a trigger (12.4, XM8-15b decision (a)): a buy
/// stop triggers at or above `StopPx (99)` and a sell stop at or below; a
/// take profit the other way. A stop limit's child is a limit at `Price
/// (44)` with `TimeInForce (59)`; a stop's or a take profit's child is a
/// market order, with no price and a `59` of GTC at most. `ExecInst (18)`
/// `E` (do not increase) makes it reduce only. `OcoGroup (20021)` (issue
/// #23) puts it in the session's OCO group: absent or `0` for none, else
/// decimal digits of a `u64` (anything else is `Unsupported`).
/// `PositionEffect (77)` names the child's leg, as an order's.
fn place_trigger(
    m: &impl Fields,
    cx: &SessionCx<'_>,
    view: &impl Catalog,
    ord_type: &str,
    cl: ClOrdId,
) -> Result<PlaceTrigger, EdgeS1> {
    let listed = instrument(m, view)?;
    let side = side(m)?;
    let exec_inst = exec_inst(m);
    // A trigger's child shows whole (ADR 0031).
    if exec_inst.iter().any(|x| *x != "E") || m.get(tag::MAX_FLOOR).is_some() {
        return Err(EdgeS1::Unsupported);
    }
    let level = m
        .get(tag::STOP_PX)
        .and_then(|p| price_to_ticks(p, listed.tick))
        .ok_or(EdgeS1::InvalidPrice)?;
    let stop = ord_type != "J";
    let op = match (stop, side) {
        (true, Side::Buy) | (false, Side::Sell) => TriggerOp::AtOrAbove,
        (true, Side::Sell) | (false, Side::Buy) => TriggerOp::AtOrBelow,
    };
    let child = if ord_type == "4" {
        let tif = match m.get(tag::TIME_IN_FORCE) {
            None | Some("1") => Tif::Gtc,
            Some("3") => Tif::Ioc,
            Some("4") => Tif::Fok,
            _ => return Err(EdgeS1::Unsupported),
        };
        let price = m
            .get(tag::PRICE)
            .and_then(|p| price_to_ticks(p, listed.tick))
            .ok_or(EdgeS1::InvalidPrice)?;
        TriggerChild::Limit { price, tif }
    } else {
        if m.get(tag::PRICE).is_some() {
            return Err(EdgeS1::InvalidPrice);
        }
        if m.get(tag::TIME_IN_FORCE).is_some_and(|t| t != "1") {
            return Err(EdgeS1::Unsupported);
        }
        TriggerChild::Market
    };
    let qty = m
        .get(tag::ORDER_QTY)
        .and_then(qty_to_lots)
        .filter(|q| q.0 > 0)
        .ok_or(EdgeS1::InvalidQuantity)?;
    Ok(PlaceTrigger {
        owner: Owner::Session(cx.session),
        account: cx.account,
        cl_ord_id: cl,
        instrument: listed.id,
        side,
        qty,
        source: trigger_source(m)?,
        op,
        level,
        child,
        reduce_only: exec_inst.contains(&"E"),
        oco: oco_group(m)?,
        leg: position_effect(m, side)?,
    })
}

/// `OcoGroup (20021)` of a trigger `D` (issue #23).
fn oco_group(m: &impl Fields) -> Result<Option<u64>, EdgeS1> {
    match m.get(tag::OCO_GROUP) {
        None => Ok(None),
        Some(v) if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => v
            .parse::<u64>()
            .map(|g| (g != 0).then_some(g))
            .map_err(|_| EdgeS1::Unsupported),
        Some(_) => Err(EdgeS1::Unsupported),
    }
}

/// The request reference (S7): the request's `ClOrdID` and `OrigClOrdID`,
/// joined by a unit separator, then for a `New` the instrument and side.
#[must_use]
pub fn request_ref(
    cl_ord_id: Option<&str>,
    orig: Option<&str>,
    instrument: Option<InstrumentId>,
    side: Option<Side>,
) -> RequestRef {
    let mut opaque = cl_ord_id.unwrap_or_default().as_bytes().to_vec();
    opaque.push(0x1f);
    opaque.extend_from_slice(orig.unwrap_or_default().as_bytes());
    RequestRef {
        opaque,
        instrument,
        side,
        leg: None,
    }
}

/// The FIX ids back from a request reference.
#[must_use]
pub fn ids_of(r: &RequestRef) -> (Option<String>, Option<String>) {
    let text = String::from_utf8_lossy(&r.opaque).into_owned();
    match text.split_once('\u{1f}') {
        Some((c, o)) => (
            (!c.is_empty()).then(|| c.to_owned()),
            (!o.is_empty()).then(|| o.to_owned()),
        ),
        None => (None, None),
    }
}

/// The instrument named by `SecurityID (48)` with `SecurityIDSource (22) =
/// 8`, by `Symbol (55)`, or both, in the released view (S2).
fn instrument(m: &impl Fields, view: &impl Catalog) -> Result<Listed, EdgeS1> {
    let by_id = match (m.get(tag::SECURITY_ID), m.get(tag::SECURITY_ID_SOURCE)) {
        (Some(id), Some("8")) => {
            let id = id.parse::<u32>().map_err(|_| EdgeS1::UnknownInstrument)?;
            Some(
                view.by_id(InstrumentId(id))
                    .ok_or(EdgeS1::UnknownInstrument)?,
            )
        }
        (Some(_), _) => return Err(EdgeS1::UnknownInstrument),
        (None, _) => None,
    };
    let by_symbol = match m.get(tag::SYMBOL) {
        Some(s) => Some(view.by_symbol(s).ok_or(EdgeS1::UnknownInstrument)?),
        None => None,
    };
    match (by_id, by_symbol) {
        (Some(a), Some(b)) if a.id != b.id => Err(EdgeS1::UnknownInstrument),
        (Some(a), _) | (None, Some(a)) => Ok(a),
        (None, None) => Err(EdgeS1::UnknownInstrument),
    }
}

fn side(m: &impl Fields) -> Result<Side, EdgeS1> {
    match m.get(tag::SIDE) {
        Some("1") => Ok(Side::Buy),
        Some("2") => Ok(Side::Sell),
        _ => Err(EdgeS1::Unsupported),
    }
}

/// The leg `PositionEffect (77)` names with the side (ADR 0028): `O` opens
/// (a buy the long leg, a sell the short), `C` closes (a buy the short leg,
/// a sell the long); none when absent. `R` and `F` are `Unsupported`.
fn position_effect(m: &impl Fields, side: Side) -> Result<Option<PositionSide>, EdgeS1> {
    let closing = PositionSide::closing(side == Side::Buy);
    match m.get(tag::POSITION_EFFECT) {
        None => Ok(None),
        Some("O") => Ok(Some(closing.opposite())),
        Some("C") => Ok(Some(closing)),
        Some(_) => Err(EdgeS1::Unsupported),
    }
}

fn account_matches(m: &impl Fields, cx: &SessionCx<'_>) -> Result<(), EdgeS1> {
    match m.get(tag::ACCOUNT) {
        Some(a) if a != cx.account.0.to_string() => Err(EdgeS1::SessionAccountMismatch),
        _ => Ok(()),
    }
}

/// The order a cancel or replace names (S5): `OrderID (37)` as is, else
/// `OrigClOrdID (41)` through the session's map.
fn order_ref(m: &impl Fields, cx: &SessionCx<'_>) -> Result<OrderId, EdgeS1> {
    if let Some(id) = m.get(tag::ORDER_ID) {
        return id
            .parse::<u64>()
            .map(OrderId)
            .map_err(|_| EdgeS1::UnknownOrderRef);
    }
    let orig = m
        .get(tag::ORIG_CL_ORD_ID)
        .and_then(cl_ord_id)
        .ok_or(EdgeS1::UnknownOrderRef)?;
    cx.orders
        .by_name(&orig)
        .map(|o| o.order)
        .ok_or(EdgeS1::UnknownOrderRef)
}

/// One inbound `D`, `F` or `G` to one core command and its request
/// reference, or an edge reject. One wire message is at most one item.
///
/// # Errors
///
/// [`Rejected`] with the S1 name; nothing is pushed.
pub fn command(
    msg_type: &str,
    m: &impl Fields,
    cx: &SessionCx<'_>,
    view: &impl Catalog,
) -> Result<(SessionCommand, RequestRef), Rejected> {
    let kind: &'static str = match msg_type {
        "D" => "D",
        "F" => "F",
        "G" => "G",
        "q" => "q",
        _ => "?",
    };
    let reject = |s1| Rejected {
        s1,
        msg_type: msg_type.into(),
        cl_ord_id: m.get(tag::CL_ORD_ID).map(str::to_owned),
        orig_cl_ord_id: m.get(tag::ORIG_CL_ORD_ID).map(str::to_owned),
        order_id: m.get(tag::ORDER_ID).map(str::to_owned),
        echo: {
            // A refused `q` is answered by an `r` naming its request type.
            let mut e = echo(m);
            if kind == "q"
                && let Some(t) = m.get(tag::MASS_CANCEL_REQUEST_TYPE)
            {
                e.push((tag::MASS_CANCEL_REQUEST_TYPE, t.to_owned()));
            }
            e
        },
    };
    let owner = Owner::Session(cx.session);
    let run = || -> Result<(SessionCommand, RequestRef), EdgeS1> {
        account_matches(m, cx)?;
        let cl = m
            .get(tag::CL_ORD_ID)
            .and_then(cl_ord_id)
            .ok_or(EdgeS1::InvalidClOrdId)?;
        let cl_text = m.get(tag::CL_ORD_ID);
        let orig_text = m.get(tag::ORIG_CL_ORD_ID);
        match kind {
            "D" => {
                // A live name from a replace: the core never saw it on a
                // `New` and would accept it.
                // A pending name: a `D` or `G` carrying it waits for the
                // core.
                // An open trigger's name: any `D` reusing it (XM8-15b).
                if cx.orders.is_pending(&cl)
                    || cx.orders.name_of_live(&cl) == Some(true)
                    || cx.orders.is_trigger(&cl)
                {
                    return Err(EdgeS1::DuplicateClOrdId);
                }
                only_what_is_applied(m)?;
                if let Some(t @ ("3" | "4" | "J")) = m.get(tag::ORD_TYPE) {
                    let p = place_trigger(m, cx, view, t, cl)?;
                    return Ok((
                        SessionCommand::Trigger(TriggerCommand::Place(p)),
                        RequestRef {
                            leg: p.leg,
                            ..request_ref(cl_text, None, Some(p.instrument), Some(p.side))
                        },
                    ));
                }
                let listed = instrument(m, view)?;
                let side = side(m)?;
                // An OCO group is a trigger's (issue #23), never a plain
                // order's.
                if m.get(tag::OCO_GROUP).is_some() {
                    return Err(EdgeS1::Unsupported);
                }
                // `ExecInst (18)` `6` (participate do not initiate) is post
                // only (issue #20), `E` (do not increase) reduce only (issue
                // #21); `G` is refused above and other values are ignored.
                let exec_inst = exec_inst(m);
                let flags = OrderFlags {
                    post_only: exec_inst.contains(&"6"),
                    reduce_only: exec_inst.contains(&"E"),
                    leg: position_effect(m, side)?,
                    display: max_floor(m)?,
                };
                let tif = match m.get(tag::TIME_IN_FORCE) {
                    None | Some("1") => Tif::Gtc,
                    Some("3") => Tif::Ioc,
                    Some("4") => Tif::Fok,
                    _ => return Err(EdgeS1::Unsupported),
                };
                let order_kind = match m.get(tag::ORD_TYPE) {
                    Some("2") => {
                        let price = m
                            .get(tag::PRICE)
                            .and_then(|p| price_to_ticks(p, listed.tick))
                            .ok_or(EdgeS1::InvalidPrice)?;
                        OrderKind::Limit { price, tif }
                    }
                    Some("1") if m.get(tag::PRICE).is_none() => {
                        if m.get(tag::TIME_IN_FORCE)
                            .is_some_and(|t| t != "1" && t != "3" && t != "4")
                        {
                            return Err(EdgeS1::Unsupported);
                        }
                        OrderKind::Market
                    }
                    Some("1") => return Err(EdgeS1::InvalidPrice),
                    _ => return Err(EdgeS1::Unsupported),
                };
                let qty = m
                    .get(tag::ORDER_QTY)
                    .and_then(qty_to_lots)
                    .filter(|q| q.0 > 0)
                    .ok_or(EdgeS1::InvalidQuantity)?;
                let new = NewOrder {
                    flags,
                    owner,
                    account: cx.account,
                    cl_ord_id: cl,
                    instrument: listed.id,
                    side,
                    qty,
                    kind: order_kind,
                };
                Ok((
                    SessionCommand::Order(OrderCommand::New(new)),
                    RequestRef {
                        leg: flags.leg,
                        ..request_ref(cl_text, None, Some(listed.id), Some(side))
                    },
                ))
            }
            "F" => {
                // A trigger of the session, by `OrderID (37)` `T<n>` or by
                // its `ClOrdID` in `OrigClOrdID (41)` (XM8-15b).
                let trigger = match m.get(tag::ORDER_ID) {
                    Some(id) if id.starts_with('T') => Some(
                        trigger_of_order_id(id)
                            .and_then(|t| cx.orders.trigger_name(t))
                            .ok_or(EdgeS1::UnknownOrderRef)?,
                    ),
                    Some(_) => None,
                    None => m
                        .get(tag::ORIG_CL_ORD_ID)
                        .and_then(cl_ord_id)
                        .filter(|n| cx.orders.is_trigger(n)),
                };
                if let Some(name) = trigger {
                    return Ok((
                        SessionCommand::Trigger(TriggerCommand::Cancel(CancelTrigger {
                            owner,
                            account: cx.account,
                            cl_ord_id: name,
                        })),
                        request_ref(cl_text, orig_text, None, None),
                    ));
                }
                let order = order_ref(m, cx)?;
                Ok((
                    SessionCommand::Order(OrderCommand::Cancel(CancelOrder { owner, order })),
                    request_ref(cl_text, orig_text, None, None),
                ))
            }
            "G" => {
                // Only price and open quantity may change (12.4).
                if m.get(tag::ORD_TYPE).is_some_and(|t| t != "2")
                    || m.get(tag::TIME_IN_FORCE).is_some_and(|t| t != "1")
                {
                    return Err(EdgeS1::Unsupported);
                }
                only_what_is_applied(m)?;
                // An open trigger is cancelled and placed again, never
                // replaced (QA P13): named as on an `F`.
                let names_trigger = match m.get(tag::ORDER_ID) {
                    Some(id) => trigger_of_order_id(id)
                        .and_then(|t| cx.orders.trigger_name(t))
                        .is_some(),
                    None => m
                        .get(tag::ORIG_CL_ORD_ID)
                        .and_then(cl_ord_id)
                        .is_some_and(|n| cx.orders.is_trigger(&n)),
                };
                if names_trigger {
                    return Err(EdgeS1::Unsupported);
                }
                let order = order_ref(m, cx)?;
                // A `G` naming itself by a live name.
                if cx.orders.is_pending(&cl) || cx.orders.name_of_live(&cl).is_some() {
                    return Err(EdgeS1::DuplicateClOrdId);
                }
                // The tick of the order's instrument, from the message's
                // instrument (FIX requires it on G). A G that changes the
                // side, the instrument or the leg (`77`, when sent) of one of
                // the session's own orders is Unsupported.
                let listed = instrument(m, view)?;
                let side = side(m)?;
                let leg = position_effect(m, side)?;
                if let Some(own) = cx.orders.by_order(order)
                    && (own.side != side
                        || own.instrument != listed.id
                        || (leg.is_some() && own.leg != leg))
                {
                    return Err(EdgeS1::Unsupported);
                }
                // A replace keeps the order's flags: an `ExecInst` or a
                // `MaxFloor` may restate them, never add or change one (QA
                // P26).
                let exec_inst = exec_inst(m);
                let display = max_floor(m)?;
                if let Some(has) = cx.orders.flags_of(order)
                    && ((display.is_some() && display != has.display)
                        || (exec_inst.contains(&"6") && !has.post_only)
                        || (exec_inst.contains(&"E") && !has.reduce_only))
                {
                    return Err(EdgeS1::Unsupported);
                }
                let price = m
                    .get(tag::PRICE)
                    .and_then(|p| price_to_ticks(p, listed.tick))
                    .ok_or(EdgeS1::InvalidPrice)?;
                let qty = m
                    .get(tag::ORDER_QTY)
                    .and_then(qty_to_lots)
                    .ok_or(EdgeS1::InvalidQuantity)?;
                Ok((
                    SessionCommand::Order(OrderCommand::Replace(ReplaceOrder {
                        owner,
                        order,
                        price,
                        qty,
                    })),
                    request_ref(cl_text, orig_text, None, None),
                ))
            }
            "q" => {
                // Issue #22: `MassCancelRequestType (530)` `1` cancels the
                // session's orders on the instrument the message names, `7`
                // all of them; `Side (54)`, when present, narrows either.
                // Open triggers are orders to FIX (`OrdType` 3, 4, J), so
                // they go too.
                let instrument = match m.get(tag::MASS_CANCEL_REQUEST_TYPE) {
                    Some("1") => Some(instrument(m, view)?.id),
                    Some("7") => None,
                    _ => return Err(EdgeS1::Unsupported),
                };
                let side = match m.get(tag::SIDE) {
                    Some(_) => Some(side(m)?),
                    None => None,
                };
                Ok((
                    SessionCommand::Order(OrderCommand::MassCancel(MassCancel {
                        owner,
                        account: cx.account,
                        instrument,
                        side,
                        triggers: true,
                    })),
                    request_ref(cl_text, None, instrument, side),
                ))
            }
            _ => Err(EdgeS1::Unsupported),
        }
    };
    run().map_err(reject)
}
