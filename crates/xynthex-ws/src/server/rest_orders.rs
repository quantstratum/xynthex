//! REST order entry (issue #24; `docs/adr/0022-rest-order-entry.md`;
//! `docs/design/gateway.md` 13.8.5): every order and trigger action of the
//! WS order entry over plain HTTPS with the API key as bearer, answered
//! synchronously with the venue's own reports.
//!
//! - **One REST session per account,** opened by the edge on the account's
//!   first order request (a [`LogonKind::Rest`] logon, so it does not take
//!   an interactive slot when the registry keeps the REST slot apart) and
//!   kept for the run: orders belong to their session (a replace or a
//!   trigger cancel from another session is `NotOwner`; only a cancel by
//!   the venue's `orderId` reaches another session's order, gateway.md
//!   5.4), so every REST request goes through the same session. Its cancel on disconnect is the config's
//!   (`on` by default): it cancels the session's orders and triggers when
//!   the session closes (`DELETE /api/v1/session`, an operator close, the
//!   edge's end), because no later session could manage them.
//! - **The same mapping as WS:** a request becomes the WS client frame it
//!   is ([`OrderClient`]) and then one core command through
//!   [`crate::orders`], so the edge's refusals and the venue's reports, and
//!   their reason strings, are the WS ones. A field added to a WS request is
//!   one more field here and one more line in the conversion.
//! - **Synchronous answers:** an account's order requests go one at a time;
//!   each waits, at most `rest_orders.wait`, until the venue has answered
//!   its command and the hub has routed every report of that input (the
//!   session has nothing in flight), and answers with those reports.
//! - **Idempotency by `clOrdId`:** a new order or trigger whose `clOrdId`
//!   the session already used gets the first request's answer again, with
//!   the `Idempotency-Replayed: true` header, when its body is the same, and
//!   409 `DuplicateClOrdId` when it is not.
//!
//! Nothing here reaches a hash: each request is the one ingress item its WS
//! frame would be.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;
use utoipa::{IntoParams, ToSchema};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::sessions::CloseReason;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::PushError;
use xynthex_gateway::auth::Authenticated;
use xynthex_gateway::hub::HubRequest;
use xynthex_gateway::outbound::OutboundState;
use xynthex_gateway::registry::{GatewaySession, LogonKind, LogonOutcome, LogonRefused, Registry};
use xynthex_gateway::reports::{Record, SessionDirectory};
use xynthex_gateway::s1::S1;
use xynthex_types::{AccountId, InstrumentId, OrderId, SessionId};

use super::{BadParam, Rejection, Shared, ask, error, role};
use crate::config::Role;
use crate::openapi::shapes::ErrorBody;
use crate::orders::{self, EdgeRefusal, OrderBookOfSession};
use crate::wire::{Digits, Digits128};
use crate::wire_orders::{OpenOrder, OrderClient};

/// Requests a REST session keeps, with their reports, for idempotency by
/// `clOrdId`: past it the oldest go, and a retry of one of those reaches
/// the venue, which refuses the used `clOrdId` (`DuplicateClOrdId`).
pub const REQUESTS_KEPT: usize = 10_000;

/// Most fills in one `GET /api/v1/fills` page, also the default.
pub const FILLS_PER_PAGE: usize = 1_000;

/// Most reports `GET /api/v1/orders/{orderId}` returns, oldest first.
pub const ORDER_REPORTS: usize = 1_000;

/// The header of an answer given again for a repeated `clOrdId`.
pub const IDEMPOTENCY_REPLAYED: &str = "idempotency-replayed";

/// How often a request's wait looks at the session when no report woke it.
const POLL: Duration = Duration::from_millis(2);

/// How often an idle REST session's reports are taken when none woke it.
const IDLE_PUMP: Duration = Duration::from_millis(250);

/// The types of the reports that refuse a request.
const REJECTS: [&str; 4] = [
    "orderRejected",
    "replaceRejected",
    "cancelRejected",
    "triggerRejected",
];

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sessions `admin/account/open` adds to an account's `max_sessions`
/// for its REST session: one with REST order entry on, else none.
pub(super) fn extra_slot(s: &Shared) -> u32 {
    u32::from(s.cfg.rest_orders.enabled && s.orders.is_some())
}

// ----- the requests -----

/// `POST /api/v1/orders`: a new order, the fields of the WS `newOrder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewOrderBody {
    /// Your id of the order: not 0, unique in your REST session for the run;
    /// a repeated one with the same body gets the first answer again.
    pub cl_ord_id: Digits,
    /// The instrument id.
    pub instrument: u32,
    /// `buy` or `sell`.
    #[schema(value_type = crate::openapi::OrderSide)]
    pub side: String,
    /// Quantity, lots.
    pub qty: Digits,
    /// `limit` or `market`.
    #[schema(value_type = crate::openapi::OrdType)]
    pub ord_type: String,
    /// The limit price, ticks; absent or `"0"` for a market order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Digits128>,
    /// A limit order's time in force: `gtc` (the default), `ioc` or `fok`.
    /// A market order has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<crate::openapi::Tif>)]
    pub tif: Option<String>,
    /// Post only (issue #20): a limit order that would trade at once is
    /// rejected `PostOnlyWouldCross` instead; it only ever rests. False
    /// when absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub post_only: bool,
    /// Reduce only (issue #21): the order may only reduce your position on
    /// the instrument; one that would increase it is rejected
    /// `ReduceOnlyWouldIncrease`, and a resting one the position no longer
    /// covers is cancelled with reason `reduceOnly`. False when absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reduce_only: bool,
}

impl NewOrderBody {
    /// The WS frame of the request.
    fn client(&self, req_id: u64) -> OrderClient {
        OrderClient::NewOrder {
            req_id: Digits(req_id),
            cl_ord_id: self.cl_ord_id,
            instrument: self.instrument,
            side: self.side.clone(),
            qty: self.qty,
            ord_type: self.ord_type.clone(),
            price: self.price.unwrap_or_default(),
            tif: self.tif.clone().unwrap_or_else(|| "gtc".to_owned()),
            post_only: self.post_only,
            reduce_only: self.reduce_only,
        }
    }
}

/// `DELETE /api/v1/orders`: what a mass cancel cancels (issue #22), the
/// fields of the WS `massCancel`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct MassCancelAsk {
    instrument: Option<u32>,
    side: Option<String>,
    triggers: bool,
}

impl MassCancelAsk {
    /// The query's fields; `None` for an unknown key or a value out of
    /// its type.
    fn of(q: &BTreeMap<String, String>) -> Option<Self> {
        let mut ask = Self::default();
        for (k, v) in q {
            match k.as_str() {
                "instrument" => ask.instrument = Some(v.parse().ok()?),
                "side" => ask.side = Some(v.clone()),
                "triggers" => ask.triggers = v.parse().ok()?,
                _ => return None,
            }
        }
        Some(ask)
    }

    /// The WS frame of the request.
    fn client(&self, req_id: u64) -> OrderClient {
        OrderClient::MassCancel {
            req_id: Digits(req_id),
            instrument: self.instrument,
            side: self.side.clone(),
            triggers: self.triggers,
        }
    }
}

/// Query of `DELETE /api/v1/orders`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct MassCancelQuery {
    /// Only the orders on this instrument id; absent for every instrument.
    instrument: Option<u32>,
    /// Only the orders of this side, `buy` or `sell`; absent for both.
    side: Option<String>,
    /// Also cancel your REST session's open triggers (`true`); `false`, the
    /// default, leaves them.
    triggers: Option<bool>,
}

/// `PUT /api/v1/orders/{orderId}` and `/api/v1/client-orders/{clOrdId}`:
/// the new price and quantity, the fields of the WS `replaceOrder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceBody {
    /// The new limit price, ticks.
    pub price: Digits128,
    /// The new quantity, lots.
    pub qty: Digits,
}

/// `POST /api/v1/triggers`: a stop, stop limit or take profit order, the
/// fields of the WS `placeTrigger`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaceTriggerBody {
    /// Your id of the trigger and of the order it fires: not 0, unique in
    /// your REST session for the run; a repeated one with the same body gets
    /// the first answer again.
    pub cl_ord_id: Digits,
    /// The instrument id.
    pub instrument: u32,
    /// The child's side: `buy` or `sell`.
    #[schema(value_type = crate::openapi::OrderSide)]
    pub side: String,
    /// The child's quantity, lots.
    pub qty: Digits,
    /// The price watched: `last`, `mark` or `index`.
    #[schema(value_type = crate::openapi::TriggerSource)]
    pub source: String,
    /// Fires when the source reaches `level` from this side: `atOrAbove` or
    /// `atOrBelow` (a stop sell is `atOrBelow`, a take profit sell
    /// `atOrAbove`).
    #[schema(value_type = crate::openapi::TriggerOp)]
    pub op: String,
    /// The trigger level, ticks.
    pub level: Digits128,
    /// The child: `market` (a stop or take profit) or `limit` (a stop limit).
    #[schema(value_type = crate::openapi::ChildType)]
    pub ord_type: String,
    /// The child's limit price, ticks; absent or `"0"` for a market child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Digits128>,
    /// A limit child's time in force: `gtc` (the default), `ioc` or `fok`.
    /// A market child has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<crate::openapi::Tif>)]
    pub tif: Option<String>,
    /// The child may only reduce the position (it is clipped to it when it
    /// fires).
    #[serde(default)]
    pub reduce_only: bool,
    /// A one cancels other group of your REST session: when one trigger of
    /// the group fires the others are cancelled. Absent or `"0"`: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oco: Option<Digits>,
}

