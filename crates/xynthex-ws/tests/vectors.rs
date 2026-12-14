//! ADR 0015 decision 6: the Rust wire types decode and encode the golden
//! vectors of `frontend/test/vectors/ws-market.json` to the same values as
//! the TypeScript client.
//!
//! For every valid vector: the frame decodes, encodes back to the same
//! JSON, and its value in the vectors' normal form (unknown enumerated
//! names as `{"unknown": name}`, absent optional fields as `null`) equals
//! the vector's `expect`. Every invalid vector is refused. The encode back
//! keeps the decoding strict now that `Server` ignores unknown fields
//! (XM8-BE1): a field the type drops would not come back. An optional
//! field sent as `null` is absent, as in the TypeScript client. A frame of
//! another slice (order entry, XM4-15) is not a market data frame here.

use serde_json::{Map, Value, json};
use xynthex_ws::wire::{Server, names};

fn vectors() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/test/vectors/ws-market.json"
    );
    let text = std::fs::read_to_string(path).expect("the shared golden vectors");
    serde_json::from_str(&text).expect("JSON")
}

/// The vectors' normal form of a decoded frame.
fn normal(frame: &Server) -> Value {
    let mut v = serde_json::to_value(frame).expect("serializes");
    let Value::Object(map) = &mut v else {
        return v;
    };
    let known = |key: &str, list: &[&str], map: &mut Map<String, Value>| {
        if let Some(Value::String(s)) = map.get(key)
            && !list.contains(&s.as_str())
        {
            let s = s.clone();
            map.insert(key.to_owned(), json!({ "unknown": s }));
        }
    };
    known("kind", &names::KINDS, map);
    known("putCall", &names::PUT_CALL, map);
    known("status", &names::STATUSES, map);
    known("takerSide", &names::SIDES, map);
    known("phase", &names::PHASES, map);
    if let Some(Value::Array(levels)) = map.get_mut("levels") {
        for l in levels {
            if let Value::Object(l) = l {
                known("side", &names::SIDES, l);
            }
        }
    }
    if map.get("type") == Some(&json!("error")) {
        map.entry("id").or_insert(Value::Null);
        map.entry("instrument").or_insert(Value::Null);
    }
    v
}

/// The frame with its top level `null` fields dropped, on both sides of
/// the encode back: an optional field sent as `null` is absent once
/// decoded, and some absent fields encode as `null`.
fn without_nulls(frame: &Value) -> Value {
    match frame {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A field this side does not know is ignored (XM8-BE1), but an encode
/// back drops it, which the valid vectors' check catches.
#[test]
fn an_unknown_field_is_ignored() {
    let frame = json!({"type": "runStatus", "k": "1", "lagNs": "0", "lateCount": "0",
        "sealed": false, "later": "x"});
    let decoded: Server = serde_json::from_value(frame.clone()).expect("ignored");
    assert_ne!(serde_json::to_value(&decoded).unwrap(), frame);
}

#[test]
fn valid_vectors_decode_encode_and_match_their_expected_values() {
    let v = vectors();
    let mut checked = 0;
    for vector in v["valid"].as_array().expect("valid") {
        let name = vector["name"].as_str().unwrap_or("?");
        let frame = &vector["frame"];
        match serde_json::from_value::<Server>(frame.clone()) {
            Ok(decoded) => {
                assert_eq!(
                    &without_nulls(&serde_json::to_value(&decoded).expect("encodes")),
                    &without_nulls(frame),
                    "{name}: encodes back to the same frame"
                );
                assert_eq!(
                    &normal(&decoded),
                    &vector["expect"],
                    "{name}: expected value"
                );
                checked += 1;
            }
            Err(e) => {
                // Only another slice's frames (expected as `other`).
                assert_eq!(vector["expect"]["type"], json!("other"), "{name}: {e}");
            }
        }
    }
    assert!(checked >= 25, "the market data vectors were checked");
}

#[test]
fn invalid_vectors_are_refused() {
    let v = vectors();
    for vector in v["invalid"].as_array().expect("invalid") {
        let name = vector["name"].as_str().unwrap_or("?");
        assert!(
            serde_json::from_value::<Server>(vector["frame"].clone()).is_err(),
            "{name} must be refused"
        );
    }
}

#[test]
fn every_market_message_type_has_a_vector() {
    let v = vectors();
    let types: Vec<String> = v["valid"]
        .as_array()
        .expect("valid")
        .iter()
        .filter_map(|x| x["frame"]["type"].as_str().map(str::to_owned))
        .collect();
    for t in [
        "welcome",
        "error",
        "subscribed",
        "definitionsEnd",
        "instrumentDefinition",
        "instrumentStatus",
        "bookSnapshot",
        "bookDelta",
        "trade",
        "mark",
        "fundingRate",
        "indexValue",
        "optionForward",
        "fixing",
        "settlement",
        "refSnapshot",
        "releaseEnd",
        "heartbeat",
        "runStatus",
        "runEnded",
    ] {
        assert!(types.iter().any(|x| x == t), "{t} has a vector");
    }
}

#[test]
fn integers_above_2_pow_53_stay_strings() {
    let f = Server::RunEnded {
        feed_seq: xynthex_ws::wire::Digits(u64::MAX),
    };
    assert_eq!(
        f.to_json(),
        r#"{"type":"runEnded","feedSeq":"18446744073709551615"}"#
    );
}
