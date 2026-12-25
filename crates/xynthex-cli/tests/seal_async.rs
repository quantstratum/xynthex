//! The asynchronous seal under `serve` (`docs/design/seal-async.md` 7,
//! tests 7 and 9, and the backlog cap): a closed run's end reaches `ended`
//! in seconds, and the status (REST and WS) shows the previous run
//! verifying, then verified; the backlog cap holds the next run in
//! `starting`, says why over the wire, refuses run control with 503, keeps
//! a verifier alive (started again if it dies) and lets the run start once
//! a run is verified or found unverifiable (another build, altered
//! inputs); a stop while it holds ends `serve` at once; and a verifier at
//! `nice 19` running beside a paced run adds at most [`LAG_BOUND_NS`] to
//! its lag.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{Afap, Speed, SystemWall};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::account_carry::ACCOUNT_CARRY_FILE;
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode};
use xynthex_scenarios::run_files::fingerprint_input;
use xynthex_scenarios::seal_async::{
    PENDING, PENDING_XM, UNVERIFIABLE, Verified, close, commit, verify,
};
use xynthex_scenarios::serve::{
    ACCOUNTS_FILE, CARRY_FILE, Control, GatewayConfig, SealMode, ServeConfig, serve, serve_with,
};
use xynthex_tape::Manifest;
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};
use xynthex_ws::status::PastRuns;

const EXT: AccountId = AccountId(100);
const OPERATOR: &str = "op-token-0123456789abcdefghij";
/// An account opened while a run holds.
const GUEST: u32 = 100_000;

/// What a verifier running beside a paced run may add to the lag the same
/// run has with nothing beside it (test 9): a bound on the difference, as
/// the run's own lag depends on the machine and its load.
const LAG_BOUND_NS: u64 = 100_000_000;

/// The tests here run one at a time: test 9 measures the driver's lag, and
/// the others' runs beside it would be load it does not mean to measure.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The largest lag the driver logged in `run_dir`.
fn max_lag(run_dir: &Path) -> u64 {
    let lines = std::fs::read_to_string(run_dir.join("diag").join("driver.jsonl")).unwrap();
    lines
        .lines()
        .filter(|l| l.contains("\"kind\":\"lag\""))
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v["max"].as_u64())
        .max()
        .unwrap_or(0)
}

fn runs_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("seal-async-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A closed (and committed) run in `runs` named `name`, of `seconds` of
/// the light venue.
fn closed(runs: &Path, name: &str, seconds: u64) -> PathBuf {
    let cfg = light(RFullConfig::seconds(3, seconds));
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = runs.join(name);
    let c = close(&dir, &cfg, &live, fingerprint_input(), Decimal::ONE).unwrap();
    commit(&dir, &c.manifest).unwrap();
    dir
}

/// A copy of the closed run `from` as `to` (a closed run's files only).
fn copy_closed(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for name in ["inputs.xt", PENDING_XM, PENDING] {
        std::fs::copy(from.join(name), to.join(name)).unwrap();
    }
}

fn writable(path: &Path) {
    let mut p = std::fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    std::fs::set_permissions(path, p).unwrap();
}

fn light(base: RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s
}

/// This build's verifier, as `serve` starts it.
fn verifier() -> Vec<String> {
    vec![
        env!("CARGO_BIN_EXE_xynthex").to_owned(),
        "verify".to_owned(),
        "--next".to_owned(),
    ]
}

fn config(runs: &Path, name: &str, seconds: u64, previous: Option<PathBuf>) -> ServeConfig {
    let mut scenario = light(RFullConfig::seconds(7, seconds));
    scenario.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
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
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        previous_run: None,
        scenario,
        run_dir: runs.join(name),
        speed: Speed::new(Decimal::ONE).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXT, b"pw".to_vec())],
            operator: Some((OPERATOR.to_owned(), 1)),
            stop_grace: Duration::from_secs(600),
            listeners: vec![(Protocol::Ws, "127.0.0.1:0".parse().unwrap())],
            seal: SealMode::Close,
            past_runs: Some(PastRuns {
                runs_dir: runs.to_path_buf(),
                previous,
            }),
            ..GatewayConfig::default()
        },
    }
}

/// Stops `serve` when the probe ends, a failed assertion included, so a
/// failure does not leave `serve` running (and the other tests waiting).
struct StopOnDrop(std::sync::mpsc::Sender<Control>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(Control::Stop);
    }
}