impl PlaceTriggerBody {
    /// The WS frame of the request.
    fn client(&self, req_id: u64) -> OrderClient {
        let tif = self.tif.clone().unwrap_or_else(|| {
            if self.ord_type == "limit" {
                "gtc".to_owned()
            } else {
                String::new()
            }
        });
        OrderClient::PlaceTrigger {
            req_id: Digits(req_id),
            cl_ord_id: self.cl_ord_id,
            instrument: self.instrument,
            side: self.side.clone(),
            qty: self.qty,
            source: self.source.clone(),
            op: self.op.clone(),
            level: self.level,
            ord_type: self.ord_type.clone(),
            price: self.price.unwrap_or_default(),
            tif,
            reduce_only: self.reduce_only,
            oco: self.oco.unwrap_or_default(),
        }
    }
}

/// How a cancel or replace names its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// The venue's id: any order of the account. A cancel reaches an order
    /// of another session of the account (applied as its owner's, gateway.md
    /// 5.4); a replace of one is `NotOwner`.
    OrderId(u64),
    /// Your id in the REST session; one it does not know is `UnknownOrderRef`.
    ClOrdId(u64),
}

impl By {
    /// The WS `by`, `orderId` and `clOrdId` fields.
    fn fields(self) -> (String, Digits, Digits) {
        match self {
            Self::OrderId(o) => ("orderId".to_owned(), Digits(o), Digits(0)),
            Self::ClOrdId(c) => ("clOrdId".to_owned(), Digits(0), Digits(c)),
        }
    }

    fn cancel(self, req_id: u64) -> OrderClient {
        let (by, order_id, cl_ord_id) = self.fields();
        OrderClient::CancelOrder {
            req_id: Digits(req_id),
            by,
            order_id,
            cl_ord_id,
        }
    }

    fn replace(self, req_id: u64, body: &ReplaceBody) -> OrderClient {
        let (by, order_id, cl_ord_id) = self.fields();
        OrderClient::ReplaceOrder {
            req_id: Digits(req_id),
            by,
            order_id,
            cl_ord_id,
            price: body.price,
            qty: body.qty,
        }
    }
}

// ----- the answers -----

/// The answer to an order or trigger request: the outcome, the order's
/// state after the request's input, and every report of that input routed
/// to the REST session, as the WebSocket order entry sends them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrderAnswer {
    /// `accepted` (200), `rejected` (400 by the edge, 422 by the venue)
    /// or `pending` (202: no answer within the wait; retry with the same
    /// `clOrdId`, or read the order).
    #[schema(value_type = crate::openapi::Outcome)]
    pub outcome: String,
    /// For `rejected`: the reason, the WebSocket's own string (`reason` of
    /// its `edgeReject`, `orderRejected`, `replaceRejected`,
    /// `cancelRejected` or `triggerRejected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub reason: Option<String>,
    /// The venue's order id, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub order_id: Option<Digits>,
    /// The order's or trigger's client id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cl_ord_id: Option<Digits>,
    /// The venue's trigger id, for a trigger request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub trigger_id: Option<Digits>,
    /// The order's status after the request's input: `new`,
    /// `partiallyFilled`, `filled`, `cancelled` or `rejected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub status: Option<String>,
    /// Lots filled so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub cum_qty: Option<Digits>,
    /// Open lots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub leaves: Option<Digits>,
    /// The reports, in order: `orderAccepted`, `fill`, `orderDone`,
    /// `orderReplaced`, `triggerAccepted`, `triggerCancelled`, the
    /// rejections, or the edge's `edgeReject`. `reqRef` is the request's
    /// number in the REST session.
    #[schema(value_type = Vec<Object>)]
    pub reports: Vec<Value>,
}

/// The answer to a mass cancel (`DELETE /api/v1/orders`, issue #22).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MassCancelAnswer {
    /// `accepted` (200), `rejected` (400 by the edge, 422 by the venue)
    /// or `pending` (202: no answer within the wait; read the orders).
    #[schema(value_type = crate::openapi::Outcome)]
    pub outcome: String,
    /// For `rejected`: the reason (`reason` of the `edgeReject` or the
    /// `massCancelRejected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub reason: Option<String>,
    /// For `accepted`: the orders it cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub orders: Option<u32>,
    /// For `accepted`: the triggers it cancelled (0 without `triggers`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub triggers_cancelled: Option<u32>,
    /// The reports, in order: each cancelled order's `orderDone` (reason
    /// `massCancel`) and trigger's `triggerCancelled`, then the
    /// `massCancelReport` or `massCancelRejected`; or the edge's
    /// `edgeReject`.
    #[schema(value_type = Vec<Object>)]
    pub reports: Vec<Value>,
}

/// `GET /api/v1/orders`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OrdersAnswer {
    /// The account's open orders, every session's, by order id.
    pub orders: Vec<OpenOrder>,
}

/// `GET /api/v1/orders/{orderId}` and `/api/v1/client-orders/{clOrdId}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct OrderView {
    /// The order while it is open, `null` once it is done.
    #[schema(required = true)]
    pub order: Option<OpenOrder>,
    /// Its reports the account's store still keeps, oldest first (at most
    /// 1,000): the last one has its final state.
    #[schema(value_type = Vec<Object>)]
    pub reports: Vec<Value>,
}

/// `GET /api/v1/fills`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FillsAnswer {
    /// The account's fills, every session's, oldest first, as the WebSocket
    /// `fill` reports (`acctSeq` orders them); with `adl=true` its
    /// `adlClose` reports too.
    #[schema(value_type = Vec<Object>)]
    pub fills: Vec<Value>,
    /// The last store position read: the next page is `from` = `through + 1`.
    pub through: Digits,
    /// The store's latest position.
    pub latest: Digits,
    /// The oldest position kept, when `from` named an older one (those
    /// fills are gone).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub oldest: Option<Digits>,
}

/// `GET /api/v1/session` and `DELETE /api/v1/session`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionAnswer {
    /// The REST session's id (its orders' `session`), `null` when there is
    /// none: the next order request opens one.
    #[schema(required = true)]
    pub session: Option<u32>,
    /// Its cancel on disconnect: `on`, `off` or `accountDefault`.
    #[schema(value_type = Option<String>, required = true)]
    pub cod: Option<String>,
    /// `DELETE`: the session's close was pushed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
}

/// Path of an order by the venue's id.
#[derive(IntoParams)]
#[into_params(parameter_in = Path, rename_all = "camelCase")]
#[allow(dead_code)] // documentation of the path
pub(crate) struct OrderIdPath {
    /// The venue's order id. Not a `u64`: a plain text 400.
    order_id: u64,
}

/// Path of an order or trigger by your client id.
#[derive(IntoParams)]
#[into_params(parameter_in = Path, rename_all = "camelCase")]
#[allow(dead_code)] // documentation of the path
pub(crate) struct ClOrdIdPath {
    /// Your client id in the REST session. Not a `u64`: a plain text 400.
    cl_ord_id: u64,
}

/// Query of `GET /api/v1/fills`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct FillsQuery {
    /// The first store position to read (`acctSeq`), 1 by default.
    from: Option<u64>,
    /// Most fills returned, 1 to 1,000 (also the default).
    limit: Option<u32>,
    /// `true` also lists the account's auto-deleveraging closes, as the
    /// WebSocket `adlClose` reports, in their place among the fills (ADR
    /// 0024); `false` (the default) lists fills only.
    adl: Option<bool>,
}

// ----- the session -----

/// One account's REST order entry: its requests' gate and its REST session.
#[derive(Default)]
pub(crate) struct RestAccount {
    /// An account's order requests go one at a time.
    gate: tokio::sync::Mutex<()>,
    session: Mutex<Option<Arc<RestSession>>>,
}

impl RestAccount {
    /// The open REST session, if any.
    fn current(&self) -> Option<Arc<RestSession>> {
        lock(&self.session)
            .as_ref()
            .filter(|s| !s.closed())
            .cloned()
    }
}

/// The account's REST session: the core session its REST requests go
/// through, and what the edge learned from its reports.
pub(crate) struct RestSession {
    session: GatewaySession,
    cod: &'static str,
    wake: Arc<Notify>,
    state: Mutex<SessionState>,
}

/// A request pushed through the REST session and its reports.
#[derive(Debug, Default)]
struct Sent {
    /// The position of the venue's answer in `records`.
    response: Option<usize>,
    /// The input that answered it.
    seq: Option<u64>,
    /// The reports of that input routed to the session, in order.
    records: Vec<Arc<Record>>,
    /// Every report of its input is here.
    done: bool,
}

