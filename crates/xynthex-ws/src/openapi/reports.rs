//! The reports of the order routes and of `GET /api/v1/fills` as schemas:
//! one per `type` of [`OrderServer`](crate::wire_orders::OrderServer)'s
//! records, and the two unions the answers list, [`Report`] and
//! [`FillReport`], told apart by `type`.
//!
//! The answers hold rendered frames (`serde_json::Value`), so these are
//! documentation only, written as a table. The tests check every golden
//! frame of the WebSocket order entry against them, and the scenarios every
//! real answer.

use std::borrow::Cow;

use utoipa::openapi::schema::{
    Discriminator, ObjectBuilder, OneOfBuilder, Schema, SchemaType, Type,
};
use utoipa::openapi::{KnownFormat, Ref, RefOr, SchemaFormat};
use utoipa::{PartialSchema, ToSchema};

use super::{
    CancelReason, CloseReason, LiquidationOutcome, LiquidationState, Liquidity, OrderSide,
    OrderStatus, PositionMode, PositionSide, Terminal, TriggerCancelReason,
};
use crate::wire::{Digits, Digits128};
use crate::wire_orders::{Signed, SignedLots, TriggerRow};

/// When a field is there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// Always.
    Always,
    /// Always, `null` for none.
    Null,
    /// Absent for none.
    Absent,
}
use When::{Absent, Always, Null};

/// A field's type.
#[derive(Clone, Copy)]
enum Of {
    /// A component, by its schema name.
    Name(&'static str),
    U32,
    Bool,
    Text,
}
use Of::{Bool, Name, Text, U32};

type Field = (&'static str, When, Of, &'static str);

const U64: Of = Name("U64");
const U128: Of = Name("U128");
const I128: Of = Name("I128");

/// The fields of every record of the account's report store.
const RECORD: &[Field] = &[
    (
        "acctSeq",
        Always,
        U64,
        "The report's position in the account's store: it orders and dedups the account's reports.",
    ),
    ("seq", Always, U64, "The input that produced it."),
    (
        "index",
        Always,
        U32,
        "Its place among that input's outputs.",
    ),
    ("t", Always, U64, "The input's simulated time, ns."),
    (
        "session",
        Always,
        U32,
        "The session it belongs to; 0 for the venue's own order (a liquidation).",
    ),
    (
        "replayed",
        Always,
        Bool,
        "Sent by a recovery (WebSocket `reportReplayRequest`); `false` over REST.",
    ),
];

/// The request a report answers.
const REQUEST: &[Field] = &[
    (
        "reqRef",
        Always,
        U64,
        "The number of the request it answers in its session.",
    ),
    (
        "reqSession",
        Always,
        U32,
        "The session that sent that request.",
    ),
];

/// The order a report is of, and its state after it.
const ORDER: &[Field] = &[
    (
        "orderId",
        Always,
        U64,
        "The venue's order id; `\"0\"` when it never got one.",
    ),
    ("clOrdId", Always, U64, "Your client id of the order."),
    ("instrument", Always, U32, "The instrument id."),
    ("side", Always, Name("OrderSide"), "`buy` or `sell`."),
    (
        "positionSide",
        Absent,
        Name("PositionSide"),
        "The leg the order trades: only on a derivative of an account in hedge mode.",
    ),
    ("cumQty", Always, U64, "Lots filled so far."),
    ("cumCash", Always, I128, "Cash of those fills, cash quanta."),
    ("leaves", Always, U64, "Open lots."),
    (
        "status",
        Always,
        Name("OrderStatus"),
        "The order's status after this report.",
    ),
];

const REASON: Field = (
    "reason",
    Always,
    Text,
    "Why: a stable name (`InsufficientCollateral`, `UnknownOrder`).",
);
const SUB_CODE: Field = (
    "subCode",
    Always,
    U32,
    "The venue's detail of the reason, 0 for none.",
);

/// What a mass cancel asked for.
const MASS: &[Field] = &[
    (
        "instrument",
        Null,
        U32,
        "The instrument asked for; `null` for all.",
    ),
    (
        "side",
        Null,
        Name("OrderSide"),
        "The side asked for; `null` for both.",
    ),
    (
        "triggers",
        Always,
        Bool,
        "Whether it also cancels triggers.",
    ),
];

/// One report type.
struct Shape {
    schema: &'static str,
    kind: &'static str,
    description: &'static str,
    fields: &'static [&'static [Field]],
}

