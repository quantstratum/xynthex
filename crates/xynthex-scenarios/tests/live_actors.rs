//! The changes of the actors while a run goes on (ADR 0033 sections 4 and
//! 5), and the reserve accounts they use.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use xynthex_core::ledger::{Asset, LedgerAccount};
use xynthex_core::orders::Owner;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::{AccountAdjust, VenueInput, VenueOutput, VenueStep};
use xynthex_driver::scheduler::{
    Afap, HubGone, HubSink, Ingress, IngressLimits, NoSession, Paced, RunResults, ScriptedWall,
    Slowed, Speed, Trace,
};
use xynthex_scenarios::board::{Board, actors};
use xynthex_scenarios::live_actors::{CHANGES_FILE, LiveActors};
use xynthex_scenarios::rfull::{
    RESERVE_FIRST, RFullConfig, Reserves, Watch, fresh_venue, run_live, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::roster::{RosterStore, restore_roster};
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_FAIR, RFULL_CONFIG_SCHEMA_MARKET_RESERVES, fingerprint_input,
    replay_any, rfull_config_of, rfull_manifest, write_rfull_run,
};
use xynthex_types::{AccountId, Decimal, Seq, SimTime};
use xynthex_ws::RosterRefused;
use xynthex_ws::venue_state::{AccountLine, VenueState};

#[path = "support/mod.rs"]
mod support;

#[path = "support/before_depth.rs"]
mod before_depth;

fn with(seconds: u64, reserves: Reserves) -> RFullConfig {
    RFullConfig {
        reserves,
        ..RFullConfig::hosted_market(7, seconds)
    }
}

/// The reserve accounts are in the manifest, which reads back, and only in
/// that of a run that has some: any other keeps its bytes.
#[test]
fn only_a_run_with_reserves_records_them() {
    let none = with(60, Reserves::NONE);
    let before = rfull_manifest(&none, fingerprint_input()).expect("manifest");
    assert_eq!(before.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_FAIR);
    let cfg = with(60, Reserves::LIVE);
    let m = rfull_manifest(&cfg, fingerprint_input()).expect("manifest");
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_RESERVES);
    assert_eq!(m.initial_config, before.initial_config);
    assert_eq!(rfull_config_of(&m).expect("reads"), cfg);
    assert_ne!(m.run.run_id, before.run.run_id);
    let mut lost = m;
    lost.fundamental = before.fundamental;
    assert!(
        rfull_config_of(&lost).is_err(),
        "the accounts and the block disagree"
    );
}

/// An adjustment of an account that starts empty credits it as a top up
/// credits one that has something.
#[test]
fn an_empty_account_takes_its_endowment() {
    let cfg = with(60, Reserves::LIVE);
    let (mut venue, mut clock) = fresh_venue(&cfg);
    clock.set(cfg.start).expect("forward");
    venue.apply(Seq(1), cfg.start, &VenueInput::Step(VenueStep::GridListing));
    for account in [RESERVE_FIRST, 11].map(AccountId) {
        let balances = |v: &xynthex_core::venue::Venue| {
            let l = v.exchange().ledger();
            [Asset::Quote, Asset::Base].map(|a| {
                l.balance(LedgerAccount::Participant(account), a)
                    .expect("registered")
            })
        };
        let before = balances(&venue);
        let adjust = AccountAdjust {
            account,
            cash: 5_000_000,
            base: 300,
        };
        let out = venue.apply(Seq(2), cfg.start, &VenueInput::AccountAdjust(adjust));
        assert!(
            matches!(out.last(), Some(VenueOutput::AccountAdjusted(a)) if *a == adjust),
            "{out:?}"
        );
        assert_eq!(balances(&venue), [before[0] + 5_000_000, before[1] + 300]);
    }
}

/// What the reserve accounts cost, by how many there are (ADR 0033): run it
/// in release, alone on its host.
#[test]
#[ignore = "a measurement: cargo test --release -- --ignored --nocapture reserves_cost"]
fn reserves_cost() {
    const SECONDS: u64 = 120;
    println!("accounts  us/simulated s  input bytes  output bytes");
    for round in 0..3 {
        for n in [0_u32, 40, 200, 800] {
            let cfg = with(
                SECONDS,
                Reserves {
                    takers: n,
                    ..Reserves::NONE
                },
            );
            let from = Instant::now();
            let live = run_with_mode(&cfg, &mut Afap, true);
            let took = from.elapsed().as_micros() / u128::from(SECONDS);
            let dir = support::RunDir::new("reserves-cost");
            let m = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).expect("written");
            if round == 0 {
                replay_any(&dir, &fingerprint_input(), false).expect("replays");
            }
            let r = m.results.expect("sealed");
            println!(
                "{n:8}  {took:14}  {:10}  {:11}",
                r.input_bytes, r.output_bytes
            );
        }
    }
}

/// What an administrator does while the run goes on: each step at its
/// second, with the roster as it is then.
type Script<'a> = Vec<(u64, Box<dyn FnMut(&RosterStore) + 'a>)>;

/// An administrator beside a run, and what the venue told of it.
struct Admin<'a> {
    store: &'a RosterStore,
    from: SimTime,
    script: Script<'a>,
    board: Board,
    last: SimTime,
    /// Orders accepted of each account, by second.
    orders: BTreeMap<u32, BTreeSet<u64>>,
    /// The new orders of each second, by account, refused ones too, and the
    /// requotes of all.
    sent: BTreeMap<u64, (BTreeMap<u32, u64>, u64)>,
    /// Cash and base quanta that came into the venue.
    came: (i128, i128),
    /// When each second began on the clock of the host.
    began: BTreeMap<u64, Instant>,
}

impl HubSink<Out> for Admin<'_> {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.board.observe(t, outputs);
        self.last = t;
        let second = (t.0 - self.from.0) / 1_000_000_000;
        self.began.entry(second).or_insert_with(Instant::now);
        for o in outputs {
            if let VenueOutput::Core(c) = &o.0 {
                let of = self.sent.entry(second).or_default();
                match c {
                    CoreOutput::Accepted {
                        owner: Owner::Agent(a),
                        ..
                    }
                    | CoreOutput::Rejected {
                        owner: Owner::Agent(a),
                        ..
                    } => *of.0.entry(a.0).or_default() += 1,
                    CoreOutput::Replaced { .. } => of.1 += 1,
                    _ => {}
                }
            }
            match &o.0 {
                VenueOutput::Core(CoreOutput::Accepted {
                    owner: Owner::Agent(a),
                    ..
                }) => {
                    self.orders.entry(a.0).or_default().insert(second);
                }
                VenueOutput::AccountAdjusted(a) => {
                    self.came.0 += a.cash;
                    self.came.1 += a.base;
                }
                _ => {}
            }
        }
        while self.script.first().is_some_and(|(at, _)| *at <= second) {
            (self.script.remove(0).1)(self.store);
        }
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