#[derive(Debug, Default)]
struct SessionState {
    /// The session's `ClOrdId`s and their orders, for references by
    /// `clOrdId` (S5), from its own reports.
    book: OrderBookOfSession,
    /// The last request number (its `reqRef`).
    last_req: u64,
    /// The requests kept, by number.
    sent: BTreeMap<u64, Sent>,
    /// The requests not done.
    open: BTreeSet<u64>,
    /// New orders and triggers by `clOrdId`: the request's body and number.
    by_cl: BTreeMap<u64, (String, u64)>,
    /// The session is over (its own `SessionClosed`, a dropped queue).
    closed: bool,
    /// The reports of the latest input not yet tied to a request: a mass
    /// cancel's `orderDone`s come before its answer in the same input.
    unrouted: Vec<Arc<Record>>,
}

/// The request number of a report that answers one: its `ws:<n>` reference.
fn req_of(r: &Record) -> Option<u64> {
    r.request_ref
        .as_ref()
        .and_then(|q| std::str::from_utf8(&q.opaque).ok())
        .and_then(|s| s.strip_prefix("ws:"))
        .and_then(|s| s.parse().ok())
}

impl SessionState {
    /// One report routed to session `sid`.
    fn take(&mut self, sid: SessionId, r: Arc<Record>) {
        self.book.learn(sid, &r);
        if self.unrouted.first().is_some_and(|u| u.seq != r.seq) {
            self.unrouted.clear();
        }
        if matches!(r.output, VenueOutput::SessionClosed { session, .. } if session == sid) {
            self.closed = true;
        }
        let answer = (r.requesting_session == Some(sid))
            .then(|| req_of(&r))
            .flatten()
            .filter(|n| self.open.contains(n));
        if let Some(sent) = answer.and_then(|n| self.sent.get_mut(&n)) {
            if sent.response.is_none() {
                // The input's reports before its answer belong to it.
                sent.records.append(&mut self.unrouted);
                sent.response = Some(sent.records.len());
                sent.seq = Some(r.seq);
            }
            sent.records.push(r);
            return;
        }
        // Another report of an answered request's input: its fills, its
        // `orderDone`.
        let of_input = self
            .open
            .iter()
            .copied()
            .find(|n| self.sent.get(n).is_some_and(|s| s.seq == Some(r.seq)));
        if let Some(sent) = of_input.and_then(|n| self.sent.get_mut(&n)) {
            sent.records.push(r);
        } else {
            self.unrouted.push(r);
        }
    }

    /// The session has nothing in flight: every answered request has all
    /// the reports of its input.
    fn settle(&mut self) {
        let answered: Vec<u64> = self
            .open
            .iter()
            .copied()
            .filter(|n| self.sent.get(n).is_some_and(|s| s.response.is_some()))
            .collect();
        for n in answered {
            if let Some(s) = self.sent.get_mut(&n) {
                s.done = true;
            }
            self.open.remove(&n);
        }
    }

    /// A new request; the oldest done ones go past [`REQUESTS_KEPT`].
    fn insert(&mut self, req: u64, idempotency: Option<(u64, String)>) {
        self.sent.insert(req, Sent::default());
        self.open.insert(req);
        if let Some((cl, body)) = idempotency {
            self.by_cl.insert(cl, (body, req));
        }
        while self.sent.len() > REQUESTS_KEPT {
            let Some(oldest) = self
                .sent
                .iter()
                .find(|(n, _)| !self.open.contains(n))
                .map(|(n, _)| *n)
            else {
                break;
            };
            self.sent.remove(&oldest);
            self.by_cl.retain(|_, (_, n)| *n != oldest);
        }
    }

    /// A request whose command was not pushed.
    fn forget(&mut self, req: u64) {
        self.sent.remove(&req);
        self.open.remove(&req);
        self.by_cl.retain(|_, (_, n)| *n != req);
    }
}

/// How a request's wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waited {
    /// Every report of its input is in.
    Done,
    /// No answer within the wait.
    Pending,
    /// The session closed before its answer.
    Closed,
    /// The run ended before its command was dispatched.
    RunEnded,
}

impl RestSession {
    fn closed(&self) -> bool {
        lock(&self.state).closed
    }

    /// Takes the reports routed to the session; false once the session is
    /// over. The in-flight count is read first: when it is 0, every report
    /// of every answered input is already in the queue.
    fn pump(&self) -> bool {
        let quiet = self.session.in_flight() == 0;
        let queue = self.session.reports();
        let dropped = queue.state() == OutboundState::Dropped;
        let records = queue.drain();
        let sid = self.session.id();
        let mut st = lock(&self.state);
        for r in records {
            st.take(sid, r);
        }
        if quiet {
            st.settle();
        }
        if dropped && !st.closed {
            // The slow consumer rule (8.3), as on every edge.
            st.closed = true;
            let _ = self.session.try_close(CloseReason::SlowConsumer);
        }
        !st.closed
    }

    /// Waits for request `req`'s answer until `deadline`.
    async fn wait(&self, req: u64, registry: &Registry, deadline: tokio::time::Instant) -> Waited {
        loop {
            let ended = registry.is_ended();
            let open = self.pump();
            {
                let st = lock(&self.state);
                match st.sent.get(&req) {
                    Some(s) if s.done => return Waited::Done,
                    None => return Waited::Done,
                    Some(_) => {}
                }
            }
            if !open {
                return Waited::Closed;
            }
            if ended && self.session.in_flight() == 0 {
                return Waited::RunEnded;
            }
            if tokio::time::Instant::now() >= deadline {
                return Waited::Pending;
            }
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(POLL) => {}
            }
        }
    }

    /// Takes the session's reports while no request waits, so its queue
    /// never fills: the fills and the done reports of resting orders, the
    /// triggers that fire.
    fn spawn_pump(self: &Arc<Self>, registry: Arc<Registry>) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = me.wake.notified() => {}
                    () = tokio::time::sleep(IDLE_PUMP) => {}
                }
                if !me.pump() || registry.is_ended() {
                    break;
                }
            }
        });
    }
}

// ----- the shared steps -----

/// The account a request is for, after its checks: the token's account,
/// REST order entry on, and the route's rate limit.
struct Caller {
    account: AccountId,
    feed: u32,
    token: String,
}

fn reject(code: StatusCode, reason: &str) -> Rejection {
    Box::new(error(code, reason))
}

/// The checks every REST order route makes: 401 without a valid token, 403
/// `NotExternal` for the operator's, 404 `Unsupported` with REST order
/// entry off, 429 `RateLimited` past the routes' limit.
fn caller(s: &Shared, headers: &HeaderMap, cancel: bool) -> Result<Caller, Rejection> {
    let (account, feed) = match role(s, headers)? {
        Role::Account { account, feed } => (account, feed),
        Role::Operator { .. } => {
            return Err(reject(StatusCode::FORBIDDEN, S1::NotExternal.name()));
        }
    };
    if !s.cfg.rest_orders.enabled || s.orders.is_none() {
        return Err(reject(StatusCode::NOT_FOUND, S1::Unsupported.name()));
    }
    let now = u64::try_from(s.rest_clock.elapsed().as_nanos()).unwrap_or(u64::MAX);
    if !lock(&s.rest_limiter).admit(account, now, cancel) {
        return Err(reject(
            StatusCode::TOO_MANY_REQUESTS,
            S1::RateLimited.name(),
        ));
    }
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    Ok(Caller {
        account,
        feed,
        token,
    })
}

impl Shared {
    fn rest_account(&self, account: AccountId) -> Arc<RestAccount> {
        Arc::clone(lock(&self.rest_accounts).entry(account).or_default())
    }

    /// The token's one authentication, for the REST session's logon.
    fn authenticate(&self, caller: &Caller) -> Option<Authenticated> {
        let port = self.orders.as_ref()?;
        self.cfg
            .tokens
            .signed_verifier()
            .and_then(|v| {
                v.authenticate_for_account(
                    caller.account,
                    &caller.token,
                    xynthex_gateway::auth::now_unix_secs(),
                )
            })
            .or_else(|| {
                port.credentials
                    .authenticate(caller.account, caller.token.as_bytes())
            })
    }

    /// Renders `records` as the WS reports, with the cash scale of the
    /// caller's feed.
    fn render(&self, feed: u32, records: &[Arc<Record>]) -> Vec<Option<Value>> {
        let slot = self
            .rest
            .get(&feed)
            .map(|s| s.read().unwrap_or_else(PoisonError::into_inner));
        let state = slot
            .as_ref()
            .and_then(|g| Option::as_ref(&**g))
            .map(|v| v.mirror().state());
        let k = |i: InstrumentId| {
            state
                .and_then(|v| v.instruments.get(&i))
                .map(|v| v.spec.k_cash())
        };
        records
            .iter()
            .map(|r| {
                crate::render::record(r, false, &k).and_then(|f| serde_json::to_value(&f).ok())
            })
            .collect()
    }
}

