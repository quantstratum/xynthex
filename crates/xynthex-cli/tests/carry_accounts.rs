//! ADR 0026: accounts keep their balance and open positions from one run
//! to the next, through `serve` itself. An account buys the perpetual over
//! REST in run N; run N+1, continued from the carry, shows the same
//! position (lots, basis and entry price) on `GET /api/v1/positions` and
//! the cash run N ended with on `GET /api/v1/account`, and its run files
//! replay (the carried positions are in its manifest). A carried option
//! whose expiry passed between the runs is settled into that cash and
//! listed among the account's settlements, marked `atRunStart`.
//!
//! The fills of run N stay readable in run N+1 (ADR 0026 addendum): the
//! history store serves them on `GET /api/v1/fills?runId=` as run N served
//! them, `GET /api/v1/runs` lists both runs, and `GET /api/v1/account`
//! shows run N's totals as `previousRun`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Speed, SystemWall};
use xynthex_gateway::diag::Protocol;
use xynthex_history::Settings;
use xynthex_scenarios::account_carry::{
    ACCOUNT_CARRY_FILE, AccountCarry, HeldKind, HeldPosition, settlement_cash,
};
use xynthex_scenarios::rfull::{RFullConfig, initial_listing};
use xynthex_scenarios::run_files::{fingerprint_input, replay_any};
use xynthex_scenarios::serve::{
    ACCOUNTS_FILE, CARRY_FILE, Continuity, Control, GatewayConfig, HistoryConfig, ServeConfig,
    continue_from_carry, restore_account_carry, restore_accounts, serve_with,
};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};

const ACCOUNT: AccountId = AccountId(100);
const TOKEN: &str = "carry-100-token";
const CASH: i128 = 10_000_000_000_000;
const PERP: &str = "XYZ-PERP";

/// Bounds a wait so a hang fails; nothing is decided by it.
const BOUND: Duration = Duration::from_secs(180);

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("carry-accounts-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config(runs: &Path, name: &str, resume: bool) -> ServeConfig {
    // Long enough for the test: the run ends by the test's stop.
    let mut scenario = RFullConfig::seconds(7, 3_600);
    scenario.options_mms = 1;
    scenario.extra_feeds = 0;
    scenario.latency_agents = 0;
    scenario.noise_traders = 1;
    scenario.arbitrageur = false;
    scenario.strikes.count = 2;
    scenario.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(CASH),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    scenario.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    ServeConfig {
        scenario,
        run_dir: runs.join(name),
        speed: Speed::new(Decimal::ONE).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(ACCOUNT, TOKEN.as_bytes().to_vec())],
            tokens: vec![(ACCOUNT, TOKEN.to_owned())],
            stop_grace: Duration::from_secs(600),
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            ..GatewayConfig::default()
        },
        continuity: Continuity {
            resume,
            carry: Some(runs.join(CARRY_FILE)),
            preset: "seconds".to_owned(),
            accounts: Some(runs.join(ACCOUNTS_FILE)),
            ..Continuity::default()
        },
        history: Some(HistoryConfig {
            settings: Settings::at(runs.join("history.db")),
            feed: 1,
        }),
        previous_run: None,
    }
}

/// One HTTP/1.1 request: the status and the JSON body.
fn http(addr: SocketAddr, method: &str, path: &str, body: &Value) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(BOUND)).expect("timeout");
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf[9..12].parse().expect("status");
    let body = buf.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// The account's open position in `instrument`, once a released