/// What a run left: its accounts at the end and where it is written.
struct Ran {
    /// The open orders and the contracts of each account at the end.
    end: BTreeMap<u32, (u128, usize)>,
    /// The ids of the accounts an operator is shown.
    shown: BTreeSet<u32>,
    orders: BTreeMap<u32, BTreeSet<u64>>,
    sent: BTreeMap<u64, (BTreeMap<u32, u64>, u64)>,
    began: BTreeMap<u64, Instant>,
    dir: support::RunDir,
    runs: PathBuf,
    store: RosterStore,
    /// The hash of its outputs.
    hash: String,
    /// How many times the parity and the relation arbitrageurs looked.
    looks: (u64, u64),
}

impl Drop for Ran {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.runs);
    }
}

impl Ran {
    fn live(&self, id: &str) -> Value {
        let doc = self.store.show();
        let all = doc["live"]["actors"].as_array().expect("a list");
        all.iter()
            .find(|a| a["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The accounts of the agents of `id`.
    fn agents(&self, venue: &VenueState, id: &str) -> Vec<u32> {
        let of = venue.actors();
        let own = of.iter().filter(|a| a.entry.as_deref() == Some(id));
        own.map(|a| a.id).collect()
    }
}

/// A run of `seconds` of the hosted market with two strikes a chain and an
/// administrator who does `script`. Checks what every such run must keep:
/// no money but what the adjustments brought, and a replay that verifies.
fn changed(name: &str, seconds: u64, script: Script<'_>) -> (Ran, Arc<VenueState>) {
    changed_with(name, seconds, Some(2), false, script)
}

/// As [`changed`], with `strikes` a chain or those of the hosted market, and
/// with the first roster of ADR 0035 when `before` is set.
fn changed_with(
    name: &str,
    seconds: u64,
    strikes: Option<u32>,
    before: bool,
    script: Script<'_>,
) -> (Ran, Arc<VenueState>) {
    let runs = std::env::temp_dir().join(format!("xynthex-live-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&runs);
    std::fs::create_dir_all(&runs).expect("runs");
    let mut cfg = RFullConfig::hosted_market(7, seconds);
    if let Some(n) = strikes {
        cfg.strikes.count = n;
    }
    // Its hash is of a version whose makers waited for the marks (ADR 0017
    // section 2.2), as of a run recorded with it.
    if name == "latency" {
        cfg = cfg.with_live_impact();
    }
    if before {
        let store = RosterStore::open(&cfg, &runs).expect("the live market");
        let actors = serde_json::to_value(before_depth::actors()).expect("json");
        store.keep(0, Some(actors)).expect("kept");
    }
    assert_eq!(restore_roster(&mut cfg, &runs).is_some(), before);
    let mut store = RosterStore::open(&cfg, &runs).expect("the live market");
    let mut rows = actors(&cfg);
    store.name(&mut rows, &cfg);
    let venue = Arc::new(VenueState::new(rows));
    let live = Arc::new(LiveActors::default());
    store.attach(&cfg, Arc::clone(&live), Arc::clone(&venue));

    let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), cfg.start);
    let (wall, slow) = ScriptedWall::new(0);
    let speed = Speed::new(Decimal::from(1_000)).expect("speed");
    let mut mode = Slowed {
        inner: Paced::new(wall, speed, cfg.start).with_signal(ingress.signal()),
        script: slow,
        cost: 1,
    };
    let mut hub = Admin {
        store: &store,
        from: cfg.start,
        script,
        board: Board::new(Arc::default()),
        last: cfg.start,
        orders: BTreeMap::new(),
        sent: BTreeMap::new(),
        came: (0, 0),
        began: BTreeMap::new(),
    };
    let watch = Watch {
        packages: Arc::default(),
        venue: Arc::clone(&venue),
        live: Some(Arc::clone(&live)),
    };
    let run = run_live(&cfg, &mut mode, &mut ingress, &mut hub, Some(watch));
    assert!(hub.script.is_empty(), "the whole script ran");
    assert_eq!(run.cycles.fatal, None);
    assert!(live.is_over());

    // The venue checks at every input that its accounts add up to zero,
    // with the source of the endowments: that one moved by the adjustments.
    let source = |v: &xynthex_core::venue::Venue| {
        let of = |a| v.exchange().ledger().balance(LedgerAccount::External, a);
        (
            of(Asset::Quote).expect("cash"),
            of(Asset::Base).expect("base"),
        )
    };
    let (began, ended) = (source(&fresh_venue(&cfg).0), source(&run.venue));
    assert_eq!(
        (began.0 - ended.0, began.1 - ended.1),
        hub.came,
        "nothing came in or went out but the adjustments"
    );

    let now = hub.board.now(hub.last);
    let each = now.accounts.iter();
    let end = each
        .map(|a| (a.id, (u128::from(a.open_orders.0), a.positions)))
        .collect();
    let orders = std::mem::take(&mut hub.orders);
    let sent = std::mem::take(&mut hub.sent);
    let began = std::mem::take(&mut hub.began);
    drop(hub);

    let looks = run
        .takers
        .map_or((0, 0), |t| (t.parity_scans, t.relation_scans));
    let dir = support::RunDir::new(&format!("live-{name}"));
    let m = write_rfull_run(&dir, &cfg, &run, fingerprint_input()).expect("written");
    replay_any(&dir, &fingerprint_input(), false).expect("replays");
    live.mark(&dir, &m.run.run_id).expect("marked");
    let shown = venue.now().expect("written");
    // What an arbitrageur waits for, while it has not traded.
    let waits = |a: &&AccountLine| a.edge.as_ref().is_some_and(|e| e.best.is_some());
    let idle = shown.accounts.iter().filter(|a| a.edge.is_some()).count();
    assert!(idle == 0 || shown.accounts.iter().any(|a| waits(&a)));
    for a in shown.accounts.iter().filter(waits) {
        assert_eq!(a.trades.0, 0, "{}", a.id);
    }
    let shown = shown.accounts.iter().map(|a| a.id).collect();
    let ran = Ran {
        end,
        shown,
        orders,
        sent,
        began,
        dir,
        runs,
        store,
        looks,
        hash: run
            .tape
            .output_hash
            .iter()
            .fold(String::new(), |h, b| h + &format!("{b:02x}")),
    };
    (ran, venue)
}

fn at<'a>(actors: &'a mut Value, id: &str) -> &'a mut Value {
    let all = actors.as_array_mut().expect("a list");
    all.iter_mut().find(|a| a["id"] == id).expect("an actor")
}

/// Changes the roster and applies it now to `ids`.
fn now(store: &RosterStore, ids: &[&str], f: impl FnOnce(&mut Value)) -> Value {
    let doc = store.show();
    let revision = doc["revision"].as_str().and_then(|r| r.parse().ok());
    let mut actors = doc["actors"].clone();
    f(&mut actors);
    let ids: Vec<String> = ids.iter().map(|s| (*s).to_owned()).collect();
    store
        .keep_and_take(revision.expect("a number"), Some(actors), &ids)
        .expect("kept")
}

/// Whether `account` has orders in the books at the end, or had one
/// accepted since `second`. A maker moves those it has.
fn at_work(ran: &Ran, account: u32, second: u64) -> bool {
    let last = ran.orders.get(&account).and_then(|s| s.last());
    ran.end.get(&account).is_some_and(|e| e.0 > 0) || last >= Some(&second)
}

/// An actor taken out of the run leaves no order, closes what it holds
/// little by little, or at once when it is asked for, and can come back with
/// what it has; the run, which goes on, adds up and replays, and says that
/// it changed.
#[test]
fn actors_stop_close_and_come_back() {
    let off = [
        "mm-perp-4",
        "mm-perp-3",
        "mm-fut-2",
        "mm-options-2",
        "retail-3",
        "momentum-1",
        "limit-1",
        "value-1",
        "arb-relation-1",
        "arb-relation-2",
    ];
    let set = |a: &mut Value, ids: &[&str], on: bool| {
        for id in ids {
            at(a, id)["enabled"] = json!(on);
        }
    };
    let state = |s: &RosterStore, id: &str| {
        let doc = s.show();
        let all = doc["live"]["actors"].as_array().expect("a list").clone();
        let own = all.into_iter().find(|a| a["id"] == id);
        own.unwrap_or(Value::Null)
    };
    let invalid = |r: Result<Value, RosterRefused>| matches!(r, Err(RosterRefused::Invalid { .. }));
    let script: Script<'_> = vec![
        (
            20,
            Box::new(move |s| {
                // Nobody by that name: nothing is kept.
                assert!(invalid(s.keep_and_take(0, None, &["nobody".to_owned()])));
                let doc = now(s, &off, |a| set(a, &off, false));
                assert_eq!(doc["revision"], "1");
                assert_eq!(doc["live"]["waiting"], json!([]));
                assert_eq!(state(s, "mm-perp-4")["state"], "changing");
                assert!(s.keep_and_take(0, None, &[]).is_err(), "an older revision");
                // One that runs is not closing anything.
                assert!(invalid(s.close(1, "mm-perp-2")));
                assert!(invalid(s.close(1, "nobody")));
            }),
        ),
        (
            26,
            Box::new(move |s| {
                let at_work = state(s, "mm-perp-4");
                assert_eq!(at_work["state"], "closing", "{at_work}");
                assert_ne!(at_work["of"], "0");
                assert_eq!(s.close(0, "mm-perp-4"), Err(RosterRefused::Stale));
                s.close(1, "mm-perp-4").expect("closes the rest");
                assert_eq!(state(s, "mm-perp-4")["atOnce"], true);
            }),
        ),
        (
            40,
            Box::new(move |s| {
                assert_eq!(state(s, "mm-perp-4")["state"], "off");
                assert!(invalid(s.close(1, "mm-perp-4")));
                // One that is off, and one that may be closing still.
                let back = ["mm-perp-4", "mm-perp-3", "limit-1"];
                now(s, &back, |a| set(a, &back, true));
            }),
        ),
    ];
    let (ran, venue) = changed("stop", 170, script);
    for id in off {
        let back = ["mm-perp-4", "mm-perp-3", "limit-1"].contains(&id);
        assert_eq!(
            ran.live(id)["state"],
            if back { "running" } else { "off" },
            "{id}"
        );
        let agents = ran.agents(&venue, id);
        assert_eq!(agents.len(), if id == "mm-fut-2" { 5 } else { 1 }, "{id}");
        for a in agents {
            if back {
                assert!(at_work(&ran, a, 150), "{id} sends again");
            } else if let Some((open, contracts)) = ran.end.get(&a) {
                assert_eq!((*open, *contracts), (0, 0), "{id} left something");
            }
        }
    }
    let text = std::fs::read_to_string(ran.dir.join(CHANGES_FILE)).expect("marked");
    let mark: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(mark["changes"].as_array().map(Vec::len), Some(10 + 1 + 3));
    assert_eq!(ran.store.show()["live"]["changes"], 14);
    // The next run has what this one was left with.
    let mut next = RFullConfig::hosted_market(7, 60);
    restore_roster(&mut next, &ran.runs).expect("the kept one");
    assert_eq!(next.takers.expect("takers").noise.len(), 51);
    // Once it is over, the next one takes the changes.
    let doc = now(&ran.store, &["retail-4"], |a| set(a, &["retail-4"], false));
    assert_eq!(
        doc["live"]["waiting"][0]["id"], "retail-4",
        "{}",
        doc["live"]
    );
}

