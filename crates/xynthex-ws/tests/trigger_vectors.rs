//! XM8-15b, ADR 0015 decision 6 for trigger orders: the Rust wire types
//! decode and encode `frontend/test/vectors/ws-triggers.json` to the same
//! values as the TypeScript client.

use serde_json::{Map, Value, json};
use xynthex_ws::wire_orders::{OrderClient, OrderServer, names};

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/test/vectors/ws-triggers.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("the shared vectors")).expect("JSON")
}

fn known(map: &mut Map<String, Value>, key: &str, list: &[&str]) {
    if let Some(Value::String(s)) = map.get(key)
        && !list.contains(&s.as_str())
    {
        let s = s.clone();
        map.insert(key.to_owned(), json!({ "unknown": s }));
    }
}

/// A trigger row's enumerated names, as the TypeScript client keeps them.
fn row(map: &mut Map<String, Value>) {
    known(map, "side", &names::SIDES);
    known(map, "source", &names::TRIGGER_SOURCES);
    known(map, "op", &names::TRIGGER_OPS);
    known(map, "ordType", &["limit", "market"]);
    known(map, "tif", &["gtc", "ioc", "fok", ""]);
}

fn normal(frame: &OrderServer) -> Value {
    let mut v = serde_json::to_value(frame).expect("serializes");
    let Value::Object(map) = &mut v else { return v };
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match kind.as_str() {
        "triggerAccepted" => row(map),
        "openTrigger" => {
            row(map);
            known(map, "status", &names::TRIGGER_STATUSES);
        }
        "triggerRejected" => known(map, "reason", &names::TRIGGER_REJECT_REASONS),
        "triggerCancelled" => known(map, "reason", &names::TRIGGER_CANCEL_REASONS),
        "accountSnapshot" => {
            // The TypeScript client reads an absent list as empty.
            let rows = map.entry("triggers").or_insert_with(|| json!([]));
            if let Value::Array(rows) = rows {
                for r in rows {
                    if let Value::Object(m) = r {
                        row(m);
                    }
                }
            }
        }
        _ => {}
    }
    v
}

