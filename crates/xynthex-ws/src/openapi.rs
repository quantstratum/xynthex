//! The OpenAPI 3.1 document of the REST edge (issue #4): every public
//! `/api/v1/*` path, the order entry of issue #24 included, generated from the handlers' `#[utoipa::path]`
//! attributes and the wire types with utoipa, so it describes what the code
//! answers. The operator's routes (`/api/v1/run/speed`, `/api/v1/run/stop`,
//! `/api/v1/admin/*`) are left out on purpose.
//!
//! The answers are built with `serde_json::json!` in [`crate::server`];
//! the private module `shapes` describes them field by field. Nothing here changes an
//! answer: a test checks real answers of a run against this document
//! (`xynthex-scenarios` `ws_edge`), and another that the committed copy,
//! `openapi/xynthex.json` at the workspace root, is what [`document_json`]
//! generates (`tests/openapi.rs`).
//!
//! Served by the edge at `GET /api/v1/openapi.json`, with no token.

use std::borrow::Cow;

use serde_json::Value;
use utoipa::openapi::schema::{ObjectBuilder, Schema, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{InfoBuilder, LicenseBuilder, RefOr, ServerBuilder};
use utoipa::{Modify, OpenApi, PartialSchema, ToSchema};

use crate::wire::{Digits, Digits128, Published, names};
use crate::wire_orders::Signed;

pub(crate) mod reports;

/// The public origin the document names as its server.
pub const PUBLIC_ORIGIN: &str = "https://xynthex.quantstratum.com";

/// The security scheme of every path but `/api/v1/status` and
/// `/api/v1/openapi.json`.
pub const BEARER: &str = "bearer";

const DESCRIPTION: &str = "Queries and order entry of the Xynthex exchange: the run's status, \
reference data, books, recent trades, candles, the token's own account views, and orders \
and trigger orders (tag Orders) through the account's REST session, answered with the \
venue's own reports and the WebSocket's reasons.\n\n\
**Wire units.** No value is a JSON floating point number. Integers that can exceed \
2^53 (`u64`, `u128`, `i128`) are strings of decimal digits; published decimals are \
strings exactly as published (`-?[0-9]+(\\.[0-9]+)?`, scale kept); `u32` ids are JSON \
numbers.\n\n\
**Versioning.** Within `/api/v1` the server may add fields to an answer and names to an \
enumerated value: ignore a field you do not know and keep an unknown name as unknown.\n\n\
**Authentication.** Every route but `GET /api/v1/status` and this document needs \
a bearer token, market data included: the server authenticates every client, and the \
token decides the feed you read. Without a valid one the answer is 401 \
`NotAuthorized`; an API key without the `trade` scope (an `account` only key) is 403 \
`MissingScope`.\n\n\
**Consistency.** Market data answers are read from your feed's released view at a \
release boundary and carry that release as `feedSeq` and `releaseT`, the counters of \
the WebSocket stream.\n\n\
**Errors.** An error answer is `{\"reason\": \"...\"}`: a stable name, sometimes \
followed by `:` and a detail (`IngressFull:hub`); match on the part before the \
colon. A request body that is not the route's JSON (an unknown field included) is \
400 `Unsupported`. A 400 `Unsupported` of the market data, positions, fills and order routes \
also names what is wrong: `param` (the query parameter, body field or path id, as \
written) and `detail` (what it takes; for people, do not match on it). An order or \
client id in a path that is not a `u64` is such a 400, and so is an instrument id that is \
not a `u32` (candles also take a symbol, so there it is 404 `UnknownInstrument`). A body \
over 2 MB is 413 `Unsupported` with `param` `body`; an unknown path is an empty 404.\n\n\
**The server not answering.** On the public venue a proxy stands in front of the server. \
While the server is not up (for a few seconds at every run change, and during a deploy) \
the proxy answers any route itself, with 502, or 504 when the server did not answer in \
time, and the body `{\"error\": \"gateway unavailable\"}`: `error`, not `reason`. On the \
direct port 8444 the body is plain text (`Bad Gateway`), so go by the status. Repeat a \
read after a second or two. For an order it does not say whether the venue took it: look \
it up by its `clOrdId` before you send it again.\n\n\
**Rate limits.** Every request counts against its token's account and its client \
address (a public deployment allows 20 a second, 100 at once, per account; 50 and 250 \
per address). Over a limit the answer is a 429 `RateLimited` with `Retry-After` in \
seconds: wait that long before the next request.";

/// The document's paths, tags and schemas, as the handlers declare them.
#[derive(OpenApi)]
#[openapi(
    paths(
        crate::server::rest_status,
        crate::server::rest_run,
        crate::server::rest_instruments,
        crate::server::rest_instrument,
        crate::server::rest_reference,
        crate::server::rest_marks,
        crate::server::rest_funding,
        crate::server::rest_book,
        crate::server::rest_trades,
        crate::server::rest_candles,
        crate::server::rest_index,
        crate::server::rest_triggers,
        crate::server::rest_equity,
        crate::server::rest_account,
        crate::server::rest_orders::rest_position_mode,
        crate::server::rest_orders::rest_set_position_mode,
        crate::server::rest_positions::rest_positions,
        crate::server::rest_positions::rest_position,
        crate::server::rest_orders::rest_place_order,
        crate::server::rest_orders::rest_list_orders,
        crate::server::rest_orders::rest_mass_cancel,
        crate::server::rest_orders::rest_get_order,
        crate::server::rest_orders::rest_replace_order,
        crate::server::rest_orders::rest_cancel_order,
        crate::server::rest_orders::rest_get_client_order,
        crate::server::rest_orders::rest_replace_client_order,
        crate::server::rest_orders::rest_cancel_client_order,
        crate::server::rest_orders::rest_place_trigger,
        crate::server::rest_orders::rest_cancel_trigger,
        crate::server::rest_orders::rest_fills,
        crate::server::rest_orders::rest_runs,
        crate::server::rest_orders::rest_session,
        crate::server::rest_orders::rest_close_session,
        crate::server::rest_openapi,
    ),
    // The parameters' named schemas are not collected from `IntoParams`.
    components(schemas(shapes::ErrorBody, shapes::GatewayUnavailable, InstrumentsFilter, Timeframe)),
    tags(
        (name = "Run", description = "The run's phase, clock, speed and constants."),
        (name = "Instruments", description = "Instrument definitions of your feed."),
        (name = "Reference data", description = "Index, forwards, fixings, settlements, marks and funding."),
        (name = "Market data", description = "Order books and recent trades."),
        (name = "Candles", description = "OHLCV history of instruments and of the index."),
        (name = "Account", description = "Views of the token's own trading account."),
        (name = "Orders", description = "Order entry through the account's REST session: orders, trigger orders, their state and fills."),
        (name = "Meta", description = "This document."),
    ),
    modifiers(&Header),
)]
struct RestApi;

