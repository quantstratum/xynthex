//! ADR 0025 addendum, end to end through `serve`: an expiry's settlement
//! window that crosses a run change. Run N ends inside the window of
//! Friday's 08:00 UTC expiry; `serve` writes the count and sum of the
//! fixings it took there to `carry.json`. Run N+1, continued as the CLI
//! continues a run, lists the expiry with its full `settlementWindow` from
//! its true start (REST `GET /api/v1/instruments`), carries those fixings
//! in its manifest, and settles at the TWAP of every sample of the window,
//! not of its own. Both runs replay to their hashes. A run stopped inside
//! the window (an operator stop or a deploy) is continued the same way,
//! the seconds its stop skipped fixed at its last index. The hosted 30 minute
//! window (QA 49 N19: run N from 07:20 to 07:40 UTC, 1,800 samples) is
//! the same path at a debug build's cost of about 25 minutes, so it runs
//! by name; the gated case is a three minute window.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::Value;
use xynthex_core::lifecycle::ExpiryRecord;
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Speed, SystemWall};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::rfull::{MarketProfile, RFullConfig, replay_visiting_inputs};
use xynthex_scenarios::run_files::{
    CARRY_VERSION_WINDOWS, fingerprint_input, read_unverified_inputs, replay_any, rfull_config_of,
};
use xynthex_scenarios::serve::{
    ACCOUNTS_FILE, CARRY_FILE, Carry, Continued, Continuity, Control, GatewayConfig, ServeConfig,
    continue_from_carry, restore_account_carry, restore_accounts, serve_with,
};
use xynthex_tape::Manifest;
use xynthex_tape::manifest::EndReason;
use xynthex_types::{
    AccountId, BaseQ, CashQ, Decimal, Exact, Factor, FeedId, PublishedValue, SimDuration, SimTime,
    publish_mean,
};

const ACCOUNT: AccountId = AccountId(100);
const TOKEN: &str = "twap-100-token";
const SEC: u64 = 1_000_000_000;
const MIN: u64 = 60 * SEC;

/// Bounds a wait so a hang fails; nothing is decided by it.
const BOUND: Duration = Duration::from_secs(300);

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("twap-carry-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `seconds` preset as `parse_config` builds it (it rolls in the run),
/// light, `length` seconds, with one external account and its feed.
fn config(runs: &Path, name: &str, resume: bool, length: u64) -> ServeConfig {
    let mut s = RFullConfig::seconds(7, length)
        .with_market(MarketProfile::LIQUID)
        .with_funding_on_grid()
        .with_roll();
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    s.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    ServeConfig {
        scenario: s,
        run_dir: runs.join(name),
        speed: Speed::new(Decimal::from(60)).unwrap(),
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
        history: None,
        previous_run: None,
    }
}

/// The Friday 08:00 UTC of the preset's first week: the first weekly
/// future and the daily options settle.
fn friday(cfg: &ServeConfig) -> SimTime {
    let cal = cfg.scenario.calendar;
    cal.expiry(cal.day_of(cfg.scenario.start).unwrap() + 4)
        .unwrap()
}

/// One HTTP/1.1 GET with the account's token: the status and the body.
fn get(addr: SocketAddr, path: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(BOUND)).expect("timeout");
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut buf = String::new();
    s.read_to_string(&mut buf).expect("read");
    let code: u16 = buf.get(9..12).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = buf.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    (code, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn digits(v: &Value) -> u64 {
    v.as_str()
        .unwrap_or_else(|| panic!("a digit string: {v}"))
        .parse()
        .unwrap()
}

/// Serves `cfg` to its end; `probe` gets the WS address once the run is
/// up and returns what it saw. The run is not stopped: it completes.
fn run_to_end<T: Send + 'static>(
    cfg: &ServeConfig,
    probe: impl FnOnce(SocketAddr) -> T + Send + 'static,
) -> (Manifest, T) {
    let (_tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let prober = std::thread::spawn(move || {
        let bound = ready_rx.recv_timeout(BOUND).expect("ready");
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Ws)
            .map(|(_, a)| *a)
            .expect("ws");
        probe(addr)
    });
    let served = serve_with(
        cfg,
        SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).expect("ready");
        },
    )
    .expect("served");
    let seen = prober.join().expect("prober");
    let results = served.manifest.results.as_ref().expect("sealed");
    assert_eq!(results.end, EndReason::Completed);
    (served.manifest, seen)
}