#[test]
fn trigger_vectors_decode_encode_and_match() {
    let v = vectors();
    let mut types = std::collections::BTreeSet::new();
    for x in v["valid"].as_array().expect("valid") {
        let name = x["name"].as_str().unwrap_or("?");
        let decoded: OrderServer =
            serde_json::from_value(x["frame"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            serde_json::to_value(&decoded).expect("encodes"),
            x["frame"],
            "{name}"
        );
        assert_eq!(normal(&decoded), x["expect"], "{name}");
        types.insert(x["frame"]["type"].as_str().unwrap_or("?").to_owned());
    }
    for t in [
        "triggerAccepted",
        "triggerRejected",
        "triggerFired",
        "triggerCancelled",
        "triggerDeferred",
        "accountSnapshot",
        "openTrigger",
    ] {
        assert!(types.contains(t), "{t}");
    }
    for x in v["invalid"].as_array().expect("invalid") {
        let name = x["name"].as_str().unwrap_or("?");
        assert!(
            serde_json::from_value::<OrderServer>(x["frame"].clone()).is_err(),
            "{name}"
        );
    }
    for r in v["requests"].as_array().expect("requests") {
        let name = r["name"].as_str().unwrap_or("?");
        let m: OrderClient =
            serde_json::from_value(r["message"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            serde_json::to_value(&m).expect("encodes"),
            r["message"],
            "{name}"
        );
    }
}

/// Every core trigger enum value has a wire name in the known lists; the
/// render functions match the core enums with no wildcard.
#[test]
fn every_trigger_variant_has_a_wire_name() {
    use xynthex_core::triggers::{TriggerCancelReason, TriggerOp, TriggerReject, TriggerSource};
    use xynthex_ws::render::{trigger_cancel_reason, trigger_op, trigger_reject, trigger_source};
    for s in [
        TriggerSource::Last,
        TriggerSource::Mark,
        TriggerSource::Index,
    ] {
        assert!(names::TRIGGER_SOURCES.contains(&trigger_source(s)));
    }
    for o in [TriggerOp::AtOrAbove, TriggerOp::AtOrBelow] {
        assert!(names::TRIGGER_OPS.contains(&trigger_op(o)));
    }
    let cancels = [
        TriggerCancelReason::Requested,
        TriggerCancelReason::Liquidation,
        TriggerCancelReason::ReduceOnly,
        TriggerCancelReason::Oco,
        TriggerCancelReason::Expired,
        TriggerCancelReason::SessionClosed,
    ];
    for c in cancels {
        assert!(names::TRIGGER_CANCEL_REASONS.contains(&trigger_cancel_reason(c)));
    }
    assert_eq!(cancels.len(), names::TRIGGER_CANCEL_REASONS.len());
    let rejects = [
        TriggerReject::UnknownAccount,
        TriggerReject::UnknownInstrument,
        TriggerReject::Invalid,
        TriggerReject::DuplicateClOrdId,
        TriggerReject::UnknownTrigger,
        TriggerReject::NotOwner,
        TriggerReject::Session,
        TriggerReject::QuantityOutOfRange,
        TriggerReject::PositionSide,
    ];
    for r in rejects {
        assert!(names::TRIGGER_REJECT_REASONS.contains(&trigger_reject(r)));
    }
    assert_eq!(rejects.len(), names::TRIGGER_REJECT_REASONS.len());
}

/// The edge renders real core trigger events, as the hub stores them, to
/// the vectors' frames: the file is what the server sends, not only what
/// the types can carry.
#[test]
fn real_trigger_events_render_to_the_vectors() {
    use xynthex_core::orders::{Owner, Side, Tif};
    use xynthex_core::triggers::{
        PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerEvent, TriggerId, TriggerOp,
        TriggerReject, TriggerSource,
    };
    use xynthex_core::venue::VenueOutput;
    use xynthex_gateway::registry::RequestRef;
    use xynthex_gateway::reports::Record;
    use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, SessionId, SimTime, Ticks};

    let account = AccountId(1);
    let place = |id: u64, cl: u64| -> PlaceTrigger {
        let (side, qty, source, op, level, child, reduce_only, oco) = if id == 4 {
            (
                Side::Sell,
                2,
                TriggerSource::Mark,
                TriggerOp::AtOrBelow,
                95_000,
                TriggerChild::Limit {
                    price: Ticks(94_000),
                    tif: Tif::Ioc,
                },
                true,
                Some(9),
            )
        } else {
            (
                Side::Buy,
                1,
                TriggerSource::Last,
                TriggerOp::AtOrAbove,
                105_000,
                TriggerChild::Market,
                false,
                None,
            )
        };
        PlaceTrigger {
            owner: Owner::Session(SessionId(3)),
            account,
            cl_ord_id: ClOrdId(cl),
            instrument: InstrumentId(42),
            side,
            qty: Lots(qty),
            source,
            op,
            level: Ticks(level),
            child,
            reduce_only,
            oco,
            leg: None,
        }
    };
    let answer = Some(RequestRef {
        opaque: b"ws:15".to_vec(),
        ..RequestRef::default()
    });
    let cases: Vec<(&str, TriggerEvent, bool)> = vec![
        (
            "trigger_accepted",
            TriggerEvent::Accepted {
                id: TriggerId(4),
                trigger: place(4, 77),
            },
            true,
        ),
        (
            "trigger_accepted_market",
            TriggerEvent::Accepted {
                id: TriggerId(5),
                trigger: place(5, 78),
            },
            true,
        ),
        (
            "trigger_rejected",
            TriggerEvent::Rejected {
                account,
                cl_ord_id: ClOrdId(77),
                reason: TriggerReject::DuplicateClOrdId,
            },
            true,
        ),
        (
            "trigger_fired",
            TriggerEvent::Fired {
                id: TriggerId(4),
                account,
                child: ClOrdId(77),
                qty: Lots(2),
            },
            false,
        ),
        (
            "trigger_cancelled",
            TriggerEvent::Cancelled {
                id: TriggerId(4),
                account,
                reason: TriggerCancelReason::SessionClosed,
            },
            false,
        ),
        (
            "trigger_cancelled_requested",
            TriggerEvent::Cancelled {
                id: TriggerId(5),
                account,
                reason: TriggerCancelReason::Requested,
            },
            true,
        ),
        (
            "trigger_deferred",
            TriggerEvent::Deferred { id: TriggerId(4) },
            false,
        ),
    ];
    let v = vectors();
    let valid = v["valid"].as_array().expect("valid");
    for (name, event, response) in cases {
        let record = Record {
            acct_seq: 21,
            seq: 340,
            index: 2,
            t: SimTime(1_806_048_000_000_000_000),
            output: VenueOutput::Trigger(event),
            owner_session: 3,
            requesting_session: response.then_some(SessionId(3)),
            request_ref: if response { answer.clone() } else { None },
            as_of: None,
            position_side: None,
            legs: None,
            trigger: None,
            expired: false,
        };
        let frame = xynthex_ws::render::record(&record, false, &|_| None)
            .unwrap_or_else(|| panic!("{name}: rendered"));
        let want = valid
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("{name}: in the vectors"));
        assert_eq!(
            serde_json::to_value(&frame).expect("json"),
            want["frame"],
            "{name}"
        );
    }
}