/// Info, server and the bearer scheme.
struct Header;

impl Modify for Header {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        doc.info = InfoBuilder::new()
            .title("Xynthex REST API")
            .version(env!("CARGO_PKG_VERSION"))
            .description(Some(DESCRIPTION))
            .license(Some(
                LicenseBuilder::new()
                    .name("MIT")
                    .identifier(Some("MIT"))
                    .build(),
            ))
            .build();
        doc.servers = Some(vec![
            ServerBuilder::new()
                .url(PUBLIC_ORIGIN)
                .description(Some("The public venue"))
                .build(),
        ]);
        rate_limited(doc);
        gateway_unavailable(doc);
        let components = doc.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            BEARER,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("Ed25519 signed token")
                    .description(Some(
                        "An API key from Account > API Keys in the web app, or the web app's \
                         session token: an Ed25519 signed token `<payload>.<signature>`, both \
                         parts base64url without padding. Sent as `Authorization: Bearer \
                         <token>`. The token decides your market data feed; an expired or \
                         revoked token is a 401 `NotAuthorized`, an API key without the \
                         `trade` scope a 403 `MissingScope`.",
                    ))
                    .build(),
            ),
        );
    }
}

/// Adds the 429 `RateLimited` answer to every operation: the edge's
/// limit layer answers it before any handler (issue #27). An operation
/// that declares a 429 of its own (the REST order routes' limit, issue
/// #24) gets one answer naming both.
fn rate_limited(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::{ContentBuilder, Ref, ResponseBuilder, header::HeaderBuilder};
    let answer = |description: &str| {
        ResponseBuilder::new()
            .description(description)
            .header(
                "Retry-After",
                HeaderBuilder::new()
                    .schema(
                        ObjectBuilder::new()
                            .schema_type(Type::Integer)
                            .minimum(Some(1)),
                    )
                    .description(Some("Seconds to wait before the next request."))
                    .build(),
            )
            .content(
                "application/json",
                ContentBuilder::new()
                    .schema(Some(Ref::from_schema_name("ErrorBody")))
                    .example(Some(serde_json::json!({"reason": "RateLimited"})))
                    .build(),
            )
            .build()
    };
    let edge = answer(
        "Over the rate limit of your token's account or of your address: `RateLimited`. \
         Retry after `Retry-After` seconds.",
    );
    let both = answer(
        "Over the rate limit of your token's account or of your address (a write also \
         counts as order entry), or past the REST order routes' own limit: `RateLimited`. \
         Retry after `Retry-After` seconds when the answer gives it.",
    );
    for item in doc.paths.paths.values_mut() {
        for op in [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.patch,
        ]
        .into_iter()
        .flatten()
        {
            let own = op.responses.responses.contains_key("429");
            let answer = if own { &both } else { &edge };
            op.responses
                .responses
                .insert("429".to_owned(), answer.clone().into());
        }
    }
}

/// Adds the 502 and 504 answers of the public venue's proxy to every
/// operation (QA N169): it gives them while the server is not up, at every
/// run change among others. Their body is the proxy's
/// (`Docker/nginx.conf.template`), not an `ErrorBody`.
fn gateway_unavailable(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::{ContentBuilder, Ref, ResponseBuilder};
    let answer = |description: &str| {
        ResponseBuilder::new()
            .description(description)
            .content(
                "application/json",
                ContentBuilder::new()
                    .schema(Some(Ref::from_schema_name("GatewayUnavailable")))
                    .example(Some(serde_json::json!({"error": "gateway unavailable"})))
                    .build(),
            )
            .build()
    };
    let down = answer(
        "From the public venue's proxy: the server is not up, as for a few seconds at every \
         run change. Try again after a second or two.",
    );
    let late = answer("From the public venue's proxy: the server did not answer in time.");
    for item in doc.paths.paths.values_mut() {
        for op in [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.patch,
        ]
        .into_iter()
        .flatten()
        {
            for (status, answer) in [("502", &down), ("504", &late)] {
                op.responses
                    .responses
                    .insert(status.to_owned(), answer.clone().into());
            }
        }
    }
}

/// The document.
#[must_use]
pub fn document() -> utoipa::openapi::OpenApi {
    RestApi::openapi()
}

/// The document as pretty JSON with a final newline: the bytes of
/// `openapi/xynthex.json` and of `GET /api/v1/openapi.json`.
///
/// # Errors
///
/// When serde cannot write the document (it holds only strings, numbers
/// and maps, so it does not happen).
pub fn document_json() -> Result<String, serde_json::Error> {
    document().to_pretty_json().map(|mut s| {
        s.push('\n');
        s
    })
}

// ----- the wire units as schemas -----

fn digit_string(pattern: &str, description: &str, example: &str) -> RefOr<Schema> {
    ObjectBuilder::new()
        .schema_type(Type::String)
        .pattern(Some(pattern))
        .description(Some(description))
        .examples([example])
        .into()
}

impl PartialSchema for Digits {
    fn schema() -> RefOr<Schema> {
        digit_string(
            "^[0-9]+$",
            "A `u64` as a string of decimal digits: lots, ids, sequence numbers, times in ns.",
            "1799056880900000000",
        )
    }
}

impl ToSchema for Digits {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("U64")
    }
}

impl PartialSchema for Digits128 {
    fn schema() -> RefOr<Schema> {
        digit_string(
            "^[0-9]+$",
            "A `u128` as a string of decimal digits: prices in ticks, price times quantity.",
            "150042",
        )
    }
}

impl ToSchema for Digits128 {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("U128")
    }
}

impl PartialSchema for Signed {
    fn schema() -> RefOr<Schema> {
        digit_string(
            "^-?[0-9]+$",
            "An `i128` as a string of decimal digits with an optional minus sign: cash in quanta.",
            "-1200000",
        )
    }
}

impl ToSchema for Signed {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("I128")
    }
}

impl PartialSchema for crate::wire_orders::SignedLots {
    fn schema() -> RefOr<Schema> {
        digit_string(
            "^-?[0-9]+$",
            "An `i64` as a string of decimal digits with an optional minus sign: a position in lots.",
            "-3",
        )
    }
}

impl ToSchema for crate::wire_orders::SignedLots {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("I64")
    }
}

impl PartialSchema for Published {
    fn schema() -> RefOr<Schema> {
        digit_string(
            "^-?[0-9]+(\\.[0-9]+)?$",
            "A published decimal, exactly as published (its scale kept): use it as received.",
            "1500.123400",
        )
    }
}

impl ToSchema for Published {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("Decimal")
    }
}