const fn cod_name(cod: Option<bool>) -> &'static str {
    match cod {
        None => "accountDefault",
        Some(true) => "on",
        Some(false) => "off",
    }
}

/// The account's REST session, opened now if it has none.
async fn session_of(
    s: &Shared,
    caller: &Caller,
    account: &RestAccount,
) -> Result<Arc<RestSession>, Rejection> {
    if let Some(rs) = account.current() {
        return Ok(rs);
    }
    let Some(port) = &s.orders else {
        return Err(reject(StatusCode::NOT_FOUND, S1::Unsupported.name()));
    };
    let Some(auth) = s.authenticate(caller) else {
        return Err(reject(StatusCode::FORBIDDEN, S1::NotAuthorized.name()));
    };
    let wake = Arc::new(Notify::new());
    let notify = Arc::clone(&wake);
    let cod = s.cfg.rest_orders.cod;
    let pending = port
        .registry
        .logon_kind(auth, cod, move || notify.notify_one(), LogonKind::Rest)
        .map_err(|r| match r {
            LogonRefused::SessionLimit => reject(StatusCode::CONFLICT, S1::SessionLimit.name()),
            LogonRefused::IngressFull => {
                reject(StatusCode::SERVICE_UNAVAILABLE, S1::IngressFull.name())
            }
            LogonRefused::Closed => reject(StatusCode::CONFLICT, S1::RunEnded.name()),
        })?;
    let wait = s.cfg.open_wait;
    // A logon not answered in time is dropped: its guard closes the
    // session if the core opens it (I12).
    let outcome = tokio::task::spawn_blocking(move || pending.wait_timeout(wait).ok())
        .await
        .ok()
        .flatten();
    match outcome {
        Some(LogonOutcome::Opened(session)) => {
            let rs = Arc::new(RestSession {
                session,
                cod: cod_name(cod),
                wake,
                state: Mutex::new(SessionState::default()),
            });
            rs.spawn_pump(Arc::clone(&port.registry));
            *lock(&account.session) = Some(Arc::clone(&rs));
            Ok(rs)
        }
        Some(LogonOutcome::Rejected(r)) => {
            let reason = crate::reasons::open(r).name;
            let code = if reason == S1::SessionLimit.name() {
                StatusCode::CONFLICT
            } else {
                StatusCode::FORBIDDEN
            };
            Err(reject(code, reason))
        }
        Some(LogonOutcome::RunEnded) => Err(reject(StatusCode::CONFLICT, S1::RunEnded.name())),
        None => Err(reject(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal())),
    }
}

/// An edge refusal as the answer: 400 with its `edgeReject`.
fn edge_answer(r: &EdgeRefusal) -> Response {
    let frame = serde_json::to_value(r.frame()).unwrap_or(Value::Null);
    let answer = OrderAnswer {
        outcome: "rejected".to_owned(),
        reason: Some(r.reason.to_owned()),
        order_id: (r.order_id != 0).then_some(Digits(r.order_id)),
        cl_ord_id: (r.cl_ord_id != 0).then_some(Digits(r.cl_ord_id)),
        trigger_id: None,
        status: None,
        cum_qty: None,
        leaves: None,
        reports: vec![frame],
    };
    (StatusCode::BAD_REQUEST, axum::Json(answer)).into_response()
}

/// An edge refusal of a mass cancel as the answer: 400 with its
/// `edgeReject`.
fn mass_edge_answer(r: &EdgeRefusal) -> Response {
    let frame = serde_json::to_value(r.frame()).unwrap_or(Value::Null);
    let answer = MassCancelAnswer {
        outcome: "rejected".to_owned(),
        reason: Some(r.reason.to_owned()),
        orders: None,
        triggers_cancelled: None,
        reports: vec![frame],
    };
    (StatusCode::BAD_REQUEST, axum::Json(answer)).into_response()
}