const FILL: Shape = Shape {
    schema: "FillReport",
    kind: "fill",
    description: "A fill of an order of the account.",
    fields: &[
        RECORD,
        ORDER,
        &[
            (
                "tradeId",
                Always,
                U64,
                "The trade's id, the same on both sides.",
            ),
            (
                "liquidity",
                Always,
                Name("Liquidity"),
                "`maker` or `taker`.",
            ),
            ("price", Always, U128, "The trade's price, ticks."),
            ("qty", Always, U64, "Lots traded."),
            (
                "fee",
                Absent,
                I128,
                "The fee, cash quanta; negative for a rebate. Absent when not known.",
            ),
        ],
    ],
};

const ADL_CLOSE: Shape = Shape {
    schema: "AdlCloseReport",
    kind: "adlClose",
    description: "A position of the account closed by auto-deleveraging: not a fill of an order.",
    fields: &[
        RECORD,
        &[
            ("instrument", Always, U32, "The instrument id."),
            ("side", Always, Name("OrderSide"), "The side of the close."),
            (
                "positionSide",
                Absent,
                Name("PositionSide"),
                "The leg closed: only for an account in hedge mode.",
            ),
            ("lots", Always, U64, "Lots closed."),
            (
                "position",
                Always,
                Name("I64"),
                "The net position after it, lots.",
            ),
            ("cash", Always, I128, "The cash it moved, cash quanta."),
            (
                "atMark",
                Always,
                Bool,
                "Closed at the mark; `false` at the bankruptcy price.",
            ),
        ],
    ],
};