/// collateral view shows it.
fn position(addr: SocketAddr, instrument: u32) -> Value {
    let deadline = Instant::now() + BOUND;
    loop {
        assert!(Instant::now() < deadline, "no position in time");
        let (code, body) = http(addr, "GET", "/api/v1/positions", &Value::Null);
        // 503 until the run's first view of the account (QA P6).
        assert!(code == 200 || code == 503, "{code} {body}");
        if let Some(p) = body["positions"]
            .as_array()
            .and_then(|ps| ps.iter().find(|p| p["instrument"] == instrument))
        {
            return p.clone();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The account view, once it has a released collateral view.
fn account(addr: SocketAddr) -> Value {
    let deadline = Instant::now() + BOUND;
    loop {
        assert!(Instant::now() < deadline, "no collateral view in time");
        let (code, body) = http(addr, "GET", "/api/v1/account", &Value::Null);
        assert_eq!(code, 200, "{body}");
        if !body["collateral"].is_null() {
            return body;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn perp_id(cfg: &ServeConfig) -> u32 {
    initial_listing(&cfg.scenario)
        .iter()
        .find(|(s, _)| s.spec().symbol == PERP)
        .map(|(s, _)| s.spec().id.0)
        .expect("the perpetual is listed")
}

/// One run of `cfg`: `probe` gets the WS address once the run is up and
/// the run is stopped once it returns, with what `probe` returned.
fn run<T: Send + 'static>(
    cfg: &ServeConfig,
    probe: impl FnOnce(SocketAddr) -> T + Send + 'static,
) -> T {
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let stop: Sender<Control> = tx.clone();
    let prober = std::thread::spawn(move || {
        let bound = ready_rx.recv_timeout(BOUND).expect("ready");
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Ws)
            .map(|(_, a)| *a)
            .expect("ws");
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe(addr)));
        stop.send(Control::Stop).expect("stop");
        out
    });
    let served = serve_with(
        cfg,
        SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).expect("ready");
        },
    );
    drop(tx);
    let out = match prober.join().expect("prober") {
        Ok(out) => out,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    served.expect("served");
    out
}

#[test]
fn a_position_opened_in_one_run_is_held_in_the_next() {
    let runs = runs_dir("perp");

    // Run N: a market buy of 2 lots of the perpetual over REST.
    let first = config(&runs, "n", false);
    let perp = perp_id(&first);
    let (opened, live_fills) = run(&first, move |addr| {
        // The makers quote from the first marks on: until then a market
        // order finds no opposite price.
        let deadline = Instant::now() + BOUND;
        for cl in 1.. {
            assert!(Instant::now() < deadline, "no fill in time");
            let (code, body) = http(
                addr,
                "POST",
                "/api/v1/orders",
                &json!({
                    "clOrdId": cl.to_string(), "instrument": perp, "side": "buy",
                    "qty": "2", "ordType": "market",
                }),
            );
            if code == 200 && body["cumQty"] == "2" {
                break;
            }
            assert!(
                code == 422 && body["reason"] == "NoOppositePrice",
                "{code} {body}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
        let held = position(addr, perp);
        let (code, fills) = http(addr, "GET", "/api/v1/fills", &Value::Null);
        assert_eq!(code, 200, "{fills}");
        (held, fills)
    });
    assert_eq!(opened["lots"], "2", "{opened}");
    // What the client saved: run N's `latest` when it read its fills.
    let live_latest: u64 = live_fills["latest"]
        .as_str()
        .and_then(|l| l.parse().ok())
        .expect("latest");
    let live_fills = live_fills["fills"].as_array().expect("fills").clone();
    assert!(!live_fills.is_empty());

    // What run N ended with: the perpetual position by symbol, its basis,
    // and the ledger's cash.
    let carry = AccountCarry::read(&runs.join(ACCOUNT_CARRY_FILE)).expect("account carry");
    let held = carry
        .accounts
        .iter()
        .find(|a| a.account == ACCOUNT)
        .expect("the account is carried");
    let p = held
        .positions
        .iter()
        .find(|p| p.symbol == PERP)
        .expect("the perpetual is carried");
    assert_eq!(p.q, 2);
    assert_eq!(opened["basis"], p.basis.to_string(), "{opened}");
    assert!(held.cash < CASH, "the fee was paid: {}", held.cash);
    // Run N's totals: an opening buy realises nothing and pays its fee.
    let totals = held.totals.expect("the run's totals are carried");
    assert_eq!(totals.realised, 0);
    assert!(totals.fees > 0, "{totals:?}");
    let first_run = carry.run_id.clone();

    // A call of an expiry long past, held too: no run lists it again, so
    // the next run settles it at the carried index, in the money.
    let mut carry = carry.clone();
    let expired = HeldPosition {
        symbol: "XYZ-20000107-500-C".to_owned(),
        q: 3,
        basis: 0,
        lot: Decimal::ONE,
        contract_size: Decimal::new(1, 1),
        kind: HeldKind::Option {
            strike: 500,
            call: true,
        },
    };
    let paid = settlement_cash(&expired, carry.index).expect("no overflow");
    assert!(paid > 0, "in the money at {}", carry.index);
    carry
        .accounts
        .iter_mut()
        .find(|a| a.account == ACCOUNT)
        .expect("the account is carried")
        .positions
        .push(expired);
    carry
        .write(&runs.join(ACCOUNT_CARRY_FILE))
        .expect("account carry");

    // Run N+1, continued as the CLI does it.
    let mut second = config(&runs, "n1", true);
    let (_, warnings) = continue_from_carry(&mut second);
    assert!(warnings.is_empty(), "{warnings:?}");
    let _ = restore_accounts(&mut second);
    let warnings = restore_account_carry(&mut second);
    assert_eq!(
        second.scenario.external[0].cash,
        CashQ(held.cash + paid),
        "{warnings:?}"
    );
    assert_eq!(second.scenario.carried.len(), 1, "{warnings:?}");
    assert_eq!(second.scenario.carry_settled.len(), 1, "{warnings:?}");
    let perp = perp_id(&second);
    let probe_run = first_run.clone();
    let (held_then, view, run_list, past, current, unknown, saved) = run(&second, move |addr| {
        let held = position(addr, perp);
        let view = account(addr);
        let (code, run_list) = http(addr, "GET", "/api/v1/runs", &Value::Null);
        assert_eq!(code, 200, "{run_list}");
        let past = format!("/api/v1/fills?runId={probe_run}");
        let (code, past) = http(addr, "GET", &past, &Value::Null);
        assert_eq!(code, 200, "{past}");
        let (code, current) = http(addr, "GET", "/api/v1/fills", &Value::Null);
        assert_eq!(code, 200, "{current}");
        // QA 50: a well formed id the store does not know is 404, a
        // malformed one 400 naming `runId`.
        let (code, unknown) = http(
            addr,
            "GET",
            "/api/v1/fills?runId=00000000-0000-4000-8000-000000000000",
            &Value::Null,
        );
        assert_eq!(code, 404, "{unknown}");
        let (code, malformed) = http(addr, "GET", "/api/v1/fills?runId=nope", &Value::Null);
        assert_eq!(code, 400, "{malformed}");
        assert_eq!(malformed["param"], "runId", "{malformed}");
        assert_eq!(malformed["reason"], "Unsupported", "{malformed}");
        // QA 50: the client that saved run N's `through` pages on from it.
        let saved = format!("/api/v1/fills?runId={probe_run}&from={}", live_latest + 1);
        let (code, saved) = http(addr, "GET", &saved, &Value::Null);
        assert_eq!(code, 200, "{saved}");
        (held, view, run_list, past, current, unknown, saved)
    });
    // Run N's fills, as run N served them.
    assert_eq!(past["fills"].as_array(), Some(&live_fills), "{past}");
    assert_eq!(past["runId"], first_run.as_str(), "{past}");
    // QA 50: `latest` is run N's last store position, a report that is
    // not a fill included (the market order's `orderDone` follows its
    // last fill), not the last fill's `acctSeq`.
    let last_fill: u64 = live_fills.last().expect("a fill")["acctSeq"]
        .as_str()
        .and_then(|a| a.parse().ok())
        .expect("acctSeq");
    let past_latest: u64 = past["latest"]
        .as_str()
        .and_then(|l| l.parse().ok())
        .expect("latest");
    assert!(live_latest > last_fill, "{live_latest} {last_fill}");
    assert!(past_latest >= live_latest, "{past} {live_latest}");
    assert_eq!(past["through"], past["latest"], "{past}");
    assert_eq!(saved["fills"], json!([]), "{saved}");
    assert_eq!(saved["latest"], past["latest"], "{saved}");
    // The current run's page is unchanged: its own fills, none yet.
    assert_eq!(current["fills"], json!([]), "{current}");
    assert!(current.get("runId").is_none(), "{current}");
    assert_eq!(unknown["param"], "runId", "{unknown}");
    assert_eq!(unknown["reason"], "UnknownRun", "{unknown}");
    // Both runs, newest first: run N+1 runs, run N ended.
    let listed = run_list["runs"].as_array().expect("runs");
    assert_eq!(listed.len(), 2, "{run_list}");
    assert_eq!(listed[0]["status"], "running", "{run_list}");
    assert_eq!(listed[1]["runId"], first_run.as_str(), "{run_list}");
    assert_eq!(listed[1]["status"], "ended", "{run_list}");
    assert!(listed[1]["endT"].is_string(), "{run_list}");
    assert_eq!(run_list["next"], Value::Null, "{run_list}");
    // Run N's totals on the account view.
    let prev = &view["previousRun"];
    assert_eq!(prev["runId"], first_run.as_str(), "{view}");
    assert_eq!(prev["realised"], totals.realised.to_string(), "{view}");
    assert_eq!(prev["fees"], totals.fees.to_string(), "{view}");
    assert_eq!(prev["funding"], totals.funding.to_string(), "{view}");
    for field in ["lots", "basis", "entryPrice"] {
        assert_eq!(held_then[field], opened[field], "{field}: {held_then}");
    }
    // Counters count this run: nothing realised, no fee yet.
    assert_eq!(held_then["realised"], "0", "{held_then}");
    assert_eq!(held_then["fees"], "0", "{held_then}");
    assert_eq!(view["collateral"]["cash"], (held.cash + paid).to_string());
    // The settled call is the account's settlement at the run's start.
    let settled = view["settled"].as_array().expect("settled");
    assert_eq!(settled.len(), 1, "{view}");
    let row = &settled[0];
    assert_eq!(row["atRunStart"], "XYZ-20000107-500-C", "{row}");
    assert_eq!(row["instrument"], 0, "{row}");
    assert_eq!(row["lots"], "3", "{row}");
    assert_eq!(row["cash"], paid.to_string(), "{row}");
    assert_eq!(
        row["price"]
            .as_str()
            .and_then(|p| p.parse::<Decimal>().ok()),
        Some(carry.index),
        "{row}"
    );

    // The carried position is part of run N+1's configuration: its run
    // files replay to the same hashes.
    replay_any(&runs.join("n1"), &fingerprint_input(), false).expect("run N+1 replays");
    let _ = std::fs::remove_dir_all(&runs);
}
