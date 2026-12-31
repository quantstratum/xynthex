//! The stored roster (ADR 0033 section 3).
#![allow(clippy::unwrap_used, reason = "a test")]

use serde_json::{Value, json};
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::{CarryIn, CarryLegsIn, CarrySettled};
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_scenarios::board;
use xynthex_scenarios::rfull::{RFullConfig, initial_listing};
use xynthex_scenarios::roster::{
    ROSTER_FILE, RosterStore, apply, factory, keep_speed, restore_roster, stored_speed,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};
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