/// A string with known names: a schema type for the enumerated fields the
/// answers carry as strings.
macro_rules! names {
    ($(#[$doc:meta])* $ty:ident, $name:literal, $description:literal, $values:expr) => {
        $(#[$doc])*
        pub(crate) struct $ty;

        impl PartialSchema for $ty {
            fn schema() -> RefOr<Schema> {
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .enum_values(Some($values.iter().copied()))
                    .description(Some($description))
                    .into()
            }
        }

        impl ToSchema for $ty {
            fn name() -> Cow<'static, str> {
                Cow::Borrowed($name)
            }
        }
    };
}

names!(
    /// `liquidation.state`.
    LiquidationState,
    "LiquidationState",
    "A liquidation record's state.",
    crate::wire_orders::names::STATES
);
names!(
    /// `liquidation.outcome`.
    LiquidationOutcome,
    "LiquidationOutcome",
    "How a liquidation ended, or how its last pass left it: `open` and `planUnavailable` while it runs, `none` before a pass ends.",
    crate::wire_orders::names::OUTCOMES
);
names!(
    /// `kind`.
    Kind,
    "InstrumentKind",
    "The instrument's kind.",
    names::KINDS
);
names!(
    /// `putCall`.
    PutCall,
    "PutCall",
    "`Call` or `Put` for an option, `None` otherwise.",
    names::PUT_CALL
);
names!(
    /// An instrument's `status`.
    Status,
    "InstrumentStatus",
    "The instrument's trading status.",
    names::STATUSES
);
names!(
    /// `side` of a level, `takerSide` of a trade.
    BookSide,
    "BookSide",
    "`bid` or `ask`; for a trade's `takerSide`, `bid` when the taker bought.",
    names::SIDES
);
names!(
    /// The run's `phase`.
    Phase,
    "Phase",
    "`starting` (the server is up, the run takes no inputs yet), `live`, `sealing` (the \
     run ended and its files are being written), `ended` (sealed; the server restarts \
     right after).",
    names::PHASES
);
names!(
    /// A previous run's `verification`.
    Verification,
    "Verification",
    "The replay verification of a past run.",
    ["verifying", "verified", "mismatch", "unverifiable"]
);
names!(
    /// `waitingFor`.
    WaitingFor,
    "WaitingFor",
    "What the run waits for in `starting`.",
    ["verification"]
);
names!(
    /// The history writer's `state`.
    HistoryState,
    "HistoryState",
    "`ok`, `warning` (simulated time went back for several runs in a row) or `failed`.",
    ["ok", "warning", "failed"]
);
names!(
    /// A gap's `reason`.
    GapReason,
    "GapReason",
    "Why the history store has no data for the period.",
    [
        "overflow",
        "crash",
        "shutdown",
        "resubscribe",
        "relisted",
        "retained",
        "restart",
        "skipped"
    ]
);
names!(
    /// A candle timeframe.
    Timeframe,
    "Timeframe",
    "A candle timeframe. `1h`, `4h` and `1d` need the history store.",
    ["1s", "5s", "15s", "1m", "5m", "15m", "1h", "4h", "1d"]
);
names!(
    /// A fee schedule's `basis`.
    FeeBasis,
    "FeeBasis",
    "What the rate applies to.",
    ["notional", "underlyingCapped", "premium"]
);
names!(
    /// An order's `side`.
    OrderSide,
    "OrderSide",
    "The order's side.",
    ["buy", "sell"]
);
names!(
    /// `positionSide`.
    PositionSide,
    "PositionSide",
    "A leg of a derivative in hedge mode: `long` or `short`.",
    crate::wire_orders::names::POSITION_SIDES
);
names!(
    /// The account's position mode.
    PositionMode,
    "PositionMode",
    "How the account holds derivatives: `oneWay` (one net position per instrument) or `hedge` (a long and a short leg).",
    crate::wire_orders::names::POSITION_MODES
);
names!(
    /// A trigger's `source`.
    TriggerSource,
    "TriggerSource",
    "The price a trigger watches: `last` (the last trade), `mark` or `index`.",
    ["last", "mark", "index"]
);
names!(
    /// A trigger's `op`.
    TriggerOp,
    "TriggerOp",
    "Fires when the source price reaches `level` from this side.",
    ["atOrAbove", "atOrBelow"]
);
names!(
    /// A trigger's child `ordType`.
    ChildType,
    "ChildOrdType",
    "The type of the order a trigger fires.",
    ["market", "limit"]
);
names!(
    /// A trigger's child `tif`.
    ChildTif,
    "ChildTif",
    "The child's time in force; empty for a market child.",
    ["gtc", "ioc", "fok", ""]
);
names!(
    /// An order request's `outcome` (REST order entry).
    Outcome,
    "OrderOutcome",
    "What came of the request.",
    ["accepted", "rejected", "pending"]
);
names!(
    /// A new order's `ordType`.
    OrdType,
    "OrdType",
    "The order's type.",
    ["limit", "market"]
);
names!(
    /// A limit order's `tif`.
    Tif,
    "Tif",
    "Time in force: `gtc` rests, `ioc` cancels what does not fill at once, `fok` fills \
     all at once or nothing.",
    ["gtc", "ioc", "fok"]
);
names!(
    /// An open order's `status`.
    OpenStatus,
    "OpenOrderStatus",
    "An open order's status.",
    ["new", "partiallyFilled"]
);
names!(
    /// A report's `status`.
    OrderStatus,
    "OrderStatus",
    "An order's status after a report.",
    crate::wire_orders::names::STATUSES
);
names!(
    /// `terminal` of an `orderDone`.
    Terminal,
    "OrderTerminal",
    "How an order ended.",
    crate::wire_orders::names::TERMINALS
);
names!(
    /// `liquidity` of a fill.
    Liquidity,
    "Liquidity",
    "`maker`: the order rested in the book; `taker`: it crossed it.",
    crate::wire_orders::names::LIQUIDITY
);
names!(
    /// `cancelReason` of an `orderDone`.
    CancelReason,
    "CancelReason",
    "Why an order was cancelled.",
    crate::wire_orders::names::CANCEL_REASONS
);
names!(
    /// `reason` of a `triggerCancelled`.
    TriggerCancelReason,
    "TriggerCancelReason",
    "Why a trigger was cancelled.",
    crate::wire_orders::names::TRIGGER_CANCEL_REASONS
);
names!(
    /// `closeReason` of a `sessionClosed`.
    CloseReason,
    "SessionCloseReason",
    "Why a session was closed.",
    crate::wire_orders::names::CLOSE_REASONS
);
names!(
    /// The `type` of an instrument definition.
    DefinitionType,
    "InstrumentDefinitionType",
    "Always `instrumentDefinition`.",
    ["instrumentDefinition"]
);
names!(
    /// The `type` of a book snapshot.
    BookSnapshotType,
    "BookSnapshotType",
    "Always `bookSnapshot`.",
    ["bookSnapshot"]
);
names!(
    /// The `type` of a reference snapshot.
    RefSnapshotType,
    "RefSnapshotType",
    "Always `refSnapshot`.",
    ["refSnapshot"]
);
names!(
    /// `status` of `GET /api/v1/instruments`.
    InstrumentsFilter,
    "InstrumentsFilter",
    "`active`: only instruments whose status is `Active`. `all`: every instrument of the \
     run, plus `past`, the instruments of earlier runs this run does not list (from the \
     history store). Omitted or any other value: every instrument of the run.",
    ["active", "all"]
);

/// The answers of the REST edge, field by field: documentation types,
/// never built (the handlers write `serde_json::json!` objects of these
/// shapes; the `ws_edge` scenarios check real answers against them).
#[allow(dead_code)] // documentation shapes: described by utoipa, never constructed
pub(crate) mod shapes {
    use utoipa::{IntoParams, ToSchema};

    use super::{
        BookSide, BookSnapshotType, DefinitionType, GapReason, HistoryState, InstrumentsFilter,
        Kind, Phase, PutCall, RefSnapshotType, Status, Timeframe, WaitingFor,
    };
    use crate::economics::Economics;
    use crate::wire::{
        Digits, Digits128, FixingPoint, ForwardPoint, IndexPoint, Level, PreviousRun, Published,
    };
    use crate::wire_orders::{EquityPoint, TriggerRow};

    /// The 502 or 504 of the public venue's proxy while the server does not
    /// answer. It has no `reason`.
    #[derive(ToSchema)]
    pub(crate) struct GatewayUnavailable {
        /// `gateway unavailable`.
        #[schema(example = "gateway unavailable")]
        error: String,
    }

    /// An error answer.
    #[derive(ToSchema)]
    pub(crate) struct ErrorBody {
        /// A stable name, sometimes followed by `:` and a detail: `NotAuthorized`,
        /// `NotExternal`, `UnknownInstrument`, `Unsupported`, `Unsupported:feed`,
        /// `Unsupported:history`, `IngressFull:hub`, `RunEnded:sealing`, `RunEnded`.
        /// Match on the part before the colon.
        #[schema(example = "UnknownInstrument")]
        reason: String,
        /// With a 400 `Unsupported` for a query or path parameter that is
        /// not valid (`GET /api/v1/positions`, `/positions/{positionId}`,
        /// `/fills`, `/orders/{orderId}`, `/client-orders/{clOrdId}`,
        /// `/candles/{key}`, `/index`): the parameter, as written in the
        /// request (`limit`, `includeGreeks`, `positionId`, `orderId`,
        /// `tf`). Absent otherwise.
        #[schema(nullable = false, example = "limit")]
        param: Option<String>,
        /// With `param`: what the parameter takes, or why it was refused
        /// (`1 to 1000`, `true or false`, `given more than once`). For
        /// people; do not match on it.
        #[schema(nullable = false, example = "1 to 1000")]
        detail: Option<String>,
    }

    /// The persistent history store's writer.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct HistoryStatus {
        /// The writer's state.
        state: HistoryState,
        /// Releases written to the store.
        written: Digits,
        /// Releases not written because the writer's queue was full.
        dropped: Digits,
        /// Trades left out (out of order, or priced above the `u64` tick range).
        skipped: Digits,
        /// Restart gaps in a row (runs whose start went back in time).
        restart_streak: Digits,
        /// The accounts' fills, cash rows and run marks not written because
        /// the writer's queue was full (missing from `GET /api/v1/fills?runId=`).
        account_dropped: Digits,
        /// The writer's error once it stopped.
        #[schema(required = true)]
        failed: Option<String>,
    }

    /// The packages of the market's own arbitrageurs in this run: the orders
    /// each one sends together, on two books or more, when their prices do
    /// not agree.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct ArbitragePackages {
        /// Packages started since the run began.
        started: Digits,
        /// Of them, those with a fill on every leg.
        executed: Digits,
    }

    /// `GET /api/v1/status`: the run's phase, id and times. Fields whose value
    /// is unknown are left out.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct StatusAnswer {
        /// The run's id.
        run_id: String,
        /// The run's phase.
        phase: Phase,
        /// The server has seen the run's seal (its last market data release).
        sealed: bool,
        /// Speed factor: simulated nanoseconds per wall nanosecond (`"1"` is real time).
        #[schema(nullable = false)]
        k: Option<Published>,
        /// Simulated time the run has reached (its last committed input), ns.
        #[schema(nullable = false)]
        t: Option<Digits>,
        /// Simulated start of the run, ns.
        #[schema(nullable = false)]
        start_t: Option<Digits>,
        /// Planned simulated end of the run, ns.
        #[schema(nullable = false)]
        end_t: Option<Digits>,
        /// Wall time the run started taking inputs, Unix ns.
        #[schema(nullable = false)]
        start_wall: Option<Digits>,
        /// While `live`: the estimated wall end, `now + (endT - t) / k`; after: the
        /// wall time the run ended. Unix ns.
        #[schema(nullable = false)]
        end_wall: Option<Digits>,
        /// The run before this one and its verification.
        #[schema(nullable = false)]
        previous: Option<PreviousRun>,
        /// Past runs whose replay verification failed.
        #[schema(nullable = false)]
        verify_mismatch: Option<u64>,
        /// Past runs that could not be verified.
        #[schema(nullable = false)]
        verify_unverifiable: Option<u64>,
        /// Set while the run holds in `starting` until a past run is verified.
        #[schema(nullable = false)]
        waiting_for: Option<WaitingFor>,
        /// While waiting: the `runId` being verified.
        #[schema(nullable = false)]
        waiting_on: Option<String>,
        /// The packages of the market's own arbitrageurs in this run.
        #[schema(nullable = false)]
        arbitrage: Option<ArbitragePackages>,
        /// The persistent history store, when the server has one.
        #[schema(nullable = false)]
        history: Option<HistoryStatus>,
    }

    /// `GET /api/v1/run`: the fields of `/api/v1/status` but `arbitrage` and `history`, the
    /// run's constants and its live speed.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct RunAnswer {
        /// The run's id.
        run_id: String,
        /// The run's phase.
        phase: Phase,
        /// The server has seen the run's seal.
        sealed: bool,
        /// Speed factor: simulated nanoseconds per wall nanosecond.
        #[schema(nullable = false)]
        k: Option<Published>,
        /// Simulated time the run has reached, ns.
        #[schema(nullable = false)]
        t: Option<Digits>,
        /// Simulated start of the run, ns.
        #[schema(nullable = false)]
        start_t: Option<Digits>,
        /// Planned simulated end of the run, ns.
        #[schema(nullable = false)]
        end_t: Option<Digits>,
        /// Wall time the run started taking inputs, Unix ns.
        #[schema(nullable = false)]
        start_wall: Option<Digits>,
        /// Estimated or actual wall end of the run, Unix ns.
        #[schema(nullable = false)]
        end_wall: Option<Digits>,
        /// The run before this one and its verification.
        #[schema(nullable = false)]
        previous: Option<PreviousRun>,
        /// Past runs whose replay verification failed.
        #[schema(nullable = false)]
        verify_mismatch: Option<u64>,
        /// Past runs that could not be verified.
        #[schema(nullable = false)]
        verify_unverifiable: Option<u64>,
        /// Set while the run holds in `starting` until a past run is verified.
        #[schema(nullable = false)]
        waiting_for: Option<WaitingFor>,
        /// While waiting: the `runId` being verified.
        #[schema(nullable = false)]
        waiting_on: Option<String>,
        /// Cash scale: one quantum is 10^-`cashDecimals` USDC.
        cash_decimals: u32,
        /// Size of one XYZ quantum, the spot lot.
        xyz_quantum: Published,
        /// The run's fee schedules and margin parameters.
        #[schema(nullable = false)]
        economics: Option<Economics>,
        /// How far the simulation is behind its wall schedule, wall ns.
        lag_ns: Digits,
        /// Events dispatched late since the run started.
        late_count: Digits,
        /// The last release of your feed's view.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// An instrument definition, the WebSocket `instrumentDefinition` message.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct InstrumentDefinition {
        /// The message type.
        #[schema(rename = "type")]
        kind_of: DefinitionType,
        /// The release the definition belongs to (in a list: the release of the view).
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
        /// The feed's definitions counter at the instrument's last definition or status change.
        def_seq: Digits,
        /// Simulated time of the input that listed the instrument (in a list: the release time), ns.
        event_t: Digits,
        /// Instrument id, unique within the run.
        instrument: u32,
        /// Symbol, for example `XYZ-USDC` or `XYZ-20270326-1500-C`.
        symbol: String,
        /// The instrument's kind.
        kind: Kind,
        /// The underlying asset.
        underlying: String,
        /// The quote currency.
        quote: String,
        /// The settlement currency.
        settlement: String,
        /// Units of the underlying per contract.
        contract_size: Published,
        /// Price increment: price = ticks x `tick`.
        tick: Published,
        /// Quantity increment: quantity = lots x `lot`.
        lot: Published,
        /// Smallest order, lots.
        min_qty: Digits,
        /// Largest order, lots.
        max_qty: Digits,
        /// Fee schedule id.
        fee_schedule: u32,
        /// Expiry, simulated ns; `"0"` for spot and perpetuals.
        expiry: Digits,
        /// Listing time of a future or option, simulated ns; `"0"` otherwise.
        listing_time: Digits,
        /// Futures and options: the settlement window `W`, simulated ns. The
        /// instrument settles at the time weighted average of the index fixings
        /// in `(expiry - W, expiry]`.
        #[schema(nullable = false)]
        settlement_window: Option<Digits>,
        /// Option strike; `"0"` when not an option.
        strike: Published,
        /// `Call`, `Put`, or `None` when not an option.
        put_call: PutCall,
        /// Trading status.
        status: Status,
    }

    /// An instrument of an earlier run that this run does not list.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct PastInstrument {
        /// Symbol.
        symbol: String,
        /// Kind, as in a definition.
        kind: Kind,
        /// Underlying asset.
        underlying: String,
        /// Quote currency.
        quote: String,
        /// Settlement currency.
        settlement: String,
        /// Expiry, simulated ns; `"0"` when none.
        expiry: Digits,
        /// Strike; `"0"` when not an option.
        strike: Published,
        /// As in a definition.
        put_call: PutCall,
        /// Price increment.
        tick: Published,
        /// Quantity increment.
        lot: Published,
        /// Contract size.
        contract_size: Published,
        /// Last known status; `null` while its last change is not released on your feed.
        #[schema(required = true)]
        status: Option<Status>,
        /// Simulated time of that status; `null` as for `status`.
        #[schema(required = true)]
        status_t: Option<Digits>,
        /// The id it had in the last run that listed it (ids are per run; not tradable now).
        last_instrument: u32,
    }

    /// `GET /api/v1/instruments`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct InstrumentsAnswer {
        /// The run these ids are of (`runId` of `GET /api/v1/status`): ids are per run.
        run_id: String,
        /// The feed's definitions counter at this release.
        def_seq: Digits,
        /// Definitions, in id order.
        instruments: Vec<InstrumentDefinition>,
        /// With `status=all`: instruments of earlier runs (from the history store).
        #[schema(nullable = false)]
        past: Option<Vec<PastInstrument>>,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// `GET /api/v1/instruments/{id}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct InstrumentAnswer {
        /// The definition.
        instrument: InstrumentDefinition,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// A full depth book, the WebSocket `bookSnapshot` message in one part.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct BookSnapshot {
        /// The message type.
        #[schema(rename = "type")]
        kind_of: BookSnapshotType,
        /// Release of the view.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
        /// Instrument id.
        instrument: u32,
        /// The instrument's market data counter at this view; the next WebSocket
        /// delta of the instrument carries `instSeq + 1`.
        inst_seq: Digits,
        /// Always `0` over REST.
        part: u32,
        /// Always `true` over REST.
        last_part: bool,
        /// Bids, best (highest) first, then asks, best (lowest) first.
        levels: Vec<Level>,
    }

    /// `GET /api/v1/book/{id}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct BookAnswer {
        /// The book.
        book: BookSnapshot,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// A trade of `GET /api/v1/trades/{id}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct Trade {
        /// Trade id, unique in the run.
        trade_id: Digits,
        /// Price, ticks.
        price: Digits128,
        /// Quantity, lots.
        qty: Digits,
        /// Side of the aggressor: `bid` (the taker bought) or `ask`.
        taker_side: BookSide,
    }

    /// `GET /api/v1/trades/{id}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct TradesAnswer {
        /// Instrument id.
        instrument: u32,
        /// Trades, newest first.
        trades: Vec<Trade>,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// A settled expiry.
    #[derive(ToSchema)]
    pub(crate) struct SettlementPrice {
        /// The expiry, simulated ns.
        expiry: Digits,
        /// Its settlement price.
        price: Published,
    }

    /// The WebSocket `refSnapshot` message.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct RefSnapshot {
        /// The message type.
        #[schema(rename = "type")]
        kind_of: RefSnapshotType,
        /// Release of the view.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
        /// Reference counter of the feed up to this view.
        ref_seq: Digits,
        /// The last index value; `null` before the first.
        #[schema(required = true)]
        index: Option<IndexPoint>,
        /// One per live option expiry.
        forwards: Vec<ForwardPoint>,
        /// Fixings of every open settlement window.
        fixings: Vec<FixingPoint>,
    }

    /// `GET /api/v1/reference`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct ReferenceAnswer {
        /// The reference snapshot.
        reference: RefSnapshot,
        /// Settled expiries.
        settlements: Vec<SettlementPrice>,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// An instrument's last mark.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct Mark {
        /// Instrument id.
        instrument: u32,
        /// The instrument's market data counter at this view.
        inst_seq: Digits,
        /// Mark price.
        value: Published,
        /// Open interest, lots; `null` for spot.
        #[schema(required = true)]
        open_interest: Option<Digits>,
        /// Trading status.
        status: Status,
        /// An option's Greeks at the mark, only with `includeGreeks=true`.
        #[schema(nullable = false)]
        greeks: Option<crate::wire::MarkGreeks>,
    }

    /// Query of `GET /api/v1/marks`.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Query, rename_all = "camelCase")]
    pub(crate) struct MarksQuery {
        /// `true`: each option's row carries its Greeks. `false` by default.
        include_greeks: Option<bool>,
    }

    /// `GET /api/v1/marks`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct MarksAnswer {
        /// One per instrument with a mark, in id order.
        marks: Vec<Mark>,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// A perpetual's funding record.
    #[derive(ToSchema)]
    pub(crate) struct Funding {
        /// Simulated time of the record, ns.
        t: Digits,
        /// Funding rate.
        rate: Published,
        /// Premium component.
        premium: Published,
        /// Interest component.
        interest: Published,
        /// Mark price used.
        mark: Published,
    }

    /// A perpetual's predicted funding: the WS `mark`'s `predictedFunding`.
    /// An estimate, never a record.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct PredictedFunding {
        /// The rate the next funding event would publish if the premium of the view held until then, 10 decimals.
        rate: Published,
        /// The premium sample of the view at the impact quantity, 10 decimals; 0 when a side lacks the impact depth or no index is out yet.
        premium: Published,
        /// Interest component.
        interest: Published,
        /// The next funding instant after the release, simulated ns.
        next_funding_t: Digits,
    }

    /// `GET /api/v1/funding/{id}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct FundingAnswer {
        /// Instrument id.
        instrument: u32,
        /// The last funding record; `null` when none (not a perpetual, or before the first).
        #[schema(required = true)]
        funding: Option<Funding>,
        /// The predicted funding at this release; `null` for an instrument that is not a perpetual, or outside `serve`.
        #[schema(required = true)]
        predicted: Option<PredictedFunding>,
        /// Release the answer is current to.
        feed_seq: Digits,
        /// Simulated time of that release, ns.
        release_t: Digits,
    }

    /// A candle.
    #[derive(ToSchema)]
    pub(crate) struct Bar {
        /// Bucket start, simulated ns: the trades of `[t, t + tf)`.
        t: Digits,
        /// First trade price, ticks.
        open: Digits128,
        /// Highest price, ticks.
        high: Digits128,
        /// Lowest price, ticks.
        low: Digits128,
        /// Last trade price, ticks.
        close: Digits128,
        /// Quantity traded, lots.
        volume: Digits,
        /// Sum of price x quantity, ticks x lots (VWAP in ticks is `pq / volume`).
        pq: Digits128,
        /// Number of trades.
        trades: u32,
    }

    /// A period the history store has no data for.
    #[derive(ToSchema)]
    pub(crate) struct Gap {
        /// Gap start, simulated ns.
        from: Digits,
        /// Gap end, simulated ns.
        to: Digits,
        /// Why.
        reason: GapReason,
        /// Releases dropped, for `overflow`.
        releases: Digits,
    }

    /// `GET /api/v1/candles/{key}`.
    #[derive(ToSchema)]
    #[schema(rename_all = "camelCase")]
    pub(crate) struct CandlesAnswer {
        /// Instrument id; `null` for a symbol this run does not list and for `segment` answers.
        #[schema(required = true)]
        instrument: Option<u32>,
        /// The symbol, when `instrument` is `null`.
        #[schema(nullable = false)]
        symbol: Option<String>,
        /// Timeframe of the bars.
        tf: Timeframe,
        /// Bars, oldest first; only buckets with a trade.
        bars: Vec<Bar>,
        /// Bars of the range exist before the first one: ask again with `to` set to its `t`.
        older: bool,
        /// The cut: `instSeq` of the last trade folded into the bars.
        inst_seq: Digits,
        /// Id of that trade.
        trade_id: Digits,
        /// Simulated time of the series' first trade; the totals count from it.
        since_t: Digits,
        /// Lots traded since `sinceT`.
        total_volume: Digits,
        /// Sum of price x quantity since `sinceT`.
        total_pq: Digits128,
        /// Listed instruments: the REST view's `instSeq` of the instrument. Below the
        /// `instSeq` of your WebSocket snapshot, ask again.
        #[schema(nullable = false)]
        view_seq: Option<Digits>,
        /// Listed instruments: `false` once the view was rebuilt and trades may be missing.
        #[schema(nullable = false)]
        complete: Option<bool>,
        /// Listed instruments: trades the server could not keep.
        #[schema(nullable = false)]
        dropped: Option<Digits>,
        /// The current run (not for `segment`).
        #[schema(nullable = false)]
        run_id: Option<String>,
        /// Listed instruments: simulated start of the current run; earlier bars come
        /// from the history store.
        #[schema(nullable = false)]
        run_start: Option<Digits>,
        /// Gaps of the history store that overlap the bars.
        gaps: Vec<Gap>,
        /// With `segment`: the segment read.
        #[schema(nullable = false)]
        segment: Option<String>,
        /// Release the answer is current to (not for `segment`).
        #[schema(nullable = false)]
        feed_seq: Option<Digits>,
        /// Simulated time of that release (not for `segment`).
        #[schema(nullable = false)]
        release_t: Option<Digits>,
    }

    /// An index candle.
    #[derive(ToSchema)]
    pub(crate) struct IndexBar {
        /// Bucket start, simulated ns.
        t: Digits,
        /// First index value.
        open: Published,
        /// Highest.
        high: Published,
        /// Lowest.
        low: Published,
        /// Last.
        close: Published,
    }

    /// `GET /api/v1/index`. It carries no `feedSeq` or `releaseT`.
    #[derive(ToSchema)]
    pub(crate) struct IndexAnswer {
        /// The `tf` parameter as given, or `1s`.
        tf: Timeframe,
        /// Bars, oldest first.
        bars: Vec<IndexBar>,
        /// Bars of the range exist before the first one.
        older: bool,
        /// Gaps of the history store that overlap the bars.
        gaps: Vec<Gap>,
    }

    /// `GET /api/v1/triggers`.
    #[derive(ToSchema)]
    pub(crate) struct TriggersAnswer {
        /// The account's open triggers, by trigger id; the rows of the WebSocket
        /// `triggerAccepted` and `openTrigger` messages.
        triggers: Vec<TriggerRow>,
    }

    /// `GET /api/v1/equity`.
    #[derive(ToSchema)]
    pub(crate) struct EquityAnswer {
        /// One point per simulated second, oldest first; past 3,600 points every
        /// other one is kept, with the first and the last.
        equity: Vec<EquityPoint>,
    }

    /// Path of an instrument by id.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Path)]
    pub(crate) struct InstrumentPath {
        /// Instrument id. Not a `u32`: a 400 `Unsupported`, with `param` and `detail`.
        id: u32,
    }

    /// Path of `GET /api/v1/candles/{key}`.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Path)]
    pub(crate) struct CandlesPath {
        /// An instrument id of the current run, or a symbol. A symbol the run does not
        /// list is answered from the history store alone.
        #[param(example = "XYZ-USDC")]
        key: String,
    }

    /// Query of `GET /api/v1/instruments`.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Query)]
    pub(crate) struct InstrumentsQuery {
        /// Which instruments.
        status: Option<InstrumentsFilter>,
    }

    /// Query of `GET /api/v1/book/{id}`.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Query)]
    pub(crate) struct BookQuery {
        /// `true` adds the orders of each level, first to trade first;
        /// `false` by default. Exactly `true` or `false`.
        orders: Option<bool>,
    }

    /// Query of `GET /api/v1/trades/{id}`.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Query)]
    pub(crate) struct TradesQuery {
        /// Most trades returned, 0 to the trades kept (1,000 by default, also the default).
        limit: Option<u32>,
    }

    /// Query of the candle paths.
    #[derive(IntoParams)]
    #[into_params(parameter_in = Query)]
    pub(crate) struct CandlesQuery {
        /// Timeframe; default `1s`.
        tf: Option<Timeframe>,
        /// Bars starting at or after this simulated time, ns; default 0.
        from: Option<u64>,
        /// Bars starting before this simulated time, ns; default no bound. Above `from`.
        to: Option<u64>,
        /// Most bars returned, the newest of the range; default 2,000.
        #[param(minimum = 1, maximum = 2000)]
        limit: Option<u32>,
        /// Read an earlier segment of the history store as written (a timeline a later
        /// run abandoned); below the current segment. `key` is then a symbol.
        segment: Option<u64>,
    }
}