/// One HTTP request; the status code and the JSON body.
fn http(addr: SocketAddr, request: &str) -> Option<(u16, serde_json::Value)> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).ok()?;
    s.write_all(request.as_bytes()).ok()?;
    let mut text = String::new();
    s.read_to_string(&mut text).ok()?;
    let code = text.split(' ').nth(1)?.parse().ok()?;
    let body = serde_json::from_str(text.split("\r\n\r\n").nth(1)?).ok()?;
    Some((code, body))
}

fn status(addr: SocketAddr) -> Option<serde_json::Value> {
    http(
        addr,
        "GET /api/v1/status HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .map(|(_, v)| v)
}

/// Polls the status until `done` holds (120 s, failure only).
fn until(
    addr: SocketAddr,
    what: &str,
    done: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(v) = status(addr)
            && done(&v)
        {
            return v;
        }
        assert!(Instant::now() < deadline, "no status with {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ws_addr(bound: &[(Protocol, SocketAddr)]) -> SocketAddr {
    bound
        .iter()
        .find(|(p, _)| *p == Protocol::Ws)
        .map(|(_, a)| *a)
        .unwrap()
}

/// The `runStatus` messages of a WS session until one satisfies `done`.
fn ws_run_status(addr: SocketAddr, done: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .expect("connect");
        ws.send(Message::text(format!(
            r#"{{"type":"hello","protocol":1,"token":"{OPERATOR}"}}"#
        )))
        .await
        .unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(120), ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if v["type"] == "runStatus" && done(&v) {
                        return v;
                    }
                }
                Ok(Some(Ok(_))) => {}
                other => panic!("no runStatus: {other:?}"),
            }
        }
    })
}

#[test]
fn a_closed_run_ends_at_once_and_the_status_shows_the_previous_verifying() {
    let _serial = serial();
    let runs = runs_dir("e2e");
    let prev = closed(&runs, "20270101T000000Z", 5);
    let cfg = config(&runs, "20270101T000100Z", 600, Some(prev.clone()));
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let (tx, rx) = channel();
    let probe = std::thread::spawn(move || {
        let tx = StopOnDrop(tx);
        let addr = ws_addr(&ready_rx.recv().unwrap());
        let v = until(addr, "live", |v| v["phase"] == "live");
        assert_eq!(v["previous"]["verification"], "verifying", "{v}");
        assert!(v["previous"]["outputHash"].is_null(), "{v}");
        assert_eq!(v["verifyMismatch"], 0, "{v}");
        let ws = ws_run_status(addr, |v| v["previous"]["verification"] == "verifying");
        assert!(ws["previous"]["runId"].is_string(), "{ws}");
        // The verifier seals the previous run while this one is live; a
        // WS session hears of it in a `runStatus` of its own.
        let heard = std::thread::spawn(move || {
            ws_run_status(addr, |v| v["previous"]["verification"] == "verified")
        });
        assert!(matches!(
            verify(&prev, &fingerprint_input(), false, false).unwrap(),
            Verified::Sealed(_)
        ));
        let v = until(addr, "verified", |v| {
            v["previous"]["verification"] == "verified"
        });
        assert_eq!(v["phase"], "live", "{v}");
        let hash = v["previous"]["outputHash"].as_str().unwrap().to_owned();
        let ws = heard.join().unwrap();
        assert_eq!(ws["previous"]["outputHash"], hash.as_str(), "{ws}");
        let stopped = Instant::now();
        drop(tx);
        stopped
    });
    let served = serve_with(
        &cfg,
        SystemWall::new(),
        &rx,
        |_| Vec::new(),
        |b| {
            ready_tx.send(b.to_vec()).unwrap();
        },
    )
    .unwrap();
    let ended = Instant::now();
    let stopped = probe.join().unwrap();
    assert!(served.closed);
    // From the stop to `serve`'s return: the close, not a replay.
    let took = ended.duration_since(stopped);
    assert!(took < Duration::from_secs(10), "the close took {took:?}");
    // Closed: `pending.json` written after `diag/` is in.
    assert!(cfg.run_dir.join(PENDING).is_file());
    assert!(cfg.run_dir.join("diag").join("driver.jsonl").is_file());
    let Verified::Sealed(m) = verify(&cfg.run_dir, &fingerprint_input(), false, false).unwrap()
    else {
        panic!("not sealed")
    };
    assert_eq!(
        m.results,
        served.manifest.results.map(|mut r| {
            r.outputs_persisted = true;
            r
        })
    );
}

