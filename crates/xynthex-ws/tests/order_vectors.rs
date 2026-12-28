//! ADR 0015 decision 6 for order entry: the Rust wire types decode and
//! encode `frontend/test/vectors/ws-orders.json` to the same values as the
//! TypeScript client.

use serde_json::{Map, Value, json};
use xynthex_ws::wire_orders::{OrderClient, OrderServer, names};

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/test/vectors/ws-orders.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).expect("the shared vectors")).expect("JSON")
}

fn normal(frame: &OrderServer) -> Value {
    let mut v = serde_json::to_value(frame).expect("serializes");
    fn known(map: &mut Map<String, Value>, key: &str, list: &[&str]) {
        if let Some(Value::String(s)) = map.get(key)
            && !list.contains(&s.as_str())
        {
            let s = s.clone();
            map.insert(key.to_owned(), json!({ "unknown": s }));
        }
    }
    fn reason(map: &mut Map<String, Value>) {
        const S1: [&str; 36] = [
            "UnknownInstrument",
            "NotActive",
            "DuplicateClOrdId",
            "QuantityOutOfRange",
            "ZeroPrice",
            "ZeroQuantity",
            "RateLimited",
            "InsufficientCollateral",
            "AdmissionOther",
            "NoOppositePrice",
            "CollarOverflow",
            "OrderIdExhausted",
            "BookRefused",
            "PriceBand",
            "LeafRefused",
            "UnknownOrder",
            "NotOwner",
            "SessionNotOpen",
            "SessionAccountMismatch",
            "IngressFull",
            "SessionLimit",
            "InvalidClOrdId",
            "InvalidPrice",
            "InvalidQuantity",
            "UnknownOrderRef",
            "Unsupported",
            "RunEnded",
            "NotLoggedOn",
            "NotAuthorized",
            "UnknownAccount",
            "NotExternal",
            "ReduceOnly",
            "PostOnlyWouldCross",
            "PositionSide",
            "ReduceOnlyWouldIncrease",
            "InvalidDisplayQty",
        ];
        known(map, "reason", &S1);
    }
    let Value::Object(map) = &mut v else { return v };
    known(map, "side", &names::SIDES);
    known(map, "status", &names::STATUSES);
    known(map, "terminal", &names::TERMINALS);
    known(map, "liquidity", &names::LIQUIDITY);
    known(map, "cod", &names::CODS);
    known(map, "state", &names::STATES);
    known(map, "outcome", &names::OUTCOMES);
    known(map, "closeReason", &names::CLOSE_REASONS);
    if map.get("cancelReason").is_some_and(Value::is_string) {
        known(map, "cancelReason", &names::CANCEL_REASONS);
    }
    if map.get("type").and_then(Value::as_str) == Some("positionModeRejected") {
        known(map, "reason", &names::POSITION_MODE_REJECT_REASONS);
    } else {
        reason(map);
    }
    // The TypeScript client reads absent snapshot triggers as `[]`
    // (XM8-15b).
    if map.get("type").and_then(Value::as_str) == Some("accountSnapshot")
        && !map.contains_key("triggers")
    {
        map.insert("triggers".to_owned(), json!([]));
    }
    // The TypeScript client reads an absent fee as `null` (unknown).
    if map.get("type").and_then(Value::as_str) == Some("fill") && !map.contains_key("fee") {
        map.insert("fee".to_owned(), Value::Null);
    }
    v
}

#[test]
fn order_vectors_decode_encode_and_match() {
    let v = vectors();
    let mut n = 0;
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
        n += 1;
    }
    assert!(n >= 20);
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

