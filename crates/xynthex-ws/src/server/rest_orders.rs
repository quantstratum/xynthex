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
use xynthex_core::venue::{PositionModeReject, VenueOutput};
use xynthex_driver::scheduler::PushError;
use xynthex_gateway::auth::Authenticated;
use xynthex_gateway::hub::HubRequest;
use xynthex_gateway::outbound::OutboundState;
use xynthex_gateway::registry::{GatewaySession, LogonKind, LogonOutcome, LogonRefused, Registry};
use xynthex_gateway::reports::{Record, SessionDirectory};
use xynthex_gateway::s1::S1;
use xynthex_types::{AccountId, InstrumentId, InstrumentKind, OrderId, SessionId};

use super::{BadParam, Params, Rejection, Shared, ask, error, role};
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

/// Most runs in one `GET /api/v1/runs` page, also the default.
pub const RUNS_PER_PAGE: usize = 100;

/// A `runId`'s length: a UUID in its hyphenated form, as
/// `GET /api/v1/runs` lists it.
const RUN_ID_LEN: usize = 36;

/// What `runId` takes (QA 50).
const RUN_ID: &str = "a run id of GET /api/v1/runs: a UUID, 36 characters (hex digits in groups of 8, 4, 4, 4 and 12)";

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

// ----- the bad requests (QA 39 N15) -----

/// A field of an order request, query parameter or path id that is not
/// valid: its name as the request wrote it and what it takes. The 400
/// keeps its `reason` (clients match on it) and adds `param` and `detail`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bad {
    param: String,
    detail: String,
}

impl Bad {
    fn new(param: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            param: param.into(),
            detail: detail.into(),
        }
    }

    /// The 400 of a write route: an [`OrderAnswer`] `rejected`
    /// `Unsupported`, no report.
    fn answer(self) -> Response {
        self.answer_as(S1::Unsupported.name())
    }

    /// [`Self::answer`] with `reason`.
    fn answer_as(self, reason: &str) -> Response {
        let answer = OrderAnswer {
            outcome: "rejected".to_owned(),
            reason: Some(reason.to_owned()),
            param: Some(self.param),
            detail: Some(self.detail),
            order_id: None,
            cl_ord_id: None,
            trigger_id: None,
            status: None,
            cum_qty: None,
            leaves: None,
            reports: Vec::new(),
        };
        (StatusCode::BAD_REQUEST, axum::Json(answer)).into_response()
    }

    /// The 400 of a mass cancel: a [`MassCancelAnswer`] `rejected`
    /// `Unsupported`, no report.
    fn mass_answer(self) -> Response {
        let answer = MassCancelAnswer {
            outcome: "rejected".to_owned(),
            reason: Some(S1::Unsupported.name().to_owned()),
            param: Some(self.param),
            detail: Some(self.detail),
            orders: None,
            triggers_cancelled: None,
            reports: Vec::new(),
        };
        (StatusCode::BAD_REQUEST, axum::Json(answer)).into_response()
    }

    /// The 400 of a read route: an [`ErrorBody`], as `GET /api/v1/fills`.
    fn error(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({
                "reason": S1::Unsupported.name(),
                "param": self.param,
                "detail": self.detail,
            })),
        )
            .into_response()
    }
}

/// One field of a request body: its JSON name, whether it must be there,
/// whether a value is of its type, and what it takes.
struct Field {
    name: &'static str,
    required: bool,
    fits: fn(&Value) -> bool,
    detail: &'static str,
}

impl Field {
    const fn required(name: &'static str, fits: fn(&Value) -> bool, detail: &'static str) -> Self {
        Self {
            name,
            required: true,
            fits,
            detail,
        }
    }

    const fn optional(name: &'static str, fits: fn(&Value) -> bool, detail: &'static str) -> Self {
        Self {
            name,
            required: false,
            fits,
            detail,
        }
    }
}

/// The value deserializes as a `T`.
fn is<T: for<'de> Deserialize<'de>>(v: &Value) -> bool {
    T::deserialize(v).is_ok()
}

/// `v` as the one of `names` it equals in any case; unchanged when none.
fn canonical(v: &mut String, names: &[&str]) {
    if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(v)) {
        (*n).clone_into(v);
    }
}

const SIDES: [&str; 2] = ["buy", "sell"];
const ORD_TYPES: [&str; 2] = ["limit", "market"];
const TIFS: [&str; 3] = ["gtc", "ioc", "fok"];
const SOURCES: [&str; 3] = ["last", "mark", "index"];
const OPS: [&str; 2] = ["atOrAbove", "atOrBelow"];
const LEGS: [&str; 2] = crate::wire_orders::names::POSITION_SIDES;
const MODES: [&str; 2] = crate::wire_orders::names::POSITION_MODES;

const CL_ORD_ID: &str = "a digit string, 1 to 18446744073709551615";
const INSTRUMENT: &str = "an instrument id, a number 0 to 4294967295";
const SYMBOL: &str = "an instrument symbol of this run (GET /api/v1/instruments), such as XYZ-PERP";
const SIDE: &str = "buy or sell";
const QTY: &str = "lots, a digit string, 1 to 18446744073709551615";
const LOTS: &str = "lots, a digit string";
const ORD_TYPE: &str = "limit or market";
const TICKS: &str =
    "ticks, a digit string: an integer number of ticks (price / tick), not a decimal price";
const PRICE: &str = "ticks, a digit string: an integer number of ticks (price / tick), not a decimal price; absent or \"0\" for a market order";
const TIF: &str = "gtc, ioc or fok";
const BOOL: &str = "true or false";
const SOURCE: &str = "last, mark or index";
const OP: &str = "atOrAbove or atOrBelow";
const LEG: &str = "long or short";
const MODE: &str = "oneWay or hedge";
const LEVEL: &str = "ticks, a digit string: an integer number of ticks (price / tick), not 0";
const CHILD_PRICE: &str = "ticks, a digit string: an integer number of ticks (price / tick); not 0 for a limit child, absent or \"0\" for a market child";
const CHILD_TIF: &str = "gtc, ioc or fok for a limit child; absent for a market child";
const LIMIT_PRICE: &str = "required for a limit order: ticks, a digit string, an integer number of ticks (price / tick), not 0";
const MARKET_TIF: &str = "absent for a market order, which has no time in force";
const REDUCE_ONLY_SPOT: &str =
    "false or absent on the spot book, which holds balances and no position to reduce";
const OCO: &str = "a group id, a digit string; absent or \"0\" for none";
const ORDER_ID: &str = "the venue's order id, a decimal integer 0 to 18446744073709551615";
const CLIENT_ID: &str = "your client id, a decimal integer 0 to 18446744073709551615";
const UNKNOWN_REF: &str = "the clOrdId of an open order your REST session placed";

/// What `displayQty` takes (ADR 0031).
const DISPLAY_QTY: &str = "a digit string of lots, not \"0\": what the order shows at a time";

/// A path id, or the [`Bad`] naming it.
fn path_id(raw: &str, param: &'static str, detail: &'static str) -> Result<u64, Bad> {
    raw.parse().map_err(|_| Bad::new(param, detail))
}

/// Why a body that does not deserialize was refused: the first field
/// that is unknown, missing or not of its type, or `body`.
fn diagnose(bytes: &[u8], fields: &[Field]) -> Bad {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes) else {
        return Bad::new("body", "a JSON object with the request's fields");
    };
    if let Some(k) = map
        .keys()
        .find(|k| !fields.iter().any(|f| f.name == k.as_str()))
    {
        return Bad::new(k.as_str(), "not a field of this request");
    }
    for f in fields {
        match map.get(f.name) {
            None if f.required => return Bad::new(f.name, format!("required: {}", f.detail)),
            Some(v) if !(f.fits)(v) => return Bad::new(f.name, f.detail),
            _ => {}
        }
    }
    Bad::new("body", "a JSON object with each field once")
}

/// A request body, or the [`Bad`] naming its field.
fn body<T: for<'de> Deserialize<'de>>(bytes: &[u8], fields: &[Field]) -> Result<T, Bad> {
    serde_json::from_slice(bytes).map_err(|_| diagnose(bytes, fields))
}

// ----- the requests -----

/// `POST /api/v1/orders`: a new order, the fields of the WS `newOrder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NewOrderBody {
    /// Your id of the order: not 0, unique in your REST session for the run;
    /// a repeated one with the same body gets the first answer again.
    pub cl_ord_id: Digits,
    /// The instrument id of this run. Ids are given in listing order at
    /// each run, so the same id can name another instrument in the next
    /// run: send `symbol` instead to name it for good. One of the two is
    /// required; with both, they must name the same instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub instrument: Option<u32>,
    /// The instrument's symbol (`XYZ-PERP`, `XYZ-20261217`,
    /// `XYZ-20261217-1000-C`), in place of `instrument`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub symbol: Option<String>,
    /// `buy` or `sell`.
    #[schema(value_type = crate::openapi::OrderSide)]
    pub side: String,
    /// Quantity, lots.
    pub qty: Digits,
    /// `limit` or `market`.
    #[schema(value_type = crate::openapi::OrdType)]
    pub ord_type: String,
    /// The limit price, ticks: required and not 0 for a limit order (else
    /// 400 `InvalidPrice`); absent or `"0"` for a market order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Digits128>,
    /// A limit order's time in force: `gtc` (the default), `ioc` or `fok`.
    /// A market order has none: absent, else 400 `Unsupported` naming
    /// `tif`.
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
    /// Not on the spot book, which holds balances and no position: `true`
    /// there is 400 `Unsupported` naming `reduceOnly`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reduce_only: bool,
    /// The leg the order trades, `long` or `short`: required on a
    /// derivative while the account is in hedge mode, and refused in one
    /// way mode and on the spot book (422 `PositionSide`). A buy opens or
    /// adds to the long leg and closes the short one; a sell the reverse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
    /// Iceberg order: the lots it shows in the book at a time, the rest
    /// hidden. Each time what shows is filled, the same quantity shows
    /// again at the back of the queue of its price. Only on a `limit`
    /// `gtc` order; at most `qty` and at least a hundredth of it, else
    /// 422 `InvalidDisplayQty`. Absent for an order that shows whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub display_qty: Option<Digits>,
}