/// The answer of a mass cancel from its reports: its `massCancelReport`
/// (200, with the counts) or `massCancelRejected` (422).
fn mass_cancel_answer(frames: Vec<Option<Value>>, done: bool) -> (StatusCode, MassCancelAnswer) {
    let reports: Vec<Value> = frames.into_iter().flatten().collect();
    let last = |t: &str| reports.iter().rev().find(|f| f["type"] == t);
    let count = |f: &Value, key: &str| f[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let mut answer = MassCancelAnswer {
        outcome: "pending".to_owned(),
        reason: None,
        orders: None,
        triggers_cancelled: None,
        reports: Vec::new(),
    };
    let code = if let Some(f) = last("massCancelReport").filter(|_| done) {
        answer.outcome = "accepted".to_owned();
        answer.orders = count(f, "orders");
        answer.triggers_cancelled = count(f, "triggersCancelled");
        StatusCode::OK
    } else if let Some(f) = last("massCancelRejected").filter(|_| done) {
        answer.outcome = "rejected".to_owned();
        answer.reason = f["reason"].as_str().map(str::to_owned);
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::ACCEPTED
    };
    answer.reports = reports;
    (code, answer)
}

fn digits(v: &Value, key: &str) -> Option<Digits> {
    v.get(key)
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .map(Digits)
}

/// The answer of a request from its reports: `frames` rendered in order,
/// `response` the venue's answer among them, `done` when every report of
/// the input is in.
fn order_answer(
    frames: Vec<Option<Value>>,
    response: Option<usize>,
    done: bool,
) -> (StatusCode, OrderAnswer) {
    let answer_frame = response.and_then(|i| frames.get(i).cloned().flatten());
    let reports: Vec<Value> = frames.into_iter().flatten().collect();
    let last = |key: &str| reports.iter().rev().find(|f| f.get(key).is_some());
    let order = last("orderId").filter(|f| f["type"] != "triggerRejected");
    let trigger = last("triggerId");
    let rejected = answer_frame
        .as_ref()
        .filter(|f| f["type"].as_str().is_some_and(|t| REJECTS.contains(&t)));
    let (code, outcome) = match (done, rejected) {
        (false, _) => (StatusCode::ACCEPTED, "pending"),
        (true, Some(_)) => (StatusCode::UNPROCESSABLE_ENTITY, "rejected"),
        (true, None) => (StatusCode::OK, "accepted"),
    };
    let status = order.and_then(|f| f["status"].as_str()).map(str::to_owned);
    let answer = OrderAnswer {
        outcome: outcome.to_owned(),
        reason: rejected.and_then(answer_reason),
        order_id: order
            .and_then(|f| digits(f, "orderId"))
            .filter(|d| d.0 != 0),
        cl_ord_id: order
            .or(trigger)
            .or(answer_frame.as_ref())
            .and_then(|f| digits(f, "clOrdId"))
            .filter(|d| d.0 != 0),
        trigger_id: trigger.and_then(|f| digits(f, "triggerId")),
        status,
        cum_qty: order.and_then(|f| digits(f, "cumQty")),
        leaves: order.and_then(|f| digits(f, "leaves")),
        reports,
    };
    (code, answer)
}

/// The answer's `reason` from its reject frame: the frame's own, but for a
/// `triggerRejected`, whose WS reasons are camelCase (a published wire,
/// gateway.md 13.8.4), in the PascalCase every other REST reason has
/// (`unknownTrigger` is `UnknownTrigger`, as FIX names it); the frame in
/// `reports` keeps the WS name.
fn answer_reason(frame: &Value) -> Option<String> {
    let reason = frame["reason"].as_str()?;
    if frame["type"] != "triggerRejected" {
        return Some(reason.to_owned());
    }
    let mut chars = reason.chars();
    Some(
        chars
            .next()
            .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
            .unwrap_or_default(),
    )
}

/// What a request asks for.
enum Ask {
    /// A new order (with its body for idempotency).
    New(NewOrderBody),
    /// A cancel.
    Cancel(By),
    /// A replace.
    Replace(By, ReplaceBody),
    /// A new trigger (with its body for idempotency).
    Trigger(PlaceTriggerBody),
    /// A trigger's cancel by its client id.
    CancelTrigger(u64),
    /// A mass cancel of the session's own orders (issue #22).
    MassCancel(MassCancelAsk),
}

impl Ask {
    /// The WS frame of the request numbered `req`.
    fn client(&self, req: u64) -> OrderClient {
        match self {
            Self::New(b) => b.client(req),
            Self::Cancel(by) => by.cancel(req),
            Self::Replace(by, b) => by.replace(req, b),
            Self::Trigger(b) => b.client(req),
            Self::CancelTrigger(cl) => OrderClient::CancelTrigger {
                req_id: Digits(req),
                cl_ord_id: Digits(*cl),
            },
            Self::MassCancel(m) => m.client(req),
        }
    }

    /// The `clOrdId` and the body of a new order or trigger: its
    /// idempotency key. None for a `clOrdId` of 0, which the edge refuses.
    fn idempotency(&self) -> Option<(u64, String)> {
        let (cl, body) = match self {
            Self::New(b) => (b.cl_ord_id.0, json!({ "newOrder": b })),
            Self::Trigger(b) => (b.cl_ord_id.0, json!({ "placeTrigger": b })),
            _ => return None,
        };
        (cl != 0).then(|| (cl, body.to_string()))
    }

    const fn is_trigger(&self) -> bool {
        matches!(self, Self::Trigger(_) | Self::CancelTrigger(_))
    }
}

/// One core command of a request, with its request context.
enum Command {
    Order(
        (
            xynthex_core::orders::OrderCommand,
            xynthex_gateway::RequestRef,
        ),
    ),
    Trigger(
        (
            xynthex_core::triggers::TriggerCommand,
            xynthex_gateway::RequestRef,
        ),
    ),
}

/// Pushes one request through the account's REST session and answers it.
async fn submit(s: Arc<Shared>, caller: Caller, ask: Ask) -> Response {
    let Some(port) = s.orders.clone() else {
        return error(StatusCode::NOT_FOUND, S1::Unsupported.name());
    };
    let account = s.rest_account(caller.account);
    let _gate = account.gate.lock().await;
    let rs = match session_of(&s, &caller, &account).await {
        Ok(rs) => rs,
        Err(e) => return *e,
    };
    let sid = rs.session.id();
    let mass = matches!(ask, Ask::MassCancel(_));
    let idempotency = ask.idempotency();
    let (req, replayed) = {
        let mut st = lock(&rs.state);
        let seen = idempotency.as_ref().and_then(|(cl, body)| {
            st.by_cl
                .get(cl)
                .filter(|(_, n)| st.sent.contains_key(n))
                .map(|(b, n)| (b == body, *n))
        });
        match seen {
            Some((false, _)) => {
                return error(StatusCode::CONFLICT, S1::DuplicateClOrdId.name());
            }
            Some((true, n)) => (n, true),
            None => {
                let req = st.last_req + 1;
                let client = ask.client(req);
                let command = if ask.is_trigger() {
                    orders::trigger(&client, sid, caller.account).map(Command::Trigger)
                } else {
                    orders::command(&client, sid, caller.account, &st.book).map(Command::Order)
                };
                let command = match command {
                    Ok(c) => c,
                    Err(r) if mass => return mass_edge_answer(&r),
                    Err(r) => return edge_answer(&r),
                };
                st.last_req = req;
                // Known before the push: its answer can be routed at once.
                st.insert(req, idempotency.clone());
                let pushed = match command {
                    Command::Order((cmd, context)) => rs.session.command(cmd, context),
                    Command::Trigger((cmd, context)) => rs.session.trigger(cmd, context),
                };
                if let Err(e) = pushed {
                    st.forget(req);
                    let (code, reason) = match e {
                        PushError::Closed => (StatusCode::CONFLICT, S1::RunEnded),
                        PushError::Full => (StatusCode::SERVICE_UNAVAILABLE, S1::IngressFull),
                        _ => (StatusCode::CONFLICT, S1::SessionNotOpen),
                    };
                    return error(code, reason.name());
                }
                (req, false)
            }
        }
    };
    let deadline = tokio::time::Instant::now() + s.cfg.rest_orders.wait;
    let waited = rs.wait(req, &port.registry, deadline).await;
    let (records, response, done) = {
        let st = lock(&rs.state);
        st.sent.get(&req).map_or((Vec::new(), None, false), |sent| {
            (sent.records.clone(), sent.response, sent.done)
        })
    };
    if response.is_none() {
        match waited {
            Waited::Closed => return error(StatusCode::CONFLICT, S1::SessionNotOpen.name()),
            Waited::RunEnded => return error(StatusCode::CONFLICT, S1::RunEnded.name()),
            Waited::Done | Waited::Pending => {}
        }
    }
    let frames = s.render(caller.feed, &records);
    if mass {
        let (code, answer) = mass_cancel_answer(frames, done);
        return (code, axum::Json(answer)).into_response();
    }
    let (code, mut answer) = order_answer(frames, response, done);
    if answer.cl_ord_id.is_none() {
        answer.cl_ord_id = idempotency.map(|(cl, _)| Digits(cl));
    }
    let mut out = (code, axum::Json(answer)).into_response();
    if replayed {
        out.headers_mut()
            .insert(IDEMPOTENCY_REPLAYED, HeaderValue::from_static("true"));
    }
    out
}

/// A request body, or 400 `Unsupported`.
fn body<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, Rejection> {
    serde_json::from_slice(bytes)
        .map_err(|_| reject(StatusCode::BAD_REQUEST, S1::Unsupported.name()))
}

// ----- the routes -----

/// `POST /api/v1/orders`.
#[utoipa::path(
    post,
    path = "/api/v1/orders",
    tag = "Orders",
    operation_id = "placeOrder",
    summary = "Place a limit or market order",
    description = "Places an order through your account's REST session (opened by the first order request; see `GET /api/v1/session`) and answers once the venue has answered it, with every report of that input: an order that trades at once carries its fills and, when it is done, its `orderDone`. A limit order has a time in force: `gtc` (the default) rests, `ioc` cancels what does not fill at once, `fok` fills all or nothing. An `ioc` or `fok` that trades nothing at once (no crossing liquidity, or for `fok` not enough for all of it) is never accepted: 422 `rejected`, one `orderRejected` with `reason` `BookRefused` and `text` `InsufficientLiquidity`. An `ioc` that trades in part is 200 `accepted` with its fills and an `orderDone` with `cancelReason` `iocRemainder` (`status` `cancelled`); a `fok` never trades in part. This is the venue's rule, the same on every protocol. A market order has no price and no time in force. `postOnly` (a limit order that would trade at once is rejected `PostOnlyWouldCross` instead of trading) and `reduceOnly` (an order that would increase your position is rejected `ReduceOnlyWouldIncrease`; a resting one the position no longer covers is cancelled, `orderDone` reason `reduceOnly`) are optional, false when absent. The same `clOrdId` with the same body gets the first answer again (header `Idempotency-Replayed: true`); with another body, 409 `DuplicateClOrdId`. The edge's and the venue's reasons are the WebSocket's.",
    request_body = NewOrderBody,
    responses(
        (status = 200, description = "Accepted: `orderAccepted`, and any `fill` and `orderDone` of the same input.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`. Retry with the same `clOrdId`, or read the order.", body = OrderAnswer),
        (status = 400, description = "Refused by the edge before the venue (an `edgeReject`: `InvalidClOrdId`, `InvalidQuantity`, `InvalidPrice`, `Unsupported`), or a body that is not this JSON (`{\"reason\": \"Unsupported\"}`).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), cannot open an order session (`NotAuthorized`), or the account cannot trade (`NotExternal`, `UnknownAccount`); or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`DuplicateClOrdId` (the `clOrdId` was used with another body), `SessionLimit` (the account's sessions are all taken), `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "DuplicateClOrdId"})),
        (status = 422, description = "Rejected by the venue: `orderRejected` with its reason (`InsufficientCollateral`, `UnknownInstrument`, `NoOppositePrice`, `PostOnlyWouldCross`, `ReduceOnlyWouldIncrease`, `BookRefused` with `text` `InsufficientLiquidity` for an `ioc` or `fok` that trades nothing, ...).", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "The venue's queue is full or did not answer the session's open: `IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_place_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match body::<NewOrderBody>(&bytes) {
        Ok(b) => submit(s, caller, Ask::New(b)).await,
        Err(e) => *e,
    }
}

/// `DELETE /api/v1/orders`.
#[utoipa::path(
    delete,
    path = "/api/v1/orders",
    tag = "Orders",
    operation_id = "massCancel",
    summary = "Cancel your REST session's orders at once",
    description = "Cancels every open order of your REST session (issue #22), or only those on `instrument` and of `side`; with `triggers=true` also its open triggers on them. Orders of your other sessions (web, WebSocket, FIX, SBE) are not touched. Answered once the venue has applied it, with each cancelled order's `orderDone` (reason `massCancel`) and trigger's `triggerCancelled`, then the `massCancelReport` with the counts. Nothing open is not an error: `orders` 0.",
    params(MassCancelQuery),
    responses(
        (status = 200, description = "Applied: `orders` and `triggersCancelled` count what it cancelled.", body = MassCancelAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`. Read the orders.", body = MassCancelAnswer),
        (status = 400, description = "Refused by the edge (an `edgeReject`: `Unsupported` for a `side` that is not `buy` or `sell`), or a query key or value that is not this one (`{\"reason\": \"Unsupported\"}`).", body = MassCancelAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), cannot open an order session (`NotAuthorized`), or the account cannot trade; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "SessionLimit"})),
        (status = 422, description = "Rejected by the venue: `massCancelRejected` with its reason (`UnknownInstrument`, ...); nothing was cancelled.", body = MassCancelAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_mass_cancel(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let caller = match caller(&s, &headers, true) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match MassCancelAsk::of(&q) {
        Some(m) => submit(s, caller, Ask::MassCancel(m)).await,
        None => error(StatusCode::BAD_REQUEST, S1::Unsupported.name()),
    }
}

/// `GET /api/v1/orders`.
#[utoipa::path(
    get,
    path = "/api/v1/orders",
    tag = "Orders",
    operation_id = "listOrders",
    summary = "The account's open orders",
    description = "The open orders of every session of the token's account (the web app's, FIX, SBE and REST), as the venue holds them now, by order id. `session` tells whose: only the REST session's own orders can be changed over REST.",
    responses(
        (status = 200, description = "The open orders.", body = OrdersAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no report store: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_list_orders(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match open_orders(&s, caller.account).await {
        Ok(orders) => axum::Json(OrdersAnswer { orders }).into_response(),
        Err(e) => *e,
    }
}

async fn open_orders(s: &Shared, account: AccountId) -> Result<Vec<OpenOrder>, Rejection> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if s.hub
        .request(HubRequest::Orders { account, reply: tx })
        .is_err()
    {
        return Err(reject(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()));
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(orders)) => Ok(orders
            .iter()
            .map(|o| OpenOrder {
                order_id: Digits(o.order.0),
                cl_ord_id: Digits(o.cl_ord_id.0),
                session: o.owner_session,
                instrument: o.instrument.0,
                side: crate::render::side(o.side).to_owned(),
                price: Digits128(o.price.0),
                leaves: Digits(o.open.0),
                cum_qty: Digits(o.filled.0),
                status: match o.status {
                    xynthex_gateway::reports::OrderStatus::PartiallyFilled => "partiallyFilled",
                    _ => "new",
                }
                .to_owned(),
            })
            .collect()),
        Some(None) => Err(reject(StatusCode::FORBIDDEN, S1::NotExternal.name())),
        None => Err(reject(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal())),
    }
}

/// One order's view: its open row and its kept reports; 404 `reason` when
/// neither.
async fn order_view(s: &Shared, caller: &Caller, order: OrderId, reason: S1) -> Response {
    let open = match open_orders(s, caller.account).await {
        Ok(o) => o.into_iter().find(|o| o.order_id.0 == order.0),
        Err(e) => return *e,
    };
    let store = s
        .orders
        .as_ref()
        .and_then(|p| SessionDirectory::store(p.registry.as_ref(), caller.account));
    let records = store.map_or_else(Vec::new, |st| {
        st.select(0, ORDER_REPORTS, |r| {
            r.as_of.is_some_and(|a| a.order == order)
        })
        .records
    });
    if open.is_none() && records.is_empty() {
        return error(StatusCode::NOT_FOUND, reason.name());
    }
    let reports = s
        .render(caller.feed, &records)
        .into_iter()
        .flatten()
        .collect();
    axum::Json(OrderView {
        order: open,
        reports,
    })
    .into_response()
}

/// `GET /api/v1/orders/{orderId}`.
#[utoipa::path(
    get,
    path = "/api/v1/orders/{orderId}",
    tag = "Orders",
    operation_id = "getOrder",
    summary = "One order of the account",
    description = "The order while it is open, and its reports the account's store still keeps (the last ones of the run; the last report has the final state of a done order). Any session's order of the account.",
    params(OrderIdPath),
    responses(
        (status = 200, description = "The order.", body = OrderView),
        (status = 400, description = "The id is not a `u64`: a plain text answer.", content_type = "text/plain", body = String),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "No such order of the account kept: `UnknownOrder`; REST order entry off: `Unsupported`.", body = ErrorBody, example = json!({"reason": "UnknownOrder"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_get_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(order): Path<u64>,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    order_view(&s, &caller, OrderId(order), S1::UnknownOrder).await
}

/// `PUT /api/v1/orders/{orderId}`.
#[utoipa::path(
    put,
    path = "/api/v1/orders/{orderId}",
    tag = "Orders",
    operation_id = "replaceOrder",
    summary = "Replace an order's price and quantity",
    description = "Changes an open order of your REST session: its new limit price and quantity (cancel and replace; it may trade at once). An order of another session of the account is `NotOwner`.",
    params(OrderIdPath),
    request_body = ReplaceBody,
    responses(
        (status = 200, description = "Replaced: `orderReplaced`, and any `fill` and `orderDone` of the same input.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "Refused by the edge (`edgeReject`), a body that is not this JSON (`Unsupported`), or an id that is not a `u64` (plain text).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "SessionLimit"})),
        (status = 422, description = "Rejected by the venue: `replaceRejected` with its reason (`UnknownOrder`, `NotOwner`, `PostOnlyWouldCross` for a post only order moved to a crossing price, `ReduceOnlyWouldIncrease` for a reduce only order grown past the position, ...); the order stays as it was.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_replace_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(order): Path<u64>,
    bytes: axum::body::Bytes,
) -> Response {
    replace(s, &headers, By::OrderId(order), &bytes).await
}

async fn replace(s: Arc<Shared>, headers: &HeaderMap, by: By, bytes: &[u8]) -> Response {
    let caller = match caller(&s, headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match body::<ReplaceBody>(bytes) {
        Ok(b) => submit(s, caller, Ask::Replace(by, b)).await,
        Err(e) => *e,
    }
}

async fn cancel(s: Arc<Shared>, headers: &HeaderMap, ask: Ask) -> Response {
    match caller(&s, headers, true) {
        Ok(c) => submit(s, c, ask).await,
        Err(e) => *e,
    }
}

/// `DELETE /api/v1/orders/{orderId}`.
#[utoipa::path(
    delete,
    path = "/api/v1/orders/{orderId}",
    tag = "Orders",
    operation_id = "cancelOrder",
    summary = "Cancel an order",
    description = "Cancels an open order of the account by its venue id, of your REST session or of another session of the account (a WS, FIX or SBE one: the cancel is that order's owner's, as from WS; its reports go to its owner too). One that is done or unknown is `UnknownOrder`.",
    params(OrderIdPath),
    responses(
        (status = 200, description = "Cancelled: `orderDone` with `cancelReason` `requested`.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "The id is not a `u64`: a plain text answer.", content_type = "text/plain", body = String),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "RunEnded"})),
        (status = 422, description = "Rejected by the venue: `cancelRejected` with its reason (`UnknownOrder`; `NotOwner` for an order of another account).", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_cancel_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(order): Path<u64>,
) -> Response {
    cancel(s, &headers, Ask::Cancel(By::OrderId(order))).await
}

/// `GET /api/v1/client-orders/{clOrdId}`.
#[utoipa::path(
    get,
    path = "/api/v1/client-orders/{clOrdId}",
    tag = "Orders",
    operation_id = "getOrderByClientId",
    summary = "One order of your REST session by your client id",
    description = "As `GET /api/v1/orders/{orderId}`, for the order your REST session placed with this `clOrdId` (also a trigger's child once it fired).",
    params(ClOrdIdPath),
    responses(
        (status = 200, description = "The order.", body = OrderView),
        (status = 400, description = "The id is not a `u64`: a plain text answer.", content_type = "text/plain", body = String),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "No order of your REST session has this `clOrdId`: `UnknownOrderRef`; REST order entry off: `Unsupported`.", body = ErrorBody, example = json!({"reason": "UnknownOrderRef"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_get_client_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(cl): Path<u64>,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let order = s
        .rest_account(caller.account)
        .current()
        .and_then(|rs| lock(&rs.state).book.order_of(cl));
    match order {
        Some(order) => order_view(&s, &caller, order, S1::UnknownOrderRef).await,
        None => error(StatusCode::NOT_FOUND, S1::UnknownOrderRef.name()),
    }
}

/// `PUT /api/v1/client-orders/{clOrdId}`.
#[utoipa::path(
    put,
    path = "/api/v1/client-orders/{clOrdId}",
    tag = "Orders",
    operation_id = "replaceOrderByClientId",
    summary = "Replace an order of your REST session by your client id",
    description = "As `PUT /api/v1/orders/{orderId}`, naming the order by its `clOrdId` in your REST session; one the session does not know is `UnknownOrderRef` (400, from the edge).",
    params(ClOrdIdPath),
    request_body = ReplaceBody,
    responses(
        (status = 200, description = "Replaced.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`UnknownOrderRef` and the other edge refusals (`edgeReject`), a body that is not this JSON (`Unsupported`), or an id that is not a `u64` (plain text).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "SessionLimit"})),
        (status = 422, description = "Rejected by the venue: `replaceRejected` (`PostOnlyWouldCross`, `ReduceOnlyWouldIncrease`, ...); the order stays as it was.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_replace_client_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(cl): Path<u64>,
    bytes: axum::body::Bytes,
) -> Response {
    replace(s, &headers, By::ClOrdId(cl), &bytes).await
}

/// `DELETE /api/v1/client-orders/{clOrdId}`.
#[utoipa::path(
    delete,
    path = "/api/v1/client-orders/{clOrdId}",
    tag = "Orders",
    operation_id = "cancelOrderByClientId",
    summary = "Cancel an order of your REST session by your client id",
    description = "As `DELETE /api/v1/orders/{orderId}`, naming the order by its `clOrdId` in your REST session; one the session does not know is `UnknownOrderRef` (400, from the edge).",
    params(ClOrdIdPath),
    responses(
        (status = 200, description = "Cancelled.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`UnknownOrderRef` (`edgeReject`), or an id that is not a `u64` (plain text).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "RunEnded"})),
        (status = 422, description = "Rejected by the venue: `cancelRejected`.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_cancel_client_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(cl): Path<u64>,
) -> Response {
    cancel(s, &headers, Ask::Cancel(By::ClOrdId(cl))).await
}

/// `POST /api/v1/triggers`.
#[utoipa::path(
    post,
    path = "/api/v1/triggers",
    tag = "Orders",
    operation_id = "placeTrigger",
    summary = "Place a stop, stop limit or take profit order",
    description = "A trigger rests at the venue and fires its child order when `source` (`last`, `mark` or `index`) reaches `level` from the `op` side: a stop is a market child, a stop limit a limit child, a take profit a market or limit child on the profit side. `reduceOnly` clips the child to the position when it fires; triggers of one `oco` group cancel each other when one fires. The child's `clOrdId` is the trigger's. Idempotent by `clOrdId` as `POST /api/v1/orders`. The open ones are `GET /api/v1/triggers`.",
    request_body = PlaceTriggerBody,
    responses(
        (status = 200, description = "Accepted: `triggerAccepted` with its row.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "Refused by the edge (`edgeReject`: `InvalidClOrdId`, `InvalidQuantity`, `InvalidPrice`, `Unsupported`), or a body that is not this JSON (`Unsupported`).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), or cannot open an order session (`NotAuthorized`); or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`DuplicateClOrdId`, `SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "DuplicateClOrdId"})),
        (status = 422, description = "Rejected by the venue: `triggerRejected`; the answer's `reason` is PascalCase (`UnknownInstrument`, `Invalid`, `DuplicateClOrdId`, `QuantityOutOfRange`, ...) while the report keeps the WebSocket's camelCase name.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_place_trigger(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match body::<PlaceTriggerBody>(&bytes) {
        Ok(b) => submit(s, caller, Ask::Trigger(b)).await,
        Err(e) => *e,
    }
}

/// `DELETE /api/v1/triggers/{clOrdId}`.
#[utoipa::path(
    delete,
    path = "/api/v1/triggers/{clOrdId}",
    tag = "Orders",
    operation_id = "cancelTrigger",
    summary = "Cancel a trigger of your REST session",
    description = "Cancels an open trigger of your REST session by its `clOrdId`. A trigger of another session of the account is `NotOwner`, one that is not open `UnknownTrigger` (the answer's `reason`; the `triggerRejected` report keeps the WebSocket's camelCase name).",
    params(ClOrdIdPath),
    responses(
        (status = 200, description = "Cancelled: `triggerCancelled` with `reason` `requested`.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`InvalidClOrdId` (`edgeReject`), or an id that is not a `u64` (plain text).", body = OrderAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "RunEnded"})),
        (status = 422, description = "Rejected by the venue: `triggerRejected`, `reason` `UnknownTrigger` or `NotOwner`.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_cancel_trigger(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(cl): Path<u64>,
) -> Response {
    cancel(s, &headers, Ask::CancelTrigger(cl)).await
}

/// A parsed `GET /api/v1/fills` query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FillsSelection {
    from: u64,
    limit: usize,
    adl: bool,
}

/// Parses the query of `GET /api/v1/fills`, or names the parameter that
/// is not valid (QA 35 N5). Unknown parameters are ignored.
fn fills_query(q: &BTreeMap<String, String>) -> Result<FillsSelection, BadParam> {
    let from = match q.get("from").map(|v| v.parse::<u64>()) {
        None => 1,
        Some(Ok(n)) => n,
        Some(Err(_)) => {
            return Err(BadParam::new(
                "from",
                "a store position (acctSeq), 0 to 18446744073709551615",
            ));
        }
    };
    let limit = match q.get("limit").map(|v| v.parse::<usize>()) {
        None => FILLS_PER_PAGE,
        Some(Ok(n)) if (1..=FILLS_PER_PAGE).contains(&n) => n,
        Some(_) => return Err(BadParam::new("limit", "1 to 1000")),
    };
    let adl = match q.get("adl").map(String::as_str) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err(BadParam::new("adl", "true or false")),
    };
    Ok(FillsSelection { from, limit, adl })
}

/// `GET /api/v1/fills`.
#[utoipa::path(
    get,
    path = "/api/v1/fills",
    tag = "Orders",
    operation_id = "listFills",
    summary = "The account's fills",
    description = "The fills of every session of the token's account, oldest first, from the account's report store (the last 100,000 reports of the run), as the WebSocket `fill` reports. A fill of a liquidation order, which the venue sends for the account, has `session` 0. With `adl=true` the page also lists the positions closed by auto-deleveraging, as the WebSocket `adlClose` reports (`type` tells them apart): they are not fills of an order. Page with `from` = the previous answer's `through + 1` until `through` reaches `latest`. Units, as on the WebSocket: a fill's `price` is in ticks of the instrument (times `tick` is USDC per unit of the underlying; not the decimal `entryPrice` or `mark` of `GET /api/v1/positions`), `qty`, `cumQty` and `leaves` in lots, `cumCash` and `fee` in cash quanta (`10^-cashDecimals` USDC, `GET /api/v1/run`; a rebate negative); an `adlClose`'s `lots` and `position` in lots and `cash` in cash quanta; `seq`, `acctSeq` and `t` (ns) are digit strings. Unknown query parameters are ignored.",
    params(FillsQuery),
    responses(
        (status = 200, description = "A page of fills.", body = FillsAnswer),
        (status = 400, description = "`from` or `limit` is not in range, or `adl` is not `true` or `false`: `Unsupported`, with `param` the parameter and `detail` what it takes.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "limit", "detail": "1 to 1000"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no report store: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_fills(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<BTreeMap<String, String>>,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let FillsSelection { from, limit, adl } = match fills_query(&q) {
        Ok(sel) => sel,
        Err(bad) => return bad.response(),
    };
    let Some(store) = s
        .orders
        .as_ref()
        .and_then(|p| SessionDirectory::store(p.registry.as_ref(), caller.account))
    else {
        return error(StatusCode::FORBIDDEN, S1::NotExternal.name());
    };
    let page = store.select(from, limit, |r| match r.output {
        VenueOutput::Core(CoreOutput::Fill(_)) => true,
        VenueOutput::Core(CoreOutput::AdlClose(_)) => adl,
        _ => false,
    });
    let fills = s
        .render(caller.feed, &page.records)
        .into_iter()
        .flatten()
        .collect();
    axum::Json(FillsAnswer {
        fills,
        through: Digits(page.through),
        latest: Digits(page.latest),
        oldest: page.gap.map(Digits),
    })
    .into_response()
}

fn session_answer(rs: Option<&RestSession>, closed: bool) -> Response {
    axum::Json(SessionAnswer {
        session: rs.map(|r| r.session.id().0),
        cod: rs.map(|r| r.cod.to_owned()),
        closed,
    })
    .into_response()
}

/// `GET /api/v1/session`.
#[utoipa::path(
    get,
    path = "/api/v1/session",
    tag = "Orders",
    operation_id = "getOrderSession",
    summary = "Your account's REST session",
    description = "The order session your REST requests go through: one per account, opened by the first order request and kept for the run. It has a slot of its own beside your web, WebSocket, FIX and SBE sessions: it never takes theirs and they never take its, whichever opens first. Orders belong to their session: REST changes its own orders only. Its cancel on disconnect (`cod`, `on` by default) cancels its orders and triggers when it closes.",
    responses(
        (status = 200, description = "The session, `session` `null` when none is open.", body = SessionAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_session(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    match caller(&s, &headers, false) {
        Ok(c) => session_answer(s.rest_account(c.account).current().as_deref(), false),
        Err(e) => *e,
    }
}

/// `DELETE /api/v1/session`.
#[utoipa::path(
    delete,
    path = "/api/v1/session",
    tag = "Orders",
    operation_id = "closeOrderSession",
    summary = "Close your account's REST session",
    description = "Closes the REST session (`logout`) once its commands in flight are answered: with `cod` `on` the venue cancels its orders and triggers. The next order request opens a new session, with new `clOrdId`s and no way to change the old session's orders.",
    responses(
        (status = 200, description = "The close was pushed: `closed` `true`.", body = SessionAnswer),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "No REST session is open (`SessionNotOpen`), or REST order entry is off (`Unsupported`).", body = ErrorBody, example = json!({"reason": "SessionNotOpen"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_close_session(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    let caller = match caller(&s, &headers, true) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let account = s.rest_account(caller.account);
    let _gate = account.gate.lock().await;
    let Some(rs) = account.current() else {
        return error(StatusCode::NOT_FOUND, S1::SessionNotOpen.name());
    };
    // The S6 drain: the acks of the commands in flight reach the session
    // before its close, at most `close_drain`.
    let deadline = tokio::time::Instant::now() + s.cfg.close_drain;
    while rs.session.in_flight() > 0 && tokio::time::Instant::now() < deadline {
        rs.pump();
        tokio::time::sleep(POLL).await;
    }
    rs.pump();
    let _ = rs.session.try_close(CloseReason::Logout);
    lock(&rs.state).closed = true;
    *lock(&account.session) = None;
    session_answer(Some(&rs), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: Value) -> Option<Value> {
        Some(v)
    }

    /// QA 35 N5: a fills query that is not valid names its parameter;
    /// unknown parameters are ignored.
    #[test]
    fn a_bad_fills_parameter_is_named() {
        let q = |pairs: &[(&str, &str)]| {
            fills_query(
                &pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            )
        };
        assert_eq!(
            q(&[("foo", "bar")]),
            Ok(FillsSelection {
                from: 1,
                limit: FILLS_PER_PAGE,
                adl: false
            })
        );
        assert_eq!(
            q(&[("from", "5"), ("limit", "2"), ("adl", "true")]),
            Ok(FillsSelection {
                from: 5,
                limit: 2,
                adl: true
            })
        );
        for (bad, param) in [
            (("from", "x"), "from"),
            (("limit", "0"), "limit"),
            (("limit", "1001"), "limit"),
            (("adl", "yes"), "adl"),
        ] {
            assert_eq!(q(&[bad]).map_err(|b| b.param), Err(param), "{bad:?}");
        }
        assert_eq!(
            q(&[("limit", "0")]),
            Err(BadParam::new("limit", "1 to 1000"))
        );
    }

    #[test]
    fn a_new_order_body_is_the_ws_frame_with_rest_defaults() {
        let b: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","price":"101"}"#,
        )
        .expect("body");
        assert_eq!(
            b.client(9),
            OrderClient::NewOrder {
                req_id: Digits(9),
                cl_ord_id: Digits(7),
                instrument: 3,
                side: "buy".to_owned(),
                qty: Digits(2),
                ord_type: "limit".to_owned(),
                price: Digits128(101),
                tif: "gtc".to_owned(),
                post_only: false,
                reduce_only: false,
            }
        );
        let m: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"8","instrument":3,"side":"sell","qty":"1","ordType":"market"}"#,
        )
        .expect("body");
        let OrderClient::NewOrder { price, .. } = m.client(1) else {
            panic!("a new order")
        };
        assert_eq!(price, Digits128(0));
        // The flags (issues #20, #21) reach the WS frame; a field the WS
        // request does not have is refused, not ignored.
        let f: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"8","instrument":3,"side":"sell","qty":"1","ordType":"market","postOnly":true,"reduceOnly":true}"#,
        )
        .expect("body");
        let OrderClient::NewOrder {
            post_only,
            reduce_only,
            ..
        } = f.client(1)
        else {
            panic!("a new order")
        };
        assert!(post_only && reduce_only);
        assert!(
            serde_json::from_str::<NewOrderBody>(
                r#"{"clOrdId":"8","instrument":3,"side":"sell","qty":"1","ordType":"market","expireTime":"1"}"#,
            )
            .is_err()
        );
        // Numbers as on the WS wire: digit strings.
        assert!(
            serde_json::from_str::<NewOrderBody>(
                r#"{"clOrdId":8,"instrument":3,"side":"sell","qty":"1","ordType":"market"}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn a_trigger_body_takes_its_child_tif_from_its_type() {
        let limit: PlaceTriggerBody = serde_json::from_str(
            r#"{"clOrdId":"5","instrument":3,"side":"sell","qty":"1","source":"mark","op":"atOrBelow","level":"90","ordType":"limit","price":"89"}"#,
        )
        .expect("body");
        let OrderClient::PlaceTrigger {
            tif,
            oco,
            reduce_only,
            ..
        } = limit.client(1)
        else {
            panic!("a trigger")
        };
        assert_eq!((tif.as_str(), oco, reduce_only), ("gtc", Digits(0), false));
        let market: PlaceTriggerBody = serde_json::from_str(
            r#"{"clOrdId":"6","instrument":3,"side":"sell","qty":"1","source":"index","op":"atOrAbove","level":"110","ordType":"market","reduceOnly":true,"oco":"4"}"#,
        )
        .expect("body");
        let OrderClient::PlaceTrigger {
            tif,
            oco,
            reduce_only,
            ..
        } = market.client(1)
        else {
            panic!("a trigger")
        };
        assert_eq!((tif.as_str(), oco, reduce_only), ("", Digits(4), true));
        // The edge maps it as the WS frame: one trigger command.
        let (cmd, _) =
            orders::trigger(&market.client(1), SessionId(2), AccountId(9)).expect("a command");
        assert!(matches!(
            cmd,
            xynthex_core::triggers::TriggerCommand::Place(p) if p.reduce_only && p.oco == Some(4)
        ));
    }

    #[test]
    fn cancels_and_replaces_name_their_order_as_the_ws_does() {
        assert_eq!(
            By::ClOrdId(5).cancel(3),
            OrderClient::CancelOrder {
                req_id: Digits(3),
                by: "clOrdId".to_owned(),
                order_id: Digits(0),
                cl_ord_id: Digits(5),
            }
        );
        let body = ReplaceBody {
            price: Digits128(10),
            qty: Digits(2),
        };
        assert_eq!(
            By::OrderId(77).replace(4, &body),
            OrderClient::ReplaceOrder {
                req_id: Digits(4),
                by: "orderId".to_owned(),
                order_id: Digits(77),
                cl_ord_id: Digits(0),
                price: Digits128(10),
                qty: Digits(2),
            }
        );
        // An unknown client id is the WS edge's refusal.
        let book = OrderBookOfSession::default();
        let refused = orders::command(&By::ClOrdId(5).cancel(3), SessionId(1), AccountId(1), &book)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(refused.reason, "UnknownOrderRef");
    }

    #[test]
    fn idempotency_keys_on_the_client_id_and_the_whole_body() {
        let a: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","price":"101"}"#,
        )
        .expect("body");
        let mut b = a.clone();
        b.qty = Digits(3);
        let (cl, body_a) = Ask::New(a.clone()).idempotency().expect("a key");
        let (_, body_b) = Ask::New(b).idempotency().expect("a key");
        assert_eq!(cl, 7);
        assert_ne!(body_a, body_b);
        assert_eq!(Ask::New(a).idempotency().map(|k| k.1), Some(body_a));
        let mut zero: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"0","instrument":3,"side":"buy","qty":"2","ordType":"market"}"#,
        )
        .expect("body");
        assert!(Ask::New(zero.clone()).idempotency().is_none());
        zero.cl_ord_id = Digits(1);
        assert!(Ask::New(zero).idempotency().is_some());
        assert!(Ask::Cancel(By::OrderId(1)).idempotency().is_none());
    }

    #[test]
    fn the_answer_is_the_venues_with_the_ws_reason() {
        let accepted = json!({"type":"orderAccepted","orderId":"40","clOrdId":"7","status":"new","cumQty":"0","leaves":"2","reqRef":"1"});
        let fill = json!({"type":"fill","orderId":"40","clOrdId":"7","status":"partiallyFilled","cumQty":"1","leaves":"1"});
        let (code, a) = order_answer(vec![frame(accepted.clone()), frame(fill)], Some(0), true);
        assert_eq!(code, StatusCode::OK);
        assert_eq!(a.outcome, "accepted");
        assert_eq!(
            (a.order_id, a.cl_ord_id),
            (Some(Digits(40)), Some(Digits(7)))
        );
        assert_eq!(
            (a.status.as_deref(), a.cum_qty, a.leaves),
            (Some("partiallyFilled"), Some(Digits(1)), Some(Digits(1)))
        );
        assert_eq!(a.reports.len(), 2);
        let rejected = json!({"type":"orderRejected","orderId":"0","clOrdId":"8","status":"rejected","reason":"InsufficientCollateral","reqRef":"2"});
        let (code, a) = order_answer(vec![frame(rejected)], Some(0), true);
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            (a.outcome.as_str(), a.reason.as_deref(), a.order_id),
            ("rejected", Some("InsufficientCollateral"), None)
        );
        let trig = json!({"type":"triggerRejected","clOrdId":"9","reason":"duplicateClOrdId","reqRef":"3"});
        let (code, a) = order_answer(vec![frame(trig)], Some(0), true);
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        // The answer's reason PascalCase (QA 92), the report's the WS name.
        assert_eq!(
            (a.reason.as_deref(), a.cl_ord_id),
            (Some("DuplicateClOrdId"), Some(Digits(9)))
        );
        assert_eq!(a.reports[0]["reason"], "duplicateClOrdId");
        let (code, a) = order_answer(vec![frame(accepted)], Some(0), false);
        assert_eq!(
            (code, a.outcome.as_str()),
            (StatusCode::ACCEPTED, "pending")
        );
        let (code, a) = order_answer(Vec::new(), None, false);
        assert_eq!(
            (code, a.outcome.as_str()),
            (StatusCode::ACCEPTED, "pending")
        );
    }

    #[test]
    fn an_edge_refusal_is_a_400_with_its_edge_reject() {
        let r = EdgeRefusal {
            ref_template: "newOrder",
            req_id: 4,
            cl_ord_id: 0,
            order_id: 0,
            reason: "InvalidClOrdId",
        };
        let res = edge_answer(&r);
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
}
