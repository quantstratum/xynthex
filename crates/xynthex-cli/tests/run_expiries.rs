//! ADR 0025, end to end through `serve`: a run of the `seconds` preset
//! that holds Friday's 08:00 UTC expiry, with an external account trading
//! over REST. The account buys the expiring weekly future and a call of
//! that date and rests a buy on the future; at the expiry the run settles
//! them: the account's `settled` rows carry the settlement price and the
//! cash (the future realised against its fill, the call's intrinsic
//! value), its positions on them are gone, the resting order is done with
//! `cancelReason` `expired`, an order on the expired future is rejected
//! `NotActive`, the instruments say `Expired` and the next date is listed.
//! The sealed run replays to its output hash (the verification).

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use serde_json::{Value, json};
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::Speed;
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::rfull::{MarketProfile, RFullConfig};
use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir};
use xynthex_scenarios::serve::{GatewayConfig, ServeConfig, serve_with};
use xynthex_tape::manifest::EndReason;
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};

const EXT: AccountId = AccountId(100);
const TOKEN: &str = "ext-100-token";
const SEC: u64 = 1_000_000_000;

fn fresh(name: &str) -> PathBuf {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("run-expiries-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    let dir = root.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let mut staging = dir.as_os_str().to_owned();
    staging.push(".diag-staging");
    let _ = std::fs::remove_dir_all(PathBuf::from(staging));
    dir
}

/// The `seconds` preset as `parse_config` builds it (ADR 0025: it rolls in
/// the run), light, from 40 s before Friday's expiry for 80 s, with one
/// external account and its feed.
fn config(name: &str) -> (ServeConfig, SimTime) {
    let mut s = RFullConfig::seconds(7, 80)
        .with_market(MarketProfile::LIQUID)
        .with_funding_on_grid()
        .with_roll();
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    let cal = s.calendar;
    let expiry = cal.expiry(cal.day_of(s.start).unwrap() + 4).unwrap();
    s.start = SimTime(expiry.0 - 40 * SEC);
    s.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        // The REST session's slot beside an interactive one.
        max_sessions: 2,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    s.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    assert!(s.rolls_in_run());
    s.validate_serve().unwrap();
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        previous_run: None,
        scenario: s,
        run_dir: fresh(name),
        speed: Speed::new(Decimal::from(2)).unwrap(),
        gateway: GatewayConfig {
            // The order session's secret is the account's token.
            secrets: vec![(EXT, TOKEN.as_bytes().to_vec())],
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            tokens: vec![(EXT, TOKEN.into())],
            rest_orders: xynthex_ws::RestOrders {
                enabled: true,
                wait: Duration::from_secs(120),
                ..xynthex_ws::RestOrders::default()
            },
            stop_grace: Duration::from_secs(600),
            ..GatewayConfig::default()
        },
    };
    (cfg, expiry)
}

/// One HTTP/1.1 request with the account's token: the status code and the
/// JSON body.
fn http(addr: SocketAddr, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(300))).unwrap();
    let text = body.map(Value::to_string).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
    .unwrap();
    let mut buf = String::new();
    s.read_to_string(&mut buf).unwrap();
    let code: u16 = buf.get(9..12).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = buf.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn digits(v: &Value) -> u128 {
    v.as_str()
        .unwrap_or_else(|| panic!("a digit string: {v}"))
        .parse()
        .unwrap()
}

fn dec(v: &Value) -> Decimal {
    v.as_str()
        .unwrap_or_else(|| panic!("a decimal string: {v}"))
        .parse()
        .unwrap()
}

/// The simulated time of the run now.
fn now(addr: SocketAddr) -> u128 {
    digits(&http(addr, "GET", "/api/v1/status", None).1["t"])
}

/// A market buy of one lot of `instrument`, sent again until it fills
/// (the makers quote from their first marks): the fill's price in ticks.
fn buy(addr: SocketAddr, cl: &mut u64, instrument: u64) -> u128 {
    let mut last = Value::Null;
    for _ in 0..200 {
        *cl += 1;
        let (_, a) = http(
            addr,
            "POST",
            "/api/v1/orders",
            Some(&json!({
                "clOrdId": cl.to_string(), "instrument": instrument, "side": "buy",
                "qty": "1", "ordType": "market",
            })),
        );
        if let Some(fill) = a["reports"]
            .as_array()
            .and_then(|r| r.iter().find(|r| r["type"] == "fill"))
        {
            return digits(&fill["price"]);
        }
        last = a;
        std::thread::sleep(Duration::from_millis(100));
    }
    let book = http(addr, "GET", &format!("/api/v1/book/{instrument}"), None).1;
    panic!("no fill on {instrument}: {last}\nbook {book}");
}