/// New parameters start at once on the account the actor has; what would
/// need another account, and what does not fit beside the rest, waits for
/// the next run and says why.
#[test]
fn actors_take_new_parameters() {
    let set = [
        ("mm-spot-2", "levels", json!(7)),
        ("mm-perp-7", "limit", json!(50_000)),
        ("mm-fut-3", "size", json!(3)),
        ("retail-1", "meanGapNs", json!(400_000_000_u64)),
        ("reversion-4", "cooldownNs", json!(9_000_000_000_u64)),
        ("limit-2", "meanGapNs", json!(700_000_000_u64)),
        ("value-2", "meanGapNs", json!(600_000_000_u64)),
        ("arb-relation-2", "tau", json!("0.01")),
        ("arb-relation-1", "tau", json!("0.01")),
    ];
    let ids: Vec<&str> = set.iter().map(|s| s.0).collect();
    let script: Script<'_> = vec![
        (
            20,
            Box::new(|s| {
                let doc = now(s, &ids, |a| {
                    for (id, field, value) in &set {
                        at(a, id)["actor"][*field] = value.clone();
                    }
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
            }),
        ),
        (
            30,
            Box::new(|s| {
                let doc = now(s, &["mm-options-2"], |a| {
                    at(a, "mm-options-2")["actor"]["options"]["halfSpread"] = json!("0.006");
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
                // Another book, and another name alone.
                let doc = now(s, &["limit-1", "retail-2"], |a| {
                    at(a, "limit-1")["actor"]["book"] = json!("spot");
                    at(a, "retail-2")["name"] = json!("slow");
                });
                let waiting = doc["live"]["waiting"].as_array().expect("a list");
                assert_eq!(waiting.len(), 1, "{}", doc["live"]);
                assert_eq!(waiting[0]["id"], "limit-1");
                let why = waiting[0]["reason"].as_str().expect("why");
                assert!(why.contains("another book"), "{why}");
                // It runs as it did, and the next run has it changed.
                let book = |list: &Value| {
                    let mut list = list.clone();
                    at(&mut list, "limit-1")["actor"]["book"].clone()
                };
                assert_eq!(book(&doc["running"]["actors"]), "perpetual");
                assert_eq!(book(&doc["actors"]), "spot");
            }),
        ),
    ];
    let (ran, venue) = changed("configure", 60, script);
    for id in ids.iter().copied().chain(["mm-options-2"]) {
        assert_eq!(ran.live(id)["state"], "running", "{id}");
        for a in ran.agents(&venue, id) {
            // Some wait for a price.
            assert!(
                ["arb", "rev", "value"].iter().any(|k| id.starts_with(k)) || at_work(&ran, a, 40),
                "{id} sends again"
            );
        }
    }
    let rows = venue.actors();
    let row = |id: &str| rows.iter().find(|a| a.entry.as_deref() == Some(id));
    let spot = row("mm-spot-2").expect("its row");
    assert_eq!(spot.params[0].value, "7", "{spot:?}");
    assert_eq!(row("retail-2").expect("its row").name, "slow");
    assert_eq!(ran.live("retail-2"), Value::Null, "nothing to change");
}

/// An arbitrageur that holds packages is not started again, which would
/// forget them: it waits for the next run. It can be stopped.
#[test]
fn an_arbitrageur_keeps_its_packages() {
    let ids = ["arb-relation-1", "arb-relation-4"];
    let held = RefCell::new(Vec::new());
    let tau = |s: &RosterStore, tau: &str| {
        now(s, &ids, |a| {
            for id in &ids {
                let arb = &mut at(a, id)["actor"];
                // The funding of a thousand intervals pays any fee.
                arb["relations"] = json!(["perpBasis"]);
                arb["basisIntervals"] = json!(1_000);
                arb["tau"] = json!(tau);
            }
        })
    };
    let script: Script<'_> = vec![
        (
            5,
            Box::new(|s| {
                assert_eq!(tau(s, "0.001")["live"]["waiting"], json!([]));
            }),
        ),
        (
            120,
            Box::new(|s| {
                let doc = tau(s, "0.002");
                for w in doc["live"]["waiting"].as_array().expect("a list") {
                    let id = w["id"].as_str().expect("its id").to_owned();
                    let why = w["reason"].as_str().expect("why");
                    assert!(why.contains("lose track"), "{why}");
                    let runs = at(&mut doc["running"]["actors"].clone(), &id).clone();
                    assert_eq!(runs["actor"]["tau"], "0.001", "{id} runs as it did");
                    held.borrow_mut().push(id);
                }
                assert!(!held.borrow().is_empty(), "one holds packages by now");
            }),
        ),
        (
            125,
            Box::new(|s| {
                let held = held.borrow();
                let one = held[0].as_str();
                let doc = now(s, &[one], |a| at(a, one)["enabled"] = json!(false));
                assert_eq!(
                    doc["live"]["waiting"].as_array().map(Vec::len),
                    Some(held.len() - 1)
                );
            }),
        ),
        (
            130,
            Box::new(|s| {
                // It closes what it held: not yet a new start either.
                let held = held.borrow();
                let one = held[0].as_str();
                let doc = now(s, &[one], |a| at(a, one)["enabled"] = json!(true));
                assert_eq!(
                    doc["live"]["waiting"].as_array().map(Vec::len),
                    Some(held.len())
                );
            }),
        ),
    ];
    let (ran, venue) = changed("hold", 290, script);
    let held = held.into_inner();
    assert_eq!(ran.live(&held[0])["state"], "off");
    let agents = ran.agents(&venue, &held[0]);
    assert_eq!(ran.store.off(), agents);
    for a in agents {
        assert_eq!(ran.end.get(&a), Some(&(0, 0)), "it left something");
    }
}

/// Forty traders with positions in hundreds of series, and the market maker
/// that quotes them, close at once (P66): the orders of each second stay
/// within the limit, with those of the actors that go on, and every one of
/// them gets on with it.
#[test]
fn closing_stays_within_the_limit_of_orders() {
    let traders: Vec<String> = (1..=40).map(|n| format!("retail-{n}")).collect();
    let mut all: Vec<&str> = traders.iter().map(String::as_str).collect();
    let room = RefCell::new(0);
    let began = RefCell::new(BTreeMap::new());
    let left = |s: &RosterStore| -> BTreeMap<String, Decimal> {
        let doc = s.show();
        let rows = doc["live"]["actors"].as_array().expect("a list");
        let of = |a: &Value| {
            let left = a["left"].as_str().expect("XYZ").parse().expect("decimal");
            (a["id"].as_str().expect("its id").to_owned(), left)
        };
        rows.iter().map(of).collect()
    };
    let only = all.clone();
    all.push("mm-options-2");
    // For a while, others trade so much that the limit, not the books, is
    // what holds the closing back.
    let busy: Vec<String> = (1..=40).map(|n| format!("busy-{n}")).collect();
    let busy: Vec<&str> = busy.iter().map(String::as_str).collect();
    let tight = RefCell::new(0);
    let script: Script<'_> = vec![
        (
            2,
            Box::new(|s| {
                let doc = now(s, &only, |a| {
                    for id in &only {
                        let t = &mut at(a, id)["actor"];
                        t["meanGapNs"] = json!(100_000_000);
                        (t["minLots"], t["maxLots"]) = (json!(2), json!(4));
                        (t["spot"], t["option"]) = (json!(1), json!(10));
                        (t["future"], t["perpetual"]) = (json!(0), json!(0));
                    }
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
            }),
        ),
        (
            60,
            Box::new(|s| {
                let doc = now(s, &all, |a| {
                    for id in &all {
                        at(a, id)["enabled"] = json!(false);
                    }
                });
                let runs = doc["live"]["ordersPerSecond"].as_u64().expect("a number");
                *room.borrow_mut() = 7_300 - runs;
            }),
        ),
        (
            63,
            Box::new(|s| {
                let added: Vec<&str> = busy.iter().copied().chain(["far-1"]).collect();
                let doc = now(s, &added, |a| {
                    let mut one = at(a, "retail-1").clone();
                    one["enabled"] = json!(true);
                    let t = &mut one["actor"];
                    t["meanGapNs"] = json!(50_000_000);
                    (t["minLots"], t["maxLots"]) = (json!(1), json!(1));
                    (t["spot"], t["option"]) = (json!(1), json!(0));
                    for id in &busy {
                        (one["id"], one["name"]) = (json!(id), json!(id));
                        a.as_array_mut().expect("a list").push(one.clone());
                    }
                    // And a maker far from the market, that moves all it has at every mark.
                    let mut far = at(a, "mm-spot-4").clone();
                    (far["id"], far["name"]) = (json!("far-1"), json!("far-1"));
                    let t = &mut far["actor"];
                    (t["levels"], t["step"], t["size"]) = (json!(100), json!(1), json!(1));
                    (t["sizeStep"], t["requoteMove"]) = (json!(0), json!("0"));
                    (t["halfSpread"], t["skew"]) = (json!("0.01"), json!("0"));
                    a.as_array_mut().expect("a list").push(far);
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
                let runs = doc["live"]["ordersPerSecond"].as_u64().expect("a number");
                *tight.borrow_mut() = 7_300 - runs;
            }),
        ),
        (
            66,
            Box::new(|s| {
                *began.borrow_mut() = left(s);
                let revision = s.show()["revision"].as_str().expect("one").parse();
                let revision = revision.expect("a number");
                for id in &all {
                    s.close(revision, id).expect("it closes");
                }
            }),
        ),
        (
            78,
            Box::new(|s| {
                now(s, &busy, |a| {
                    for id in &busy {
                        at(a, id)["enabled"] = json!(false);
                    }
                });
            }),
        ),
    ];
    let (ran, venue) = changed_with("limit", 136, None, false, script);
    let (room, began) = (room.into_inner(), began.into_inner());
    let tight = tight.into_inner();
    let closing: BTreeSet<u32> = all.iter().flat_map(|id| ran.agents(&venue, id)).collect();
    assert_eq!(closing.len(), all.len());
    let mut most = (0, 0);
    let mut held_back = 0;
    for (second, (orders, requotes)) in ran.sent.range(64..) {
        let of = orders.iter().filter(|(a, _)| closing.contains(a));
        let closes: u64 = of.map(|(_, n)| n).sum();
        let every: u64 = orders.values().sum::<u64>() + requotes;
        most = (most.0.max(closes), most.1.max(every));
        if *second < 78 {
            held_back = held_back.max(closes);
        }
    }
    println!("most in a second: {most:?}, of {room} to close with; {held_back} of {tight}");
    assert_eq!(held_back, tight, "the limit is what holds it back");
    assert!(most.0 <= room, "{most:?}, {room}");
    assert!(most.1 <= 7_300, "{most:?}");
    let held: u64 = ran.sent[&67].0.values().sum();
    assert!(held > 500, "there is much to close: {held}");
    let end = left(&ran.store);
    for id in &all {
        let (from, to) = (began[*id], end[*id]);
        assert!(to < from, "{id} got on with it: {from} to {to}");
    }
    let (from, to): (Decimal, Decimal) = (began.values().sum(), end.values().sum());
    println!("XYZ left: {from} to {to}");
    // They close in the same series, and what the books show is shared (P68).
    assert!(to * Decimal::from(20) < from, "{from} to {to}");
}

/// Two traders short of the perpetual close at once in a book that others
/// empty as fast as it fills (P68): that a look at it finds nobody does not
/// put off the next one, and they close.
#[test]
fn closing_goes_on_in_a_book_that_empties() {
    const BEGAN: u64 = 26;
    let short = ["short-1", "short-2"];
    let buyers: Vec<String> = (1..=6).map(|n| format!("buyer-{n}")).collect();
    let buyers: Vec<&str> = buyers.iter().map(String::as_str).collect();
    let makers: Vec<String> = (2..=7).map(|n| format!("mm-perp-{n}")).collect();
    let all: Vec<&str> = short.iter().chain(&buyers).copied().collect();
    let began = RefCell::new(Decimal::ZERO);
    let left = |s: &RosterStore| -> Decimal {
        let doc = s.show();
        let rows = doc["live"]["actors"].as_array().expect("a list").clone();
        let of = rows
            .iter()
            .filter(|a| short.iter().any(|id| a["id"] == *id));
        let left = of.map(|a| a["left"].as_str().expect("XYZ").parse::<Decimal>());
        left.map(|l| l.expect("decimal")).sum()
    };
    let mut script: Script<'_> = vec![
        (
            2,
            Box::new(|s| {
                let doc = now(s, &all, |a| {
                    let mut one = at(a, "retail-1").clone();
                    for id in &all {
                        (one["id"], one["name"]) = (json!(id), json!(id));
                        let buys = if short.contains(id) { 0 } else { 950 };
                        let t = &mut one["actor"];
                        t["meanGapNs"] = json!(if buys == 0 { 100_000_000 } else { 50_000_000 });
                        (t["minLots"], t["maxLots"]) = (json!(5), json!(9));
                        t["buyPerMille"] = json!(buys);
                        (t["spot"], t["perpetual"]) = (json!(0), json!(1));
                        (t["future"], t["option"]) = (json!(0), json!(0));
                        a.as_array_mut().expect("a list").push(one.clone());
                    }
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
                let has = |id: &str| {
                    let all = doc["actors"].as_array().expect("a list");
                    all.iter().any(|a| a["id"] == id)
                };
                let off: Vec<&str> = makers.iter().map(String::as_str).collect();
                let off: Vec<&str> = off.into_iter().filter(|id| has(id)).collect();
                now(s, &off, |a| {
                    for id in &off {
                        at(a, id)["enabled"] = json!(false);
                    }
                });
            }),
        ),
        (
            BEGAN - 6,
            Box::new(|s| {
                now(s, &short, |a| {
                    for id in &short {
                        at(a, id)["enabled"] = json!(false);
                    }
                });
            }),
        ),
        (
            BEGAN,
            Box::new(|s| {
                *began.borrow_mut() = left(s);
                let revision = s.show()["revision"].as_str().expect("one").parse();
                let revision = revision.expect("a number");
                for id in &short {
                    s.close(revision, id).expect("it closes");
                }
            }),
        ),
    ];
    for after in [10, 20, 30, 45, 60, 80] {
        script.push((
            BEGAN + after,
            Box::new(move |s| println!("after {after} s: {} XYZ", left(s))),
        ));
    }
    let (ran, venue) = changed_with("empties", BEGAN + 90, None, false, script);
    let closing: BTreeSet<u32> = short.iter().flat_map(|id| ran.agents(&venue, id)).collect();
    let orders = ran.sent.range(BEGAN..).map(|(_, (orders, _))| {
        let of = orders.iter().filter(|(a, _)| closing.contains(a));
        of.map(|(_, n)| n).sum::<u64>()
    });
    let orders: Vec<u64> = orders.collect();
    let (from, to) = (began.into_inner(), left(&ran.store));
    println!("XYZ left: {from} to {to}; orders by second: {orders:?}");
    assert!(from > Decimal::from(300), "there is much to close: {from}");
    // The buyers ask for about ten times what the book has.
    assert!(to * Decimal::from(4) < from, "{from} to {to}");
}

/// What is left of the positions of many that close at once, by how long ago
/// they were asked to (P68): run it in release.
#[test]
#[ignore = "a measurement: cargo test --release -- --ignored --nocapture closing_takes"]
fn closing_takes() {
    for at_once in [false, true] {
        println!("{}", if at_once { "at once" } else { "in parts" });
        takes(at_once);
    }
}

fn takes(at_once: bool) {
    let ids: Vec<String> = (1..=40)
        .map(|n| format!("retail-{n}"))
        .chain(["mm-options-2".to_owned()])
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let count = |s: &RosterStore, at: u64| {
        let doc = s.show();
        let of = doc["live"]["actors"].as_array().expect("a list").clone();
        let of = of.iter().filter(|a| a["state"] == "closing");
        let left = of.map(|a| a["left"].as_str().expect("XYZ").parse::<Decimal>());
        let left: Vec<Decimal> = left.map(|l| l.expect("decimal")).collect();
        let all: Decimal = left.iter().sum();
        println!("after {at:3} s: {all} XYZ of {} actors", left.len());
    };
    let mut script: Script<'_> = vec![
        (
            2,
            Box::new(|s| {
                now(s, &ids[..40], |a| {
                    for id in &ids[..40] {
                        let t = &mut at(a, id)["actor"];
                        t["meanGapNs"] = json!(250_000_000);
                        (t["minLots"], t["maxLots"]) = (json!(2), json!(9));
                        (t["spot"], t["option"]) = (json!(1), json!(9));
                        (t["future"], t["perpetual"]) = (json!(0), json!(0));
                    }
                });
            }),
        ),
        (
            300,
            Box::new(|s| {
                now(s, &ids, |a| {
                    for id in &ids {
                        at(a, id)["enabled"] = json!(false);
                    }
                });
            }),
        ),
        (
            306,
            Box::new(|s| {
                count(s, 0);
                let revision = s.show()["revision"].as_str().expect("one").parse();
                let revision = revision.expect("a number");
                for id in ids.iter().filter(|_| at_once) {
                    s.close(revision, id).expect("it closes");
                }
            }),
        ),
    ];
    for after in [10, 20, 30, 60, 90, 120, 180, 245] {
        script.push((306 + after, Box::new(move |s| count(s, after))));
    }
    let (ran, venue) = changed_with("takes", 555, None, false, script);
    let closing: BTreeSet<u32> = ids.iter().flat_map(|id| ran.agents(&venue, id)).collect();
    let mut by: Vec<(u64, u64, u64)> = Vec::new();
    for (second, (orders, requotes)) in ran.sent.range(304..) {
        let of = orders.iter().filter(|(a, _)| closing.contains(a));
        let all: u64 = orders.values().sum();
        by.push((of.map(|(_, n)| n).sum(), all + requotes, *second));
    }
    println!(
        "closing orders: {} in all, {:?} at most in a second; of everybody {:?}",
        by.iter().map(|b| b.0).sum::<u64>(),
        by.iter().max(),
        by.iter().map(|b| b.1).max()
    );
    let first: Vec<u64> = by.iter().take(130).map(|b| b.0).collect();
    println!("by second: {first:?}");
}

/// A change that the venue has no room for now waits, whatever the roster
/// of the next run has room for.
#[test]
fn the_limit_of_orders_is_of_what_runs_now() {
    let script: Script<'_> = vec![(
        5,
        Box::new(|s| {
            let wide = ["mm-fut-2", "mm-fut-3", "mm-fut-4", "mm-perp-2"];
            let ids = [&wide[..], &["mm-options-2"]].concat();
            let doc = now(s, &ids, |a| {
                for n in 3..=7 {
                    at(a, &format!("mm-perp-{n}"))["enabled"] = json!(false);
                }
                for n in 2..=4 {
                    at(a, &format!("mm-spot-{n}"))["enabled"] = json!(false);
                }
                for id in wide {
                    let m = &mut at(a, id)["actor"];
                    (m["levels"], m["step"]) = (json!(128), json!(1));
                    (m["size"], m["sizeStep"]) = (json!(1), json!(0));
                    m["limit"] = json!(6_000);
                }
                let desk = &mut at(a, "mm-options-2")["actor"];
                desk["options"]["requoteNs"] = json!(1_000_000_000_u64);
            });
            // The next run has room for it: the makers that are off from then
            // on still count in this one.
            let (next, live) = (&doc["ordersPerSecond"]["all"], &doc["live"]);
            assert!(next.as_u64() <= Some(7_300), "{doc}");
            assert_eq!(live["waiting"].as_array().map(Vec::len), Some(1), "{live}");
            assert_eq!(live["waiting"][0]["id"], "mm-perp-2");
            let why = live["waiting"][0]["reason"].as_str().expect("why");
            assert!(why.contains("orders a second: the most is 7,300"), "{why}");
        }),
    )];
    let (ran, _) = changed("orders", 20, script);
    assert_eq!(ran.live("mm-fut-2")["state"], "running");
    assert_eq!(ran.live("mm-options-2")["state"], "running");
    assert_eq!(ran.live("mm-perp-2"), Value::Null);
}

/// Arbitrageurs added, given another latency, stopped and started again
/// while the run goes on, with messages on their way to them, do what they
/// did when each message of their feeds was an event: the hash is of the
/// market of ADR 0035 with that version (1.2.117).
#[test]
fn arbitrageurs_change_with_messages_on_their_way() {
    // The third of cash and carry has no package under way when it changes:
    // it asks for more than there is until the second change.
    let (parity, relation) = ("arb-parity-1", "arb-relation-3");
    let latency = |fixed: u64, mean: u64| json!({ "floorNs": fixed, "meanNs": mean });
    let set = |s: &RosterStore, id: &str, data: Value, tau: &str| {
        let doc = now(s, &[id], |a| {
            let arb = &mut at(a, id)["actor"];
            arb["marketData"] = data;
            arb["tau"] = json!(tau);
        });
        assert_eq!(doc["live"]["waiting"], json!([]), "{id}: {}", doc["live"]);
    };
    let on = |s: &RosterStore, ids: &[&str], on: bool| {
        now(s, ids, |a| {
            for id in ids {
                at(a, id)["enabled"] = json!(on);
            }
        });
    };
    let new = ["new-parity", "new-relation"];
    let script: Script<'_> = vec![
        (
            10,
            Box::new(|s| {
                let doc = now(s, &new, |a| {
                    for (id, from) in new.iter().zip([parity, relation]) {
                        let mut e = at(a, from).clone();
                        (e["id"], e["name"]) = (json!(id), json!(id));
                        e["actor"]["tau"] = json!("0.0005");
                        if *from == *relation {
                            e["actor"]["relations"] = json!(["perpBasis"]);
                            e["actor"]["basisIntervals"] = json!(900);
                        }
                        a.as_array_mut().expect("a list").push(e);
                    }
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
            }),
        ),
        // Far slower, then fast again with the slow messages on their way.
        (
            25,
            Box::new(|s| set(s, parity, latency(400_000_000, 90_000_000), "0.001")),
        ),
        (
            26,
            Box::new(|s| set(s, relation, latency(700_000_000, 0), "5")),
        ),
        (
            40,
            Box::new(|s| set(s, parity, latency(100_000, 0), "0.0008")),
        ),
        (
            41,
            Box::new(|s| set(s, relation, latency(100_000, 50_000), "0.0008")),
        ),
        (44, Box::new(|s| on(s, &[new[0], relation], false))),
        (55, Box::new(|s| on(s, &[new[0], relation], true))),
        (
            60,
            Box::new(|s| {
                let doc = now(s, &["push-1", "push-2"], |a| {
                    // Takers who only buy futures take them off the parity.
                    for (id, from) in [("push-1", "retail-1"), ("push-2", "retail-2")] {
                        let mut e = at(a, from).clone();
                        (e["id"], e["name"]) = (json!(id), json!(id));
                        let r = &mut e["actor"];
                        r["buyPerMille"] = json!(1_000);
                        r["meanGapNs"] = json!(100_000_000);
                        (r["minLots"], r["maxLots"]) = (json!(400), json!(500));
                        (r["spot"], r["perpetual"], r["option"]) = (json!(0), json!(1), json!(0));
                        r["future"] = json!(20);
                        a.as_array_mut().expect("a list").push(e);
                    }
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
            }),
        ),
        (95, Box::new(|s| on(s, &new, false))),
    ];
    let (ran, venue) = changed_with("latency", 130, Some(2), true, script);
    for id in [parity, relation] {
        assert_eq!(ran.live(id)["state"], "running", "{id}");
    }
    let traded = [parity, relation, new[0], new[1]].map(|id| {
        let of = ran.agents(&venue, id);
        of.iter()
            .filter_map(|a| ran.orders.get(a))
            .map(BTreeSet::len)
            .sum::<usize>()
    });
    assert!(traded.iter().sum::<usize>() > 0, "one trades: {traded:?}");
    assert_eq!(ran.looks, (36_698, 20_056));
    assert_eq!(
        ran.hash,
        "28c299c10ab72603a4d1fa3db4097fc4a4cc03f2bf7c6005b94639479b56ac1e"
    );
}

/// A market maker of one book and one of several go to 250 levels a side
/// while the run goes on: their ladders are whole within seconds, and the
/// venue has no second over the limit of orders, nor the one of the change.
fn deeper(name: &str, strikes: Option<u32>) -> Ran {
    let both = ["mm-perp-2", "new-desk"];
    let script: Script<'_> = vec![
        (
            10,
            Box::new(|s| {
                let doc = now(s, &["new-desk"], |a| {
                    a.as_array_mut().expect("a list").push(json!({
                        "id": "new-desk",
                        "name": "new-desk",
                        "enabled": true,
                        "actor": {
                            "type": "desk",
                            "books": ["spot", "perpetual"],
                            "linear": {
                                "levels": 20, "step": 5, "size": "1", "limit": "500",
                                "halfSpread": "0.00091", "skew": "0.0005",
                                "requoteMove": "0", "refillNs": 100_000_000,
                            },
                            "options": null,
                            "hedge": {
                                "book": "future", "band": "1", "limit": "300",
                                "gapNs": 1_000_000_000,
                            },
                        },
                    }));
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
            }),
        ),
        (
            40,
            Box::new(move |s| {
                let before = s.show()["live"]["ordersPerSecond"].as_u64();
                let doc = now(s, &both, |a| {
                    let maker = &mut at(a, "mm-perp-2")["actor"];
                    (maker["levels"], maker["step"]) = (json!(250), json!(5));
                    (maker["size"], maker["sizeStep"]) = (json!(1), json!(0));
                    maker["limit"] = json!(500);
                    at(a, "new-desk")["actor"]["linear"]["levels"] = json!(250);
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
                // 247 levels more of one book and 230 of two, a side.
                assert_eq!(
                    doc["live"]["ordersPerSecond"].as_u64(),
                    before.map(|n| n + 2 * 247 + 2 * 2 * 230)
                );
            }),
        ),
    ];
    let (ran, venue) = changed_with(name, 100, strikes, false, script);
    for (id, whole) in [("mm-perp-2", 500), ("new-desk", 1_000)] {
        assert_eq!(ran.live(id)["state"], "running", "{id}");
        let agents = ran.agents(&venue, id);
        assert_eq!(agents.len(), 1, "{id}");
        let placed: u64 = (40..45)
            .filter_map(|s| ran.sent.get(&s)?.0.get(&agents[0]))
            .sum();
        let open = ran.end[&agents[0]].0;
        println!("{id}: {placed} orders in five seconds, {open} open at the end");
        assert!(placed * 10 >= whole * 9, "{id}: {placed} of {whole}");
        assert!(
            open * 10 >= u128::from(whole) * 9,
            "{id}: {open} of {whole}"
        );
    }
    let every = ran.sent.range(1..).map(|(s, (orders, requotes))| {
        let all = orders.values().sum::<u64>() + requotes;
        (all, *s)
    });
    let most = every.max().expect("orders");
    println!("most in a second: {most:?}");
    assert!(most.0 <= 7_300, "{most:?}");
    ran
}

#[test]
fn makers_go_to_250_levels_in_the_run() {
    deeper("deeper", Some(2));
}

/// The pace of a run of the hosted market around that change.
#[test]
#[ignore = "a measurement: cargo test --release -- --ignored --nocapture the_pace_of_a_deeper"]
fn the_pace_of_a_deeper_ladder() {
    let ran = deeper("pace", None);
    let of = |from: u64, to: u64| {
        let took = ran.began[&to].duration_since(ran.began[&from]);
        took.as_millis() / u128::from(to - from)
    };
    for (from, to) in [(20, 40), (40, 41), (41, 42), (42, 45), (45, 60), (60, 99)] {
        println!("seconds {from} to {to}: {} ms each", of(from, to));
    }
}

/// Actors of every type start on reserve accounts and trade; past the
/// reserves, or the makers a book takes, they wait.
#[test]
fn actors_are_added_from_the_reserves() {
    let of = [
        ("mm-spot-2", "halfSpread", json!("0.00123")),
        ("mm-fut-2", "halfSpread", json!("0.00123")),
        ("retail-1", "buyPerMille", json!(480)),
        ("momentum-1", "lookback", json!(6)),
        ("limit-1", "gtcPerMille", json!(650)),
        ("value-1", "weight", json!(400)),
        ("arb-parity-1", "tau", json!("0.001")),
        ("arb-relation-1", "tau", json!("0.001")),
    ];
    let new: Vec<String> = of.iter().map(|o| format!("new-{}", o.0)).collect();
    let copy = |a: &mut Value, id: &str, as_id: &str| {
        // The factory roster has none of parity.
        let mut e = if id == "arb-parity-1" {
            serde_json::to_value(before_depth::parity()).expect("json")
        } else {
            at(a, id).clone()
        };
        e["id"] = json!(as_id);
        e["name"] = json!(as_id);
        a.as_array_mut().expect("a list").push(e);
    };
    let script: Script<'_> = vec![
        (
            10,
            Box::new(|s| {
                let mut ids: Vec<&str> = new.iter().map(String::as_str).collect();
                ids.push("new-desk");
                let doc = now(s, &ids, |a| {
                    for ((id, field, value), name) in of.iter().zip(&new) {
                        copy(a, id, name);
                        at(a, name)["actor"][*field] = value.clone();
                    }
                    copy(a, "mm-options-2", "new-desk");
                    at(a, "new-desk")["actor"]["options"]["halfSpread"] = json!("0.0051");
                });
                assert_eq!(doc["live"]["waiting"], json!([]), "{}", doc["live"]);
                let left = &doc["live"]["reserves"];
                assert_eq!(left["makers"], json!({ "free": 15 - 6, "all": 15 }));
                assert_eq!(left["takers"], json!({ "free": 40 - 4, "all": 40 }));
                assert_eq!(left["arbitrageurs"], json!({ "free": 8 - 2, "all": 8 }));
                assert_eq!(left["desks"], json!({ "free": 8 - 1, "all": 8 }));
            }),
        ),
        (
            50,
            Box::new(|s| {
                // Out of the roster, not only off.
                now(s, &["new-limit-1"], |a| {
                    let list = a.as_array_mut().expect("a list");
                    list.retain(|e| e["id"] != "new-limit-1");
                });
                // Nine accounts of makers are left: one of the futures, not
                // two.
                let doc = now(s, &["f-1", "f-2"], |a| {
                    for (id, half) in [("f-1", "0.00131"), ("f-2", "0.00132")] {
                        copy(a, "mm-fut-2", id);
                        at(a, id)["actor"]["halfSpread"] = json!(half);
                    }
                });
                let waiting = &doc["live"]["waiting"];
                assert_eq!(waiting.as_array().map(Vec::len), Some(1), "{waiting}");
                assert_eq!(waiting[0]["id"], "f-2");
                let why = waiting[0]["reason"].as_str().expect("why");
                assert!(why.contains("no account left"), "{why}");
            }),
        ),
    ];
    let (ran, venue) = changed("add", 170, script);
    for id in new.iter().map(String::as_str).chain(["new-desk", "f-1"]) {
        let agents = ran.agents(&venue, id);
        assert_eq!(
            agents.len(),
            if id.contains("fut") || id == "f-1" {
                5
            } else {
                1
            }
        );
        let gone = id == "new-limit-1";
        assert_eq!(
            ran.live(id)["state"],
            if gone { "off" } else { "running" },
            "{id}"
        );
        for a in agents {
            assert!(a >= RESERVE_FIRST, "{id} {a}");
            assert!(ran.shown.contains(&a), "{id} has its row");
            if gone {
                assert_eq!(ran.end.get(&a), Some(&(0, 0)));
            } else if !id.contains("arb") && !id.contains("momentum") {
                assert!(at_work(&ran, a, 150), "{id} trades");
            }
        }
    }
    let reserves = ran
        .shown
        .iter()
        .filter(|a| (RESERVE_FIRST..100_000).contains(*a));
    assert_eq!(reserves.count(), 18, "the others are not shown");
}