/// What the probe of a hold saw.
struct Held {
    waiting: serde_json::Value,
    /// The answer to an account's open sent while it held.
    open: (u16, serde_json::Value),
    stop: (u16, serde_json::Value),
    /// The oldest run was sealed or unverifiable when the run went live.
    done_first: bool,
}

/// A free local port: the hold comes before `ready`, so the test must know
/// the address before `serve` gives it.
fn free_addr() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

/// Holds `serve` at the cap with the runs `a` and `b` pending and `serve`
/// keeping `verifier` alive; returns what the status showed while it held
/// and what a REST stop got, then lets the run go live and stops it.
///
/// The verifier waits for a gate file that the probe creates only once it
/// has seen the hold and sent its stop: a verifier that ends fast (a run
/// it finds unverifiable) cannot end the hold before the probe sees it,
/// however loaded the host.
fn hold_then_start(runs: &Path, a: &Path, b: &Path, verifier: Vec<String>) -> Held {
    let mut cfg = config(runs, "20270101T000200Z", 600, Some(b.to_path_buf()));
    let addr = free_addr();
    cfg.gateway.listeners = vec![(Protocol::Ws, addr)];
    cfg.continuity.carry = Some(runs.join(CARRY_FILE));
    cfg.continuity.accounts = Some(runs.join(ACCOUNTS_FILE));
    let gate = runs.join("hold-seen");
    let mut gated = vec![
        "sh".to_owned(),
        "-c".to_owned(),
        "while [ ! -e \"$0\" ]; do sleep 0.02; done; exec \"$@\"".to_owned(),
        gate.display().to_string(),
    ];
    gated.extend(verifier);
    cfg.gateway.verifier = Some(gated);
    let (tx, rx) = channel();
    let a = a.to_path_buf();
    let probe = std::thread::spawn(move || {
        let tx = StopOnDrop(tx);
        let deadline = Instant::now() + Duration::from_secs(120);
        let (waiting, open, stop) = loop {
            if let Some(v) = status(addr)
                && v["waitingFor"] == "verification"
            {
                let body = format!(r#"{{"account_id":{GUEST},"cash":5,"base":0}}"#);
                let open = http(
                    addr,
                    &format!(
                        "POST /api/v1/admin/account/open HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {OPERATOR}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    ),
                )
                .unwrap();
                let stop = http(
                    addr,
                    &format!(
                        "POST /api/v1/run/stop HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {OPERATOR}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    ),
                )
                .unwrap();
                std::fs::write(&gate, b"").unwrap();
                break (v, open, stop);
            }
            assert!(Instant::now() < deadline, "never saw the hold");
            std::thread::sleep(Duration::from_millis(20));
        };
        let v = until(addr, "live", |v| v["phase"] == "live");
        let done_first = a.join("manifest.xm").is_file() || a.join(UNVERIFIABLE).is_file();
        assert!(v["waitingFor"].is_null(), "{v}");
        drop(tx);
        Held {
            waiting,
            open,
            stop,
            done_first,
        }
    });
    let served = serve_with(&cfg, SystemWall::new(), &rx, |_| Vec::new(), |_| {}).unwrap();
    assert!(served.closed);
    probe.join().unwrap()
}

#[test]
fn the_backlog_cap_holds_says_why_and_a_kept_verifier_lets_the_run_start() {
    let _serial = serial();
    let runs = runs_dir("cap");
    let a = closed(&runs, "20270101T000000Z", 3);
    let b = closed(&runs, "20270101T000100Z", 3);
    let held = hold_then_start(&runs, &a, &b, verifier());
    let v = &held.waiting;
    // Over the wire, while it holds: why, for which run, and the past runs.
    assert_eq!(v["phase"], "starting", "{v}");
    assert_eq!(v["waitingFor"], "verification", "{v}");
    assert!(v["waitingOn"].is_string(), "{v}");
    assert_eq!(v["previous"]["verification"], "verifying", "{v}");
    assert_eq!(v["verifyMismatch"], 0, "{v}");
    // Run control is refused with the reason, not dropped.
    let (code, body) = &held.stop;
    assert_eq!(*code, 503, "{body}");
    assert!(
        body.to_string().contains("waiting for verification of run"),
        "{body}"
    );
    // An account opened meanwhile is in the run from its start (QA N86).
    let (code, body) = &held.open;
    assert_eq!(*code, 202, "{body}");
    let carry = std::fs::read_to_string(runs.join(ACCOUNT_CARRY_FILE)).unwrap();
    let carry: serde_json::Value = serde_json::from_str(&carry).unwrap();
    let accounts = carry["accounts"].as_array().unwrap();
    assert!(accounts.iter().any(|a| a["account"] == GUEST), "{carry}");
    // The run went live only once the oldest run was verified.
    assert!(held.done_first, "live before the verification");
    assert!(a.join("manifest.xm").is_file());
}

/// Rewrites a closed run's recorded build: another core, as a run closed
/// by the image before a deploy.
fn another_build(dir: &Path) {
    let path = dir.join(PENDING_XM);
    let (mut m, _) = Manifest::from_file(&std::fs::read(&path).unwrap()).unwrap();
    m.fingerprint_input.rustc.push_str(" (another)");
    m.core_fingerprint = m.fingerprint_input.fingerprint().unwrap();
    writable(&path);
    std::fs::write(&path, m.to_file().unwrap().0).unwrap();
}

fn alter_an_input_byte(dir: &Path) {
    let path = dir.join("inputs.xt");
    let mut b = std::fs::read(&path).unwrap();
    let mid = b.len() / 2;
    b[mid] ^= 0x01;
    writable(&path);
    std::fs::write(&path, b).unwrap();
}

fn unverifiable_reason(dir: &Path) -> serde_json::Value {
    let u: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(UNVERIFIABLE)).unwrap()).unwrap();
    u["reason"].clone()
}

#[test]
fn a_run_of_another_build_does_not_hold_the_cap_for_ever() {
    let _serial = serial();
    let runs = runs_dir("cap-drift");
    let a = closed(&runs, "20270101T000000Z", 3);
    let b = closed(&runs, "20270101T000100Z", 3);
    another_build(&a);
    let held = hold_then_start(&runs, &a, &b, verifier());
    assert!(
        held.done_first,
        "live before the run was found unverifiable"
    );
    assert_eq!(unverifiable_reason(&a), "build");
}

#[test]
fn a_run_with_altered_inputs_does_not_hold_the_cap_for_ever() {
    let _serial = serial();
    let runs = runs_dir("cap-corrupt");
    let a = closed(&runs, "20270101T000000Z", 3);
    let b = closed(&runs, "20270101T000100Z", 3);
    alter_an_input_byte(&a);
    let held = hold_then_start(&runs, &a, &b, verifier());
    assert!(
        held.done_first,
        "live before the run was found unverifiable"
    );
    assert_eq!(unverifiable_reason(&a), "inputs");
}

#[test]
fn a_verifier_killed_while_the_run_holds_is_started_again() {
    let _serial = serial();
    let runs = runs_dir("cap-killed");
    let a = closed(&runs, "20270101T000000Z", 3);
    let b = closed(&runs, "20270101T000100Z", 3);
    // A verifier killed on its first start; the real one after.
    let script = runs.join("verifier.sh");
    let starts = runs.join("starts");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho x >> '{s}'\n[ \"$(wc -l < '{s}')\" -gt 1 ] || kill -9 $$\nexec '{x}' verify --next \"$1\"\n",
            s = starts.display(),
            x = env!("CARGO_BIN_EXE_xynthex"),
        ),
    )
    .unwrap();
    let held = hold_then_start(
        &runs,
        &a,
        &b,
        vec!["sh".to_owned(), script.display().to_string()],
    );
    assert!(held.done_first, "live before the verification");
    let n = std::fs::read_to_string(&starts).unwrap().lines().count();
    assert!(n >= 2, "the verifier was not started again ({n} starts)");
}