/// The dated definitions of `expiry` the run serves, once its view has
/// them.
fn definitions(addr: SocketAddr, expiry: SimTime) -> Vec<Value> {
    let deadline = Instant::now() + BOUND;
    loop {
        assert!(Instant::now() < deadline, "no definitions in time");
        let (code, list) = get(addr, "/api/v1/instruments");
        if code == 200 {
            let defs: Vec<Value> = list["instruments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|d| d["expiry"].as_str() == Some(&expiry.0.to_string()))
                .cloned()
                .collect();
            if !defs.is_empty() {
                return defs;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The fixings of `expiry`, `(k, value)`, and its settlement, from a
/// replay of the run in `dir`.
fn replayed(dir: &Path, expiry: SimTime) -> (Vec<(u64, Decimal)>, Option<ExpiryRecord>) {
    let bytes = std::fs::read(dir.join(xynthex_tape::run::MANIFEST)).unwrap();
    let (manifest, _) = Manifest::from_file(&bytes).unwrap();
    let cfg = rfull_config_of(&manifest).unwrap();
    let recorded = read_unverified_inputs(dir).unwrap();
    let mut fixings = Vec::new();
    let mut record = None;
    replay_visiting_inputs(
        &cfg,
        &recorded,
        |_, _, o| match o {
            VenueOutput::Fixing(f) if f.expiry == expiry => fixings.push((f.k, f.value)),
            VenueOutput::Expiry(e) if e.expiry == expiry => record = Some(e.clone()),
            _ => {}
        },
        |_, _, _| {},
    )
    .unwrap();
    (fixings, record)
}

/// The simulated instant the run's view has released, from a REST answer:
/// `releaseT`, ns, a number or a digit string.
fn release_t(v: &Value) -> Option<u64> {
    let r = &v["releaseT"];
    r.as_u64().or_else(|| r.as_str()?.parse().ok())
}

/// Serves `cfg` and stops it, as an operator stop or a deploy does, once
/// its view has released an instant at or past `at`: the run ends off
/// the schedule grid, before its configured end.
fn run_stopped_at(cfg: &ServeConfig, at: SimTime) -> Manifest {
    let (tx, rx) = channel();
    let stop: Sender<Control> = tx.clone();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let prober = std::thread::spawn(move || {
        let bound = ready_rx.recv_timeout(BOUND).expect("ready");
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Ws)
            .map(|(_, a)| *a)
            .expect("ws");
        let deadline = Instant::now() + BOUND;
        loop {
            assert!(Instant::now() < deadline, "the run did not reach {at:?}");
            let (code, v) = get(addr, "/api/v1/instruments");
            if code == 200 && release_t(&v).is_some_and(|t| t >= at.0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.send(Control::Stop).expect("stop");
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
    prober.join().expect("prober");
    let served = served.expect("served");
    let results = served.manifest.results.as_ref().expect("sealed");
    assert_eq!(results.end, EndReason::Stopped);
    assert!(results.final_t.is_some_and(|t| t < cfg.scenario.end()));
    served.manifest
}

/// The TWAP of `values` as one run settles it: the exact sum over `N`,
/// rounded once.
fn twap(values: &[Decimal]) -> Decimal {
    let terms: Vec<[Factor; 1]> = values.iter().map(|v| [Factor::Dec(*v)]).collect();
    let refs: Vec<&[Factor]> = terms.iter().map(|t| t.as_slice()).collect();
    publish_mean(
        &Exact::sum_of_products(&refs, "A_T").unwrap(),
        values.len() as u128,
        PublishedValue::SettlementPrice,
        &xynthex_scenarios::rm2::constants().decimals,
    )
    .unwrap()
}

/// A window of `w` minutes: run N from `before` minutes before it opens
/// until `into` minutes into it, run N+1 from there to a minute past the
/// expiry.
fn across(name: &str, w: u64, before: u64, into: u64) {
    let runs = runs_dir(name);
    let window = SimDuration(w * MIN);
    let n = w * 60;
    let fixed = into * 60 - 1;

    // Run N: from `before` minutes before the window opens.
    let mut first = config(&runs, "n", false, (before + into) * 60);
    first.scenario.window = window;
    let expiry = friday(&first);
    let open = SimTime(expiry.0 - window.0);
    first.scenario.start = SimTime(open.0 - before * MIN);
    assert!(first.scenario.rolls_in_run());
    first.scenario.validate_serve().unwrap();
    let (_, defs) = run_to_end(&first, move |addr| definitions(addr, expiry));
    assert!(
        defs.iter()
            .all(|d| digits(&d["settlementWindow"]) == window.0),
        "{defs:?}"
    );
    // Its carry holds the window's samples it fixed: from one second
    // after the window opened to one second before its end.
    let carry =
        Carry::from_json(&std::fs::read_to_string(runs.join(CARRY_FILE)).unwrap()).expect("carry");
    let windows = carry.windows.clone().expect("the carry records windows");
    assert_eq!(windows.len(), 1, "{windows:?}");
    assert_eq!(
        (windows[0].expiry, windows[0].start, windows[0].count),
        (expiry, open, fixed)
    );

    // Run N+1, continued as the CLI does it: it holds the expiry. It
    // carries those samples and its start's own, its initial index (run
    // N's last).
    let mut second = config(&runs, "n1", true, (w - into + 1) * 60);
    second.scenario.window = window;
    let (how, warnings) = continue_from_carry(&mut second);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(how, Continued::Carried(carry.clone(), first.scenario.end()));
    let _ = restore_accounts(&mut second);
    let _ = restore_account_carry(&mut second);
    let carried = second.scenario.carried_fixings.clone();
    assert_eq!(carried.len(), 1, "{carried:?}");
    assert_eq!((carried[0].start, carried[0].count), (open, fixed + 1));
    assert_eq!(carried[0].sum, windows[0].sum + carry.index);
    let (manifest, defs) = run_to_end(&second, move |addr| definitions(addr, expiry));
    // The definitions carry the full window from its true start, not one
    // cut to the run's start.
    assert!(!defs.is_empty());
    for d in &defs {
        assert_eq!(digits(&d["settlementWindow"]), window.0, "{d}");
        assert_eq!(digits(&d["listingTime"]), open.0, "{d}");
    }
    assert_eq!(
        manifest.carry.as_ref().map(|b| b.version),
        Some(CARRY_VERSION_WINDOWS)
    );

    // Both runs verify.
    for name in ["n", "n1"] {
        replay_any(&runs.join(name), &fingerprint_input(), false)
            .unwrap_or_else(|e| panic!("run {name}: {e:?}"));
    }
    // The settlement is the TWAP of every sample of the window: those run
    // N fixed, run N+1's start at its initial index, and those run N+1
    // fixed, each once, in order.
    let (one, none) = replayed(&runs.join("n"), expiry);
    assert!(none.is_none());
    assert!(one.iter().map(|(k, _)| *k).eq(1..=fixed));
    let sum_one: Decimal = one.iter().map(|(_, v)| *v).sum();
    assert_eq!(windows[0].sum, sum_one);
    let (own, record) = replayed(&runs.join("n1"), expiry);
    let record = record.expect("run N+1 settles the expiry");
    assert!(own.iter().map(|(k, _)| *k).eq(fixed + 2..=n));
    assert_eq!(record.samples, n);
    assert_eq!(record.carried, Some((fixed + 1, carried[0].sum)));
    let mut all: Vec<Decimal> = one.iter().map(|(_, v)| *v).collect();
    all.push(carry.index);
    all.extend(own.iter().map(|(_, v)| *v));
    assert_eq!(all.len() as u64, n);
    // A_T as one run settles it: the exact sum over N, rounded once.
    assert_eq!(record.price, twap(&all));
    // Not the TWAP of run N+1's own fixings alone, which the cut window
    // gave.
    assert_ne!(
        record.price,
        twap(&all[usize::try_from(fixed + 1).unwrap()..])
    );
    let _ = std::fs::remove_dir_all(&runs);
}

/// ADR 0025 addendum, a stop or a deploy inside the window: run N is
/// stopped by the operator a minute and ten seconds into a three minute
/// window, off the schedule grid. Run N+1 starts at the next grid
/// instant; the samples between run N's last fixing and that start are
/// run N's last index (logged when there is more than the start's own),
/// the expiry keeps its full window, and the settlement is the TWAP of
/// every sample of it. Both runs replay to their hashes.
#[test]
fn a_stop_inside_the_window_keeps_its_full_twap() {
    let runs = runs_dir("stopped");
    let window = SimDuration(3 * MIN);
    let n = 3 * 60;
    // Run N: configured to end past the expiry, stopped inside the window.
    let mut first = config(&runs, "n", false, 6 * 60);
    first.scenario.window = window;
    let expiry = friday(&first);
    let open = SimTime(expiry.0 - window.0);
    first.scenario.start = SimTime(open.0 - MIN);
    first.scenario.validate_serve().unwrap();
    let _ = run_stopped_at(&first, SimTime(open.0 + 70 * SEC));
    let carry =
        Carry::from_json(&std::fs::read_to_string(runs.join(CARRY_FILE)).unwrap()).expect("carry");
    let windows = carry.windows.clone().expect("the carry records windows");
    assert_eq!(windows.len(), 1, "{windows:?}");
    let (one, none) = replayed(&runs.join("n"), expiry);
    assert!(none.is_none());
    let fixed = one.len() as u64;
    assert!(one.iter().map(|(k, _)| *k).eq(1..=fixed));
    assert_eq!(
        (windows[0].expiry, windows[0].start, windows[0].count),
        (expiry, open, fixed)
    );
    let sum_one: Decimal = one.iter().map(|(_, v)| *v).sum();
    assert_eq!(windows[0].sum, sum_one);

    // Run N+1, continued as the CLI does after the stop.
    let mut second = config(&runs, "n1", true, 3 * 60);
    second.scenario.window = window;
    let (how, warnings) = continue_from_carry(&mut second);
    let start = second.scenario.start;
    assert_eq!(how, Continued::Carried(carry.clone(), start));
    assert!(start > carry.t && start < expiry);
    let _ = restore_accounts(&mut second);
    let _ = restore_account_carry(&mut second);
    let gap = (start.0 - open.0) / SEC - fixed;
    assert!(gap >= 1);
    // Only the gap is logged, and only when it is more than the start's
    // own sample.
    assert!(
        warnings
            .iter()
            .all(|w| w.contains("fixed at the carried index")),
        "{warnings:?}"
    );
    assert_eq!(gap > 1, !warnings.is_empty(), "{warnings:?}");
    let carried = second.scenario.carried_fixings.clone();
    assert_eq!(carried.len(), 1, "{carried:?}");
    assert_eq!((carried[0].start, carried[0].count), (open, fixed + gap));
    assert_eq!(carried[0].sum, sum_one + Decimal::from(gap) * carry.index);
    let (manifest, defs) = run_to_end(&second, move |addr| definitions(addr, expiry));
    for d in &defs {
        assert_eq!(digits(&d["settlementWindow"]), window.0, "{d}");
        assert_eq!(digits(&d["listingTime"]), open.0, "{d}");
    }
    assert_eq!(
        manifest.carry.as_ref().map(|b| b.version),
        Some(CARRY_VERSION_WINDOWS)
    );
    for name in ["n", "n1"] {
        replay_any(&runs.join(name), &fingerprint_input(), false)
            .unwrap_or_else(|e| panic!("run {name}: {e:?}"));
    }
    let (own, record) = replayed(&runs.join("n1"), expiry);
    let record = record.expect("run N+1 settles the expiry");
    assert!(own.iter().map(|(k, _)| *k).eq(fixed + gap + 1..=n));
    assert_eq!(record.samples, n);
    assert_eq!(record.carried, Some((fixed + gap, carried[0].sum)));
    let mut all: Vec<Decimal> = one.iter().map(|(_, v)| *v).collect();
    all.extend(std::iter::repeat_n(
        carry.index,
        usize::try_from(gap).unwrap(),
    ));
    all.extend(own.iter().map(|(_, v)| *v));
    assert_eq!(all.len() as u64, n);
    assert_eq!(record.price, twap(&all));
    let _ = std::fs::remove_dir_all(&runs);
}

/// A three minute window, a minute of it in run N: the path of the hosted
/// 30 minute window, short enough for a debug build (a simulated minute
/// of this scenario takes about half a minute of wall time there).
#[test]
fn a_window_across_a_run_change_settles_at_its_full_twap() {
    across("across", 3, 1, 1);
}

/// The hosted case of QA 49 N19: the 30 minute window, ten minutes of it
/// in run N (from 07:20 to 07:40 UTC), the rest in run N+1, 1,800 samples.
/// About 25 minutes of wall time in a debug build: run it by name.
#[test]
#[ignore = "slow: 41 simulated minutes; run by name"]
fn the_30_minute_window_across_a_run_change_settles_at_its_full_twap() {
    across("across-30", 30, 10, 10);
}
