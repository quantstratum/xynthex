//! The stored roster (ADR 0033 section 3).
#![allow(clippy::unwrap_used, reason = "a test")]

use serde_json::{Value, json};
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::{CarryIn, CarryLegsIn, CarrySettled};
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_scenarios::board;
use xynthex_scenarios::rfull::{RFullConfig, Reserves, initial_listing};
use xynthex_scenarios::roster::{
    self, MAX_ORDERS, ROSTER_FILE, RosterStore, apply, factory, keep_speed, orders_a_second,
    restore_roster, stored_speed,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};
use xynthex_ws::RosterRefused;

#[path = "support/before_depth.rs"]
mod before_depth;

fn live() -> RFullConfig {
    RFullConfig::hosted_market(7, 60)
}

/// The live market as `serve` starts it, with the reserve accounts.
fn hosted() -> RFullConfig {
    RFullConfig {
        reserves: Reserves::LIVE,
        ..live()
    }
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

/// ADR 0034: the options desk by its name and its settings, with the half
/// spread no other maker of the options has.
#[test]
fn the_factory_roster_has_a_market_maker_on_the_options() {
    let mut actors = serde_json::to_value(factory()).unwrap();
    let desk = at(&mut actors, "mm-options-2")["actor"].clone();
    assert_eq!(
        desk,
        json!({
            "type": "desk", "books": ["option"], "linear": null,
            "options": {
                "size": 5, "halfSpread": "0.004", "skew": "0.004", "limit": 25,
                "requoteMove": "0.0005", "requoteNs": 5_000_000_000_u64,
            },
            "hedge": { "book": "future", "band": "2", "limit": "50", "gapNs": 1_000_000_000 },
        })
    );
    let base = live().market.unwrap().options_half_spread;
    assert!(base > "0.004".parse::<Decimal>().unwrap());
}

/// ADR 0035: the arbitrageurs are of the perpetual basis and of cash and
/// carry. None is of parity, which finds something only while the mark of a
/// future is outside its quotes.
#[test]
fn the_factory_arbitrageurs_trade_the_linear_books() {
    let actors = serde_json::to_value(factory()).unwrap();
    let all = actors.as_array().unwrap().iter().map(|a| &a["actor"]);
    let of = |kind: &str| -> Vec<String> {
        let own = all.clone().filter(|a| a["type"] == kind);
        own.map(|a| a["relations"][0].as_str().unwrap_or_default().to_owned())
            .collect()
    };
    assert!(of("parity").is_empty());
    let (basis, carry) = ("perpBasis", "cashAndCarry");
    assert_eq!(
        of("relation"),
        [basis, carry, carry, basis, carry, carry, basis]
    );
}

/// The admin panel warns when the inventory limits on a future add up to less
/// than 250,000 lots (`frontend/src/admin/roster.ts`, ADR 0014 section 4.2): the
/// limit it adds for the maker every future has, and that the factory roster,
/// whose only maker of several books quotes no future, is well over it.
#[test]
fn the_factory_makers_of_a_future_hold_enough() {
    let base = xynthex_scenarios::rfull::agent_params(SimDuration(1_000_000_000)).linear;
    assert_eq!(base.limit, 10_000);
    let actors = serde_json::to_value(factory()).unwrap();
    let mut lots = base.limit;
    for a in actors.as_array().unwrap() {
        let of = &a["actor"];
        if of["type"] == "maker" && of["book"] == "future" {
            lots += of["limit"].as_u64().unwrap() + of["pastLimit"].as_u64().unwrap();
        }
        assert!(of["type"] != "desk" || of["linear"].is_null(), "{of}");
    }
    assert_eq!(lots, 1_031_200);
}

#[test]
fn the_factory_roster_is_the_live_market() {
    let actors = factory();
    // The base makers and the options maker are not in it; a maker of the
    // futures is five agents.
    assert_eq!(actors.len(), 3 + 3 + 6 + 1 + 7 + 52 + 18);
    assert_eq!(apply(&actors, &live()).unwrap(), live());
    // As text too: what the file keeps is what the run gets.
    let text = serde_json::to_string(&actors).unwrap();
    let back: Vec<_> = serde_json::from_str(&text).unwrap();
    assert_eq!(apply(&back, &live()).unwrap(), live());
}

/// ADR 0035: a roster stored before it has no weight of the fair price and no
/// lots past a limit. It
/// runs its own actors, as they were; its maker of the options keeps the marks
/// inside its quotes (QA N251), which is what version 25 records of it.
#[test]
fn a_roster_stored_before_the_fair_price_keeps_its_actors() {
    use xynthex_scenarios::desks::DeskLayout;
    use xynthex_scenarios::run_files::{
        RFULL_CONFIG_SCHEMA_MARKET_FAIR, fingerprint_input, rfull_config_of, rfull_manifest,
    };
    let before = RFullConfig::live_market(7, 60).with_desks(vec![DeskLayout::LIVE_OPTIONS]);
    let mut stored = serde_json::to_value(roster::of(&before)).unwrap();
    for a in stored.as_array_mut().unwrap() {
        if a["actor"]["type"] == "maker" {
            let of = a["actor"].as_object_mut().unwrap();
            assert_eq!(of.remove("fairWeight"), Some(json!("0")));
            assert_eq!(of.remove("pastLimit"), Some(json!(0)));
        }
    }
    let actors: Vec<roster::Entry> = serde_json::from_value(stored).unwrap();
    let run = apply(&actors, &live()).unwrap();
    run.validate_serve().unwrap();
    assert_eq!(run.market, before.market);
    assert_eq!(run.desks, before.desks);
    // No maker of a future knows the fair price: their marks keep the average
    // of every run.
    assert_eq!(run.futures_basis, None);
    assert!(live().futures_basis.is_some());
    let (now, then) = (run.takers.clone().unwrap(), before.takers.unwrap());
    assert_eq!((&now.noise, &now.signal), (&then.noise, &then.signal));
    assert_eq!((&now.limit, &now.value), (&then.limit, &then.value));
    assert_eq!((&now.parity, &now.relation), (&then.parity, &then.relation));
    let version = |cfg: &RFullConfig| {
        let m = rfull_manifest(cfg, fingerprint_input()).unwrap();
        assert_eq!(&rfull_config_of(&m).unwrap(), cfg);
        m.fundamental.version
    };
    assert_eq!(version(&run), RFULL_CONFIG_SCHEMA_MARKET_FAIR);
    assert_eq!(version(&live()), RFULL_CONFIG_SCHEMA_MARKET_FAIR);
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
    at(&mut actors, "arb-relation-1")["actor"]["tau"] = json!("0.02");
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
    assert_eq!((t.noise.len(), next.noise_traders), (51, 51));
    assert_eq!(t.relation[0].tau, Decimal::new(2, 2));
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
    // Every actor but the eight that every run has is in the roster.
    assert_eq!(seen.iter().filter(|a| a.entry.is_none()).count(), 8);

    // Another administrator read revision 0.
    assert_eq!(store.keep(0, None), Err(RosterRefused::Stale));
    let back = store.keep(1, None).unwrap();
    assert_eq!(
        (&back["revision"], &back["source"]),
        (&json!("2"), &json!("factory"))
    );
    let mut after = live();
    assert_eq!(restore_roster(&mut after, &runs), None);
    assert_eq!(after, hosted());
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn a_roster_that_cannot_run_is_refused_by_name() {
    let runs = dir("refused");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let mut all = store.show()["actors"].clone();
    let parity = serde_json::to_value(before_depth::parity()).unwrap();
    all.as_array_mut().unwrap().push(parity);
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
        ("mm-perp-2", "fairWeight", json!("-0.1")),
        ("mm-perp-2", "fairWeight", json!("1.01")),
        ("mm-fut-4", "pastLimit", json!(985_001)),
        ("mm-perp-2", "pastLimit", json!(u64::MAX)),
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
    assert_eq!(next.desks.len(), 2, "the one of the build and the one on");
    // All but the impact, which follows the depth of the books.
    let mut but_one = next.clone().with_desks(live().desks);
    assert_ne!(but_one.feedback, hosted().feedback);
    but_one.feedback = hosted().feedback;
    assert_eq!(but_one, hosted());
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
    assert_eq!(line.id, 11_002);
    std::fs::remove_dir_all(runs).unwrap();
}

/// A ladder takes up to 250 levels a side. What breaks a rule names the
/// cause, with its figures, and what to lower.
#[test]
fn a_deep_ladder_is_kept_and_a_refusal_says_what_to_lower() {
    let runs = dir("deep");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let all = store.show()["actors"].clone();
    let with = |more: &[(&str, Value)]| {
        let mut actors = all.clone();
        let deep = &mut at(&mut actors, "mm-spot-2")["actor"];
        for (key, value) in [
            ("levels", json!(250)),
            ("step", json!(10)),
            ("size", json!(10)),
            ("sizeStep", json!(0)),
            ("halfSpread", json!("0.0008")),
            ("skew", json!("0.0005")),
            ("limit", json!(2_500)),
        ] {
            deep[key] = value;
        }
        for (key, value) in more {
            deep[*key] = value.clone();
        }
        actors
    };
    let refused = |actors: Value| match store.keep(0, Some(actors)) {
        Err(RosterRefused::Invalid { actor, reason }) => (actor.unwrap_or_default(), reason),
        other => panic!("{other:?}"),
    };
    for (more, why) in [
        (
            vec![("levels", json!(251))],
            "the ladder: from 1 to 250 levels a side",
        ),
        (
            vec![("limit", json!(2_499))],
            "the ladder: one whole side is 2,500 lots and the inventory limit 2,499 lots: lower the \
             levels or the size, or raise the limit",
        ),
        // N265: what counts is the sum.
        (
            vec![("limit", json!(1)), ("pastLimit", json!(2_498))],
            "the ladder: one whole side is 2,500 lots and the inventory limit with the lots past it \
             2,499 lots: lower the levels or the size, or raise the limit",
        ),
        (
            vec![("step", json!(20))],
            "the ladder: its farthest level, with the half spread and the skew, is 5.11% from the \
             price and the most is 5%: lower the levels to 244, or the step",
        ),
        (
            vec![("halfSpread", json!("0.05"))],
            "the ladder: the half spread and the skew together are at most 5% of the price: lower \
             them",
        ),
    ] {
        let said = refused(with(&more));
        assert_eq!(said, ("mm-spot-2".to_owned(), why.to_owned()));
    }
    // What it says to lower to is the most that fits.
    store
        .keep(
            0,
            Some(with(&[("step", json!(20)), ("levels", json!(244))])),
        )
        .unwrap();
    refused(with(&[("step", json!(20)), ("levels", json!(245))]));
    store.keep(1, Some(with(&[]))).unwrap();
    let mut next = live();
    restore_roster(&mut next, &runs).unwrap();
    next.validate_serve().unwrap();
    assert_eq!(
        next.market.unwrap().linear_makers.spot.as_slice()[0].levels,
        250
    );
    // Too many orders: the ladder that sends most is named.
    let mut one = desk("d");
    one["actor"]["books"] = json!(["spot", "perpetual", "future"]);
    one["actor"]["options"] = Value::Null;
    let linear = &mut one["actor"]["linear"];
    (linear["levels"], linear["limit"]) = (json!(250), json!("250"));
    linear["size"] = json!("1");
    let mut actors = with(&[]);
    // Another deep ladder, on the futures, sends less.
    let ladder = at(&mut actors, "mm-spot-2")["actor"].clone();
    let other = &mut at(&mut actors, "mm-fut-2")["actor"];
    for key in [
        "levels",
        "step",
        "size",
        "sizeStep",
        "halfSpread",
        "skew",
        "limit",
    ] {
        other[key] = ladder[key].clone();
    }
    actors.as_array_mut().unwrap().push(one);
    let said = refused(actors);
    assert!(
        said.1.ends_with(
            "the most is 7,300. d sends the most, about 3,500: lower its levels, or deactivate some"
        ),
        "{said:?}"
    );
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
        ("/linear/levels", json!(251), "from 1 to 250"),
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
    // How many, with the one of the build: nine on, and seventeen at all.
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
    let said = refused(many(8, true));
    assert!(said.1.contains("more than 8 active"), "{said:?}");
    let said = refused(many(16, false));
    assert!(said.1.contains("16"), "{said:?}");
    let mut most = all.clone();
    most.as_array_mut().unwrap().extend(many(15, false));
    store.keep(0, Some(most)).unwrap();
    std::fs::remove_dir_all(runs).unwrap();
}

#[test]
fn an_arbitrageur_at_the_bounds_of_its_edge_and_scan_is_kept() {
    let runs = dir("bounds");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let mut all = store.show()["actors"].clone();
    let parity = serde_json::to_value(before_depth::parity()).unwrap();
    all.as_array_mut().unwrap().push(parity);
    for id in ["arb-parity-1", "arb-relation-1"] {
        at(&mut all, id)["actor"]["scanNs"] = json!(1_000_000);
        at(&mut all, id)["actor"]["tau"] = json!("1000000");
    }
    store.keep(0, Some(all)).unwrap();
    std::fs::remove_dir_all(runs).unwrap();
}

/// QA P56: a package that is not in whole lots of both legs of a relation
/// never trades it. It is refused when it is saved, with the relation and
/// the step, and a roster stored before the rule runs as it is.
#[test]
fn a_package_that_never_trades_is_refused_when_saved_and_still_runs() {
    let runs = dir("idle");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let all = store.show()["actors"].clone();
    let with = |relations: Value, package: &str, on: bool| {
        let mut actors = all.clone();
        let a = at(&mut actors, "arb-relation-1");
        a["actor"]["relations"] = relations;
        a["actor"]["package"] = json!(package);
        a["enabled"] = json!(on);
        actors
    };
    let (carry, basis, calendar) = ("cashAndCarry", "perpBasis", "calendar");
    for (relations, package, named) in [
        (json!([basis]), "0.1", "Perp basis"),
        (json!([basis]), "1.5", "Perp basis"),
        (json!([calendar, basis]), "0.5", "Perp basis"),
        (json!([carry]), "0.005", "Cash and carry"),
        (json!([calendar]), "0.015", "Calendar"),
    ] {
        let step = if named == "Perp basis" { "1" } else { "0.01" };
        match store.keep(0, Some(with(relations, package, true))) {
            Err(RosterRefused::Invalid { actor, reason }) => {
                assert_eq!(actor.as_deref(), Some("arb-relation-1"));
                assert!(reason.contains(named), "{reason}");
                assert!(
                    reason.ends_with(&format!("steps of {step} XYZ")),
                    "{reason}"
                );
            }
            other => panic!("{package}: {other:?}"),
        }
    }
    assert!(!runs.join(ROSTER_FILE).exists(), "a refusal writes nothing");

    // Stored before the rule: the run has the whole roster, and says it.
    let old = with(json!([basis]), "0.1", true);
    let text = json!({ "version": 1, "revision": 7, "actors": old }).to_string();
    std::fs::write(runs.join(ROSTER_FILE), text).unwrap();
    let mut next = live();
    let said = restore_roster(&mut next, &runs).unwrap();
    assert!(
        said.starts_with("roster of revision 7; WARNING: arb-relation-1: "),
        "{said}"
    );
    assert_eq!(
        next.takers.as_ref().unwrap().relation[0].package,
        Decimal::new(1, 1)
    );
    let store = RosterStore::open(&next, &runs).unwrap();
    let shown = store.show();
    assert_eq!(shown["running"]["source"], "stored");
    assert!(shown["problem"].is_null());
    // Another actor can be changed beside it; it cannot, but for the better.
    let mut other = old.clone();
    at(&mut other, "retail-1")["enabled"] = json!(false);
    store.keep(7, Some(other.clone())).unwrap();
    at(&mut other, "arb-relation-1")["actor"]["package"] = json!("0.2");
    assert!(matches!(
        store.keep(8, Some(other)),
        Err(RosterRefused::Invalid { .. })
    ));
    let off = with(json!([basis]), "0.1", false);
    store.keep(8, Some(off.clone())).unwrap();
    // Off it harms nobody, until it is activated.
    let mut on = off;
    at(&mut on, "arb-relation-1")["enabled"] = json!(true);
    assert!(store.keep(9, Some(on)).is_err());
    for (n, (relations, package)) in (9..).zip([
        (json!([basis]), "1"),
        (json!([calendar]), "0.1"),
        (json!([carry]), "0.01"),
        (json!([carry, basis, calendar]), "5"),
    ]) {
        store.keep(n, Some(with(relations, package, true))).unwrap();
    }
    std::fs::remove_dir_all(runs).unwrap();
}

/// The steps above are the lots of the listing.
#[test]
fn the_steps_of_a_package_are_the_lots_listed() {
    use xynthex_types::InstrumentKind;
    let listed = initial_listing(&live());
    let lots = |kind: InstrumentKind| -> Vec<Decimal> {
        let of = listed
            .iter()
            .map(|(s, _)| s.spec())
            .filter(|s| s.kind == kind);
        of.map(|s| s.lot * s.contract_size).collect()
    };
    assert_eq!(lots(InstrumentKind::Spot), [Decimal::new(1, 3)]);
    assert_eq!(lots(InstrumentKind::Perpetual), [Decimal::ONE]);
    let futures = lots(InstrumentKind::Future);
    assert!(!futures.is_empty() && futures.iter().all(|l| *l == Decimal::new(1, 2)));
}

/// The estimate of the orders of all the actors. The panel's test has the
/// same numbers (frontend/test/adminRoster.test.tsx).
#[test]
fn the_orders_of_every_actor_are_counted() {
    let of = |actor: Value| {
        let one = json!([{ "id": "a", "name": "a", "enabled": true, "actor": actor }]);
        let one: Vec<roster::Entry> = serde_json::from_value(one).unwrap();
        orders_a_second(&one, &live()) - orders_a_second(&[], &live())
    };
    // Two sides of 10 levels on 7 books, and 640 series every second.
    assert_eq!(orders_a_second(&[], &live()), 140 + 1_280);
    let factory = serde_json::to_value(factory()).unwrap();
    let get = |id: &str| {
        let all = factory.as_array().unwrap();
        all.iter().find(|a| a["id"] == id).unwrap()["actor"].clone()
    };
    let with = |id: &str, key: &str, v: u64| {
        let mut a = get(id);
        a[key] = json!(v);
        of(a)
    };
    assert_eq!(with("mm-spot-2", "levels", 30), 60);
    assert_eq!(with("mm-fut-2", "levels", 30), 300);
    assert_eq!(with("retail-1", "meanGapNs", 50_000_000), 100);
    let parity = serde_json::to_value(before_depth::parity()).unwrap();
    let mut parity = parity["actor"].clone();
    parity["scanNs"] = json!(1_000_000);
    parity["maxPackages"] = json!(1_000);
    assert_eq!(of(parity), 25);
    let mut d = desk("d")["actor"].clone();
    d["books"] = json!(["spot", "perpetual", "future", "option"]);
    d["linear"]["levels"] = json!(20);
    d["options"]["requoteNs"] = json!(1_000_000_000_u64);
    assert_eq!(of(d.clone()), 280 + 1_280);
    // The series that follow their own marks between two requotes: fewer the
    // wider the half spread, and never more than all at every mark.
    d["options"]["requoteNs"] = json!(5_000_000_000_u64);
    assert_eq!(of(d.clone()), 280 + 256 + 87);
    d["options"]["halfSpread"] = json!("0.001");
    assert_eq!(of(d), 280 + 1_280);
    assert_eq!(of(get("mm-options-2")), 256 + 325);
    // One that is off sends none.
    let mut off: Vec<roster::Entry> = serde_json::from_value(factory).unwrap();
    for e in &mut off {
        e.enabled = false;
    }
    assert_eq!(orders_a_second(&off, &live()), 1_420);
    // The listing it counts on.
    let listed = initial_listing(&live());
    let option = |s: &xynthex_types::InstrumentKind| {
        use xynthex_types::InstrumentKind::{Future, Perpetual, Spot};
        !matches!(s, Spot | Perpetual | Future)
    };
    let series = listed.iter().filter(|(s, _)| option(&s.spec().kind));
    let series = series.count();
    assert_eq!(series, 640);
}

/// QA P55: more orders than the host, the disk and the verifier can take.
#[test]
fn actors_that_send_too_many_orders_together_are_refused() {
    let runs = dir("orders");
    let store = RosterStore::open(&live(), &runs).unwrap();
    let shown = store.show();
    let now = orders_a_second(&factory(), &live());
    assert_eq!(
        shown["ordersPerSecond"],
        json!({ "all": now, "base": 1_420 })
    );
    assert_eq!(shown["limits"]["ordersPerSecond"], json!(MAX_ORDERS));
    // The factory roster has room for more than as much again.
    assert_eq!(now, 2_752);
    assert!(now * 24 / 10 <= MAX_ORDERS, "{now}");
    // 200 retail traders in the place of its own, with the same gap.
    let list = shown["actors"].as_array().unwrap();
    let with = |gap_ms: u64| -> Value {
        let is = |a: &&Value| a["actor"]["type"] == "retail";
        let mut all: Vec<_> = list.iter().filter(|a| !is(a)).cloned().collect();
        let one = list.iter().find(is).unwrap();
        for k in 0..200 {
            let mut a = one.clone();
            (a["id"], a["name"]) = (json!(format!("r{k}")), json!(format!("r{k}")));
            a["actor"]["meanGapNs"] = json!(gap_ms * 1_000_000);
            all.push(a);
        }
        json!(all)
    };
    let refused = store.keep(0, Some(with(50))).unwrap_err();
    let RosterRefused::Invalid {
        actor: None,
        reason,
    } = refused
    else {
        panic!("{refused:?}");
    };
    assert!(
        reason.starts_with("all active actors together would send about 22,")
            && reason.ends_with(
                " orders a second: the most is 7,300. None alone sends what is too much: \
                 deactivate several"
            ),
        "{reason}"
    );
    // Off, they send none.
    let mut off = with(50);
    for a in off.as_array_mut().unwrap() {
        a["enabled"] = json!(a["id"] == "r0" || a["actor"]["type"] != "retail");
    }
    store.keep(0, Some(off)).unwrap();
    // One that 1.2.107 or 1.2.108 kept does not stop the venue: the actors
    // of the build start, and the panel says why.
    let text = json!({ "version": 1, "revision": 4, "actors": with(50) });
    std::fs::write(runs.join(ROSTER_FILE), text.to_string()).unwrap();
    let mut cfg = live();
    let said = restore_roster(&mut cfg, &runs).unwrap();
    assert!(said.starts_with("WARNING: the factory roster"), "{said}");
    assert!(said.contains("orders a second: the most is"), "{said}");
    assert_eq!(cfg, hosted());
    let shown = RosterStore::open(&cfg, &runs).unwrap().show();
    let problem = shown["problem"]["reason"].as_str().unwrap();
    assert!(problem.contains("orders a second"), "{problem}");
    // Each save is judged whole (N236): one actor fewer is not enough, and
    // the problem stays; a good one ends it, as the next run takes it.
    let store = RosterStore::open(&cfg, &runs).unwrap();
    let mut fewer = with(50);
    at(&mut fewer, "r0")["enabled"] = json!(false);
    assert!(store.keep(4, Some(fewer)).is_err());
    assert_eq!(store.problem(), Some(json!({ "reason": problem })));
    let mut good = with(50);
    for a in good.as_array_mut().unwrap() {
        a["enabled"] = json!(a["id"] == "r0" || a["actor"]["type"] != "retail");
    }
    let kept = store.keep(4, Some(good)).unwrap();
    assert!(kept["problem"].is_null(), "{kept}");
    assert_eq!(store.problem(), None);
    let mut next = live();
    let said = restore_roster(&mut next, &runs).unwrap();
    assert!(said.starts_with("roster of revision 5"), "{said}");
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
        assert_eq!(cfg, hosted());
        let shown = RosterStore::open(&cfg, &runs).unwrap().show();
        let problem = &shown["problem"];
        let why = problem["reason"].as_str().unwrap();
        assert_eq!(problem["file"] == true, *text != invalid, "{text}");
        // Each is a sentence that says of what (N238).
        let of = [
            "the file of the saved actors is damaged",
            "another version wrote the file of the saved actors",
        ];
        assert!(*text == invalid || of.contains(&why), "{why}");
        assert_eq!(shown["running"]["source"], "factory");
    }
    std::fs::rename(&path, runs.join("roster.json.bad")).unwrap();
    let shown = RosterStore::open(&live(), &runs).unwrap().show();
    assert_eq!(
        shown["problem"]["reason"],
        "the runs with the saved actors failed, and their file was set aside"
    );
    // The roster of the build, chosen, is no problem either.
    let store = RosterStore::open(&live(), &runs).unwrap();
    assert!(store.keep(0, None).unwrap()["problem"].is_null());
    let reopened = RosterStore::open(&live(), &runs).unwrap();
    assert_eq!(reopened.problem(), None);
    // Another population is not replaced.
    let mut plain = RFullConfig::seconds(7, 60);
    assert_eq!(restore_roster(&mut plain, &runs), None);
    assert!(RosterStore::open(&plain, &runs).is_none());
    std::fs::remove_dir_all(runs).unwrap();
}

/// N237: the actor at fault by both names, as this run has the factory one.
#[test]
fn a_refused_roster_names_the_actor_at_fault() {
    let runs = dir("at-fault");
    let mut actors = json!(factory());
    at(&mut actors, "mm-spot-2")["name"] = json!("qa-spot-dos");
    at(&mut actors, "mm-spot-2")["actor"]["levels"] = json!(0);
    let mut added = at(&mut actors, "mm-spot-2").clone();
    let keep = |actors: &Value| {
        let text = json!({ "version": 1, "revision": 4, "actors": actors });
        std::fs::write(runs.join(ROSTER_FILE), text.to_string()).unwrap();
        RosterStore::open(&live(), &runs)
            .unwrap()
            .problem()
            .unwrap()
    };
    let problem = keep(&actors);
    assert_eq!(
        problem["actor"],
        json!({ "id": "mm-spot-2", "name": "qa-spot-dos", "running": "mm-spot-2" })
    );
    let why = problem["reason"].as_str().unwrap();
    assert!(why.starts_with("the ladder: "), "{why}");
    // One that this run does not have.
    (added["id"], added["name"]) = (json!("x-9"), json!("x-9"));
    added["enabled"] = json!(false);
    let mut actors = json!(factory());
    actors.as_array_mut().unwrap().push(added);
    assert_eq!(
        keep(&actors)["actor"],
        json!({ "id": "x-9", "name": "x-9", "running": null })
    );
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

/// QA N205: an account that brings a position from the run before, in hedge
/// mode or settled at the change of run, is no reason to refuse a roster.
#[test]
fn a_run_with_carried_positions_keeps_its_roster() {
    let runs = dir("carried");
    let id = AccountId(100);
    let with_carry = || {
        let mut cfg = live();
        cfg.external = vec![ExternalAccount {
            account: id,
            cash: CashQ(10_000_000_000_000),
            base: BaseQ(0),
            inbound_latency_ns: 1_000,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        }];
        cfg.external_feeds = vec![ExternalFeedSpec {
            id: 1,
            set: FeedSet::Listed,
            latency: LatencyModel::Fixed(SimDuration(1_000_000)),
            conflation: Conflation::EveryDelta,
        }];
        cfg.carried = vec![CarryIn {
            account: id,
            symbol: "XYZ-PERP".to_owned(),
            q: 2,
            basis: 2_000_000_000,
        }];
        cfg.carry_settled = vec![CarrySettled {
            account: id,
            symbol: "XYZ-31DEC26".to_owned(),
            q: 1,
            price: Decimal::ONE_THOUSAND,
            cash: 0,
        }];
        cfg.hedged = vec![id];
        cfg.carried_legs = vec![CarryLegsIn {
            account: id,
            symbol: "XYZ-PERP".to_owned(),
            long: (3, 3_000_000_000),
            short: (-1, -1_000_000_000),
        }];
        cfg
    };
    // From the factory roster.
    let store = RosterStore::open(&with_carry(), &runs).unwrap();
    let mut actors = store.show()["actors"].clone();
    at(&mut actors, "retail-1")["enabled"] = json!(false);
    store.keep(0, Some(actors.clone())).unwrap();
    // And in a run that started with a stored one.
    let mut next = with_carry();
    assert_eq!(
        restore_roster(&mut next, &runs).unwrap(),
        "roster of revision 1"
    );
    assert_eq!(next.carried, with_carry().carried);
    let store = RosterStore::open(&next, &runs).unwrap();
    let shown = store.show();
    assert_eq!(shown["running"]["source"], "stored");
    assert!(shown["problem"].is_null());
    at(&mut actors, "retail-2")["enabled"] = json!(false);
    store.keep(1, Some(actors)).unwrap();
}