#[test]
fn a_stop_while_the_run_holds_ends_serve_at_once() {
    let _serial = serial();
    let runs = runs_dir("cap-stop");
    closed(&runs, "20270101T000000Z", 3);
    let b = closed(&runs, "20270101T000100Z", 3);
    // No verifier: without the stop it would hold for ever.
    let cfg = config(&runs, "20270101T000200Z", 600, Some(b));
    let (tx, rx) = channel();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        let sent = Instant::now();
        tx.send(Control::Stop).unwrap();
        sent
    });
    let result = serve_with(&cfg, SystemWall::new(), &rx, |_| Vec::new(), |_| {});
    let ended = Instant::now();
    let sent = sender.join().unwrap();
    assert!(result.is_err(), "a run started");
    let took = ended.duration_since(sent);
    assert!(took < Duration::from_secs(1), "the stop took {took:?}");
    assert!(!cfg.run_dir.exists(), "a run directory was made");
}

/// Test 9, one attempt: the baseline (the lower of a run before and one
/// after) and the run with a verifier beside it, with the share of the
/// measured run during which the verifier was running.
struct Attempt {
    baseline: u64,
    with: u64,
    busy: f64,
}

fn alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // A zombie has ended.
        Ok(s) => !s.contains(") Z "),
        Err(_) => std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success()),
    }
}