/// QA N164: a trigger child the venue refuses has no request of its own;
/// its `orderRejected` names the instrument, side and leg of its trigger.
/// It said instrument 0, a buy, whatever they were.
#[test]
fn a_refused_child_names_its_triggers_instrument() {
    use xynthex_core::orders::{Owner, Side};
    use xynthex_core::triggers::{PlaceTrigger, TriggerChild, TriggerId, TriggerOp, TriggerSource};
    use xynthex_core::venue::VenueOutput;
    use xynthex_gateway::reports::Record;
    use xynthex_types::{AccountId, ClOrdId, InstrumentId, Lots, SessionId, SimTime, Ticks};
    let record = Record {
        acct_seq: 21,
        seq: 340,
        index: 2,
        t: SimTime(1_806_048_000_000_000_000),
        output: VenueOutput::Core(xynthex_core::outputs::CoreOutput::Rejected {
            owner: Owner::Session(SessionId(3)),
            cl_ord_id: ClOrdId(77),
            reason: xynthex_core::outputs::RejectReason::NotActive,
        }),
        owner_session: 3,
        requesting_session: None,
        request_ref: None,
        as_of: None,
        position_side: None,
        legs: None,
        trigger: Some(xynthex_gateway::reports::OpenTrigger {
            id: TriggerId(4),
            owner_session: 3,
            trigger: PlaceTrigger {
                owner: Owner::Session(SessionId(3)),
                account: AccountId(1),
                cl_ord_id: ClOrdId(77),
                instrument: InstrumentId(42),
                side: Side::Sell,
                qty: Lots(2),
                source: TriggerSource::Last,
                op: TriggerOp::AtOrBelow,
                level: Ticks(100),
                child: TriggerChild::Market,
                reduce_only: false,
                oco: None,
                leg: Some(xynthex_core::ledger::PositionSide::Long),
            },
        }),
        expired: false,
    };
    let frame = xynthex_ws::render::record(&record, false, &|_| None).expect("rendered");
    let v = serde_json::to_value(&frame).expect("json");
    assert_eq!(v["type"], "orderRejected");
    assert_eq!(
        (&v["instrument"], &v["side"], &v["positionSide"]),
        (&42.into(), &"sell".into(), &"long".into())
    );
}