/// I28 on the Rust side: every core variant of an enumerated field has a
/// wire name in the known list, and the shared vectors use it. The
/// rendering matches the core enums with no wildcard, so a new variant
/// fails to compile there until it has a name; these lists come from the
/// same exhaustive functions.
#[test]
fn every_core_variant_has_a_wire_name_and_a_vector() {
    use xynthex_core::liquidation::Outcome;
    use xynthex_core::outputs::CancelReason;
    use xynthex_core::sessions::CloseReason;
    use xynthex_ws::render::{cancel_reason, close_reason, outcome};
    // Each array names every variant; `exhaustive_*` below fail to compile
    // when a variant is added and the array is not extended.
    const fn exhaustive_outcome(o: Outcome) -> usize {
        match o {
            Outcome::Recovered => 0,
            Outcome::Open => 1,
            Outcome::Uncovered => 2,
            Outcome::PlanUnavailable => 3,
            Outcome::ClosedCovered => 4,
            Outcome::ClosedByAdl => 5,
        }
    }
    const fn exhaustive_close(c: CloseReason) -> usize {
        match c {
            CloseReason::Logout => 0,
            CloseReason::Disconnect => 1,
            CloseReason::HeartbeatTimeout => 2,
            CloseReason::SlowConsumer => 3,
            CloseReason::Operator => 4,
        }
    }
    let outcomes = [
        Outcome::Recovered,
        Outcome::Open,
        Outcome::Uncovered,
        Outcome::PlanUnavailable,
        Outcome::ClosedCovered,
        Outcome::ClosedByAdl,
    ];
    assert!(
        outcomes
            .iter()
            .enumerate()
            .all(|(i, o)| exhaustive_outcome(*o) == i)
    );
    let closes = [
        CloseReason::Logout,
        CloseReason::Disconnect,
        CloseReason::HeartbeatTimeout,
        CloseReason::SlowConsumer,
        CloseReason::Operator,
    ];
    assert!(
        closes
            .iter()
            .enumerate()
            .all(|(i, c)| exhaustive_close(*c) == i)
    );
    let cancels = [
        CancelReason::Requested,
        CancelReason::IocRemainder,
        CancelReason::EngineAbort,
        CancelReason::ResidualRefused,
        CancelReason::SelfTradePrevention,
        CancelReason::MassCancel,
        CancelReason::Liquidation,
        CancelReason::AutoDeleverage,
        CancelReason::ReplaceRejected,
        CancelReason::SessionClose,
        CancelReason::ReduceOnly,
        CancelReason::PriceBand,
    ];
    let text = serde_json::to_string(&vectors()).expect("JSON");
    for o in outcomes {
        assert!(names::OUTCOMES.contains(&outcome(o)), "{o:?}");
        assert!(
            text.contains(&format!("\"{}\"", outcome(o))),
            "a vector uses {o:?}"
        );
    }
    for c in closes {
        assert!(names::CLOSE_REASONS.contains(&close_reason(c)), "{c:?}");
    }
    for c in cancels {
        assert!(names::CANCEL_REASONS.contains(&cancel_reason(c)), "{c:?}");
    }
    // Plus `expired`: the edge's name of a settlement's cancel, a core
    // `MassCancel` of an expiry input (ADR 0025).
    assert!(names::CANCEL_REASONS.contains(&"expired"));
    assert_eq!(cancels.len() + 1, names::CANCEL_REASONS.len());
    // Plus `takenOver`: the edge's name of a takeover's close, a core
    // `Logout` (gateway.md 5.2 step 2a).
    assert!(names::CLOSE_REASONS.contains(&xynthex_ws::order_conn::TAKEN_OVER));
    assert!(text.contains("\"takenOver\""), "a vector uses takenOver");
    assert_eq!(closes.len() + 1, names::CLOSE_REASONS.len());
    assert_eq!(
        outcomes.len() + 1,
        names::OUTCOMES.len(),
        "plus `none` on Started"
    );
}

/// XM8-14 (review finding 6): a server frame with a field this build does
/// not know still decodes, as `Server` does: a later field must not break
/// an older client. The vector round trips above stay strict.
#[test]
fn a_later_field_does_not_break_a_server_frame() {
    let v = vectors();
    let fill = v["valid"]
        .as_array()
        .expect("valid")
        .iter()
        .find(|x| x["name"] == "fill")
        .expect("the fill vector");
    let mut frame = fill["frame"].clone();
    frame["later"] = json!("a field from a newer server");
    let decoded: OrderServer = serde_json::from_value(frame).expect("decodes");
    assert_eq!(
        serde_json::to_value(&decoded).expect("encodes"),
        fill["frame"]
    );
}