fn attempt(n: usize, backlog_of: &[PathBuf]) -> Attempt {
    let runs = runs_dir(&format!("lag-{n}"));
    let alone = |name: &str| {
        // Headroom on the cap: never held.
        let mut cfg = config(&runs, name, 5, None);
        cfg.gateway.max_pending = 100;
        let (_tx, rx) = channel();
        serve(&cfg, &rx, |_| Vec::new()).unwrap();
        max_lag(&cfg.run_dir)
    };
    let before = alone("20270101T000010Z");
    // The verifier's backlog, in a runs directory of its own, so the
    // measured run is never held: long enough to keep it busy throughout.
    let backlog = runs.join("backlog");
    std::fs::create_dir(&backlog).unwrap();
    for (i, from) in backlog_of.iter().enumerate() {
        copy_closed(from, &backlog.join(format!("2027010{i}T000000Z")));
    }
    let mut cmd = std::process::Command::new("nice");
    cmd.args(["-n", "19"]);
    if std::process::Command::new("ionice")
        .args(["-c3", "true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        cmd.args(["ionice", "-c3"]);
    }
    let mut child = cmd
        .arg(env!("CARGO_BIN_EXE_xynthex"))
        .args(["verify", "--next"])
        .arg(&backlog)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    // Sampled every 50 ms from the measured run's start to its end.
    let measuring = Arc::new(AtomicBool::new(false));
    let over = Arc::new(AtomicBool::new(false));
    let sampler = {
        let measuring = Arc::clone(&measuring);
        let over = Arc::clone(&over);
        std::thread::spawn(move || {
            let (mut busy, mut all) = (0u32, 0u32);
            while !over.load(Ordering::SeqCst) {
                if measuring.load(Ordering::SeqCst) {
                    all += 1;
                    if alive(pid) {
                        busy += 1;
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if all == 0 {
                0.0
            } else {
                f64::from(busy) / f64::from(all)
            }
        })
    };
    let mut cfg = config(&runs, "20270101T000100Z", 5, None);
    cfg.gateway.max_pending = 100;
    let (_tx, rx) = channel();
    let flag = Arc::clone(&measuring);
    serve_with(
        &cfg,
        SystemWall::new(),
        &rx,
        |_| Vec::new(),
        move |_| {
            flag.store(true, Ordering::SeqCst);
        },
    )
    .unwrap();
    over.store(true, Ordering::SeqCst);
    let busy = sampler.join().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let with = max_lag(&cfg.run_dir);
    let after = alone("20270101T000200Z");
    Attempt {
        baseline: before.min(after),
        with,
        busy,
    }
}

/// Test 9: a paced run at `k = 1` with a verifier at `nice 19` (and idle
/// IO priority where there is `ionice`) running beside it for at least
/// 80 % of the run: the verifier adds at most [`LAG_BOUND_NS`] to the
/// driver's lag. Up to 3 attempts, each measured on its own; an attempt
/// passes only with both.
#[test]
fn a_verifier_beside_a_paced_run_adds_at_most_the_bound_to_its_lag() {
    let _serial = serial();
    let templates = runs_dir("lag-templates");
    let backlog: Vec<PathBuf> = (0..4)
        .map(|i| closed(&templates, &format!("2027010{i}T000000Z"), 120))
        .collect();
    let mut seen = Vec::new();
    for n in 0..3 {
        let a = attempt(n, &backlog);
        println!(
            "attempt {n}: max lag {} ns with the verifier (running {:.0} % of the run), {} ns without",
            a.with,
            a.busy * 100.0,
            a.baseline
        );
        if a.busy >= 0.8 && a.with <= a.baseline + LAG_BOUND_NS {
            return;
        }
        seen.push((a.with, a.baseline, a.busy));
    }
    panic!("every attempt failed (lag with, lag without, running share): {seen:?}");
}