impl NewOrderBody {
    /// The fields of the body, for naming the one that is not valid.
    const FIELDS: &'static [Field] = &[
        Field::required("clOrdId", is::<Digits>, CL_ORD_ID),
        Field::optional("instrument", is::<u32>, INSTRUMENT),
        Field::optional("symbol", is::<String>, SYMBOL),
        Field::required("side", is::<String>, SIDE),
        Field::required("qty", is::<Digits>, QTY),
        Field::required("ordType", is::<String>, ORD_TYPE),
        Field::optional("price", is::<Option<Digits128>>, PRICE),
        Field::optional("tif", is::<Option<String>>, TIF),
        Field::optional("postOnly", is::<bool>, BOOL),
        Field::optional("reduceOnly", is::<bool>, BOOL),
        Field::optional("positionSide", is::<Option<String>>, LEG),
        Field::optional("displayQty", is::<Option<Digits>>, DISPLAY_QTY),
    ];

    /// Sets `instrument` from `symbol` with `id_of`, the run's listing;
    /// the field that is not valid otherwise: neither given, a symbol the
    /// run does not list, or both given for two instruments.
    fn resolve(&mut self, id_of: impl FnOnce(&str) -> Option<u32>) -> Result<(), Bad> {
        let Some(symbol) = &self.symbol else {
            return match self.instrument {
                Some(_) => Ok(()),
                None => Err(Bad::new(
                    "instrument",
                    format!("required: {INSTRUMENT}, or `symbol`, {SYMBOL}"),
                )),
            };
        };
        match (id_of(symbol), self.instrument) {
            (None, _) => Err(Bad::new("symbol", SYMBOL)),
            (Some(id), Some(i)) if i != id => Err(Bad::new(
                "symbol",
                "the instrument `instrument` names, or left out",
            )),
            (Some(id), _) => {
                self.instrument = Some(id);
                Ok(())
            }
        }
    }

    /// `reduceOnly` on the spot book (QA): spot holds
    /// balances, not a position, so nothing could ever be reduced and the
    /// venue would answer `ReduceOnlyWouldIncrease` whatever the side. It
    /// is a field that does not apply, refused as a `tif` on a market
    /// order is. `spot` tells whether an instrument id is the spot book;
    /// run after [`Self::resolve`]. The WS, FIX and SBE edges keep the
    /// venue's answer.
    fn reduce_only_off_spot(&self, spot: impl FnOnce(u32) -> bool) -> Result<(), Bad> {
        if self.reduce_only && self.instrument.is_some_and(spot) {
            return Err(Bad::new("reduceOnly", REDUCE_ONLY_SPOT));
        }
        Ok(())
    }

    /// A market order has no time in force (QA N24): a `tif` on one is
    /// refused, as a `price` is, never ignored. The WS `newOrder` always
    /// carries `tif` and its edge ignores it on a market order; this body
    /// can leave it out, so one given is a mistake.
    fn market_without_tif(&self) -> Result<(), Bad> {
        if self.ord_type == "market" && self.tif.is_some() {
            return Err(Bad::new("tif", MARKET_TIF));
        }
        Ok(())
    }

    /// A limit order needs a price: none, or 0, is refused here as
    /// `InvalidPrice` naming `price`, as a limit child's is, before the
    /// venue would answer `ZeroPrice`. FIX answers `InvalidPrice` too; the
    /// WS and SBE edges keep the venue's answer.
    fn limit_with_price(&self) -> Result<(), Bad> {
        if self.ord_type == "limit" && self.price.is_none_or(|p| p.0 == 0) {
            return Err(Bad::new("price", LIMIT_PRICE));
        }
        Ok(())
    }

    /// The names in their canonical case (`IOC` is `ioc`), as the GET
    /// routes take theirs; a name that is none is left for the edge.
    fn normalize(&mut self) {
        canonical(&mut self.side, &SIDES);
        canonical(&mut self.ord_type, &ORD_TYPES);
        if let Some(t) = &mut self.tif {
            canonical(t, &TIFS);
        }
        if let Some(l) = &mut self.position_side {
            canonical(l, &LEGS);
        }
    }

    /// The field an edge refusal of this body is about.
    fn explain(&self, reason: &str) -> Option<Bad> {
        match reason {
            "InvalidClOrdId" => Some(Bad::new("clOrdId", CL_ORD_ID)),
            "InvalidQuantity" => Some(Bad::new("qty", QTY)),
            "InvalidDisplayQty" => Some(Bad::new("displayQty", DISPLAY_QTY)),
            "InvalidPrice" => Some(Bad::new("price", "absent or \"0\" for a market order")),
            "Unsupported" if !SIDES.contains(&self.side.as_str()) => Some(Bad::new("side", SIDE)),
            "Unsupported" if !ORD_TYPES.contains(&self.ord_type.as_str()) => {
                Some(Bad::new("ordType", ORD_TYPE))
            }
            // The edge reads the leg last.
            "Unsupported" if self.tif.as_deref().is_none_or(|t| TIFS.contains(&t)) => {
                Some(Bad::new("positionSide", LEG))
            }
            "Unsupported" => Some(Bad::new("tif", TIF)),
            _ => None,
        }
    }

    /// The WS frame of the request.
    fn client(&self, req_id: u64) -> OrderClient {
        OrderClient::NewOrder {
            req_id: Digits(req_id),
            cl_ord_id: self.cl_ord_id,
            // Resolved before the request is submitted.
            instrument: self.instrument.unwrap_or(u32::MAX),
            side: self.side.clone(),
            qty: self.qty,
            ord_type: self.ord_type.clone(),
            price: self.price.unwrap_or_default(),
            tif: self.tif.clone().unwrap_or_else(|| "gtc".to_owned()),
            post_only: self.post_only,
            reduce_only: self.reduce_only,
            position_side: self.position_side.clone(),
            display_qty: self.display_qty,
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
    /// The query's fields, `side` in any case; an unknown key or a value
    /// out of its type is named (QA 39 N15), and so is a filter given more
    /// than once: only one of its values would count, and the orders of the
    /// other would stay live unsaid (QA P20).
    fn of(q: &[(String, String)]) -> Result<Self, Bad> {
        let mut ask = Self::default();
        let mut seen = BTreeSet::new();
        for (k, v) in q {
            if !seen.insert(k.as_str()) {
                return Err(Bad::new(k, "given more than once"));
            }
            match k.as_str() {
                "instrument" => {
                    ask.instrument = Some(v.parse().map_err(|_| Bad::new(k, INSTRUMENT))?);
                }
                "side" => {
                    let mut side = v.clone();
                    canonical(&mut side, &SIDES);
                    ask.side = Some(side);
                }
                "triggers" => {
                    ask.triggers = v.parse().map_err(|_| Bad::new(k, BOOL))?;
                }
                _ => {
                    return Err(Bad::new(
                        k,
                        "not a parameter of this route: instrument, side or triggers",
                    ));
                }
            }
        }
        Ok(ask)
    }

    /// The parameter an edge refusal of this mass cancel is about.
    fn explain(&self, reason: &str) -> Option<Bad> {
        (reason == "Unsupported" && self.side.is_some()).then(|| Bad::new("side", SIDE))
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
    /// The new open quantity, lots: what is left to trade, without the lots already filled.
    pub qty: Digits,
}

impl ReplaceBody {
    /// The fields of the body, for naming the one that is not valid.
    const FIELDS: &'static [Field] = &[
        Field::required("price", is::<Digits128>, TICKS),
        Field::required("qty", is::<Digits>, LOTS),
    ];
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
    /// The leg the child trades, `long` or `short`, as a new order's
    /// `positionSide`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, value_type = Option<crate::openapi::PositionSide>)]
    pub position_side: Option<String>,
}

impl PlaceTriggerBody {
    /// The fields of the body, for naming the one that is not valid.
    const FIELDS: &'static [Field] = &[
        Field::required("clOrdId", is::<Digits>, CL_ORD_ID),
        Field::required("instrument", is::<u32>, INSTRUMENT),
        Field::required("side", is::<String>, SIDE),
        Field::required("qty", is::<Digits>, QTY),
        Field::required("source", is::<String>, SOURCE),
        Field::required("op", is::<String>, OP),
        Field::required("level", is::<Digits128>, LEVEL),
        Field::required("ordType", is::<String>, ORD_TYPE),
        Field::optional("price", is::<Option<Digits128>>, CHILD_PRICE),
        Field::optional("tif", is::<Option<String>>, CHILD_TIF),
        Field::optional("reduceOnly", is::<bool>, BOOL),
        Field::optional("oco", is::<Option<Digits>>, OCO),
        Field::optional("positionSide", is::<Option<String>>, LEG),
    ];

    /// The names in their canonical case (`atorbelow` is `atOrBelow`).
    fn normalize(&mut self) {
        canonical(&mut self.side, &SIDES);
        canonical(&mut self.source, &SOURCES);
        canonical(&mut self.op, &OPS);
        canonical(&mut self.ord_type, &ORD_TYPES);
        if let Some(t) = &mut self.tif {
            canonical(t, &TIFS);
        }
        if let Some(l) = &mut self.position_side {
            canonical(l, &LEGS);
        }
    }

    /// The field an edge refusal of this body is about, in the edge's
    /// order of checks.
    fn explain(&self, reason: &str) -> Option<Bad> {
        let limit = self.ord_type == "limit";
        let price = self.price.map_or(0, |p| p.0);
        match reason {
            "InvalidClOrdId" => Some(Bad::new("clOrdId", CL_ORD_ID)),
            "InvalidQuantity" => Some(Bad::new("qty", QTY)),
            "InvalidPrice" if self.level.0 == 0 => Some(Bad::new("level", LEVEL)),
            "InvalidPrice" if limit && price == 0 => {
                Some(Bad::new("price", "ticks, not 0, for a limit child"))
            }
            "InvalidPrice" => Some(Bad::new("price", "absent or \"0\" for a market child")),
            "Unsupported" if !SIDES.contains(&self.side.as_str()) => Some(Bad::new("side", SIDE)),
            "Unsupported" if !SOURCES.contains(&self.source.as_str()) => {
                Some(Bad::new("source", SOURCE))
            }
            "Unsupported" if !OPS.contains(&self.op.as_str()) => Some(Bad::new("op", OP)),
            "Unsupported" if !ORD_TYPES.contains(&self.ord_type.as_str()) => {
                Some(Bad::new("ordType", ORD_TYPE))
            }
            // The edge reads the leg last.
            "Unsupported"
                if self.tif.as_deref().is_none_or(|t| {
                    if limit {
                        TIFS.contains(&t)
                    } else {
                        t.is_empty()
                    }
                }) =>
            {
                Some(Bad::new("positionSide", LEG))
            }
            "Unsupported" if limit => Some(Bad::new("tif", TIF)),
            "Unsupported" => Some(Bad::new("tif", "absent for a market child")),
            _ => None,
        }
    }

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
            position_side: self.position_side.clone(),
        }
    }
}