// ----- the schema check of the tests -----

/// The JSON schema of the documented `application/json` answer of
/// `method` on `path` (a template such as `/api/v1/book/{id}`) with
/// `status`, in `doc` (any OpenAPI 3.1 document as JSON).
#[doc(hidden)]
#[must_use]
pub fn answer_schema<'a>(
    doc: &'a Value,
    path: &str,
    method: &str,
    status: u16,
) -> Option<&'a Value> {
    doc.get("paths")?
        .get(path)?
        .get(method)?
        .get("responses")?
        .get(status.to_string())?
        .get("content")?
        .get("application/json")?
        .get("schema")
}

/// Checks `value` against `schema` of `doc`, strictly: a field the
/// schema does not name is an error (the published document lets clients
/// ignore new fields; the check makes the code and the document agree).
/// Supports what the documents use: `$ref`, `type`, `enum`, `pattern`
/// (the wire's digit and decimal patterns), `minimum`, `maximum`,
/// `properties`, `required`, `additionalProperties`, `items`, `oneOf`,
/// `anyOf`, `allOf`. For the tests of the edge and of `xynthex-auth`;
/// not part of the edge's API.
///
/// # Errors
///
/// The first mismatch, with the JSON path of the value.
#[doc(hidden)]
pub fn check(doc: &Value, schema: &Value, value: &Value) -> Result<(), String> {
    check_at(doc, schema, value, "$", 0)
}