#[test]
fn a_serve_run_settles_an_external_account_at_the_expiry() {
    let (cfg, expiry) = config("friday");
    let t_expiry = u128::from(expiry.0);
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let (_tx, rx) = channel();
    let probe = std::thread::spawn(move || {
        let addr = ready_rx
            .recv()
            .unwrap()
            .iter()
            .find(|(p, _)| *p == Protocol::Ws)
            .map(|(_, a)| *a)
            .unwrap();
        // REST answers 503 until its view has the feed's first snapshot.
        for _ in 0..600 {
            if http(addr, "GET", "/api/v1/run", None).0 == 200 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // The definitions follow the feed's first release.
        let mut defs = Vec::new();
        for _ in 0..600 {
            let (code, list) = http(addr, "GET", "/api/v1/instruments", None);
            assert_eq!(code, 200, "{list}");
            defs = list["instruments"].as_array().unwrap().clone();
            if !defs.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let of_expiry = |kind: &str| -> Vec<Value> {
            defs.iter()
                .filter(|d| d["kind"] == kind && digits(&d["expiry"]) == t_expiry)
                .cloned()
                .collect()
        };
        // The expiry is listed 40 s ahead, its window cut to the run.
        let future = of_expiry("Future").pop().unwrap_or_else(|| {
            let seen: Vec<String> = defs
                .iter()
                .map(|d| format!("{} {} {}", d["kind"], d["symbol"], d["expiry"]))
                .collect();
            panic!("no future of {t_expiry}: {seen:?}")
        });
        assert_eq!(digits(&future["settlementWindow"]), u128::from(40 * SEC));
        let call = of_expiry("Option")
            .into_iter()
            .filter(|d| d["putCall"] == "Call")
            .min_by_key(|d| dec(&d["strike"]))
            .expect("a call of the date");
        let fid = future["instrument"].as_u64().unwrap();
        let cid = call["instrument"].as_u64().unwrap();
        let mut cl = 0;
        let fut_fill = buy(addr, &mut cl, fid);
        buy(addr, &mut cl, cid);
        // A buy resting 2 % below the future's fill.
        cl += 1;
        let (code, rest) = http(
            addr,
            "POST",
            "/api/v1/orders",
            Some(&json!({
                "clOrdId": cl.to_string(), "instrument": fid, "side": "buy", "qty": "1",
                "ordType": "limit", "tif": "gtc", "price": (fut_fill * 98 / 100).to_string(),
            })),
        );
        assert_eq!(code, 200, "{rest}");
        assert_eq!(rest["status"], "new", "{rest}");
        let resting = digits(&rest["orderId"]);
        assert!(now(addr) < t_expiry, "the orders went in before the expiry");

        // Past the expiry.
        while now(addr) <= t_expiry + u128::from(2 * SEC) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let (_, account) = http(addr, "GET", "/api/v1/account", None);
        let settled = account["settled"].as_array().unwrap().clone();
        let row = |id: u64| {
            settled
                .iter()
                .find(|r| r["instrument"].as_u64() == Some(id))
                .unwrap_or_else(|| panic!("no settled row for {id}: {account}"))
                .clone()
        };
        let (f, c) = (row(fid), row(cid));
        let price = dec(&f["price"]);
        assert_eq!(dec(&c["price"]), price);
        assert_eq!(digits(&f["lots"]), 1);
        assert_eq!(digits(&c["lots"]), 1);
        // The future realises (A_T - fill) * M, M = 0.01, in micro USDC; the
        // call pays max(A_T - K, 0) * M, M = 0.1.
        let micro = Decimal::from(1_000_000);
        let tick = dec(&future["tick"]);
        let fill = Decimal::from(fut_fill) * tick;
        let want_f = (price - fill) * dec(&future["contractSize"]) * micro;
        let got_f: Decimal = f["cash"].as_str().unwrap().parse().unwrap();
        assert!((got_f - want_f).abs() <= Decimal::ONE, "{got_f} {want_f}");
        let k = dec(&call["strike"]);
        let want_c = (price - k).max(Decimal::ZERO) * dec(&call["contractSize"]) * micro;
        let got_c: Decimal = c["cash"].as_str().unwrap().parse().unwrap();
        assert!((got_c - want_c).abs() <= Decimal::ONE, "{got_c} {want_c}");
        // No position is left on them.
        let (_, positions) = http(addr, "GET", "/api/v1/positions", None);
        let held = positions.to_string();
        for id in [fid, cid] {
            assert!(
                !positions["positions"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|p| p["instrument"].as_u64() == Some(id))),
                "{held}"
            );
        }
        // The resting order was cancelled by the settlement.
        let (_, order) = http(addr, "GET", &format!("/api/v1/orders/{resting}"), None);
        let done = order["reports"]
            .as_array()
            .and_then(|r| r.iter().find(|r| r["type"] == "orderDone"))
            .unwrap_or_else(|| panic!("{order}"))
            .clone();
        assert_eq!(done["cancelReason"], "expired", "{order}");
        // An order on the expired future is refused NotActive.
        cl += 1;
        let (code, refused) = http(
            addr,
            "POST",
            "/api/v1/orders",
            Some(&json!({
                "clOrdId": cl.to_string(), "instrument": fid, "side": "buy", "qty": "1",
                "ordType": "market",
            })),
        );
        assert_eq!(refused["outcome"], "rejected", "{code} {refused}");
        assert_eq!(refused["reason"], "NotActive", "{refused}");
        // The expired instruments say so and the next date is listed at T.
        let (_, list) = http(addr, "GET", "/api/v1/instruments", None);
        let defs = list["instruments"].as_array().unwrap();
        for id in [fid, cid] {
            if let Some(d) = defs.iter().find(|d| d["instrument"].as_u64() == Some(id)) {
                assert_eq!(d["status"], "Expired", "{d}");
            }
        }
        assert!(
            defs.iter()
                .any(|d| digits(&d["listingTime"]) == t_expiry && digits(&d["expiry"]) > t_expiry),
            "a listing at the roll"
        );
    });
    let served = serve_with(
        &cfg,
        xynthex_driver::scheduler::SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).unwrap();
        },
    )
    .unwrap();
    probe.join().unwrap();
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Completed);
    // The verification of the run: its replay reaches the same outputs.
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
}