/// The account's position mode (ADR 0028): the body of `PUT
/// /api/v1/account/position-mode` and the 200 of it and of its GET.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PositionModeBody {
    /// `oneWay`: one net position per instrument. `hedge`: a long and a
    /// short leg per derivative, each order naming its own.
    #[schema(value_type = crate::openapi::PositionMode)]
    pub mode: String,
}

impl PositionModeBody {
    const FIELDS: &'static [Field] = &[Field::required("mode", is::<String>, MODE)];

    /// The body, its mode in any case, or what is not valid in it.
    fn parse(bytes: &[u8]) -> Result<Self, Bad> {
        let mut b: Self = body(bytes, Self::FIELDS)?;
        canonical(&mut b.mode, &MODES);
        if MODES.contains(&b.mode.as_str()) {
            Ok(b)
        } else {
            Err(Bad::new("mode", MODE))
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
    /// With a 400 that one field explains (QA 39 N15): the body field,
    /// query parameter or path id, as written in the request (`tif`,
    /// `price`, `orderId`); `body` for a body that is not a JSON object.
    /// Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "tif")]
    pub param: Option<String>,
    /// With `param`: what it takes, or why it was refused (`gtc, ioc or
    /// fok`). For people; do not match on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "gtc, ioc or fok")]
    pub detail: Option<String>,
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
    /// number in the REST session. An `orderDone` carries `reqRef` and
    /// `reqSession` only when a request ended the order (a cancel): that
    /// request's number, and the session that sent it.
    #[schema(value_type = Vec<crate::openapi::reports::Report>)]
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
    /// With a 400 that one field explains (QA 39 N15): the body field,
    /// query parameter or path id, as written in the request (`tif`,
    /// `price`, `orderId`); `body` for a body that is not a JSON object.
    /// Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "tif")]
    pub param: Option<String>,
    /// With `param`: what it takes, or why it was refused (`gtc, ioc or
    /// fok`). For people; do not match on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "gtc, ioc or fok")]
    pub detail: Option<String>,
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
    /// `edgeReject`. `reqRef` and `reqSession` are on the last report, not
    /// on each `orderDone`.
    #[schema(value_type = Vec<crate::openapi::reports::Report>)]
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
    #[schema(value_type = Vec<crate::openapi::reports::Report>)]
    pub reports: Vec<Value>,
}

/// `GET /api/v1/fills`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FillsAnswer {
    /// The account's fills, every session's, oldest first, as the WebSocket
    /// `fill` reports (`acctSeq` orders them); with `adl=true` its
    /// `adlClose` reports too.
    #[schema(value_type = Vec<crate::openapi::reports::FillReport>)]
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
    /// The earlier run the page is of, with `runId` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub run_id: Option<String>,
}

/// One run of `GET /api/v1/runs`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    /// The run id: `runId` of `GET /api/v1/fills`.
    pub run_id: String,
    /// `running`, `ended` (sealed), or `interrupted` (the server stopped
    /// without ending it: a failure or a kill).
    pub status: String,
    /// Its start, wall clock, Unix ns.
    pub start_wall: Digits,
    /// Its end, wall clock, Unix ns; `null` while it runs.
    #[schema(required = true)]
    pub end_wall: Option<Digits>,
    /// Its first instant, simulated ns.
    pub start_t: Digits,
    /// Its last instant, simulated ns; `null` while it runs.
    #[schema(required = true)]
    pub end_t: Option<Digits>,
}

/// `GET /api/v1/runs`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunsAnswer {
    /// The runs, newest first.
    pub runs: Vec<RunRow>,
    /// The cursor of the next (older) page, `before`; `null` on the last.
    #[schema(required = true)]
    pub next: Option<Digits>,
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
    /// The venue's order id. Not a `u64`: 400 `Unsupported` naming `orderId`.
    order_id: u64,
}

/// Path of an order or trigger by your client id.
#[derive(IntoParams)]
#[into_params(parameter_in = Path, rename_all = "camelCase")]
#[allow(dead_code)] // documentation of the path
pub(crate) struct ClOrdIdPath {
    /// Your client id in the REST session. Not a `u64`: 400 `Unsupported`
    /// naming `clOrdId`.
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
    /// An earlier run's id (`GET /api/v1/runs`), a UUID: its fills from
    /// the history store instead of the current run's. The current run's
    /// id reads the current run. Not a UUID: 400 `Unsupported`; a UUID the
    /// store does not know: 404 `UnknownRun`.
    #[param(rename = "runId")]
    run_id: Option<String>,
}

/// Query of `GET /api/v1/runs`.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation of the query
pub(crate) struct RunsQuery {
    /// The previous page's `next`: the runs before it.
    before: Option<u64>,
    /// Most runs returned, 1 to 100 (also the default).
    limit: Option<u32>,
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
        .and_then(xynthex_gateway::auth::bearer)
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

    /// The id of the instrument `symbol` names in `feed`'s view of this
    /// run, if it lists it.
    fn instrument_of(&self, feed: u32, symbol: &str) -> Option<u32> {
        let slot = self
            .rest
            .get(&feed)?
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let view = Option::as_ref(&*slot)?;
        view.mirror()
            .state()
            .instruments
            .iter()
            .find(|(_, d)| d.spec.spec().symbol == symbol)
            .map(|(id, _)| id.0)
    }

