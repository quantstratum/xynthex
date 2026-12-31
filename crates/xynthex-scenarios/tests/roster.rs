//! The stored roster (ADR 0033 section 3).
#![allow(clippy::unwrap_used, reason = "a test")]

use serde_json::{Value, json};
use xynthex_scenarios::board;
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::roster::{
    ROSTER_FILE, RosterStore, apply, factory, keep_speed, restore_roster, stored_speed,
};
use xynthex_types::Decimal;
use xynthex_ws::RosterRefused;

fn live() -> RFullConfig {
    RFullConfig::live_market(7, 60)
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("xynthex-roster-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn at<'a>(actors: &'a mut Value, id: &str) -> &'a mut Value {
    let list = actors.as_array_mut().unwrap();
    list.iter_mut().find(|a| a["id"] == id).unwrap()
}

#[test]
fn the_factory_roster_is_the_live_market() {
    let actors = factory();
    // The base makers, the options maker and the base arbitrageur are not
    // in it; a maker of the futures is five agents.
    assert_eq!(actors.len(), 3 + 3 + 6 + 8 + 46 + 18);
    assert_eq!(apply(&actors, &live()).unwrap(), live());
    // As text too: what the file keeps is what the run gets.
    let text = serde_json::to_string(&actors).unwrap();
    let back: Vec<_> = serde_json::from_str(&text).unwrap();
    assert_eq!(apply(&back, &live()).unwrap(), live());
}

#[test]
fn a_kept_roster_starts_the_next_run_and_the_factory_one_comes_back() {
    let runs = dir("next");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let shown = store.show();
    assert_eq!(
        (&shown["revision"], &shown["source"]),
        (&json!("0"), &json!("factory"))
    );
    let mut actors = shown["actors"].clone();
    at(&mut actors, "mm-spot-2")["enabled"] = json!(false);
    at(&mut actors, "mm-fut-3")["name"] = json!("deep");
    at(&mut actors, "retail-1")["enabled"] = json!(false);
    at(&mut actors, "arb-parity-1")["actor"]["tau"] = json!("0.02");
    let kept = store.keep(0, Some(actors)).unwrap();
    assert_eq!(
        (&kept["revision"], &kept["source"]),
        (&json!("1"), &json!("stored"))
    );
    assert_eq!(kept["running"]["source"], "factory");

    let mut next = live();
    assert_eq!(
        restore_roster(&mut next, &runs).unwrap(),
        "roster of revision 1"
    );
    let (m, t) = (next.market.unwrap(), next.takers.clone().unwrap());
    assert_eq!(m.linear_makers.spot.as_slice().len(), 2);
    assert_eq!((t.noise.len(), next.noise_traders), (45, 45));
    assert_eq!(t.parity[0].tau, Decimal::new(2, 2));
    next.validate_serve().unwrap();

    let store = RosterStore::open(&next, &runs).unwrap();
    assert_eq!(store.show()["running"]["revision"], "1");
    assert_eq!(store.show()["running"]["source"], "stored");
    let mut seen = board::actors(&next);
    store.name(&mut seen, &next);
    let named = |id: &str| -> Vec<&str> {
        let of = seen.iter().filter(|a| a.entry.as_deref() == Some(id));
        of.map(|a| a.name.as_str()).collect()
    };
    assert_eq!(
        named("mm-fut-3"),
        ["deep.f1", "deep.f2", "deep.f3", "deep.f4", "deep.f5"]
    );
    assert_eq!(named("retail-2"), ["retail-2"]);
    assert_eq!(named("mm-spot-3"), ["mm-spot-3"]);
    assert!(named("retail-1").is_empty());
    // Every actor but the nine that every run has is in the roster.
    assert_eq!(seen.iter().filter(|a| a.entry.is_none()).count(), 9);

    // Another administrator read revision 0.
    assert_eq!(store.keep(0, None), Err(RosterRefused::Stale));
    let back = store.keep(1, None).unwrap();
    assert_eq!(
        (&back["revision"], &back["source"]),
        (&json!("2"), &json!("factory"))
    );
    let mut after = live();
    assert_eq!(restore_roster(&mut after, &runs), None);
    assert_eq!(after, live());
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn a_roster_that_cannot_run_is_refused_by_name() {
    let runs = dir("refused");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let all = store.show()["actors"].clone();
    let refused = |change: &dyn Fn(&mut Value)| {
        let mut actors = all.clone();
        change(&mut actors);
        match store.keep(0, Some(actors)) {
            Err(RosterRefused::Invalid { actor, reason }) => (actor.unwrap_or_default(), reason),
            other => panic!("{other:?}"),
        }
    };
    let set = |id: &'static str, field: &'static str, value: Value| {
        refused(&move |a| at(a, id)["actor"][field] = value.clone())
    };
    for (id, field, value) in [
        ("mm-spot-2", "levels", json!(500)),
        ("retail-1", "meanGapNs", json!(1)),
        ("retail-1", "option", json!(1_000)),
        ("limit-1", "bandBps", json!(501)),
        ("arb-parity-1", "package", json!("0.05")),
        ("arb-parity-1", "package", json!("9999999999999999")),
        ("arb-relation-1", "ordersNs", json!(0)),
        ("value-1", "exitBps", json!(9)),
        ("arb-parity-1", "scanNs", json!(0)),
        ("arb-parity-1", "scanNs", json!(999_999)),
        ("arb-relation-1", "scanNs", json!(0)),
        ("arb-relation-1", "scanNs", json!(999_999)),
        ("arb-relation-1", "scanNs", json!(86_400_000_000_001_u64)),
        ("arb-parity-1", "tau", json!("-0.01")),
        ("arb-relation-1", "tau", json!("-0.01")),
        ("arb-relation-1", "tau", json!("1000000.01")),
    ] {
        assert_eq!(set(id, field, value).0, id, "{field}");
    }
    let spread = all
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "mm-spot-2")
        .unwrap();
    let spread = spread["actor"]["halfSpread"].clone();
    let twins = set("mm-spot-3", "halfSpread", spread);
    assert_eq!(twins.0, "mm-spot-3");
    assert!(twins.1.contains("mm-spot-2 has the same one"), "{twins:?}");
    let base = set("mm-perp-2", "halfSpread", json!("0.0001"));
    assert_eq!(base.0, "mm-perp-2");
    assert!(
        base.1
            .contains("1 bps is the one of the market maker every run has"),
        "{base:?}"
    );
    // Rules over several actors name none.
    let quiet = refused(&|a| {
        for x in a.as_array_mut().unwrap() {
            if x["actor"]["type"] == "retail" {
                x["enabled"] = json!(false);
            }
        }
    });
    assert!(quiet.1.contains("retail"), "{quiet:?}");
    let name = refused(&|a| at(a, "limit-1")["name"] = json!("limit-2"));
    assert!(name.1.starts_with("name"), "{name:?}");
    refused(&|a| at(a, "limit-1")["extra"] = json!(1));
    assert!(!runs.join(ROSTER_FILE).exists(), "a refusal writes nothing");
    std::fs::remove_dir_all(runs).unwrap();
}

fn desk(id: &str) -> Value {
    json!({ "id": id, "name": id, "enabled": true, "actor": {
        "type": "desk",
        "books": ["spot", "future", "option"],
        "linear": {
            "levels": 3, "step": 5, "size": "0.5", "limit": "20",
            "halfSpread": "0.00035", "skew": "0.0005",
            "requoteMove": "0.0001", "refillNs": 100_000_000
        },
        "options": {
            "size": 10, "halfSpread": "0.015", "skew": "0.02", "limit": 100,
            "requoteMove": "0.001", "requoteNs": 5_000_000_000_u64
        },
        "hedge": { "book": "future", "band": "1", "limit": "30", "gapNs": 1_000_000_000 }
    }})
}

/// ADR 0034: a maker of several books is kept, runs, and is named and
/// listed by its entry.
#[test]
fn a_maker_of_several_books_is_kept_and_listed() {
    let runs = dir("desk");
    let store = RosterStore::open(&live(), &runs).unwrap();
    assert_eq!(store.show()["limits"]["activeDesks"], 8);
    let mut all = store.show()["actors"].clone();
    let mut one = desk("mm-desk-1");
    one["name"] = json!("cross");
    all.as_array_mut().unwrap().push(one.clone());
    let mut off = desk("mm-desk-2");
    off["enabled"] = json!(false);
    all.as_array_mut().unwrap().push(off);
    let kept = store.keep(0, Some(all)).unwrap();
    let last = kept["actors"].as_array().unwrap().iter().rev().nth(1);
    assert_eq!(last.unwrap(), &one, "as it was sent");

    let mut next = live();
    restore_roster(&mut next, &runs).unwrap();
    next.validate_serve().unwrap();
    assert_eq!(next.desks.len(), 1, "the one that is on");
    assert_eq!(next.clone().with_desks(Vec::new()), live());
    let store = RosterStore::open(&next, &runs).unwrap();
    assert_eq!(store.show()["running"]["source"], "stored");
    let mut seen = board::actors(&next);
    store.name(&mut seen, &next);
    let line = seen
        .iter()
        .find(|a| a.entry.as_deref() == Some("mm-desk-1"))
        .unwrap();
    assert_eq!(
        (line.name.as_str(), line.kind, line.book.as_str()),
        ("cross", "Desk", "Spot, Futures, Options")
    );
    assert_eq!(line.id, 11_001);
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn a_maker_of_several_books_that_cannot_run_is_refused() {
    let runs = dir("desk-refused");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let all = store.show()["actors"].clone();
    let refused = |more: Vec<Value>| {
        let mut actors = all.clone();
        actors.as_array_mut().unwrap().extend(more);
        match store.keep(0, Some(actors)) {
            Err(RosterRefused::Invalid { actor, reason }) => (actor.unwrap_or_default(), reason),
            other => panic!("{other:?}"),
        }
    };
    let with = |at: &str, value: Value| {
        let mut one = desk("d");
        *one.pointer_mut(&format!("/actor{at}")).unwrap() = value;
        one
    };
    for (at, value, why) in [
        ("/books", json!([]), "at least one"),
        ("/linear", Value::Null, "missing"),
        ("/options", Value::Null, "missing"),
        ("/books", json!(["option"]), "none is chosen"),
        ("/linear/levels", json!(21), "levels"),
        ("/linear/size", json!("0.005"), "whole lots"),
        ("/options/requoteNs", json!(1), "requote"),
        ("/hedge/band", json!("31"), "band"),
        ("/hedge/gapNs", json!(0), "between hedges"),
        // The rule of every maker of a book.
        ("/linear/halfSpread", json!("0.0001"), "every run has"),
        ("/options/halfSpread", json!("0.02"), "every run has"),
    ] {
        let said = refused(vec![with(at, value)]);
        assert_eq!(said.0, "d", "{at}");
        assert!(said.1.contains(why), "{at}: {said:?}");
    }
    let mut twin = desk("e");
    twin["actor"]["linear"]["halfSpread"] = json!("0.00045");
    let said = refused(vec![desk("d"), twin]);
    assert_eq!(said.0, "e");
    assert!(
        said.1.contains("d has the same one on the options"),
        "{said:?}"
    );
    // Against a maker of one book, the later one is named.
    let spot = all
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "mm-spot-2");
    let taken = spot.unwrap()["actor"]["halfSpread"].clone();
    let said = refused(vec![with("/linear/halfSpread", taken)]);
    assert!(said.1.contains("mm-spot-2 has the same one"), "{said:?}");
    // How many: nine on, and seventeen at all.
    let many = |n: usize, on: bool| {
        (0..n)
            .map(|k| {
                let mut x = desk(&format!("d{k}"));
                x["enabled"] = json!(on);
                x["actor"]["linear"]["halfSpread"] = json!(format!("0.000{}", 35 + 10 * k));
                x["actor"]["options"]["halfSpread"] = json!(format!("0.0{}", 150 + 11 * k));
                x
            })
            .collect::<Vec<_>>()
    };
    let said = refused(many(9, true));
    assert!(said.1.contains("more than 8 active"), "{said:?}");
    let said = refused(many(17, false));
    assert!(said.1.contains("16"), "{said:?}");
    let mut most = all.clone();
    most.as_array_mut().unwrap().extend(many(16, false));
    store.keep(0, Some(most)).unwrap();
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn an_arbitrageur_at_the_bounds_of_its_edge_and_scan_is_kept() {
    let runs = dir("bounds");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let mut all = store.show()["actors"].clone();
    for id in ["arb-parity-1", "arb-relation-1"] {
        at(&mut all, id)["actor"]["scanNs"] = json!(1_000_000);
        at(&mut all, id)["actor"]["tau"] = json!("1000000");
    }
    store.keep(0, Some(all)).unwrap();
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn a_damaged_file_starts_the_factory_roster_and_says_so() {
    let runs = dir("damaged");
    let path = runs.join(ROSTER_FILE);
    let invalid = json!({ "version": 1, "revision": 4, "actors": [] }).to_string();
    for text in ["{", r#"{"version":2,"revision":1,"actors":null}"#, &invalid] {
        std::fs::write(&path, text).unwrap();
        let mut cfg = live();
        let said = restore_roster(&mut cfg, &runs).unwrap();
        assert!(said.starts_with("WARNING"), "{said}");
        assert_eq!(cfg, live());
        let shown = RosterStore::open(&cfg, &runs).unwrap().show();
        assert!(shown["problem"].is_string(), "{text}");
        assert_eq!(shown["running"]["source"], "factory");
    }
    std::fs::rename(&path, runs.join("roster.json.bad")).unwrap();
    let shown = RosterStore::open(&live(), &runs).unwrap().show();
    assert!(shown["problem"].as_str().unwrap().contains("set aside"));
    // Another population is not replaced.
    let mut plain = RFullConfig::seconds(7, 60);
    assert_eq!(restore_roster(&mut plain, &runs), None);
    assert!(RosterStore::open(&plain, &runs).is_none());
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn the_speed_is_kept_within_its_bounds() {
    let runs = dir("speed");
    assert_eq!(stored_speed(&runs), Ok(None));
    keep_speed(&runs, Decimal::new(5, 1));
    assert_eq!(stored_speed(&runs), Ok(Some(Decimal::new(5, 1))));
    keep_speed(&runs, Decimal::from(500));
    assert_eq!(stored_speed(&runs), Ok(Some(Decimal::new(5, 1))));
    // A file that cannot be used says why.
    for (text, why) in [
        ("{", "damaged"),
        (r#"{"version":1}"#, "damaged"),
        (r#"{"version":1,"k":"fast"}"#, "damaged"),
        (r#"{"version":2,"k":"1"}"#, "another version"),
        (r#"{"version":1,"k":"500"}"#, "out of its range"),
    ] {
        std::fs::write(runs.join("speed.json"), text).unwrap();
        let said = stored_speed(&runs).unwrap_err();
        assert!(said.contains(why), "{text}: {said}");
    }
    std::fs::remove_dir_all(runs).unwrap();
}