/// [`check`] of the documented answer of `method` on `path` with `status`.
///
/// # Errors
///
/// No such documented answer, or the first mismatch.
#[doc(hidden)]
pub fn check_answer(
    doc: &Value,
    path: &str,
    method: &str,
    status: u16,
    value: &Value,
) -> Result<(), String> {
    let schema = answer_schema(doc, path, method, status)
        .ok_or_else(|| format!("{method} {path}: no documented {status} JSON answer"))?;
    check(doc, schema, value).map_err(|e| format!("{method} {path} {status}: {e}"))
}

/// Nested schemas deeper than this are refused (a `$ref` cycle).
const MAX_DEPTH: usize = 64;

fn resolve<'a>(doc: &'a Value, reference: &str) -> Result<&'a Value, String> {
    let name = reference
        .strip_prefix("#/components/schemas/")
        .ok_or_else(|| format!("unsupported $ref {reference}"))?;
    doc.get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(|s| s.get(name))
        .ok_or_else(|| format!("no schema {name}"))
}

fn type_matches(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "string" => v.is_string(),
        "integer" => v.is_u64() || v.is_i64(),
        "number" => v.is_number(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => false,
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn pattern_matches(pattern: &str, s: &str) -> Result<bool, String> {
    let signed = |s: &str| digits(s.strip_prefix('-').unwrap_or(s));
    match pattern {
        "^[0-9]+$" => Ok(digits(s)),
        "^-?[0-9]+$" => Ok(signed(s)),
        "^-?[0-9]+(\\.[0-9]+)?$" => Ok(match s.split_once('.') {
            None => signed(s),
            Some((whole, frac)) => signed(whole) && digits(frac),
        }),
        _ => Err(format!("unsupported pattern {pattern}")),
    }
}

fn check_at(doc: &Value, schema: &Value, v: &Value, at: &str, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("{at}: schemas nested deeper than {MAX_DEPTH}"));
    }
    let next = depth.saturating_add(1);
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return check_at(doc, resolve(doc, r)?, v, at, next);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(options) = schema.get(key).and_then(Value::as_array) {
            let mut why = Vec::new();
            for o in options {
                match check_at(doc, o, v, at, next) {
                    Ok(()) => return Ok(()),
                    Err(e) => why.push(e),
                }
            }
            return Err(format!(
                "{at}: matches no {key} option ({})",
                why.join("; ")
            ));
        }
    }
    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        for s in all {
            check_at(doc, s, v, at, next)?;
        }
    }
    match schema.get("type") {
        Some(Value::String(t)) if !type_matches(t, v) => {
            return Err(format!("{at}: {v} is not of type {t}"));
        }
        Some(Value::Array(ts))
            if !ts
                .iter()
                .filter_map(Value::as_str)
                .any(|t| type_matches(t, v)) =>
        {
            return Err(format!(
                "{at}: {v} is not of a type in {}",
                Value::Array(ts.clone())
            ));
        }
        _ => {}
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array)
        && !values.contains(v)
    {
        return Err(format!(
            "{at}: {v} is not one of {}",
            Value::Array(values.clone())
        ));
    }
    if let (Some(p), Some(s)) = (schema.get("pattern").and_then(Value::as_str), v.as_str())
        && !pattern_matches(p, s)?
    {
        return Err(format!("{at}: {s:?} does not match {p}"));
    }
    if let Some(n) = v.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
            && n < min
        {
            return Err(format!("{at}: {v} is below {min}"));
        }
        if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
            && n > max
        {
            return Err(format!("{at}: {v} is above {max}"));
        }
    }
    if let (Some(items), Some(list)) = (schema.get("items"), v.as_array()) {
        for (i, item) in list.iter().enumerate() {
            check_at(doc, items, item, &format!("{at}[{i}]"), next)?;
        }
    }
    if let Some(object) = v.as_object() {
        let properties = schema.get("properties").and_then(Value::as_object);
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("{at}: no required field {name}"));
                }
            }
        }
        let extra = schema.get("additionalProperties");
        for (name, field) in object {
            let at = format!("{at}.{name}");
            match (properties.and_then(|p| p.get(name)), extra) {
                (Some(s), _) => check_at(doc, s, field, &at, next)?,
                (None, Some(s)) if s.is_object() => check_at(doc, s, field, &at, next)?,
                (None, Some(Value::Bool(true))) => {}
                // The schema has no such field: the code answers something
                // the document does not say.
                (None, _) if properties.is_some() || extra.is_some() => {
                    return Err(format!("{at}: not in the schema"));
                }
                (None, _) => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_check_reads_types_refs_and_fields() {
        let doc = json!({
            "components": { "schemas": {
                "U64": { "type": "string", "pattern": "^[0-9]+$" },
                "A": {
                    "type": "object",
                    "required": ["n"],
                    "properties": {
                        "n": { "$ref": "#/components/schemas/U64" },
                        "o": { "oneOf": [{ "type": "null" }, { "type": "integer", "minimum": 0 }] },
                        "e": { "type": "string", "enum": ["x", "y"] }
                    }
                }
            }}
        });
        let a = json!({ "$ref": "#/components/schemas/A" });
        assert_eq!(
            check(&doc, &a, &json!({ "n": "12", "o": null, "e": "x" })),
            Ok(())
        );
        assert_eq!(check(&doc, &a, &json!({ "n": "12", "o": 3 })), Ok(()));
        for bad in [
            json!({ "o": 3 }),
            json!({ "n": 12 }),
            json!({ "n": "-1" }),
            json!({ "n": "1", "o": -1 }),
            json!({ "n": "1", "e": "z" }),
            json!({ "n": "1", "new": true }),
        ] {
            assert!(check(&doc, &a, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_decimal_pattern_is_the_wires() {
        let p = "^-?[0-9]+(\\.[0-9]+)?$";
        for ok in ["0", "-1", "1500.123400"] {
            assert_eq!(pattern_matches(p, ok), Ok(true), "{ok}");
        }
        for bad in ["", "-", "1.", ".5", "1e3", "+1"] {
            assert_eq!(pattern_matches(p, bad), Ok(false), "{bad}");
        }
    }

    /// QA N46: `previous` was documented as the account's totals of its
    /// previous run, a type of the same name.
    #[test]
    fn the_previous_run_of_the_status_is_its_verification() {
        let doc = serde_json::to_value(document()).expect("json");
        let previous = |output_hash: Option<&str>, reason: Option<&str>| {
            serde_json::to_value(crate::wire::PreviousRun {
                run_id: "r".to_owned(),
                verification: "verified".to_owned(),
                output_hash: output_hash.map(str::to_owned),
                reason: reason.map(str::to_owned),
            })
            .expect("json")
        };
        for path in ["/api/v1/status", "/api/v1/run"] {
            let answer = answer_schema(&doc, path, "get", 200).expect("documented");
            let answer = match answer.get("$ref").and_then(Value::as_str) {
                Some(r) => resolve(&doc, r).expect("a schema"),
                None => answer,
            };
            let schema = &answer["properties"]["previous"];
            for v in [
                previous(None, None),
                previous(Some("ab"), None),
                previous(None, Some("build")),
            ] {
                assert_eq!(check(&doc, schema, &v), Ok(()), "{path} {v}");
            }
        }
        let totals = json!({ "runId": "r", "realised": "1", "fees": "-1", "funding": "0" });
        let schema = &doc["components"]["schemas"]["PreviousRun"];
        assert_eq!(check(&doc, schema, &totals), Ok(()));
    }

    /// Every golden frame of the order entry's reports is what the document
    /// says a report is, and every type has one.
    #[test]
    fn the_golden_reports_are_the_documents() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../frontend/test/vectors");
        let mut golden: Vec<Value> = Vec::new();
        for name in ["ws-orders.json", "ws-triggers.json"] {
            // Not in the published package.
            let Ok(text) = std::fs::read_to_string(format!("{dir}/{name}")) else {
                return;
            };
            let vectors: Value = serde_json::from_str(&text).expect("JSON");
            golden.extend(vectors["valid"].as_array().expect("valid").iter().cloned());
        }
        let doc = serde_json::to_value(document()).expect("json");
        let schemas = &doc["components"]["schemas"];
        let mut missing: std::collections::BTreeMap<&str, &str> =
            schemas["OrderReport"]["discriminator"]["mapping"]
                .as_object()
                .expect("a mapping")
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str().expect("a reference")))
                .collect();
        assert!(missing.len() >= 19, "{missing:?}");
        let types = missing.clone();
        for x in &golden {
            let frame = &x["frame"];
            let kind = frame["type"].as_str().expect("a type");
            let Some(reference) = types.get(kind) else {
                continue;
            };
            // A name this build does not know, as a client must accept.
            if x["expect"].to_string().contains("\"unknown\"") {
                continue;
            }
            let schema = resolve(&doc, reference).expect("a schema");
            assert_eq!(check(&doc, schema, frame), Ok(()), "{}", x["name"]);
            assert_eq!(check(&doc, &schemas["OrderReport"], frame), Ok(()));
            assert_eq!(
                check(&doc, &schemas["FillRow"], frame).is_ok(),
                ["fill", "adlClose"].contains(&kind),
                "{kind}"
            );
            missing.remove(kind);
        }
        assert!(missing.is_empty(), "no golden frame: {missing:?}");
    }

    #[test]
    fn the_document_names_no_operator_route() {
        let doc = serde_json::to_value(document()).expect("json");
        let paths: Vec<&String> = doc["paths"].as_object().expect("paths").keys().collect();
        assert!(!paths.is_empty());
        for p in paths {
            assert!(
                !p.contains("/admin") && !p.ends_with("/run/speed") && !p.ends_with("/run/stop"),
                "{p}"
            );
        }
    }
}