const SHAPES: &[Shape] = &[
    Shape {
        schema: "OrderAcceptedReport",
        kind: "orderAccepted",
        description: "The venue took a new order.",
        fields: &[
            RECORD,
            ORDER,
            REQUEST,
            &[
                (
                    "limit",
                    Always,
                    U128,
                    "Its limit price, ticks (a market order's is its collar).",
                ),
                (
                    "displayQty",
                    Absent,
                    U64,
                    "The lots it shows in the book at a time: only for an iceberg order.",
                ),
            ],
        ],
    },
    Shape {
        schema: "OrderRejectedReport",
        kind: "orderRejected",
        description: "The venue refused a new order.",
        fields: &[
            RECORD,
            ORDER,
            REQUEST,
            &[
                REASON,
                SUB_CODE,
                (
                    "text",
                    Always,
                    Text,
                    "More about it, for people; may be empty.",
                ),
            ],
        ],
    },
    FILL,
    Shape {
        schema: "OrderDoneReport",
        kind: "orderDone",
        description: "The end of an order.",
        fields: &[
            RECORD,
            ORDER,
            &[
                (
                    "terminal",
                    Always,
                    Name("OrderTerminal"),
                    "`filled` or `cancelled`.",
                ),
                (
                    "cancelReason",
                    Null,
                    Name("CancelReason"),
                    "Why it was cancelled; `null` when filled.",
                ),
                (
                    "reqRef",
                    Absent,
                    U64,
                    "The number of the cancel that ended it: only when a request asked for it.",
                ),
                (
                    "reqSession",
                    Absent,
                    U32,
                    "The session that sent it, with `reqRef`.",
                ),
            ],
        ],
    },
    Shape {
        schema: "OrderReplacedReport",
        kind: "orderReplaced",
        description: "An order's price or quantity was replaced.",
        fields: &[
            RECORD,
            ORDER,
            REQUEST,
            &[
                ("price", Always, U128, "Its new limit price, ticks."),
                (
                    "qty",
                    Always,
                    U64,
                    "Its new open quantity, lots: what is left to trade, without the lots already filled.",
                ),
            ],
        ],
    },
    Shape {
        schema: "ReplaceRejectedReport",
        kind: "replaceRejected",
        description: "A replace was refused.",
        fields: &[RECORD, ORDER, REQUEST, &[REASON, SUB_CODE]],
    },
    Shape {
        schema: "CancelRejectedReport",
        kind: "cancelRejected",
        description: "A cancel was refused.",
        fields: &[RECORD, ORDER, REQUEST, &[REASON]],
    },
    Shape {
        schema: "MassCancelReport",
        kind: "massCancelReport",
        description: "A mass cancel was applied: each order and trigger it cancelled has its own report before it.",
        fields: &[
            RECORD,
            REQUEST,
            MASS,
            &[
                ("orders", Always, U32, "Orders cancelled."),
                ("triggersCancelled", Always, U32, "Triggers cancelled."),
            ],
        ],
    },
    Shape {
        schema: "MassCancelRejectedReport",
        kind: "massCancelRejected",
        description: "A mass cancel was refused: nothing was cancelled.",
        fields: &[RECORD, REQUEST, MASS, &[REASON]],
    },
    Shape {
        schema: "EdgeRejectReport",
        kind: "edgeReject",
        description: "The edge refused the request before the venue: not in the account's store, so with no `acctSeq`.",
        fields: &[&[
            (
                "refTemplate",
                Always,
                Text,
                "The kind of request: `newOrder`, `cancelOrder`, `replaceOrder`, `massCancel`, `placeTrigger`, `cancelTrigger`.",
            ),
            (
                "reqRef",
                Always,
                U64,
                "The number of the request in its session.",
            ),
            (
                "clOrdId",
                Always,
                U64,
                "The request's `clOrdId`, `\"0\"` for none.",
            ),
            (
                "orderId",
                Always,
                U64,
                "The request's order id, `\"0\"` for none.",
            ),
            REASON,
            (
                "text",
                Always,
                Text,
                "More about it, for people; may be empty.",
            ),
        ]],
    },
    // Its trigger's fields are `TriggerRow`'s, `session` included.
    Shape {
        schema: "TriggerAcceptedReport",
        kind: "triggerAccepted",
        description: "The venue took a trigger order: its row.",
        fields: &[RECORD, REQUEST],
    },
    Shape {
        schema: "TriggerRejectedReport",
        kind: "triggerRejected",
        description: "A trigger, or the cancel of one, was refused.",
        fields: &[
            RECORD,
            REQUEST,
            &[
                ("clOrdId", Always, U64, "The trigger's client id."),
                (
                    "reason",
                    Always,
                    Text,
                    "Why, in Pascal case (`UnknownTrigger`); the WebSocket's is in camel case.",
                ),
            ],
        ],
    },
    Shape {
        schema: "TriggerFiredReport",
        kind: "triggerFired",
        description: "A trigger fired: its order follows with the same `clOrdId`.",
        fields: &[
            RECORD,
            &[
                ("triggerId", Always, U64, "The venue's trigger id."),
                ("clOrdId", Always, U64, "The trigger's client id."),
                ("qty", Always, U64, "Its order's quantity, lots."),
            ],
        ],
    },
    Shape {
        schema: "TriggerCancelledReport",
        kind: "triggerCancelled",
        description: "A trigger was cancelled.",
        fields: &[
            RECORD,
            REQUEST,
            &[
                ("triggerId", Always, U64, "The venue's trigger id."),
                ("reason", Always, Name("TriggerCancelReason"), "Why."),
            ],
        ],
    },
    Shape {
        schema: "TriggerDeferredReport",
        kind: "triggerDeferred",
        description: "A trigger met its level and could not fire yet: it stays open.",
        fields: &[
            RECORD,
            &[("triggerId", Always, U64, "The venue's trigger id.")],
        ],
    },
    Shape {
        schema: "SessionClosedReport",
        kind: "sessionClosed",
        description: "The session was closed.",
        fields: &[
            RECORD,
            &[
                ("closeReason", Always, Name("SessionCloseReason"), "Why."),
                (
                    "cancelled",
                    Always,
                    U32,
                    "Orders its cancel on disconnect cancelled.",
                ),
            ],
        ],
    },
    ADL_CLOSE,
    Shape {
        schema: "LiquidationStatusReport",
        kind: "liquidationStatus",
        description: "The account's liquidation started, went on or ended.",
        fields: &[
            RECORD,
            &[
                (
                    "state",
                    Always,
                    Name("LiquidationState"),
                    "`started` while the venue works on the account, or `ended`.",
                ),
                (
                    "outcome",
                    Always,
                    Name("LiquidationOutcome"),
                    "How it ended, or how its last pass left it.",
                ),
            ],
        ],
    },
    Shape {
        schema: "PositionModeChangedReport",
        kind: "positionModeChanged",
        description: "The account's position mode was set.",
        fields: &[
            RECORD,
            REQUEST,
            &[(
                "mode",
                Always,
                Name("PositionMode"),
                "The mode from now on.",
            )],
        ],
    },
    Shape {
        schema: "PositionModeRejectedReport",
        kind: "positionModeRejected",
        description: "The account's position mode was not changed.",
        fields: &[RECORD, REQUEST, &[REASON]],
    },
];

fn unsigned() -> ObjectBuilder {
    ObjectBuilder::new()
        .schema_type(Type::Integer)
        .format(Some(SchemaFormat::KnownFormat(KnownFormat::Int32)))
        .minimum(Some(0))
}