    /// Whether `instrument` is the spot book in `feed`'s view of this
    /// run (false for an id the run does not list: the venue names it).
    fn is_spot(&self, feed: u32, instrument: u32) -> bool {
        let Some(slot) = self.rest.get(&feed) else {
            return false;
        };
        let slot = slot.read().unwrap_or_else(PoisonError::into_inner);
        Option::as_ref(&*slot).is_some_and(|view| {
            view.mirror()
                .state()
                .instruments
                .get(&InstrumentId(instrument))
                .is_some_and(|d| d.spec.spec().kind == InstrumentKind::Spot)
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
    // The account's requests come one at a time and none is open, so a REST
    // session the registry still counts is closing: its slot is free once
    // the hub has its close, and this logon waits for that instead of
    // answering `SessionLimit` to an order right after `DELETE /session`.
    let deadline = tokio::time::Instant::now() + s.cfg.open_wait;
    while port.registry.rest_sessions_of(auth.account()) > 0
        && !port.registry.is_ended()
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(POLL).await;
    }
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

/// An edge refusal as the answer: 400 with its `edgeReject`, and the
/// field it is about when one is (QA 39 N15).
fn edge_answer(r: &EdgeRefusal, bad: Option<Bad>) -> Response {
    let frame = serde_json::to_value(r.frame()).unwrap_or(Value::Null);
    let (param, detail) = bad.map(|b| (b.param, b.detail)).unzip();
    let answer = OrderAnswer {
        outcome: "rejected".to_owned(),
        reason: Some(r.reason.to_owned()),
        param,
        detail,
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
/// `edgeReject`, and the parameter it is about when one is.
fn mass_edge_answer(r: &EdgeRefusal, bad: Option<Bad>) -> Response {
    let frame = serde_json::to_value(r.frame()).unwrap_or(Value::Null);
    let (param, detail) = bad.map(|b| (b.param, b.detail)).unzip();
    let answer = MassCancelAnswer {
        outcome: "rejected".to_owned(),
        reason: Some(r.reason.to_owned()),
        param,
        detail,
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
        param: None,
        detail: None,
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
    let frames: Vec<Option<Value>> = frames.into_iter().map(|f| f.map(rest_reasons)).collect();
    let answer_frame = response.and_then(|i| frames.get(i).cloned().flatten());
    let reports: Vec<Value> = frames.into_iter().flatten().collect();
    // The state is that of the order or trigger asked for: the same input can
    // end others of the account (QA P18), whose reports come after its own.
    let last = |key: &str| {
        reports.iter().rev().find(|f| {
            f.get(key).is_some()
                && answer_frame
                    .as_ref()
                    .is_none_or(|a| same_subject(a, f, key))
        })
    };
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
        param: None,
        detail: None,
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

/// Whether report `f` is on the order or trigger (`key` its id) that
/// `answer`, the venue's answer to the request, is on: the same id, or the
/// same client id for a refused order, which has none, and for the order a
/// trigger sent at once. An order's answer is on no trigger.
fn same_subject(answer: &Value, f: &Value, key: &str) -> bool {
    match answer.get(key).and_then(Value::as_str) {
        Some(id) if id != "0" => f[key] == id,
        None if key == "triggerId" => false,
        _ => f["clOrdId"] == answer["clOrdId"],
    }
}

/// The answer's `reason` from its reject frame (already through
/// [`rest_reasons`]).
fn answer_reason(frame: &Value) -> Option<String> {
    frame["reason"].as_str().map(str::to_owned)
}

/// A report as REST serves it: the WS frame, but a `triggerRejected`'s
/// `reason` in the PascalCase of every other reject reason
/// (`unknownTrigger` is `UnknownTrigger`, as FIX names it; QA 92 for the
/// answer's own `reason`, QA N28 for the report in `reports`). The WS
/// frame keeps its camelCase name (a published wire, gateway.md 13.8.4)
/// and stored reports hold the core's enum, not the string, so nothing
/// recorded changes. Cancel reasons (`cancelReason`, a
/// `triggerCancelled`'s `reason`) stay lower camel everywhere.
fn rest_reasons(mut frame: Value) -> Value {
    if frame["type"] == "triggerRejected"
        && let Some(reason) = frame["reason"].as_str()
    {
        let mut chars = reason.chars();
        let pascal = chars
            .next()
            .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
            .unwrap_or_default();
        frame["reason"] = Value::String(pascal);
    }
    frame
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
    /// The account's position mode (ADR 0028).
    Mode(PositionModeBody),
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
            Self::Mode(m) => OrderClient::SetPositionMode {
                req_id: Digits(req),
                mode: m.mode.clone(),
            },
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

    /// The field, parameter or path id an edge refusal of the request is
    /// about (QA 39 N15).
    fn explain(&self, reason: &str) -> Option<Bad> {
        match self {
            Self::New(b) => b.explain(reason),
            Self::Trigger(b) => b.explain(reason),
            Self::MassCancel(m) => m.explain(reason),
            Self::Cancel(By::ClOrdId(_)) | Self::Replace(By::ClOrdId(_), _)
                if reason == "UnknownOrderRef" =>
            {
                Some(Bad::new("clOrdId", UNKNOWN_REF))
            }
            Self::CancelTrigger(_) if reason == "InvalidClOrdId" => {
                Some(Bad::new("clOrdId", "your client id of the trigger, not 0"))
            }
            Self::Cancel(_) | Self::Replace(..) | Self::CancelTrigger(_) | Self::Mode(_) => None,
        }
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
    Mode((bool, xynthex_gateway::RequestRef)),
}

/// The answer to a position mode request from its report: 200 with the
/// mode, 409 with the reason it was refused, 202 with none in time.
fn mode_answer(report: Option<&Record>) -> Response {
    match report.map(|r| &r.output) {
        Some(VenueOutput::PositionModeChanged(change)) => axum::Json(PositionModeBody {
            mode: crate::render::position_mode(change.hedge).to_owned(),
        })
        .into_response(),
        Some(VenueOutput::PositionModeRejected { reason, .. }) => {
            let code = match reason {
                PositionModeReject::UnknownAccount => StatusCode::FORBIDDEN,
                PositionModeReject::OpenPosition
                | PositionModeReject::LiveOrder
                | PositionModeReject::OpenTrigger => StatusCode::CONFLICT,
            };
            error(code, crate::render::position_mode_reject(*reason))
        }
        _ => error(StatusCode::ACCEPTED, "Pending"),
    }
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
                let command = if let Ask::Mode(m) = &ask {
                    orders::position_mode(req, &m.mode).map(Command::Mode)
                } else if ask.is_trigger() {
                    orders::trigger(&client, sid, caller.account).map(Command::Trigger)
                } else {
                    orders::command(&client, sid, caller.account, &st.book).map(Command::Order)
                };
                let command = match command {
                    Ok(c) => c,
                    Err(r) if mass => return mass_edge_answer(&r, ask.explain(r.reason)),
                    Err(r) => return edge_answer(&r, ask.explain(r.reason)),
                };
                st.last_req = req;
                // Known before the push: its answer can be routed at once.
                st.insert(req, idempotency.clone());
                let pushed = match command {
                    Command::Order((cmd, context)) => rs.session.command(cmd, context),
                    Command::Trigger((cmd, context)) => rs.session.trigger(cmd, context),
                    Command::Mode((hedge, context)) => rs.session.position_mode(hedge, context),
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
    if matches!(ask, Ask::Mode(_)) {
        let report = response.and_then(|i| records.get(i));
        return mode_answer(report.map(Arc::as_ref));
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

// ----- the routes -----

/// `POST /api/v1/orders`.
#[utoipa::path(
    post,
    path = "/api/v1/orders",
    tag = "Orders",
    operation_id = "placeOrder",
    summary = "Place a limit or market order",
    description = "Places an order through your account's REST session (opened by the first order request; see `GET /api/v1/session`) and answers once the venue has answered it, with every report of that input: an order that trades at once carries its fills and, when it is done, its `orderDone`. A limit order has a time in force: `gtc` (the default) rests, `ioc` cancels what does not fill at once, `fok` fills all or nothing. An `ioc` or `fok` that trades nothing at once (no crossing liquidity, or for `fok` not enough for all of it) is never accepted: 422 `rejected`, one `orderRejected` with `reason` `BookRefused` and `text` `InsufficientLiquidity`. An `ioc` that trades in part is 200 `accepted` with its fills and an `orderDone` with `cancelReason` `iocRemainder` (`status` `cancelled`); a `fok` never trades in part. This is the venue's rule, the same on every protocol. A market order has no price and no time in force: a nonzero `price` is 400 `InvalidPrice` naming `price`, a `tif` is 400 `Unsupported` naming `tif`. A limit order needs a `price` that is not 0, else 400 `InvalidPrice` naming `price`. Price band (ADR 0027): on the spot book, the futures and the perpetual a buy may not be priced above 5 % over the instrument's last mark, nor a sell below 5 % under it; on an option the distance is 5 % of the index, or 10 % of its mark if that is more; a `gtc` order (or a replace) beyond that is 422 `PriceBand`, and a market, `ioc` or `fok` order is clipped to the band: it trades what the band allows, the rest is cancelled (`orderDone` with `cancelReason` `priceBand`), or it is 422 `PriceBand` when nothing inside the band can trade. An order that reduces a position but is priced through the mark must be payable: its loss against the mark and its fee, with the losses of your resting orders, may not exceed your collateral (your equity when you sell an option you hold). A `gtc` order (or a replace) that does not fit is 422 `InsufficientCollateral`; a market, `ioc` or `fok` one is clipped to the worst price you can pay. Name the instrument by `instrument`, this run's id, or by `symbol`, which stays the same from run to run (ids are given in listing order at each run): a `symbol` the run does not list, or one that names another instrument than `instrument`, is 400 with `param` `symbol`. `postOnly` (a limit order that would trade at once is rejected `PostOnlyWouldCross` instead of trading) and `reduceOnly` (an order that would increase your position is rejected `ReduceOnlyWouldIncrease`; a resting one the position no longer covers is cancelled, `orderDone` reason `reduceOnly`) are optional, false when absent. The spot book holds balances and no position, so `reduceOnly` `true` on it is 400 `Unsupported` naming `reduceOnly`. In hedge mode (`PUT /api/v1/account/position-mode`) an order on a derivative names its leg in `positionSide`: a buy on `long` or a sell on `short` opens, the reverse closes and is never more than the leg holds less its other closing orders (422 `ReduceOnlyWouldIncrease`); without it, or with it in one way mode or on the spot book, the order is 422 `PositionSide`. `displayQty` makes an iceberg order (ADR 0031): the book shows that many lots at a time and hides the rest; each time what shows is filled the same quantity shows again, at the back of the queue of its price, and one incoming order can take several of these in one go, a `fill` for each. Only a `limit` `gtc` order takes it, at most `qty` and at least a hundredth of it, else 422 `InvalidDisplayQty` (400 naming `displayQty` for `\"0\"`). The hidden part is in no public market data, mark or depth; your own open orders tell it. The same `clOrdId` with the same body gets the first answer again (header `Idempotency-Replayed: true`); with another body, 409 `DuplicateClOrdId`. The edge's and the venue's reasons are the WebSocket's. `side`, `ordType` and `tif` are taken in any case (`IOC` is `ioc`). A 400 names the field it is about in `param`, with what it takes in `detail` (`reason` unchanged): `price` and the other tick and lot fields are digit strings of integers (ticks are price / tick), never decimals.",
    request_body = NewOrderBody,
    responses(
        (status = 200, description = "Accepted: `orderAccepted`, and any `fill` and `orderDone` of the same input.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`. Retry with the same `clOrdId`, or read the order.", body = OrderAnswer),
        (status = 400, description = "`outcome` `rejected`. Refused by the edge before the venue (one `edgeReject` in `reports`: `InvalidClOrdId`, `InvalidQuantity`, `InvalidPrice`, `Unsupported`), or a body that is not this JSON (`Unsupported`, no report: not JSON, an unknown or missing field, a value not of its type such as a decimal `price`, a `tif` on a market order, `reduceOnly` on the spot book), or a limit order with no `price` or `\"0\"` (`InvalidPrice`, no report). `param` names the field (`tif`, `price`, `side`, `reduceOnly`; `body` for a body that is not a JSON object) and `detail` says what it takes.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "tif", "detail": "gtc, ioc or fok", "reports": [{"type": "edgeReject", "refTemplate": "newOrder", "reqRef": "1", "clOrdId": "7", "orderId": "0", "reason": "Unsupported", "text": ""}]})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), cannot open an order session (`NotAuthorized`), or the account cannot trade (`NotExternal`, `UnknownAccount`); or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`DuplicateClOrdId` (the `clOrdId` was used with another body), `SessionLimit` (the account's sessions are all taken), `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "DuplicateClOrdId"})),
        (status = 413, description = "A body over 2 MB: `Unsupported`, with `param` `body`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "body", "detail": "at most 2 MB"})),
        (status = 422, description = "Rejected by the venue: `orderRejected` with its reason (`InsufficientCollateral`, `UnknownInstrument`, `NoOppositePrice`, `PostOnlyWouldCross`, `ReduceOnlyWouldIncrease`, `PositionSide` for a `positionSide` missing in hedge mode or given outside it, `PriceBand` for an order beyond the price band, `InvalidDisplayQty` for an iceberg order whose `displayQty` is not allowed, `BookRefused` with `text` `InsufficientLiquidity` for an `ioc` or `fok` that trades nothing, or with `text` `SelfTradePrevention` for an order that would first trade with a resting order of your own account, which keeps resting, ...).", body = OrderAnswer),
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
    match body::<NewOrderBody>(&bytes, NewOrderBody::FIELDS) {
        Ok(mut b) => {
            b.normalize();
            if let Err(bad) = b.market_without_tif() {
                return bad.answer();
            }
            if let Err(bad) = b.resolve(|symbol| s.instrument_of(caller.feed, symbol)) {
                return bad.answer();
            }
            if let Err(bad) = b.reduce_only_off_spot(|id| s.is_spot(caller.feed, id)) {
                return bad.answer();
            }
            if let Err(bad) = b.limit_with_price() {
                return bad.answer_as("InvalidPrice");
            }
            submit(s, caller, Ask::New(b)).await
        }
        Err(bad) => bad.answer(),
    }
}

/// `GET /api/v1/account/position-mode` (ADR 0028).
#[utoipa::path(
    get,
    path = "/api/v1/account/position-mode",
    tag = "Account",
    operation_id = "getPositionMode",
    summary = "The account's position mode",
    description = "`oneWay` (the default): one net position per instrument, and no order names a `positionSide`. `hedge`: in each derivative the account holds a long and a short leg at once, each order names its own, and `GET /api/v1/positions` has a row per open leg. The same as `positionMode` in `GET /api/v1/account`. The mode stays from run to run.",
    responses(
        (status = 200, description = "The mode.", body = PositionModeBody, example = json!({"mode": "oneWay"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 503, description = "The server could not ask the venue in time, or the run is over: `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "IngressFull:hub"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_position_mode(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    let account = match role(&s, &headers) {
        Ok(Role::Account { account, .. }) => account,
        Ok(Role::Operator { .. }) => {
            return error(StatusCode::FORBIDDEN, S1::NotExternal.name());
        }
        Err(e) => return *e,
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if s.hub
        .request(HubRequest::AccountView { account, reply: tx })
        .is_err()
    {
        return error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal());
    }
    match ask(rx, s.cfg.hub_answer_timeout).await {
        Some(Some(snap)) => axum::Json(PositionModeBody {
            mode: crate::render::position_mode(snap.hedged).to_owned(),
        })
        .into_response(),
        Some(None) => error(StatusCode::FORBIDDEN, S1::NotExternal.name()),
        None => error(StatusCode::SERVICE_UNAVAILABLE, &s.hub_refusal()),
    }
}

/// `PUT /api/v1/account/position-mode` (ADR 0028).
#[utoipa::path(
    put,
    path = "/api/v1/account/position-mode",
    tag = "Account",
    operation_id = "setPositionMode",
    summary = "Set the account's position mode",
    description = "Changes how the account holds derivatives: `oneWay` or `hedge` (any case). Only an account with no derivative position, no live order and no open trigger on a derivative can change it, whatever session they are of; the spot balance, orders and triggers do not matter. Setting the mode it already has is a 200. Goes through your account's REST session as an order does and counts against the same rate limit; every WebSocket order connection of the account hears `positionModeChanged`. The mode stays from run to run. In hedge mode an order on a derivative names its leg: `positionSide` here and on the WebSocket, `PositionEffect (77)` in FIX, `execInst` in SBE; one that names none is rejected.",
    request_body(content = PositionModeBody, example = json!({"mode": "hedge"})),
    responses(
        (status = 200, description = "The account is in this mode.", body = PositionModeBody, example = json!({"mode": "hedge"})),
        (status = 202, description = "No answer within the wait: `Pending`. Read the mode.", body = ErrorBody, example = json!({"reason": "Pending"})),
        (status = 400, description = "Not this JSON, or a `mode` that is not `oneWay` or `hedge`: `Unsupported`, with `param` and `detail`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "mode", "detail": "oneWay or hedge"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), cannot open an order session (`NotAuthorized`), or the account cannot trade; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "The account cannot change its mode now: `OpenPosition` (a derivative position is open), `LiveOrder` (an order on a derivative is live), `OpenTrigger` (a trigger on a derivative is open); the mode stays as it was. Or the session: `SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "OpenPosition"})),
        (status = 413, description = "A body over 2 MB: `Unsupported`, with `param` `body`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "body", "detail": "at most 2 MB"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_set_position_mode(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    bytes: axum::body::Bytes,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match PositionModeBody::parse(&bytes) {
        Ok(b) => submit(s, caller, Ask::Mode(b)).await,
        Err(bad) => bad.error(),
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
        (status = 400, description = "`outcome` `rejected`, `reason` `Unsupported`: a `side` that is not `buy` or `sell` in any case (an `edgeReject` in `reports`), a query key or value that is not one of this route's, or a key given more than once (no report; nothing is cancelled). `param` names the parameter and `detail` says what it takes.", body = MassCancelAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "triggers", "detail": "true or false", "reports": []})),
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
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    let caller = match caller(&s, &headers, true) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match MassCancelAsk::of(&q) {
        Ok(m) => submit(s, caller, Ask::MassCancel(m)).await,
        Err(bad) => bad.mass_answer(),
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
                position_side: o.leg.map(|l| crate::render::position_side(l).to_owned()),
                display_qty: o.display.map(|d| Digits(d.0)),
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
        (status = 400, description = "The id is not a `u64`: `Unsupported`, with `param` `orderId` and `detail`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "orderId", "detail": "the venue's order id, a decimal integer 0 to 18446744073709551615"})),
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
    Path(raw): Path<String>,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match path_id(&raw, "orderId", ORDER_ID) {
        Ok(order) => order_view(&s, &caller, OrderId(order), S1::UnknownOrder).await,
        Err(bad) => bad.error(),
    }
}

/// `PUT /api/v1/orders/{orderId}`.
#[utoipa::path(
    put,
    path = "/api/v1/orders/{orderId}",
    tag = "Orders",
    operation_id = "replaceOrder",
    summary = "Replace an order's price and quantity",
    description = "Changes an open order of your REST session: its new limit price and open quantity (cancel and replace; it may trade at once). An order of another session of the account is `NotOwner`.",
    params(OrderIdPath),
    request_body = ReplaceBody,
    responses(
        (status = 200, description = "Replaced: `orderReplaced`, and any `fill` and `orderDone` of the same input.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`outcome` `rejected`: refused by the edge (an `edgeReject` in `reports`), or `Unsupported` with no report for a body that is not this JSON or an id that is not a `u64`. `param` names the field or path id (`price`, `qty`, `orderId`) and `detail` says what it takes.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "price", "detail": "ticks, a digit string: an integer number of ticks (price / tick), not a decimal price", "reports": []})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "SessionLimit"})),
        (status = 413, description = "A body over 2 MB: `Unsupported`, with `param` `body`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "body", "detail": "at most 2 MB"})),
        (status = 422, description = "Rejected by the venue: `replaceRejected` with its reason (`UnknownOrder`, `NotOwner`, `PostOnlyWouldCross` for a post only order moved to a crossing price, `ReduceOnlyWouldIncrease` for a reduce only order grown past the position, `PriceBand` for a new price beyond the price band, ...); the order stays as it was. With `BookRefused` the order is gone instead: the new price met an order of your own account first (self-trade prevention), `status` is `cancelled` and an `orderDone` with `cancelReason` `replaceRejected` follows.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_replace_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    bytes: axum::body::Bytes,
) -> Response {
    let by = path_id(&raw, "orderId", ORDER_ID).map(By::OrderId);
    replace(s, &headers, by, &bytes).await
}

/// A replace after the route's checks: the path id, then the body.
async fn replace(
    s: Arc<Shared>,
    headers: &HeaderMap,
    by: Result<By, Bad>,
    bytes: &[u8],
) -> Response {
    let caller = match caller(&s, headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let ask = by.and_then(|by| {
        body::<ReplaceBody>(bytes, ReplaceBody::FIELDS).map(|b| Ask::Replace(by, b))
    });
    match ask {
        Ok(ask) => submit(s, caller, ask).await,
        Err(bad) => bad.answer(),
    }
}

/// A cancel after the route's checks and its path id's.
async fn cancel(s: Arc<Shared>, headers: &HeaderMap, ask: Result<Ask, Bad>) -> Response {
    let caller = match caller(&s, headers, true) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    match ask {
        Ok(ask) => submit(s, caller, ask).await,
        Err(bad) => bad.answer(),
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
        (status = 400, description = "The id is not a `u64`: `outcome` `rejected`, `reason` `Unsupported`, with `param` `orderId` and `detail`, no report.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "orderId", "detail": "the venue's order id, a decimal integer 0 to 18446744073709551615", "reports": []})),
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
    Path(raw): Path<String>,
) -> Response {
    let ask = path_id(&raw, "orderId", ORDER_ID).map(|o| Ask::Cancel(By::OrderId(o)));
    cancel(s, &headers, ask).await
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
        (status = 400, description = "The id is not a `u64`: `Unsupported`, with `param` `clOrdId` and `detail`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "clOrdId", "detail": "your client id, a decimal integer 0 to 18446744073709551615"})),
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
    Path(raw): Path<String>,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let cl = match path_id(&raw, "clOrdId", CLIENT_ID) {
        Ok(cl) => cl,
        Err(bad) => return bad.error(),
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
        (status = 400, description = "`outcome` `rejected`: `UnknownOrderRef` and the other edge refusals (an `edgeReject` in `reports`), or `Unsupported` with no report for a body that is not this JSON or an id that is not a `u64`. `param` names the field or path id (`clOrdId`, `price`, `qty`) and `detail` says what it takes.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "UnknownOrderRef", "param": "clOrdId", "detail": "the clOrdId of an open order your REST session placed", "reports": [{"type": "edgeReject", "refTemplate": "replaceOrder", "reqRef": "3", "clOrdId": "7", "orderId": "0", "reason": "UnknownOrderRef", "text": ""}]})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "SessionLimit"})),
        (status = 413, description = "A body over 2 MB: `Unsupported`, with `param` `body`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "body", "detail": "at most 2 MB"})),
        (status = 422, description = "Rejected by the venue: `replaceRejected` (`PostOnlyWouldCross`, `ReduceOnlyWouldIncrease`, ...); the order stays as it was. With `BookRefused` the order is gone instead: the new price met an order of your own account first (self-trade prevention), `status` is `cancelled` and an `orderDone` with `cancelReason` `replaceRejected` follows.", body = OrderAnswer),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "`IngressFull`, `IngressFull:hub`.", body = ErrorBody, example = json!({"reason": "IngressFull"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_replace_client_order(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    bytes: axum::body::Bytes,
) -> Response {
    let by = path_id(&raw, "clOrdId", CLIENT_ID).map(By::ClOrdId);
    replace(s, &headers, by, &bytes).await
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
        (status = 400, description = "`outcome` `rejected`: `UnknownOrderRef` (an `edgeReject` in `reports`), or `Unsupported` with no report for an id that is not a `u64`; `param` `clOrdId` and `detail` say which and why.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "clOrdId", "detail": "your client id, a decimal integer 0 to 18446744073709551615", "reports": []})),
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
    Path(raw): Path<String>,
) -> Response {
    let ask = path_id(&raw, "clOrdId", CLIENT_ID).map(|cl| Ask::Cancel(By::ClOrdId(cl)));
    cancel(s, &headers, ask).await
}

/// `POST /api/v1/triggers`.
#[utoipa::path(
    post,
    path = "/api/v1/triggers",
    tag = "Orders",
    operation_id = "placeTrigger",
    summary = "Place a stop, stop limit or take profit order",
    description = "A trigger rests at the venue and fires its child order when `source` (`last`, `mark` or `index`) reaches `level` from the `op` side: a stop is a market child, a stop limit a limit child, a take profit a market or limit child on the profit side. `reduceOnly` clips the child to the position when it fires; triggers of one `oco` group cancel each other when one fires. The child's `clOrdId` is the trigger's. Idempotent by `clOrdId` as `POST /api/v1/orders`. The open ones are `GET /api/v1/triggers`. `side`, `source`, `op`, `ordType` and `tif` are taken in any case. A 400 names the field it is about in `param`, with what it takes in `detail`.",
    request_body = PlaceTriggerBody,
    responses(
        (status = 200, description = "Accepted: `triggerAccepted` with its row.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`outcome` `rejected`. Refused by the edge (one `edgeReject` in `reports`: `InvalidClOrdId`, `InvalidQuantity`, `InvalidPrice`, `Unsupported`), or a body that is not this JSON (`Unsupported`, no report). `param` names the field (`op`, `level`, `tif`; `body` for a body that is not a JSON object) and `detail` says what it takes.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "Unsupported", "param": "op", "detail": "atOrAbove or atOrBelow", "reports": [{"type": "edgeReject", "refTemplate": "placeTrigger", "reqRef": "2", "clOrdId": "8", "orderId": "0", "reason": "Unsupported", "text": ""}]})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not an account's (`NotExternal`), or cannot open an order session (`NotAuthorized`); or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 409, description = "`DuplicateClOrdId`, `SessionLimit`, `SessionNotOpen`, `RunEnded`.", body = ErrorBody, example = json!({"reason": "DuplicateClOrdId"})),
        (status = 413, description = "A body over 2 MB: `Unsupported`, with `param` `body`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "body", "detail": "at most 2 MB"})),
        (status = 422, description = "Rejected by the venue: `triggerRejected`; its `reason` is PascalCase (`UnknownInstrument`, `Invalid`, `DuplicateClOrdId`, `QuantityOutOfRange`, ...) in the answer and in the report in `reports`, as every REST reject reason is; the WebSocket's `triggerRejected` keeps its camelCase name.", body = OrderAnswer),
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
    match body::<PlaceTriggerBody>(&bytes, PlaceTriggerBody::FIELDS) {
        Ok(mut b) => {
            b.normalize();
            submit(s, caller, Ask::Trigger(b)).await
        }
        Err(bad) => bad.answer(),
    }
}

/// `DELETE /api/v1/triggers/{clOrdId}`.
#[utoipa::path(
    delete,
    path = "/api/v1/triggers/{clOrdId}",
    tag = "Orders",
    operation_id = "cancelTrigger",
    summary = "Cancel a trigger of your REST session",
    description = "Cancels an open trigger of your REST session by its `clOrdId`. A trigger of another session of the account is `NotOwner`, one that is not open `UnknownTrigger`, in the answer's `reason` and in the `triggerRejected` report in `reports` (every REST reject reason is PascalCase; the WebSocket's `triggerRejected` keeps its camelCase name).",
    params(ClOrdIdPath),
    responses(
        (status = 200, description = "Cancelled: `triggerCancelled` with `reason` `requested`.", body = OrderAnswer),
        (status = 202, description = "No answer within the wait: `outcome` `pending`.", body = OrderAnswer),
        (status = 400, description = "`outcome` `rejected`: `InvalidClOrdId` for 0 (an `edgeReject` in `reports`), or `Unsupported` with no report for an id that is not a `u64`; `param` `clOrdId` and `detail` say which and why.", body = OrderAnswer, example = json!({"outcome": "rejected", "reason": "InvalidClOrdId", "param": "clOrdId", "detail": "your client id of the trigger, not 0", "reports": [{"type": "edgeReject", "refTemplate": "cancelTrigger", "reqRef": "4", "clOrdId": "0", "orderId": "0", "reason": "InvalidClOrdId", "text": ""}]})),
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
    Path(raw): Path<String>,
) -> Response {
    let ask = path_id(&raw, "clOrdId", CLIENT_ID).map(Ask::CancelTrigger);
    cancel(s, &headers, ask).await
}

/// Whether `r` is a UUID in its hyphenated form, hex digits in groups of
/// 8, 4, 4, 4 and 12, as run ids are.
fn is_run_id(r: &str) -> bool {
    r.len() == RUN_ID_LEN
        && r.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// A parsed `GET /api/v1/fills` query.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FillsSelection {
    from: u64,
    limit: usize,
    adl: bool,
    run_id: Option<String>,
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
    // A run id is a UUID (QA 50): anything else is a malformed id, 400,
    // not a run the store does not know (404 `UnknownRun`). Hex digits in
    // either case; the store's ids are lower case.
    let run_id = match q.get("runId") {
        None => None,
        Some(r) if is_run_id(r) => Some(r.to_ascii_lowercase()),
        Some(_) => return Err(BadParam::new("runId", RUN_ID)),
    };
    Ok(FillsSelection {
        from,
        limit,
        adl,
        run_id,
    })
}

/// A parsed `GET /api/v1/runs` query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RunsSelection {
    before: Option<u64>,
    limit: usize,
}

fn runs_query(q: &BTreeMap<String, String>) -> Result<RunsSelection, BadParam> {
    let before = match q.get("before").map(|v| v.parse::<u64>()) {
        None => None,
        Some(Ok(n)) => Some(n),
        Some(Err(_)) => return Err(BadParam::new("before", "a `next` of the previous page")),
    };
    let limit = match q.get("limit").map(|v| v.parse::<usize>()) {
        None => RUNS_PER_PAGE,
        Some(Ok(n)) if (1..=RUNS_PER_PAGE).contains(&n) => n,
        Some(_) => return Err(BadParam::new("limit", "1 to 100")),
    };
    Ok(RunsSelection { before, limit })
}

/// The history store, when it opened: its routes answer 503
/// `Unsupported:history` otherwise.
fn history(s: &Shared) -> Option<&crate::config::HistoryConfig> {
    s.cfg.history.as_ref().filter(|h| h.sender.opened())
}

/// The fills of an earlier run, from the history store.
async fn past_fills(s: &Shared, account: AccountId, sel: FillsSelection) -> Response {
    let Some(h) = history(s) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    let reader = Arc::clone(&h.reader);
    let run_id = sel.run_id.clone().unwrap_or_default();
    let run = run_id.clone();
    let got = tokio::task::spawn_blocking(move || {
        if !reader.knows_run(account.0, &run)? {
            return Ok(None);
        }
        reader
            .fills(account.0, &run, sel.from, sel.limit, sel.adl)
            .map(Some)
    })
    .await;
    let page = match got {
        Ok(Ok(Some(page))) => page,
        Ok(Ok(None)) => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({
                    "reason": "UnknownRun",
                    "param": "runId",
                    "detail": "no run with this id in the history store (GET /api/v1/runs lists them)",
                })),
            )
                .into_response();
        }
        _ => return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history"),
    };
    let fills = page
        .rows
        .iter()
        .filter_map(|r| serde_json::from_str::<Value>(&r.report).ok())
        .collect();
    axum::Json(FillsAnswer {
        fills,
        through: Digits(page.through),
        latest: Digits(page.latest),
        oldest: page.oldest.map(Digits),
        run_id: Some(run_id),
    })
    .into_response()
}

/// `GET /api/v1/fills`.
#[utoipa::path(
    get,
    path = "/api/v1/fills",
    tag = "Orders",
    operation_id = "listFills",
    summary = "The account's fills",
    description = "The fills of every session of the token's account, oldest first, from the account's report store (the last 100,000 reports of the run), as the WebSocket `fill` reports. With `runId` (an earlier run of `GET /api/v1/runs`) the page is of that run's fills, from the history store, with the same fields, paging and `acctSeq`s as that run served them; `latest` is then the account's last store position of that run as the run served it (its last report's `acctSeq`, a fill's or not, so a `through` saved during the run pages on unchanged; for an `interrupted` run, the last stored fill's), and `oldest` says where retention (the newest 100,000 fills per account by default) cut it. A fill of a liquidation order, which the venue sends for the account, has `session` 0. With `adl=true` the page also lists the positions closed by auto-deleveraging, as the WebSocket `adlClose` reports (`type` tells them apart): they are not fills of an order. Page with `from` = the previous answer's `through + 1` until `through` reaches `latest`. Units, as on the WebSocket: a fill's `price` is in ticks of the instrument (times `tick` is USDC per unit of the underlying; not the decimal `entryPrice` or `mark` of `GET /api/v1/positions`), `qty`, `cumQty` and `leaves` in lots, `cumCash` and `fee` in cash quanta (`10^-cashDecimals` USDC, `GET /api/v1/run`; a rebate negative); an `adlClose`'s `lots` and `position` in lots and `cash` in cash quanta; `seq`, `acctSeq` and `t` (ns) are digit strings. Unknown query parameters are ignored.",
    params(FillsQuery),
    responses(
        (status = 200, description = "A page of fills.", body = FillsAnswer),
        (status = 400, description = "`from` or `limit` is not in range, `adl` is not `true` or `false`, or `runId` is not a run id (a UUID, as `GET /api/v1/runs` lists it), or one of them is given more than once: `Unsupported`, with `param` the parameter and `detail` what it takes.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "limit", "detail": "1 to 1000"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account, or the account has no report store: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`; or `runId` is a well formed run id the history store does not know: `UnknownRun`, with `param` `runId`.", body = ErrorBody, example = json!({"reason": "UnknownRun", "param": "runId", "detail": "no run with this id in the history store (GET /api/v1/runs lists them)"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "With `runId` of an earlier run: the server keeps no history store, or it could not be read: `Unsupported:history`.", body = ErrorBody, example = json!({"reason": "Unsupported:history"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_fills(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Params(q): Params,
) -> Response {
    let caller = match caller(&s, &headers, false) {
        Ok(c) => c,
        Err(e) => return *e,
    };
    let sel = match fills_query(&q) {
        Ok(sel) => sel,
        Err(bad) => return bad.response(),
    };
    if sel.run_id.as_ref().is_some_and(|r| *r != s.run.run_id) {
        return past_fills(&s, caller.account, sel).await;
    }
    let FillsSelection {
        from, limit, adl, ..
    } = sel;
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
        run_id: None,
    })
    .into_response()
}

/// `GET /api/v1/runs`.
#[utoipa::path(
    get,
    path = "/api/v1/runs",
    tag = "Orders",
    operation_id = "listRuns",
    summary = "The runs whose fills the server keeps",
    description = "The runs of the history store, newest first, the current one included (`running`): the `runId`s `GET /api/v1/fills?runId=` reads. Accounts carry their balance and positions from run to run (`previousRun` of `GET /api/v1/account`); each run's fills, funding and settlements are kept per account in the history store, the newest 100,000 of each by default. Page with `before` = the previous answer's `next` until `next` is `null`. Times: `startWall` and `endWall` Unix ns, `startT` and `endT` simulated ns, digit strings. Unknown query parameters are ignored.",
    params(RunsQuery),
    responses(
        (status = 200, description = "A page of runs.", body = RunsAnswer),
        (status = 400, description = "`before` or `limit` is not valid or is given more than once: `Unsupported`, with `param` and `detail`.", body = ErrorBody, example = json!({"reason": "Unsupported", "param": "limit", "detail": "1 to 100"})),
        (status = 401, description = "Missing, malformed, expired or revoked token: `NotAuthorized`.", body = ErrorBody, example = json!({"reason": "NotAuthorized"})),
        (status = 403, description = "The token is not bound to a trading account: `NotExternal`; or the key lacks the `trade` scope (an `account` only key): `MissingScope`.", body = ErrorBody, example = json!({"reason": "NotExternal"})),
        (status = 404, description = "REST order entry is off on this server: `Unsupported`.", body = ErrorBody, example = json!({"reason": "Unsupported"})),
        (status = 429, description = "Past the REST order routes' rate limit: `RateLimited`.", body = ErrorBody, example = json!({"reason": "RateLimited"})),
        (status = 503, description = "The server keeps no history store, or it could not be read: `Unsupported:history`.", body = ErrorBody, example = json!({"reason": "Unsupported:history"})),
    ),
    security(("bearer" = [])),
)]
pub(super) async fn rest_runs(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Params(q): Params,
) -> Response {
    if let Err(e) = caller(&s, &headers, false) {
        return *e;
    }
    let sel = match runs_query(&q) {
        Ok(sel) => sel,
        Err(bad) => return bad.response(),
    };
    let Some(h) = history(&s) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    let reader = Arc::clone(&h.reader);
    let got = tokio::task::spawn_blocking(move || reader.runs(sel.before, sel.limit)).await;
    let Ok(Ok((runs, more))) = got else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "Unsupported:history");
    };
    let next = more.then(|| runs.last().map(|r| Digits(r.n))).flatten();
    axum::Json(RunsAnswer {
        runs: runs
            .into_iter()
            .map(|r| RunRow {
                run_id: r.run_id,
                status: r.status,
                start_wall: Digits(r.start_wall),
                end_wall: r.end_wall.map(Digits),
                start_t: Digits(r.start_t),
                end_t: r.end_t.map(Digits),
            })
            .collect(),
        next,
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
                adl: false,
                run_id: None,
            })
        );
        assert_eq!(
            q(&[("from", "5"), ("limit", "2"), ("adl", "true")]),
            Ok(FillsSelection {
                from: 5,
                limit: 2,
                adl: true,
                run_id: None,
            })
        );
        let run = "6f1c2d3e-4b5a-4c6d-8e7f-0a1b2c3d4e5f";
        assert_eq!(
            q(&[("runId", run)]).map(|s| s.run_id),
            Ok(Some(run.to_owned()))
        );
        // Upper case hex is the same run, read in the store's lower case.
        assert_eq!(
            q(&[("runId", &run.to_ascii_uppercase())]).map(|s| s.run_id),
            Ok(Some(run.to_owned()))
        );
        for (bad, param) in [
            (("from", "x"), "from"),
            (("limit", "0"), "limit"),
            (("limit", "1001"), "limit"),
            (("adl", "yes"), "adl"),
            (("runId", ""), "runId"),
            (("runId", "a b"), "runId"),
            // QA 50: not a UUID is a malformed id, not an unknown run.
            (("runId", "nope"), "runId"),
            (("runId", "r-2026"), "runId"),
            (("runId", "6f1c2d3e4b5a4c6d8e7f0a1b2c3d4e5f"), "runId"),
            (("runId", "{6f1c2d3e-4b5a-4c6d-8e7f-0a1b2c3d4e5f}"), "runId"),
            (("runId", "6f1c2d3e-4b5a-4c6d-8e7f-0a1b2c3d4e5g"), "runId"),
            (("runId", "6f1c2d3e-4b5a4-c6d-8e7f-0a1b2c3d4e5f"), "runId"),
        ] {
            assert_eq!(q(&[bad]).map_err(|b| b.param), Err(param), "{bad:?}");
        }
        assert_eq!(
            q(&[("limit", "0")]),
            Err(BadParam::new("limit", "1 to 1000"))
        );
        assert_eq!(q(&[("runId", "nope")]), Err(BadParam::new("runId", RUN_ID)));
    }

    /// `GET /api/v1/runs`: `before` and `limit` are checked and named.
    #[test]
    fn a_bad_runs_parameter_is_named() {
        let q = |pairs: &[(&str, &str)]| {
            runs_query(
                &pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
            )
        };
        assert_eq!(
            q(&[]),
            Ok(RunsSelection {
                before: None,
                limit: RUNS_PER_PAGE
            })
        );
        assert_eq!(
            q(&[("before", "7"), ("limit", "3")]),
            Ok(RunsSelection {
                before: Some(7),
                limit: 3
            })
        );
        for (bad, param) in [
            (("before", "x"), "before"),
            (("limit", "0"), "limit"),
            (("limit", "101"), "limit"),
        ] {
            assert_eq!(q(&[bad]).map_err(|b| b.param), Err(param), "{bad:?}");
        }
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
                position_side: None,
                display_qty: None,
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
        // QA P18: a fill that ends another order of the account, and a
        // trigger, in the same input: the answer is on the order sent.
        let sent = json!({"type":"orderAccepted","orderId":"41","clOrdId":"8","status":"new","cumQty":"0","leaves":"2","reqRef":"2"});
        let done = json!({"type":"orderDone","orderId":"41","clOrdId":"8","status":"filled","cumQty":"2","leaves":"0"});
        let other = json!({"type":"orderDone","orderId":"40","clOrdId":"7","status":"cancelled","cumQty":"0","leaves":"0","cancelReason":"reduceOnly"});
        let stop =
            json!({"type":"triggerCancelled","triggerId":"3","clOrdId":"6","reason":"reduceOnly"});
        let frames = vec![frame(sent), frame(done), frame(other), frame(stop)];
        let (_, a) = order_answer(frames, Some(0), true);
        assert_eq!(
            (a.order_id, a.cl_ord_id, a.trigger_id),
            (Some(Digits(41)), Some(Digits(8)), None)
        );
        assert_eq!(
            (a.status.as_deref(), a.cum_qty, a.leaves),
            (Some("filled"), Some(Digits(2)), Some(Digits(0)))
        );
        assert_eq!(a.reports.len(), 4);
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
        // The answer's reason PascalCase (QA 92), and the report's too
        // (QA N28): every REST reject reason is PascalCase.
        assert_eq!(
            (a.reason.as_deref(), a.cl_ord_id),
            (Some("DuplicateClOrdId"), Some(Digits(9)))
        );
        assert_eq!(a.reports[0]["reason"], "DuplicateClOrdId");
        // A cancel reason stays lower camel, as `cancelReason` is.
        let cancelled =
            json!({"type":"triggerCancelled","clOrdId":"9","reason":"requested","reqRef":"4"});
        let (_, a) = order_answer(vec![frame(cancelled)], Some(0), true);
        assert_eq!(a.reports[0]["reason"], "requested");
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
        let res = edge_answer(&r, None);
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    /// The edge's refusal of a REST body, with the field it names.
    fn refused(body: &str) -> (&'static str, Option<Bad>) {
        let mut b: NewOrderBody = serde_json::from_str(body).expect("body");
        b.normalize();
        let ask = Ask::New(b);
        let book = OrderBookOfSession::default();
        let r = orders::command(&ask.client(1), SessionId(1), AccountId(1), &book)
            .expect_err("refused");
        (r.reason, ask.explain(r.reason))
    }

    /// QA 39 N15: a 400 of an order route names its field; `reason` is
    /// the edge's, unchanged.
    #[test]
    fn an_edge_refusal_names_its_field() {
        let base = json!({
            "clOrdId": "7", "instrument": 3, "side": "buy", "qty": "2",
            "ordType": "limit", "price": "101"
        });
        for (patch, reason, param) in [
            (json!({"tif": "XYZ"}), "Unsupported", "tif"),
            (json!({"side": "up"}), "Unsupported", "side"),
            (json!({"ordType": "stop"}), "Unsupported", "ordType"),
            (json!({"qty": "0"}), "InvalidQuantity", "qty"),
            (json!({"clOrdId": "0"}), "InvalidClOrdId", "clOrdId"),
        ] {
            let mut v = base.clone();
            for (k, x) in patch.as_object().expect("object") {
                v[k] = x.clone();
            }
            let (r, bad) = refused(&v.to_string());
            assert_eq!(
                (r, bad.map(|b| b.param)),
                (reason, Some(param.to_owned())),
                "{patch}"
            );
        }
        let (r, bad) = refused(
            r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"market","price":"5"}"#,
        );
        assert_eq!(
            (r, bad.map(|b| b.param)),
            ("InvalidPrice", Some("price".to_owned()))
        );
        let res = edge_answer(
            &EdgeRefusal {
                ref_template: "newOrder",
                req_id: 1,
                cl_ord_id: 7,
                order_id: 0,
                reason: "Unsupported",
            },
            Some(Bad::new("tif", TIF)),
        );
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    /// Names are taken in any case, as the GET routes take `kind`.
    #[test]
    fn names_are_taken_in_any_case() {
        let mut b: NewOrderBody = serde_json::from_str(
            r#"{"clOrdId":"7","instrument":3,"side":"BUY","qty":"2","ordType":"Limit","price":"101","tif":"IOC"}"#,
        )
        .expect("body");
        b.normalize();
        assert_eq!(
            (b.side.as_str(), b.ord_type.as_str(), b.tif.as_deref()),
            ("buy", "limit", Some("ioc"))
        );
        let mut t: PlaceTriggerBody = serde_json::from_str(
            r#"{"clOrdId":"7","instrument":3,"side":"Sell","qty":"1","source":"MARK","op":"atorbelow","level":"5","ordType":"MARKET"}"#,
        )
        .expect("body");
        t.normalize();
        assert_eq!(
            (
                t.side.as_str(),
                t.source.as_str(),
                t.op.as_str(),
                t.ord_type.as_str()
            ),
            ("sell", "mark", "atOrBelow", "market")
        );
        let ask = Ask::Trigger(t);
        assert!(orders::trigger(&ask.client(1), SessionId(1), AccountId(1)).is_ok());
        let q = [("side".to_owned(), "SELL".to_owned())];
        assert_eq!(
            MassCancelAsk::of(&q).map(|m| m.side),
            Ok(Some("sell".to_owned()))
        );
    }

    /// A body that does not deserialize names its first bad field.
    #[test]
    fn a_body_that_is_not_the_json_names_its_field() {
        let new = |b: &str| {
            body::<NewOrderBody>(b.as_bytes(), NewOrderBody::FIELDS)
                .map(|_| ())
                .map_err(|bad| bad.param)
        };
        for (b, param) in [
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","price":"100000.5"}"#,
                "price",
            ),
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","price":100000}"#,
                "price",
            ),
            (
                r#"{"clOrdId":"7","instrument":"3","side":"buy","qty":"2","ordType":"limit"}"#,
                "instrument",
            ),
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","ordType":"limit"}"#,
                "qty",
            ),
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","expiry":"1"}"#,
                "expiry",
            ),
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","postOnly":"yes"}"#,
                "postOnly",
            ),
            (
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","tif":5}"#,
                "tif",
            ),
            ("not json", "body"),
            ("[1]", "body"),
            (
                r#"{"clOrdId":"7","clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit"}"#,
                "body",
            ),
        ] {
            assert_eq!(new(b), Err(param.to_owned()), "{b}");
        }
        assert_eq!(
            new(
                r#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"2","ordType":"limit","price":null}"#
            ),
            Ok(())
        );
        let missing = body::<NewOrderBody>(br#"{"clOrdId":"7"}"#, NewOrderBody::FIELDS)
            .map(|_| ())
            .expect_err("missing");
        assert_eq!(missing.param, "side");
        assert!(missing.detail.starts_with("required: "), "{missing:?}");
        // The instrument by id or by symbol (ADR 0026): one is required,
        // and both must name the same instrument.
        let order =
            |text: &str| body::<NewOrderBody>(text.as_bytes(), NewOrderBody::FIELDS).expect("body");
        let listing = |symbol: &str| (symbol == "XYZ-PERP").then_some(6);
        let mut none = order(r#"{"clOrdId":"7","side":"buy","qty":"1","ordType":"market"}"#);
        let bad = none.resolve(listing).expect_err("no instrument");
        assert_eq!(bad.param, "instrument");
        assert!(bad.detail.starts_with("required: "), "{bad:?}");
        let mut by_symbol = order(
            r#"{"clOrdId":"7","symbol":"XYZ-PERP","side":"buy","qty":"1","ordType":"market"}"#,
        );
        assert!(by_symbol.resolve(listing).is_ok());
        assert_eq!(by_symbol.instrument, Some(6));
        assert!(matches!(
            by_symbol.client(1),
            OrderClient::NewOrder { instrument: 6, .. }
        ));
        let mut both = order(
            r#"{"clOrdId":"7","instrument":6,"symbol":"XYZ-PERP","side":"buy","qty":"1","ordType":"market"}"#,
        );
        assert!(both.resolve(listing).is_ok());
        for text in [
            r#"{"clOrdId":"7","instrument":5,"symbol":"XYZ-PERP","side":"buy","qty":"1","ordType":"market"}"#,
            r#"{"clOrdId":"7","symbol":"XYZ-19991231","side":"buy","qty":"1","ordType":"market"}"#,
        ] {
            assert_eq!(
                order(text).resolve(listing).map_err(|b| b.param),
                Err("symbol".to_owned()),
                "{text}"
            );
        }
        let replace = body::<ReplaceBody>(br#"{"price":"1.5","qty":"1"}"#, ReplaceBody::FIELDS)
            .map(|_| ())
            .map_err(|b| b.param);
        assert_eq!(replace, Err("price".to_owned()));
        let trigger = body::<PlaceTriggerBody>(
            br#"{"clOrdId":"7","instrument":3,"side":"buy","qty":"1","source":"last","op":"atOrAbove","level":"1.5","ordType":"market"}"#,
            PlaceTriggerBody::FIELDS,
        )
        .map(|_| ())
        .map_err(|b| b.param);
        assert_eq!(trigger, Err("level".to_owned()));
    }

    /// Mass cancel query parameters and path ids are named too.
    #[test]
    fn a_bad_query_or_path_id_is_named() {
        let q = |k: &str, v: &str| {
            MassCancelAsk::of(&[(k.to_owned(), v.to_owned())])
                .map(|_| ())
                .map_err(|b| b.param)
        };
        // QA P20: a repeated filter is refused, the same value too.
        for (k, a, b) in [
            ("instrument", "6", "1"),
            ("side", "sell", "buy"),
            ("side", "buy", "buy"),
            ("triggers", "true", "false"),
        ] {
            let pairs = [(k.to_owned(), a.to_owned()), (k.to_owned(), b.to_owned())];
            assert_eq!(
                MassCancelAsk::of(&pairs).map(|_| ()),
                Err(Bad::new(k, "given more than once"))
            );
        }
        assert_eq!(q("instrument", "x"), Err("instrument".to_owned()));
        assert_eq!(q("triggers", "yes"), Err("triggers".to_owned()));
        assert_eq!(q("expiry", "1"), Err("expiry".to_owned()));
        assert_eq!(q("triggers", "true"), Ok(()));
        assert_eq!(path_id("42", "orderId", ORDER_ID), Ok(42));
        for raw in ["x", "-1", "1.5", "18446744073709551616", ""] {
            assert_eq!(
                path_id(raw, "clOrdId", CLIENT_ID).map_err(|b| b.param),
                Err("clOrdId".to_owned()),
                "{raw}"
            );
        }
    }

    /// QA N24: a market order with a `tif` is refused naming it, as one
    /// with a `price` is, never ignored; without one it passes, and a
    /// limit order keeps its `tif`.
    #[test]
    fn a_market_order_takes_no_tif() {
        let body = |v: Value| {
            let mut b: NewOrderBody = serde_json::from_value(v).expect("body");
            b.normalize();
            b
        };
        let market = json!({
            "clOrdId": "7", "instrument": 3, "side": "buy", "qty": "2", "ordType": "MARKET"
        });
        for tif in ["gtc", "ioc", "fok", "IOC", "day", ""] {
            let mut v = market.clone();
            v["tif"] = json!(tif);
            let bad = body(v).market_without_tif().expect_err("refused");
            assert_eq!(
                (bad.param.as_str(), bad.detail.as_str()),
                ("tif", MARKET_TIF),
                "{tif}"
            );
        }
        assert!(body(market).market_without_tif().is_ok());
        let limit = json!({
            "clOrdId": "7", "instrument": 3, "side": "buy", "qty": "2",
            "ordType": "limit", "price": "5", "tif": "ioc"
        });
        assert!(body(limit).market_without_tif().is_ok());
    }

    /// A limit order with no price, or 0, is refused naming `price`,
    /// before the venue (which would answer `ZeroPrice`).
    #[test]
    fn a_limit_order_needs_a_price() {
        let order = |ord_type: &str, price: Option<Value>| {
            let mut v = json!({
                "clOrdId": "7", "instrument": 3, "side": "buy", "qty": "2", "ordType": ord_type
            });
            if let Some(p) = price {
                v["price"] = p;
            }
            let mut b: NewOrderBody = serde_json::from_value(v).expect("body");
            b.normalize();
            b
        };
        for (ord_type, price) in [
            ("limit", None),
            ("LIMIT", None),
            ("limit", Some(Value::Null)),
            ("limit", Some(json!("0"))),
        ] {
            let bad = order(ord_type, price)
                .limit_with_price()
                .expect_err("refused");
            assert_eq!(
                (bad.param.as_str(), bad.detail.as_str()),
                ("price", LIMIT_PRICE)
            );
        }
        assert!(order("limit", Some(json!("1"))).limit_with_price().is_ok());
        assert!(order("market", None).limit_with_price().is_ok());
        assert!(order("market", Some(json!("0"))).limit_with_price().is_ok());
    }

    /// `reduceOnly` on the spot book is a field that does not apply: 400
    /// naming it, before the venue (which would answer
    /// `ReduceOnlyWouldIncrease`). Elsewhere, or false, it goes on.
    #[test]
    fn reduce_only_is_refused_on_the_spot_book() {
        let order = |instrument: u32, reduce: bool| {
            let b: NewOrderBody = serde_json::from_value(json!({
                "clOrdId": "7", "instrument": instrument, "side": "sell", "qty": "1",
                "ordType": "market", "reduceOnly": reduce
            }))
            .expect("body");
            b
        };
        let spot = |id: u32| id == 0;
        let bad = order(0, true)
            .reduce_only_off_spot(spot)
            .expect_err("refused");
        assert_eq!(
            (bad.param.as_str(), bad.detail.as_str()),
            ("reduceOnly", REDUCE_ONLY_SPOT)
        );
        assert!(order(0, false).reduce_only_off_spot(spot).is_ok());
        assert!(order(1, true).reduce_only_off_spot(spot).is_ok());
    }

    /// The trigger's edge refusals name their field in the edge's order.
    #[test]
    fn a_trigger_refusal_names_its_field() {
        let base = json!({
            "clOrdId": "7", "instrument": 3, "side": "buy", "qty": "1",
            "source": "last", "op": "atOrAbove", "level": "5", "ordType": "limit", "price": "4"
        });
        for (patch, reason, param) in [
            (json!({"op": "above"}), "Unsupported", "op"),
            (json!({"source": "bid"}), "Unsupported", "source"),
            (json!({"level": "0"}), "InvalidPrice", "level"),
            (json!({"price": "0"}), "InvalidPrice", "price"),
            (json!({"tif": "day"}), "Unsupported", "tif"),
            (
                json!({"ordType": "market", "price": "0", "tif": "gtc"}),
                "Unsupported",
                "tif",
            ),
            (json!({"ordType": "market"}), "InvalidPrice", "price"),
        ] {
            let mut v = base.clone();
            for (k, x) in patch.as_object().expect("object") {
                v[k] = x.clone();
            }
            let mut b: PlaceTriggerBody = serde_json::from_value(v).expect("body");
            b.normalize();
            let ask = Ask::Trigger(b);
            let r =
                orders::trigger(&ask.client(1), SessionId(1), AccountId(1)).expect_err("refused");
            assert_eq!(
                (r.reason, ask.explain(r.reason).map(|b| b.param)),
                (reason, Some(param.to_owned())),
                "{patch}"
            );
        }
    }
}