/// A field's schema with its description.
fn field((_, when, of, description): Field) -> RefOr<Schema> {
    let plain = match of {
        Name(name) => {
            let to = Ref::builder().ref_location_from_schema_name(name);
            return if when == Null {
                OneOfBuilder::new()
                    .item(ObjectBuilder::new().schema_type(Type::Null))
                    .item(to)
                    .description(Some(description))
                    .into()
            } else {
                RefOr::Ref(to.description(Some(description)).build())
            };
        }
        U32 => unsigned(),
        Bool => ObjectBuilder::new().schema_type(Type::Boolean),
        Text => ObjectBuilder::new().schema_type(Type::String),
    };
    let plain = if when == Null {
        plain.schema_type(SchemaType::from_iter([Type::Integer, Type::Null]))
    } else {
        plain
    };
    plain.description(Some(description)).into()
}

impl Shape {
    fn schema(&self) -> RefOr<Schema> {
        let mut object = ObjectBuilder::new()
            .description(Some(self.description))
            .property(
                "type",
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .enum_values(Some([self.kind])),
            )
            .required("type");
        for f in self.fields.iter().copied().flatten() {
            object = object.property(f.0, field(*f));
            if f.1 != Absent {
                object = object.required(f.0);
            }
        }
        let mut object = object.build();
        if self.kind == "triggerAccepted"
            && let RefOr::T(Schema::Object(row)) = TriggerRow::schema()
        {
            for name in row.required {
                if !object.required.contains(&name) {
                    object.required.push(name);
                }
            }
            for (name, schema) in row.properties {
                object.properties.entry(name).or_insert(schema);
            }
        }
        RefOr::T(Schema::Object(object))
    }

    fn named(&self) -> (String, RefOr<Schema>) {
        (self.schema.to_owned(), self.schema())
    }
}

/// The union of `shapes`, told apart by `type`.
fn union<'a>(shapes: impl Iterator<Item = &'a Shape>, description: &str) -> RefOr<Schema> {
    let mut one = OneOfBuilder::new().description(Some(description));
    let mut mapping = Vec::new();
    for s in shapes {
        one = one.item(Ref::from_schema_name(s.schema));
        mapping.push((s.kind, format!("#/components/schemas/{}", s.schema)));
    }
    one.discriminator(Some(Discriminator::with_mapping("type", mapping)))
        .into()
}

fn component<T: ToSchema>(out: &mut Vec<(String, RefOr<Schema>)>) {
    out.push((T::name().into_owned(), T::schema()));
    T::schemas(out);
}

/// The components the shapes name.
fn components(out: &mut Vec<(String, RefOr<Schema>)>) {
    component::<Digits>(out);
    component::<Digits128>(out);
    component::<Signed>(out);
    component::<SignedLots>(out);
    component::<OrderSide>(out);
    component::<PositionSide>(out);
    component::<OrderStatus>(out);
    component::<Terminal>(out);
    component::<Liquidity>(out);
    component::<CancelReason>(out);
    component::<TriggerCancelReason>(out);
    component::<CloseReason>(out);
    component::<LiquidationState>(out);
    component::<LiquidationOutcome>(out);
    component::<PositionMode>(out);
    component::<TriggerRow>(out);
}

/// One report of `reports`.
pub(crate) struct Report;

impl PartialSchema for Report {
    fn schema() -> RefOr<Schema> {
        union(
            SHAPES.iter(),
            "One report, as the WebSocket order entry sends it: `type` says which. Prices are in ticks, quantities in lots and cash in cash quanta. A type or a field you do not know may come from a newer server: ignore it.",
        )
    }
}

impl ToSchema for Report {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("OrderReport")
    }

    fn schemas(out: &mut Vec<(String, RefOr<Schema>)>) {
        out.extend(SHAPES.iter().map(Shape::named));
        components(out);
    }
}

/// One row of `GET /api/v1/fills`.
pub(crate) struct FillReport;

impl PartialSchema for FillReport {
    fn schema() -> RefOr<Schema> {
        union(
            [&FILL, &ADL_CLOSE].into_iter(),
            "A `fill`, or with `adl=true` also an `adlClose`: `type` says which.",
        )
    }
}

impl ToSchema for FillReport {
    fn name() -> Cow<'static, str> {
        Cow::Borrowed("FillRow")
    }

    fn schemas(out: &mut Vec<(String, RefOr<Schema>)>) {
        out.extend([&FILL, &ADL_CLOSE].map(Shape::named));
        components(out);
    }
}
