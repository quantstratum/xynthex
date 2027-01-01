//! XM4-16: the `serve` composition root (`docs/design/gateway.md` 2,
//! 6.4, 11). A run with an external account and its feed, paced on the
//! system wall clock: the scheduled end and an operator stop both seal, the
//! run files replay, `diag/` is moved into the run directory, and the
//! configuration checks refuse what `serve` must not start.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{RunEnd, Speed};
use xynthex_gateway::diag::Protocol;
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir};
use xynthex_scenarios::serve::{
    Control, GatewayConfig, ServeConfig, ServeError, check, serve, serve_with,
};
use xynthex_tape::manifest::{EndReason, Tier};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration};

const EXT: AccountId = AccountId(100);

fn fresh(name: &str) -> PathBuf {
    // One root per test process: copies of this binary run in parallel
    // (a load check) never share a run directory.
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("serve-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&root);
    let dir = root.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let mut staging = dir.as_os_str().to_owned();
    staging.push(".diag-staging");
    let _ = std::fs::remove_dir_all(PathBuf::from(staging));
    dir
}

/// `base` as a light venue (two strikes per expiry, one options maker, one
/// noise trader, no extra feeds, latency agents or arbitrageur) with the
/// external accounts and feeds of `of`: a paced core keeps up, and the
/// listing at the start and a replay take little time.
fn light(base: RFullConfig, of: &RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s.external = of.external.clone();
    s.external_feeds = of.external_feeds.clone();
    s
}

fn config(name: &str, k: i64) -> ServeConfig {
    let mut scenario = RFullConfig::seconds(7, 1);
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
        run_dir: fresh(name),
        speed: Speed::new(Decimal::from(k)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXT, b"pw".to_vec())],
            // The stop grace as a failure-only bound in tests. It is wall
            // time from the stop's receipt, and the stop is admitted just
            // after the instant the run is at: at the start that is the
            // whole initial listing and the agents' first quotes, which a
            // debug build on a loaded runner took over the 30 s default to
            // dispatch (check:linux-x86_64 job 29115). The test that checks
            // the grace's abort sets its own.
            stop_grace: std::time::Duration::from_secs(600),
            ..GatewayConfig::default()
        },
    }
}

/// The scheduled end: a run at high speed with no control ends by its stop
/// condition, recorded `Completed`, with tier `External` and external
/// participants (gateway.md 3.5), and replays; `diag/` is in the run
/// directory, and nothing was lost.
#[test]
fn a_serve_run_seals_at_its_end_and_replays() {
    let cfg = config("scheduled", 1_000_000);
    let (_tx, rx) = channel();
    let mut started = false;
    let served = serve(&cfg, &rx, |_| {
        started = true;
        Vec::new()
    })
    .unwrap();
    assert!(started, "the edges were started");
    assert!(matches!(
        served.end,
        RunEnd::Stopped {
            by_operator: false,
            ..
        }
    ));
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Completed);
    assert!(served.manifest.run.external_participants);
    assert_eq!(served.manifest.run.tier, Tier::External);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    for file in ["driver.jsonl", "gateway.jsonl", "config.json"] {
        assert!(cfg.run_dir.join("diag").join(file).is_file(), "{file}");
    }
    assert_eq!((served.driver_lost, served.gateway_lost), (0, (0, 0)));
    // CORE 7.1: the `RunId` derives from the manifest alone; the
    // `ExecutionId` is a random UUID on the first line of both diag files
    // and appears in no hashed file.
    assert_eq!(
        served.manifest.run.run_id,
        xynthex_tape::identity::run_id_of(&served.manifest).unwrap()
    );
    let first = |file: &str| -> serde_json::Value {
        let text = std::fs::read_to_string(cfg.run_dir.join("diag").join(file)).unwrap();
        serde_json::from_str(text.lines().next().unwrap()).unwrap()
    };
    let (d, g) = (first("driver.jsonl"), first("gateway.jsonl"));
    assert_eq!(d["kind"], "execution");
    assert_eq!(d["execution_id"], g["execution_id"]);
    let id = d["execution_id"].as_str().unwrap();
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
    for file in ["manifest.xm", "inputs.xt"] {
        let bytes = std::fs::read(cfg.run_dir.join(file)).unwrap();
        assert!(
            !bytes.windows(id.len()).any(|w| w == id.as_bytes()),
            "{file}"
        );
    }
    assert_ne!(xynthex_scenarios::serve::execution_id(), id);
}

/// An operator stop through the control channel seals the tape with end
/// reason `Stopped`, and the sealed run replays (gateway.md 11, XM4-16).
#[test]
fn an_operator_stop_seals_and_replays() {
    let cfg = config("operator-stop", 1);
    let (tx, rx) = channel();
    tx.send(Control::Speed(Decimal::from(2))).unwrap();
    tx.send(Control::Stop).unwrap();
    let served = serve(&cfg, &rx, |_| Vec::new()).unwrap();
    assert!(matches!(
        served.end,
        RunEnd::Stopped {
            by_operator: true,
            ..
        }
    ));
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
}

/// What `serve` refuses before starting anything: a listener on a
/// non-loopback address unless allowed, external accounts with no declared
/// feed (`validate_serve`), a secret for an undeclared account, and a run
/// directory that exists.
#[test]
fn serve_refuses_what_it_must_not_start() {
    let mut cfg = config("refused", 1);
    let remote: SocketAddr = "192.0.2.1:9000".parse().unwrap();
    cfg.gateway.listeners = vec![(Protocol::Fix, remote)];
    cfg.gateway.comp_ids = vec![("CLIENT1".into(), EXT)];
    assert!(matches!(check(&cfg), Err(ServeError::Remote(a)) if a == remote));
    cfg.gateway.allow_remote = true;
    assert!(check(&cfg).is_ok());
    cfg.gateway.listeners = vec![(Protocol::Fix, "127.0.0.1:0".parse().unwrap())];
    cfg.gateway.allow_remote = false;
    assert!(check(&cfg).is_ok());
    let mut no_feed = cfg.clone();
    no_feed.scenario.external_feeds.clear();
    assert!(matches!(
        check(&no_feed),
        Err(ServeError::Config("external_feeds"))
    ));
    let mut stranger = cfg.clone();
    stranger.gateway.secrets.push((AccountId(7), b"x".to_vec()));
    assert!(matches!(
        check(&stranger),
        Err(ServeError::Config("secrets.account"))
    ));
    let mut tok = cfg.clone();
    tok.gateway.tokens = vec![(AccountId(7), "t".into())];
    assert!(matches!(
        check(&tok),
        Err(ServeError::Config("tokens.account"))
    ));
    let mut op = cfg.clone();
    op.gateway.operator = Some(("op".into(), 9));
    assert!(matches!(
        check(&op),
        Err(ServeError::Config("operator.feed"))
    ));
    let mut rest = cfg.clone();
    rest.gateway.listeners = vec![
        (Protocol::Ws, "127.0.0.1:9100".parse().unwrap()),
        (Protocol::Rest, "127.0.0.1:9101".parse().unwrap()),
    ];
    assert!(matches!(
        check(&rest),
        Err(ServeError::Config("listeners.rest"))
    ));
    std::fs::create_dir_all(&cfg.run_dir).unwrap();
    let (_tx, rx) = channel();
    assert!(matches!(
        serve(&cfg, &rx, |_| Vec::new()),
        Err(ServeError::RunDirExists(_))
    ));
}

fn config_json(run_dir: &Path, speed: &str) -> String {
    format!(
        r#"{{ "run_dir": {run_dir:?}, "speed": "{speed}",
  "scenario": {{ "preset": "seconds", "seed": 7, "length": 60 }},
  "external": [ {{ "account": 100, "cash": "10000000000000", "base": "0",
                  "inbound_latency_ns": 0, "max_sessions": 1,
                  "cancel_on_disconnect": true, "feed": 1 }} ],
  "external_feeds": [ {{ "id": 1, "set": "listed",
                        "latency": {{ "fixed_ns": 1000000 }} }} ],
  "gateway": {{ "secrets": {{ "100": "s3cr3t" }},
               "listeners": {{ "fix": "127.0.0.1:0" }},
               "comp_ids": {{ "CLIENT1": 100 }},
               "stop_grace_ms": 600000, "open_wait_ms": 4000 }} }}"#
    )
}

/// The configuration file: it reads into the configuration `serve` checks,
/// and a wrong field is named, never echoed (it may be a secret).
#[test]
fn the_configuration_file_reads_and_names_a_wrong_field() {
    use xynthex_scenarios::serve::{BadConfigFile, parse_config};
    let dir = fresh("parsed");
    let cfg = parse_config(&config_json(&dir, "1")).unwrap();
    assert_eq!(cfg.scenario.external.len(), 1);
    assert_eq!(cfg.scenario.external_feeds.len(), 1);
    // XM8-26: `seconds` and `short` carry the market profile, the other
    // presets none.
    let profile = Some(xynthex_scenarios::rfull::MarketProfile::LAYERED);
    assert_eq!(cfg.scenario.market, profile);
    let text = config_json(&dir, "1");
    assert!(text.contains(r#""preset": "seconds""#));
    for (preset, market) in [
        ("short", profile),
        ("b4", None),
        ("rm3", None),
        ("rm3_days", None),
    ] {
        let other = text.replace(
            r#""preset": "seconds""#,
            &format!(r#""preset": "{preset}""#),
        );
        let c = parse_config(&other).unwrap_or_else(|e| panic!("{preset}: {e:?}"));
        assert_eq!(c.scenario.market, market, "{preset}");
    }
    assert_eq!(cfg.gateway.secrets, vec![(EXT, b"s3cr3t".to_vec())]);
    assert_eq!(cfg.gateway.listeners.len(), 1);
    assert_eq!(cfg.gateway.open_wait, std::time::Duration::from_secs(4));
    assert!(check(&cfg).is_ok());
    let wrong = config_json(&dir, "fast");
    let err = parse_config(&wrong).unwrap_err();
    assert_eq!(err, BadConfigFile("speed"));
    let leaky = config_json(&dir, "1").replace(r#""100": "s3cr3t""#, r#""x": "s3cr3t""#);
    let err = parse_config(&leaky).unwrap_err();
    assert_eq!(err, BadConfigFile("gateway.secrets"));
    assert!(!err.to_string().contains("s3cr3t"));
}

/// The asynchronous seal's fields (XM8-21): `"seal": "async"` needs
/// `"runs_dir"` (no cap and no past runs without it), and the verifier is
/// a non-empty list of strings.
#[test]
fn the_candle_history_setting_is_bounded() {
    use xynthex_scenarios::serve::{BadConfigFile, parse_config};
    let dir = fresh("parsed-candles");
    let base = config_json(&dir, "1");
    let with = |v: &str| {
        base.replacen(
            "\"gateway\": {",
            &format!("\"gateway\": {{ \"candle_history_s\": {v},"),
            1,
        )
    };
    assert_eq!(parse_config(&base).unwrap().gateway.candle_history_s, 7_200);
    assert_eq!(
        parse_config(&with("60")).unwrap().gateway.candle_history_s,
        60
    );
    assert_eq!(
        parse_config(&with("31536000"))
            .unwrap()
            .gateway
            .candle_history_s,
        31_536_000
    );
    for bad in ["0", "31536001", "100000000000", "-1", "\"60\"", "1.5"] {
        assert_eq!(
            parse_config(&with(bad)).unwrap_err(),
            BadConfigFile("gateway.candle_history_s"),
            "{bad}"
        );
    }
}

#[test]
fn the_async_seal_needs_its_runs_directory() {
    use xynthex_scenarios::serve::{BadConfigFile, SealMode, parse_config};
    let dir = fresh("parsed-async");
    let base = config_json(&dir, "1");
    let with = |extra: &str| base.replacen("\"speed\"", &format!("{extra} \"speed\""), 1);
    assert_eq!(
        parse_config(&with(r#""seal": "async","#)).unwrap_err(),
        BadConfigFile("runs_dir")
    );
    let cfg = parse_config(&with(
        r#""seal": "async", "runs_dir": "/r", "previous_run": "/r/a", "max_pending": 3,
           "verifier": ["nice", "-n", "19", "xynthex", "verify", "--next"],"#,
    ))
    .unwrap();
    assert_eq!(cfg.gateway.seal, SealMode::Close);
    assert_eq!(cfg.gateway.max_pending, 3);
    let past = cfg.gateway.past_runs.unwrap();
    assert_eq!(past.runs_dir, std::path::PathBuf::from("/r"));
    assert_eq!(past.previous, Some(std::path::PathBuf::from("/r/a")));
    assert_eq!(cfg.gateway.verifier.unwrap()[0], "nice");
    for bad in [
        r#""verifier": [],"#,
        r#""verifier": "xynthex","#,
        r#""verifier": [1],"#,
    ] {
        assert_eq!(
            parse_config(&with(&format!(
                r#""seal": "async", "runs_dir": "/r", {bad}"#
            )))
            .unwrap_err(),
            BadConfigFile("verifier"),
            "{bad}"
        );
    }
    for bad in ["0", "-1", "\"3\"", "1.5"] {
        assert_eq!(
            parse_config(&with(&format!(
                r#""seal": "async", "runs_dir": "/r", "max_pending": {bad},"#
            )))
            .unwrap_err(),
            BadConfigFile("max_pending"),
            "{bad}"
        );
    }
    for bad in ["true", "\"later\"", "1"] {
        assert_eq!(
            parse_config(&with(&format!(r#""seal": {bad},"#))).unwrap_err(),
            BadConfigFile("seal"),
            "{bad}"
        );
    }
}

/// `xynthex serve <config>` with `stop` on its console seals the run, and
/// `xynthex replay` of the run directory reproduces its output hash.
#[test]
fn the_binary_serves_stops_and_replays() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = fresh("cli");
    let file = dir.with_extension("json");
    std::fs::write(&file, config_json(&dir, "1")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .arg("serve")
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"speed 2\nstop\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("by_operator: true"), "{stdout}");
    let hash = stdout.rsplit(' ').next().unwrap().trim().to_owned();
    let replay = Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .arg("replay")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
    assert!(String::from_utf8_lossy(&replay.stdout).contains(&hash));
}

/// `SIGINT` to `xynthex serve` is the operator's stop (gateway.md 6.4): a
/// run that would last a minute of wall time seals at once as `Stopped`,
/// well within the stop grace, and its run directory replays.
#[test]
fn sigint_stops_the_run_within_the_grace() {
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let dir = fresh("sigint");
    let file = dir.with_extension("json");
    std::fs::write(&file, config_json(&dir, "1")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .arg("serve")
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The signal once the child says it is ready; its stderr is read to
    // the end on a thread, so the child never blocks on a full pipe.
    let stderr = child.stderr.take().unwrap();
    let (ready_tx, ready_rx) = channel();
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        let mut lines = Vec::new();
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            if line.starts_with("serve: ready") {
                let _ = ready_tx.send(());
            }
            lines.push(line);
        }
        lines
    });
    ready_rx.recv().expect("the ready line");
    let sent = Instant::now();
    let kill = Command::new("kill")
        .arg("-INT")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(kill.success());
    let out = child.wait_with_output().unwrap();
    let stderr = reader.join().unwrap();
    assert!(out.status.success(), "{out:?} {stderr:?}");
    // Sealed within the grace: past it, `serve` aborts unsealed and the
    // process exits with a failure (checked above), not on wall time.
    let _ = sent;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("by_operator: true"), "{stdout}");
    let replay = Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .arg("replay")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(replay.status.success(), "{replay:?}");
}

/// The dead listener rule: an edge whose thread ends before the seal
/// stops the run as the operator would; the tape seals as `Stopped` and the
/// run replays, and `serve` names the edge.
#[test]
fn an_edge_that_dies_stops_the_run() {
    use xynthex_scenarios::serve::{EarlyEnd, EdgeHandle};
    let cfg = config("dead-edge", 1);
    let (_tx, rx) = channel();
    // The edge dies when told, after `ready`: the run is up by then.
    let (die_tx, die_rx) = channel::<()>();
    let served = serve_with(
        &cfg,
        xynthex_driver::scheduler::SystemWall::new(),
        &rx,
        move |_| {
            vec![EdgeHandle::of_thread(
                "fix",
                std::thread::spawn(move || {
                    let _ = die_rx.recv();
                    Err("listener: address in use".into())
                }),
            )]
        },
        move |_| die_tx.send(()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        served.early,
        Some(EarlyEnd::Edge {
            name: "fix",
            error: Some("listener: address in use".into())
        })
    );
    assert!(matches!(
        served.end,
        RunEnd::Stopped {
            by_operator: true,
            ..
        }
    ));
    let results = served.manifest.results.as_ref().unwrap();
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    // diag/ names the edge and its error.
    let lines = std::fs::read_to_string(cfg.run_dir.join("diag/gateway.jsonl")).unwrap();
    assert!(
        lines.lines().any(|l| l.contains("\"kind\":\"edge_ended\"")
            && l.contains("\"edge\":\"fix\"")
            && l.contains("listener: address in use")),
        "{lines}"
    );
}

/// A free loopback port: bound, then released for the server to take.
/// A loopback listener on port 0: the system picks a free port when the
/// edge binds it, and `serve_with` reports it, so no port is drawn here
/// and released (another test or run could take it in between).
const ANY_PORT: &str = "127.0.0.1:0";

/// The address the WS edge bound, from `serve_with`'s ready callback.
fn ws_addr(bound: &[(Protocol, SocketAddr)]) -> SocketAddr {
    bound
        .iter()
        .find(|(p, _)| *p == Protocol::Ws)
        .map(|(_, a)| *a)
        .expect("the WS edge is bound")
}

/// One HTTP/1.1 GET on loopback, with an optional bearer token; the status
/// line and the body.
fn get(addr: SocketAddr, path: &str, token: Option<&str>) -> (String, String) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let auth = token.map_or(String::new(), |t| format!("Authorization: Bearer {t}\r\n"));
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    let status = text.lines().next().unwrap_or_default().to_owned();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
    (status, body)
}

/// The `economics` a `serve` run publishes (XM8-14, gateway 13.8.1): the
/// R-FULL constants, one fee schedule per class and the margin rule.
fn assert_economics(e: &serde_json::Value) {
    assert_eq!(
        e["fees"]["linear"],
        serde_json::json!({"makerBps": "-1", "takerBps": "5", "basis": "notional"}),
        "{e}"
    );
    assert_eq!(e["fees"]["option"]["basis"], "underlyingCapped", "{e}");
    assert_eq!(e["fees"]["option"]["cap"], "0.125", "{e}");
    let rule = e["margin"]["rule"].as_str().unwrap_or_default();
    assert!(
        rule == "xynthex-m2/1" || rule == "xynthex-scenario-pm/1",
        "{e}"
    );
    assert_eq!(
        e["margin"]["pm"].is_object(),
        rule == "xynthex-scenario-pm/1",
        "{e}"
    );
}

/// XM4-16 with the WS edge: `serve` starts the WS and REST server on its
/// loopback listener with the configured tokens; during the run an
/// account's token reads the run, no token is refused, and an operator stop
/// seals the run, which replays.
#[test]
fn serve_runs_the_ws_and_rest_edge() {
    let mut cfg = config("ws", 1);
    cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    cfg.gateway.tokens = vec![(EXT, "ws-token".into())];
    cfg.gateway.operator = Some(("op-token".into(), 1));
    let (tx, rx) = channel();
    let probe = std::thread::spawn(move || {
        // The listener is bound when `ready` runs: read the run twice, then
        // stop it.
        let addr = ws_addr(&ready_rx.recv().unwrap());
        // REST answers 503 until its view has the feed's first snapshot:
        // a client retries.
        let mut ok = get(addr, "/api/v1/run", Some("ws-token"));
        for _ in 0..100 {
            if !ok.0.contains(" 503 ") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            ok = get(addr, "/api/v1/run", Some("ws-token"));
        }
        // XM8-14: the run's fee schedules and margin rule, as the welcome.
        let run: serde_json::Value = serde_json::from_str(&ok.1).unwrap();
        assert_economics(&run["economics"]);
        let answer = (ok, get(addr, "/api/v1/run", None));
        // XM8-BE1: `serve` sets the phase `live` before `ready`, with the
        // wall start; the public status needs no token.
        let (code, body) = get(addr, "/api/v1/status", None);
        assert!(code.contains(" 200 "), "{code}");
        let live: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(live["phase"], "live", "{live}");
        assert!(live["startWall"].as_str().is_some(), "{live}");
        // The packages of the run's own arbitrageurs, none executed that
        // was not started.
        let packages = |name: &str| -> u64 {
            let text = live["arbitrage"][name].as_str();
            text.and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("{live}"))
        };
        assert!(packages("executed") <= packages("started"), "{live}");
        // Issue #4: the OpenAPI document needs no token, is the one the
        // code generates, and the run's answers conform to it.
        let (code, body) = get(addr, "/api/v1/openapi.json", None);
        assert!(code.contains(" 200 "), "{code}");
        let doc: serde_json::Value = serde_json::from_str(&body).unwrap();
        let generated: serde_json::Value =
            serde_json::from_str(&xynthex_ws::openapi::document_json().unwrap()).unwrap();
        assert_eq!(doc, generated);
        let refused: serde_json::Value = serde_json::from_str(&answer.1.1).unwrap();
        for (path, code, body) in [
            ("/api/v1/run", 200, &run),
            ("/api/v1/run", 401, &refused),
            ("/api/v1/status", 200, &live),
        ] {
            if let Err(e) = xynthex_ws::openapi::check_answer(&doc, path, "get", code, body) {
                panic!("{e}\n{body:#}");
            }
        }
        tx.send(Control::Stop).unwrap();
        // Then `sealing` and `ended` until the edge stops: the phases only
        // move forward, and once the run has ended its end is known.
        let mut phases = vec!["live".to_owned()];
        while let Ok(mut s) = std::net::TcpStream::connect(addr) {
            use std::io::{Read, Write};
            let mut text = String::new();
            if write!(
                s,
                "GET /api/v1/status HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
            )
            .is_err()
                || s.read_to_string(&mut text).is_err()
            {
                break;
            }
            let Some(v) = text
                .split("\r\n\r\n")
                .nth(1)
                .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
            else {
                break;
            };
            let phase = v["phase"].as_str().unwrap_or_default().to_owned();
            if phase != "live" {
                assert!(v["endWall"].as_str().is_some(), "{v}");
            }
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
        }
        (answer, addr, phases)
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
    let (((ok_status, ok_body), (no_status, _)), addr, phases) = probe.join().unwrap();
    let order = ["live", "sealing", "ended"];
    let ranks: Vec<usize> = phases
        .iter()
        .map(|p| order.iter().position(|o| o == p).expect("a known phase"))
        .collect();
    assert!(ranks.windows(2).all(|w| w[0] < w[1]), "{phases:?}");
    // The sealing window covers writing the run files, and the poll is
    // tight: it is seen (review of the delta).
    assert!(phases.iter().any(|p| p == "sealing"), "{phases:?}");
    assert!(ok_status.contains(" 200 "), "{ok_status}");
    assert!(ok_body.contains(&served.manifest.run.run_id), "{ok_body}");
    assert!(
        ok_status.contains(" 200 ") && !no_status.contains(" 200 "),
        "{no_status}"
    );
    assert!(served.early.is_none(), "the edge did not end on its own");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    // The listener is gone after the run.
    assert!(std::net::TcpStream::connect(addr).is_err());
}

/// gateway.md 11 (XM4-16): a lagging run stops within the stop grace. At
/// `k = 1,000,000` the run cannot keep up with the wall clock, so it lags;
/// the operator's stop is admitted ahead of the backlog (4.2: `t_adm =
/// t_last + 1 ns`, far below `t_now`), so it is the next input and seals
/// the run, which replays. Asserted from the admission line, not from wall
/// time: the seal's own work (the results, the run files) grows with the
/// machine's load, and the grace here only has to not abort.
#[test]
fn a_lagging_run_stops_within_the_grace() {
    use std::time::{Duration, Instant};
    let mut cfg = config("lagging", 1_000_000);
    cfg.scenario = light(RFullConfig::short(7, 60), &cfg.scenario);
    cfg.gateway.stop_grace = Duration::from_secs(600);
    let (tx, rx) = channel();
    let driver_lines = staging(&cfg.run_dir).join("driver.jsonl");
    let sender = std::thread::spawn(move || {
        // Stop once the run is seen lagging: a lag line with late events.
        loop {
            let lines = std::fs::read_to_string(&driver_lines).unwrap_or_default();
            if lines
                .lines()
                .any(|l| l.contains("\"kind\":\"lag\"") && !l.contains("\"late\":0"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = Instant::now();
        tx.send(Control::Stop).unwrap();
        sent
    });
    let served = serve(&cfg, &rx, |_| Vec::new()).unwrap();
    let _sent: Instant = sender.join().unwrap();
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped, "stopped before its end");
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    // It lagged: the driver's lag lines in diag/ count late events.
    let lines = std::fs::read_to_string(cfg.run_dir.join("diag/driver.jsonl")).unwrap();
    assert!(
        lines
            .lines()
            .filter(|l| l.contains("\"kind\":\"lag\""))
            .any(|l| !l.contains("\"late\":0")),
        "a lag line with late events"
    );
    // The stop's admission: the one operator item of the run, admitted at
    // the floor `t_last + 1 ns`, under lag (`t_now` above it).
    let admission = lines
        .lines()
        .filter(|l| l.contains("\"kind\":\"admission\"") && l.contains("\"operator\":true"))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(admission.len(), 1, "one operator item: the stop");
    let ns = |f: &str| admission[0][f].as_str().unwrap().parse::<u128>().unwrap();
    assert_eq!(ns("t_adm"), ns("floor"), "ahead of the backlog");
    assert!(ns("t_now") > ns("t_adm"), "admitted under lag");
}

/// gateway.md 7.2 and 11: a connection over `max_connections` is refused
/// at accept, before any read; the ones under it stay open.
#[test]
fn connections_over_the_cap_are_refused() {
    use futures_util::{SinkExt, StreamExt};
    use std::io::Read;
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;
    let mut cfg = config("capped", 1);
    cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    cfg.gateway.tokens = vec![(EXT, "ws-token".into())];
    cfg.gateway.max_connections = 2;
    let (tx, rx) = channel();
    let probe = std::thread::spawn(move || {
        let addr = ws_addr(&ready_rx.recv().unwrap());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // Two held: each has its welcome, so the server holds both.
            let mut kept = Vec::new();
            for _ in 0..2 {
                let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
                    .await
                    .expect("connect");
                ws.send(Message::text(
                    r#"{"type":"hello","protocol":1,"token":"ws-token"}"#,
                ))
                .await
                .expect("hello");
                let welcome = loop {
                    match ws.next().await {
                        Some(Ok(Message::Text(t))) => break t.to_string(),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        other => panic!("no welcome: {other:?}"),
                    }
                };
                assert!(welcome.contains("\"welcome\""), "{welcome}");
                let w: serde_json::Value = serde_json::from_str(&welcome).unwrap();
                assert_economics(&w["economics"]);
                kept.push(ws);
            }
            // The third: accepted by the OS, closed by the server unread.
            let mut over = std::net::TcpStream::connect(addr).unwrap();
            over.set_read_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            let mut buf = [0_u8; 16];
            let refused = matches!(over.read(&mut buf), Ok(0) | Err(_));
            tx.send(Control::Stop).unwrap();
            drop(kept);
            refused
        })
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
    assert!(probe.join().unwrap(), "the third connection was closed");
    assert!(served.early.is_none());
}

/// The workspace crates `serve` runs: the package of the `xynthex` binary
/// and every workspace member it reaches by normal or build dependencies,
/// on any target, from `cargo metadata --no-deps --offline` (the members'
/// declared dependencies as cargo reads them, not a reading of the
/// manifests here: a dependency in table form or in a
/// `[target.'cfg(..)'.dependencies]` section counts).
/// Nothing is resolved or downloaded: the test never touches the network.
fn serve_crates() -> Vec<(String, PathBuf)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf();
    closure_of_bin(&root.join("Cargo.toml"), "xynthex")
        .into_iter()
        .collect()
}

/// The workspace members reachable from the package with binary `bin`
/// in the workspace of `manifest`, by normal and build dependencies (any
/// target), with their directories.
fn closure_of_bin(manifest: &Path, bin: &str) -> std::collections::BTreeMap<String, PathBuf> {
    use std::collections::{BTreeMap, BTreeSet};
    // `--no-deps`: the workspace's own packages with their declared
    // dependencies, read from the manifests by cargo, so nothing is
    // resolved or downloaded (the full resolve needs every platform's
    // crates, which an offline runner's cache does not hold: the CI).
    let out = std::process::Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--no-deps",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()
        .expect("cargo metadata");
    assert!(
        out.status.success(),
        "cargo metadata: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    // With --no-deps, `packages` are the workspace members.
    let packages: BTreeMap<&str, &serde_json::Value> = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| Some((p["name"].as_str()?, p)))
        .collect();
    let start = packages
        .iter()
        .find(|(_, p)| {
            p["targets"].as_array().is_some_and(|ts| {
                ts.iter().any(|t| {
                    t["name"] == bin
                        && t["kind"]
                            .as_array()
                            .is_some_and(|k| k.iter().any(|k| k == "bin"))
                })
            })
        })
        .map(|(name, _)| *name)
        .unwrap_or_else(|| panic!("no workspace package has the binary {bin}"));
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(name) = stack.pop() {
        if !seen.insert(name) {
            continue;
        }
        for dep in packages[name]["dependencies"].as_array().unwrap() {
            // Normal (`kind` null) and build dependencies, whatever their
            // `target` and however written (table form, a target section,
            // a path or the workspace); never dev-dependencies.
            if !(dep["kind"].is_null() || dep["kind"] == "build") {
                continue;
            }
            if let Some(dep) = dep["name"].as_str()
                && packages.contains_key(dep)
            {
                stack.push(dep);
            }
        }
    }
    seen.into_iter()
        .map(|name| {
            let p = packages[name];
            let dir = Path::new(p["manifest_path"].as_str().unwrap())
                .parent()
                .unwrap()
                .to_path_buf();
            (name.to_owned(), dir)
        })
        .collect()
}

/// `text` without its `#[cfg(test)] mod name { .. }` blocks (unit tests
/// may be clients of their own listener). Only such modules: any other
/// item, `#[cfg(test)]` or not, stays scanned (dropping
/// everything after the first `#[cfg(test)]` hid the code below it).
fn without_test_modules(file: &Path, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "#[cfg(test)]".len()..];
        let trimmed = after.trim_start();
        let is_mod = trimmed.starts_with("mod ") || trimmed.starts_with("pub(crate) mod ");
        let open = trimmed.find('{');
        match (is_mod, open) {
            (true, Some(open)) if !trimmed[..open].contains(';') => {
                // Skip to the brace that closes the module.
                let body = &trimmed[open..];
                let mut depth = 0_usize;
                let mut end = None;
                for (i, c) in body.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(i + 1);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                // Braces counted without lexing: one in a literal could
                // leave the module open and drop the rest of the file from
                // the scan. Fail closed.
                let Some(end) = end else {
                    panic!(
                        "{}: a #[cfg(test)] module's braces do not balance; the scan cannot skip it safely",
                        file.display()
                    );
                };
                rest = &body[end..];
            }
            _ => {
                out.push_str("#[cfg(test)]");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The scan's graph and test-module rules, on a workspace built here
/// (found by mutation testing): a dependency of the `xynthex` binary's
/// package in table form (`[dependencies.helper-table]`) and one in a
/// `[target.'cfg(..)'.dependencies]` section are in the closure, a
/// dev-dependency is not; code after a `#[cfg(test)]` item that is not a
/// test module is still scanned.
#[test]
fn the_scan_reads_the_resolved_graph_and_skips_only_test_modules() {
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("scan-mutant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(
        "Cargo.toml",
        "[workspace]\nresolver = \"3\"\nmembers = [\"app\", \"helper-table\", \"helper-target\", \"dev-only\"]\n",
    );
    let lib = |name: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n"
        )
    };
    for name in ["helper-table", "helper-target", "dev-only"] {
        write(&format!("{name}/Cargo.toml"), &lib(name));
        write(&format!("{name}/src/lib.rs"), "");
    }
    write(
        "app/Cargo.toml",
        &format!(
            "{}\n[dependencies.helper-table]\npath = \"../helper-table\"\n\n[target.'cfg(any(unix, windows))'.dependencies]\nhelper-target = {{ path = \"../helper-target\" }}\n\n[dev-dependencies]\ndev-only = {{ path = \"../dev-only\" }}\n",
            lib("app")
        ),
    );
    write("app/src/bin/xynthex.rs", "fn main() {}\n");
    let names: Vec<String> = closure_of_bin(&root.join("Cargo.toml"), "xynthex")
        .into_keys()
        .collect();
    assert_eq!(
        names,
        ["app", "helper-table", "helper-target"],
        "the table form and the target section count; a dev-dependency does not"
    );
    // A `#[cfg(test)]` item that is not a module hides nothing after it.
    let code = "fn a() {}\n#[cfg(test)]\nfn helper() {}\nfn b() { std::net::TcpStream::connect(x); }\n#[cfg(test)]\nmod tests {\n    fn c() { std::net::TcpStream::connect(y); { } }\n}\nfn d() {}\n";
    let kept = without_test_modules(Path::new("code.rs"), code);
    assert!(kept.contains("TcpStream::connect(x)"), "{kept}");
    assert!(!kept.contains("TcpStream::connect(y)"), "{kept}");
    assert!(kept.contains("fn d()"), "{kept}");
    // An unbalanced brace in a test module's literal fails closed: the
    // scan stops naming the file, it never drops the code after it.
    let open = "#[cfg(test)]\nmod tests {\n    const S: &str = \"{\";\n}\nfn e() { std::net::TcpStream::connect(z); }\n";
    let refused = std::panic::catch_unwind(|| without_test_modules(Path::new("open.rs"), open));
    let message = refused.expect_err("an unbalanced test module is refused");
    let text = message
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_default();
    assert!(text.contains("open.rs"), "{text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Vision 9, ADR 0012: the process opens no outbound connection. No
/// source of the workspace crates `serve` runs (the resolved graph from
/// `cargo metadata`, so a crate added to it in any form is scanned too)
/// opens a client socket: every socket is a listener's accept. The scan looks
/// for any `connect(` call, IronFix initiators, UDP, Unix and raw sockets and
/// HTTP clients (widened in XM4-20: a client on IronFix's `Initiator::connect`
/// had passed the narrower `TcpStream::connect` pattern).
#[test]
fn serve_opens_no_outbound_connection() {
    let crates = serve_crates();
    let names: Vec<&str> = crates.iter().map(|(n, _)| n.as_str()).collect();
    for expected in [
        "xynthex-scenarios",
        "xynthex-gateway",
        "xynthex-ws",
        "xynthex-core",
    ] {
        assert!(names.contains(&expected), "{expected} in {names:?}");
    }
    let mut offenders = Vec::new();
    let mut scanned = 0_usize;
    for (_, dir) in &crates {
        let mut stack = vec![dir.join("src")];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    scanned += 1;
                    // Unit test modules may be clients of their own
                    // listener; nothing else is skipped.
                    let code = without_test_modules(&p, &text);
                    // Every way to open a client socket in the dependencies
                    // the workspace has, not only std's spelling: any
                    // `connect(` call (std and tokio streams, socket2,
                    // IronFix's initiators, WS clients), UDP, Unix
                    // sockets, raw sockets and HTTP clients.
                    for needle in [
                        "connect(",
                        "connect_timeout(",
                        "connect_async",
                        "connect_stream",
                        "Initiator",
                        "UdpSocket",
                        "TcpSocket",
                        "UnixStream",
                        "UnixDatagram",
                        "socket2",
                        "reqwest",
                        "hyper::client",
                        "hyper_util::client",
                        "ureq",
                    ] {
                        if code.contains(needle) {
                            offenders.push(format!("{}: {needle}", p.display()));
                        }
                    }
                }
            }
        }
    }
    assert!(offenders.is_empty(), "{offenders:#?}");
    assert!(scanned > 50, "the scan read the sources ({scanned} files)");
}

const SECRET: &[u8] = b"secret-7f3a9c";
const TOKEN: &str = "token-5d21be";
const OP_TOKEN: &str = "operator-c48e07";

/// A long run with distinctive secrets and tokens, to look for them.
fn secret_config(name: &str) -> ServeConfig {
    let mut cfg = config(name, 1);
    cfg.scenario = {
        let mut s = RFullConfig::short(7, 60);
        s.external = cfg.scenario.external.clone();
        s.external_feeds = cfg.scenario.external_feeds.clone();
        s
    };
    cfg.gateway.secrets = vec![(EXT, SECRET.to_vec())];
    cfg.gateway.tokens = vec![(EXT, TOKEN.into())];
    cfg.gateway.operator = Some((OP_TOKEN.into(), 1));
    cfg
}

/// The staging directory of `diag/` beside `run_dir`.
fn staging(run_dir: &Path) -> PathBuf {
    let mut name = run_dir.as_os_str().to_owned();
    name.push(".diag-staging");
    PathBuf::from(name)
}

/// Runs `f` (a `serve` that must end) on a thread: a run that does not end
/// within a minute fails the test instead of hanging it.
fn within_a_minute<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(60))
        .expect("serve ended: its driver obeyed the abort")
}

/// The driver and the hub threads ended when `serve` returned: the hub's
/// request queue is closed (`HubGone`), and the hub ends only once the
/// driver's notice sink is dropped, which the driver thread holds to its
/// end. Checked at once, with no wait (a bounded join hid
/// a driver that kept running).
fn assert_threads_ended(
    requests: &xynthex_gateway::hub::RequestSender<xynthex_scenarios::rm2::Out>,
) {
    use xynthex_gateway::hub::{HubRequest, RequestRefused};
    let (reply, _answer) = std::sync::mpsc::sync_channel(1);
    assert!(
        matches!(
            requests.try_send(HubRequest::Status { reply }),
            Err(RequestRefused::HubGone)
        ),
        "the hub thread ended, so the driver's did"
    );
}

/// An unsealed end as gateway.md 6.4 leaves it: no run directory, `diag/`
/// in its staging directory with the abort line and its reason, and no
/// secret or token in any of its files.
fn assert_unsealed(cfg: &ServeConfig, reason: &str) {
    assert!(!cfg.run_dir.exists(), "no run directory");
    let staging = staging(&cfg.run_dir);
    let driver = std::fs::read_to_string(staging.join("driver.jsonl")).unwrap();
    assert!(
        driver
            .lines()
            .any(|l| l.contains("\"kind\":\"abort\"")
                && l.contains(&format!("\"reason\":\"{reason}\""))),
        "an abort line with reason {reason}"
    );
    for entry in std::fs::read_dir(&staging).unwrap() {
        let text = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&text);
        for secret in [std::str::from_utf8(SECRET).unwrap(), TOKEN, OP_TOKEN] {
            assert!(!text.contains(secret), "no secret or token in diag/");
        }
    }
}

/// The second signal aborts (gateway.md 6.4): `serve` returns unsealed,
/// leaves `diag/` staged with its abort line, and ends the registry as when
/// the driver is gone, so a close drain returns at once and a new logon is
/// refused.
#[test]
fn a_second_signal_aborts_unsealed() {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use xynthex_driver::diag::AbortReason;
    let mut cfg = secret_config("abort-signal");
    cfg.gateway.stop_grace = Duration::from_secs(600);
    let (tx, rx) = channel();
    let seen = Arc::new(Mutex::new(None));
    let keep = Arc::clone(&seen);
    // The binary sends `Abort` at the second signal; here it is sent once
    // the run is up (`ready`). The run is an hour at k = 1, so it cannot
    // seal first.
    let cfg_run = cfg.clone();
    let result = within_a_minute(move || {
        serve_with(
            &cfg_run,
            xynthex_driver::scheduler::SystemWall::new(),
            &rx,
            move |ctx| {
                *keep.lock().unwrap() = Some((Arc::clone(&ctx.registry), ctx.requests.clone()));
                Vec::new()
            },
            move |_| tx.send(Control::Abort).unwrap(),
        )
    });
    match result {
        Err(ServeError::Unsealed(AbortReason::Signal)) => {}
        other => panic!("aborted unsealed by the signal, not {other:?}"),
    }
    let (registry, requests) = seen.lock().unwrap().take().unwrap();
    assert!(registry.is_ended(), "the registry is ended at the abort");
    assert_threads_ended(&requests);
    assert_unsealed(&cfg, "signal");
}

/// A stop that does not seal within the stop grace aborts (gateway.md
/// 6.4), with the same cleanup. The stop is kept from sealing: an edge's
/// feed queue blocks the hub thread in its wake callback, so the driver
/// waits on the full hub queue (capacity 1) and stops draining ingress;
/// speed changes fill ingress (capacity 2) and the stop is refused `Full`
/// (grace 0). The hub is released once the abort line is written: the
/// driver then obeys the abort at its next wait. Without the abort it
/// would run on and `serve` would not return (the watchdog fails).
#[test]
fn a_stop_past_the_grace_aborts_unsealed() {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;
    use xynthex_driver::diag::AbortReason;
    use xynthex_driver::scheduler::IngressLimits;
    use xynthex_gateway::hub::HubRequest;
    use xynthex_gateway::outbound::{ConnectionKind, Outbound};
    let mut cfg = secret_config("abort-grace");
    cfg.gateway.stop_grace = Duration::ZERO;
    cfg.gateway.hub_capacity = 1;
    cfg.gateway.limits = IngressLimits::new(2, 1, 1).unwrap();
    // The gate: `blocked` once the hub thread is in the wake, `open` to
    // let it go.
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let hub_gate = Arc::clone(&gate);
    let (tx, rx) = channel();
    let driver_lines = staging(&cfg.run_dir).join("driver.jsonl");
    let test_gate = Arc::clone(&gate);
    let sender = std::thread::spawn(move || {
        let (state, cv) = &*test_gate;
        let mut g = cv.wait_while(state.lock().unwrap(), |g| !g.0).unwrap();
        drop(g);
        // The driver is held behind the hub: fill ingress, then the stop.
        for _ in 0..100 {
            tx.send(Control::Speed(Decimal::ONE)).unwrap();
        }
        tx.send(Control::Stop).unwrap();
        // Open the gate once `serve` aborted (its abort line is written
        // first).
        loop {
            let lines = std::fs::read_to_string(&driver_lines).unwrap_or_default();
            if lines.contains("\"kind\":\"abort\"") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        g = state.lock().unwrap();
        g.1 = true;
        cv.notify_all();
    });
    let seen = Arc::new(Mutex::new(None));
    let keep = Arc::clone(&seen);
    let cfg_run = cfg.clone();
    let result = within_a_minute(move || {
        serve(&cfg_run, &rx, move |ctx| {
            let wake_gate = Arc::clone(&hub_gate);
            let queue = Outbound::new(ConnectionKind::Subscriber, 1 << 20, move || {
                let (state, cv) = &*wake_gate;
                let mut g = state.lock().unwrap();
                g.0 = true;
                cv.notify_all();
                let _g = cv.wait_while(g, |g| !g.1).unwrap();
            });
            let (reply, answer) = std::sync::mpsc::sync_channel(1);
            ctx.requests
                .try_send(HubRequest::Subscribe {
                    feed: 1,
                    queue,
                    reply,
                })
                .unwrap();
            answer.recv().unwrap().unwrap();
            *keep.lock().unwrap() = Some(ctx.requests.clone());
            Vec::new()
        })
    });
    sender.join().unwrap();
    assert_threads_ended(&seen.lock().unwrap().take().unwrap());
    match result {
        Err(ServeError::Unsealed(AbortReason::StopGrace)) => {}
        other => panic!("aborted unsealed past the grace, not {other:?}"),
    }
    assert_unsealed(&cfg, "stop_grace");
}

/// The configuration's `Debug` names the accounts and never shows a secret
/// or a token (gateway.md 7.2).
#[test]
fn the_configuration_debug_redacts_secrets_and_tokens() {
    let cfg = secret_config("debug-redacts");
    let text = format!("{cfg:?}");
    for secret in [std::str::from_utf8(SECRET).unwrap(), TOKEN, OP_TOKEN] {
        assert!(!text.contains(secret), "no secret or token in Debug");
    }
    // Bytes would show as a list of numbers.
    let bytes = format!("{:?}", SECRET.to_vec());
    assert!(!text.contains(&bytes[1..bytes.len() - 1]));
    assert!(text.contains("<redacted>"));
}

/// A UTC `SendingTime (52)` for a FIX frame.
fn sending_time() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let secs = now.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = i64::try_from(days).unwrap() + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}:{:02}:{:02}.{:03}",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

/// One FIX 4.4 frame from `sender` to `XYNTHEX`.
fn fix_frame(msg_type: &str, sender: &str, seq: u64, body: &[(u32, &str)]) -> Vec<u8> {
    use std::fmt::Write;
    let mut b = format!(
        "35={msg_type}\x0149={sender}\x0156=XYNTHEX\x0134={seq}\x0152={}\x01",
        sending_time()
    );
    for (tag, value) in body {
        let _ = write!(b, "{tag}={value}\x01");
    }
    let mut out = format!("8=FIX.4.4\x019={}\x01{b}", b.len()).into_bytes();
    let sum: u32 = out.iter().map(|&c| u32::from(c)).sum::<u32>() % 256;
    out.extend_from_slice(format!("10={sum:03}\x01").as_bytes());
    out
}

/// Reads one FIX frame's `35` (MsgType), or `None` at the end of stream.
fn fix_msg_type(stream: &mut std::net::TcpStream, buf: &mut Vec<u8>) -> Option<String> {
    use std::io::Read;
    loop {
        let text = String::from_utf8_lossy(buf).into_owned();
        if let Some(end) = text
            .find("\x0110=")
            .and_then(|i| text[i + 1..].find('\x01').map(|j| i + 1 + j + 1))
        {
            let frame: String = text[..end].to_owned();
            buf.drain(..end);
            return frame
                .split('\x01')
                .find_map(|f| f.strip_prefix("35="))
                .map(str::to_owned);
        }
        let mut chunk = [0_u8; 4096];
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// XM4-16 with the FIX edge (gateway.md 12.3): `serve` starts it on its
/// listener (port 0, reported by `serve_with`), a declared CompID logs on
/// with its account's secret and logs out, an operator stop seals the
/// run, which replays, and the listener is gone after the run. The Logon
/// is sent as soon as `ready` names the listener, with no sleep: `ready`
/// comes once the driver takes inputs. `open_wait` is ten minutes, so on a
/// loaded host (the paced core behind the wall) its bound only limits a
/// failure; the run is a light hour, so it ends at the probe's stop.
#[test]
fn serve_runs_the_fix_edge() {
    use std::io::Write;
    use std::time::Duration;
    // An hour at k = 1, ended by the probe's stop: a logon delayed on a
    // loaded host cannot meet the scheduled end (`RunEnded`). A light
    // venue (two strikes per expiry, one options maker, one noise trader), so the
    // paced core keeps up and the stop is prompt.
    let mut cfg = config("fix", 1);
    cfg.scenario = {
        let mut s = RFullConfig::short(7, 60);
        s.options_mms = 1;
        s.extra_feeds = 0;
        s.latency_agents = 0;
        s.noise_traders = 1;
        s.arbitrageur = false;
        s.strikes.count = 2;
        s.external = cfg.scenario.external.clone();
        s.external_feeds = cfg.scenario.external_feeds.clone();
        s
    };
    cfg.gateway.listeners = vec![(Protocol::Fix, ANY_PORT.parse().unwrap())];
    cfg.gateway.comp_ids = vec![("CLIENT1".into(), EXT)];
    cfg.gateway.open_wait = Duration::from_secs(600);
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let probe = std::thread::spawn(move || {
        let bound = ready_rx.recv().unwrap();
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Fix)
            .map(|(_, a)| *a)
            .expect("the FIX edge is bound");
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        // Past `open_wait`: the edge answers first, even on a loaded host.
        s.set_read_timeout(Some(Duration::from_secs(660))).unwrap();
        let mut buf = Vec::new();
        let account = EXT.0.to_string();
        s.write_all(&fix_frame(
            "A",
            "CLIENT1",
            1,
            &[
                (98, "0"),
                (108, "30"),
                (141, "Y"),
                (553, &account),
                (554, "pw"),
            ],
        ))
        .unwrap();
        let ack = fix_msg_type(&mut s, &mut buf);
        s.write_all(&fix_frame("5", "CLIENT1", 2, &[])).unwrap();
        let bye = fix_msg_type(&mut s, &mut buf);
        tx.send(Control::Stop).unwrap();
        (ack, bye, addr)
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
    let (ack, bye, addr) = probe.join().unwrap();
    assert_eq!(ack.as_deref(), Some("A"), "the Logon ack");
    assert_eq!(bye.as_deref(), Some("5"), "the Logout answer");
    assert!(served.early.is_none(), "the edge did not end on its own");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    assert!(
        std::net::TcpStream::connect(addr).is_err(),
        "the listener is gone"
    );
    // The edge's counters, written when serve stopped it.
    let lines = std::fs::read_to_string(cfg.run_dir.join("diag/gateway.jsonl")).unwrap();
    assert!(
        lines.lines().any(|l| l.contains("\"kind\":\"edge_counts\"")
            && l.contains("\"edge\":\"fix\"")
            && l.contains("\"accept_errors\":0")
            && l.contains("\"adl_without_side\":0")),
        "{lines}"
    );
}

/// XM4-13b with the SBE order entry edge (gateway.md 5.6, 13.6): `serve`
/// starts it on its listener (port 0, reported by `serve_with`), a declared
/// account establishes over FIXP with its secret and gets `SessionInfo`
/// (110), terminates, an operator stop seals the run, which replays, and
/// the listener is gone after the run. As the FIX test: an hour at k = 1
/// on a light venue, ended by the probe's stop, and `open_wait` (also the
/// establish's bound) ten minutes, so on a loaded host the bounds only
/// limit a failure.
#[test]
fn serve_runs_the_sbe_edge() {
    use ironfix_engine::fixp::{FixpApplication, FixpInbound, FixpInitiator};
    use ironfix_fixp::{Credentials as FixpCredentials, FixpConfig, FlowType, SessionId};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use xynthex_sbe::codec;

    #[derive(Default)]
    struct Got(Mutex<Vec<u16>>);
    struct App(Arc<Got>);
    #[async_trait::async_trait]
    impl FixpApplication for App {
        async fn on_message(&self, _: SessionId, m: FixpInbound) {
            let t = ironsbe_core::header::MessageHeader::wrap(&m.payload[..], 0).template_id;
            self.0.0.lock().expect("lock").push(t);
        }
    }

    let mut cfg = config("sbe", 1);
    cfg.scenario = {
        let mut s = RFullConfig::short(7, 60);
        s.options_mms = 1;
        s.extra_feeds = 0;
        s.latency_agents = 0;
        s.noise_traders = 1;
        s.arbitrageur = false;
        s.strikes.count = 2;
        s.external = cfg.scenario.external.clone();
        s.external_feeds = cfg.scenario.external_feeds.clone();
        s
    };
    cfg.gateway.listeners = vec![(Protocol::Sbe, ANY_PORT.parse().unwrap())];
    cfg.gateway.open_wait = Duration::from_secs(600);
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let probe = std::thread::spawn(move || {
        let bound = ready_rx.recv().unwrap();
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::Sbe)
            .map(|(_, a)| *a)
            .expect("the SBE edge is bound");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let got = Arc::new(Got::default());
        let info = rt.block_on(async {
            let mut b = vec![0u8; 256];
            let mut e = codec::CredentialsEncoder::wrap(&mut b, 0).unwrap();
            e.set_account(EXT.0).set_cod(2);
            e.try_set_secret(b"pw").unwrap();
            let n = e.finish().unwrap();
            b.truncate(n);
            let conn = FixpInitiator::new(
                App(Arc::clone(&got)),
                FixpConfig::default(),
                SessionId::from_bytes([1; 16]),
                FlowType::Idempotent,
            )
            .with_credentials(FixpCredentials::try_new(b).unwrap())
            .connect(addr)
            .await
            .expect("established");
            // SessionInfo (110) is the first server message; the bound
            // only turns a hang into a failure.
            let mut info = false;
            for _ in 0..60_000 {
                if got.0.lock().expect("lock").contains(&110) {
                    info = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let _ = conn.terminate("bye").await;
            conn.wait_closed().await;
            info
        });
        tx.send(Control::Stop).unwrap();
        (info, addr)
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
    let (info, addr) = probe.join().unwrap();
    assert!(info, "SessionInfo after the establish");
    // The edge's counters at stop: no report refused for an unknown
    // k_cash (every instrument's listing reaches the edge first).
    let lines = std::fs::read_to_string(cfg.run_dir.join("diag/gateway.jsonl")).unwrap();
    assert!(
        lines.lines().any(|l| l.contains("\"kind\":\"edge_counts\"")
            && l.contains("\"edge\":\"sbe\"")
            && l.contains("\"unscaled_reports\":0")),
        "{lines}"
    );
    assert!(served.early.is_none(), "the edge did not end on its own");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    assert!(
        std::net::TcpStream::connect(addr).is_err(),
        "the listener is gone"
    );
}

/// The SBE market data edge (gateway.md 13.4, 13.5): `serve` starts it on
/// its listener (port 0, reported by `serve_with`); the operator's token
/// logs on (`MdLogonAck`, 2) and a definitions subscription (scope 3) gets
/// `DefinitionsEnd` (24) and the feed's `InstrumentDefinition`s (8; live
/// when the subscription came before the first listing), so an
/// external client reads the definitions from `serve` itself; an operator
/// stop seals the run, which replays, and the listener is gone after the
/// run. The waits' bounds only limit a failure.
#[test]
fn serve_runs_the_sbe_md_edge() {
    use ironsbe_core::decoder::SbeDecoder;
    use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
    use std::time::Duration;
    use tokio_util::codec::Framed;
    use xynthex_sbe::codec;

    let mut cfg = config("sbe-md", 1);
    cfg.scenario = {
        let mut s = RFullConfig::short(7, 60);
        s.options_mms = 1;
        s.extra_feeds = 0;
        s.latency_agents = 0;
        s.noise_traders = 1;
        s.arbitrageur = false;
        s.strikes.count = 2;
        s.external = cfg.scenario.external.clone();
        s.external_feeds = cfg.scenario.external_feeds.clone();
        s
    };
    cfg.gateway.listeners = vec![(Protocol::SbeMd, ANY_PORT.parse().unwrap())];
    cfg.gateway.operator = Some(("op-token".into(), 1));
    let (tx, rx) = channel();
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let probe = std::thread::spawn(move || {
        let bound = ready_rx.recv().unwrap();
        let addr = bound
            .iter()
            .find(|(p, _)| *p == Protocol::SbeMd)
            .map(|(_, a)| *a)
            .expect("the SBE market data edge is bound");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let seen = rt.block_on(async {
            // A logged on operator connection subscribed to definitions.
            let connect = || async {
                let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
                let peer = stream.peer_addr().unwrap();
                let mut c = TcpConnection::from_framed(
                    Framed::new(stream, SbeFrameCodec::new(1 << 20)),
                    peer,
                );
                let mut b = vec![0u8; 1024];
                let mut e = codec::MdLogonEncoder::wrap(&mut b, 0).unwrap();
                e.set_token(b"op-token");
                let n = e.finish().unwrap();
                b.truncate(n);
                c.send(&b).await.unwrap();
                let mut b = vec![0u8; 64];
                let mut e = codec::SubscribeEncoder::wrap(&mut b, 0).unwrap();
                e.set_request_id(1).set_scope(3);
                let _ = e.instruments_count(0).unwrap();
                let n = e.finish().unwrap();
                b.truncate(n);
                c.send(&b).await.unwrap();
                c
            };
            // The next frame; the bound only turns a hang into a failure.
            async fn next(c: &mut TcpConnection) -> Vec<u8> {
                tokio::time::timeout(Duration::from_secs(300), c.recv())
                    .await
                    .expect("a frame within the bound")
                    .unwrap()
                    .expect("not closed")
                    .to_vec()
            }
            let template = |f: &[u8]| ironsbe_core::header::MessageHeader::wrap(f, 0).template_id;
            // A definition's (defSeq, instrument), a status's defSeq, a
            // DefinitionsEnd's defSeq.
            let def = |f: &[u8]| {
                let d = <codec::InstrumentDefinitionDecoder as SbeDecoder>::decode(f).unwrap();
                (d.def_seq(), d.instrument())
            };
            let def_seq = |f: &[u8]| match template(f) {
                8 => Some(def(f).0),
                9 => Some(
                    <codec::InstrumentStatusDecoder as SbeDecoder>::decode(f)
                        .unwrap()
                        .def_seq(),
                ),
                24 => Some(
                    <codec::DefinitionsEndDecoder as SbeDecoder>::decode(f)
                        .unwrap()
                        .def_seq(),
                ),
                _ => None,
            };

            let mut c = connect().await;
            let mut first: Vec<Vec<u8>> = Vec::new();
            loop {
                let f = next(&mut c).await;
                first.push(f);
                // A subscription made before the first listing has an
                // empty snapshot: the definitions come live after it.
                let ts: Vec<u16> = first.iter().map(|f| template(f)).collect();
                if ts.contains(&24) && ts.contains(&8) {
                    break;
                }
            }

            // A subscriber that comes after a listing (the
            // order is explicit: the first connection has seen a live
            // definition) gets a snapshot with every instrument of the
            // view before its DefinitionsEnd. The view is the one at the
            // DefinitionsEnd's defSeq `D`, so its instruments are exactly
            // those the first connection saw listed with defSeq <= D.
            let mut late = connect().await;
            let mut snapshot: Vec<Vec<u8>> = Vec::new();
            let d = loop {
                let f = next(&mut late).await;
                let end = (template(&f) == 24).then(|| def_seq(&f)).flatten();
                snapshot.push(f);
                if let Some(d) = end {
                    break d;
                }
            };
            // The first connection reads on until it has passed `D`.
            while first.iter().filter_map(|f| def_seq(f)).max().unwrap_or(0) < d {
                first.push(next(&mut c).await);
            }
            let listed: std::collections::BTreeSet<u32> = first
                .iter()
                .filter(|f| template(f) == 8)
                .map(|f| def(f))
                .filter(|(q, _)| *q <= d)
                .map(|(_, i)| i)
                .collect();
            let late_defs: Vec<u32> = snapshot
                .iter()
                .filter(|f| template(f) == 8)
                .map(|f| def(f).1)
                .collect();
            assert!(!listed.is_empty(), "the view lists instruments");
            assert_eq!(
                late_defs.len(),
                listed.len(),
                "one definition per listed instrument before DefinitionsEnd"
            );
            assert_eq!(
                late_defs
                    .iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<u32>>(),
                listed,
                "the late snapshot lists the view's instruments"
            );
            first.iter().map(|f| template(f)).collect::<Vec<u16>>()
        });
        tx.send(Control::Stop).unwrap();
        (seen, addr)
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
    let (seen, addr) = probe.join().unwrap();
    assert_eq!(seen.first(), Some(&2), "MdLogonAck first: {seen:?}");
    assert!(seen.contains(&8), "an InstrumentDefinition: {seen:?}");
    assert!(seen.contains(&24), "DefinitionsEnd: {seen:?}");
    assert!(served.early.is_none(), "the edge did not end on its own");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    assert!(
        std::net::TcpStream::connect(addr).is_err(),
        "the listener is gone"
    );
}

/// A FIX listener needs declared CompIDs, each for a declared account.
#[test]
fn a_fix_listener_needs_its_comp_ids() {
    let mut cfg = config("fix-refused", 1);
    cfg.gateway.listeners = vec![(Protocol::Fix, ANY_PORT.parse().unwrap())];
    assert!(matches!(
        check(&cfg),
        Err(ServeError::Config("comp_ids.empty"))
    ));
    cfg.gateway.comp_ids = vec![("CLIENT1".into(), AccountId(999))];
    assert!(matches!(
        check(&cfg),
        Err(ServeError::Config("comp_ids.account"))
    ));
    // As many CompIDs as the account's sessions: the FIX edge refuses
    // fewer, so `check` does, before the run starts (the 1.1.0
    // entrypoint gave max_sessions 2 and one CompID).
    cfg.scenario.external[0].max_sessions = 2;
    cfg.gateway.comp_ids = vec![("CLIENT1".into(), EXT)];
    assert!(matches!(
        check(&cfg),
        Err(ServeError::Config("comp_ids.sessions"))
    ));
    cfg.gateway.comp_ids.push(("CLIENT2".into(), EXT));
    assert!(check(&cfg).is_ok());
}

/// A listener that fails once the run has started (its port taken) ends
/// `serve` with that error at once, unsealed: the cleanup joins the
/// `diag/` writer only after every sender is gone, `serve`'s own
/// included (1.1.0 waited on it for ever when the FIX edge refused).
#[test]
fn a_listener_that_cannot_start_ends_serve_at_once() {
    let taken = std::net::TcpListener::bind(ANY_PORT).unwrap();
    let mut cfg = config("fix-taken", 1);
    cfg.gateway.listeners = vec![(Protocol::Fix, taken.local_addr().unwrap())];
    cfg.gateway.comp_ids = vec![("CLIENT1".into(), EXT)];
    assert!(check(&cfg).is_ok());
    let cfg_run = cfg.clone();
    let result = within_a_minute(move || {
        let (_tx, rx) = channel();
        serve(&cfg_run, &rx, |_| Vec::new())
    });
    assert!(
        matches!(result, Err(ServeError::Listener("fix", _))),
        "the FIX listener's error, not {result:?}"
    );
    assert!(!cfg.run_dir.exists(), "no run directory");
    drop(taken);
}

/// `serve_with` on a scripted wall (XM4-20's gate runs): the driver is
/// paced on it, so the run seals at its scheduled end with the scripted
/// wall moved over the simulated span (a sleep on it moves it to the
/// deadline), and `diag/` reads the scripted wall (its first anchor at the
/// script's start). Not timed on the real clock.
#[test]
fn serve_runs_on_a_scripted_wall() {
    use xynthex_driver::scheduler::ScriptedWall;
    let cfg = config("scripted-wall", 1);
    let (wall, script) = ScriptedWall::new(5_000);
    let (_tx, rx) = channel();
    let served = serve_with(&cfg, wall, &rx, |_| Vec::new(), |_| {}).unwrap();
    // The scheduled stop condition, not the operator's.
    assert!(
        matches!(
            served.end,
            RunEnd::Stopped {
                by_operator: false,
                ..
            }
        ),
        "{:?}",
        served.end
    );
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Completed);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    // The scripted wall moved over the simulated span (k = 1), and the
    // first anchor is at its start.
    let span = cfg.scenario.end().0 - cfg.scenario.start.0;
    assert!(script.get() >= 5_000 + span, "{} for {span}", script.get());
    let lines = std::fs::read_to_string(cfg.run_dir.join("diag/driver.jsonl")).unwrap();
    let anchor = lines
        .lines()
        .find(|l| l.contains("\"kind\":\"anchor\""))
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(anchor).unwrap();
    assert_eq!(v["w0"].as_u64(), Some(5_000), "{anchor}");
}

/// A thread edge's stop says whether its thread ended: an ended thread is
/// joined and the stop is `true`; a thread that never ends (it waits on a
/// channel nobody sends on) is left after the cleanup bound and the stop is
/// `false`, so `serve` keeps the `diag/` writer's join bounded. Neither
/// result depends on timing.
#[test]
fn a_thread_edge_stop_says_whether_its_thread_ended() {
    let (done_tx, done_rx) = channel::<()>();
    let ended = std::thread::spawn(move || {
        let _ = done_tx.send(());
        Ok(())
    });
    done_rx.recv().unwrap();
    let edge = xynthex_scenarios::serve::EdgeHandle::of_thread("ended", ended);
    assert!((edge.stop)(), "an ended thread is joined");
    let (hold_tx, hold_rx) = channel::<()>();
    let stuck = std::thread::spawn(move || {
        let _ = hold_rx.recv();
        Ok(())
    });
    let edge = xynthex_scenarios::serve::EdgeHandle::of_thread("stuck", stuck);
    assert!(!(edge.stop)(), "a thread that does not end is reported");
    drop(hold_tx);
}

/// A scripted wall that holds the run until the test releases it: until
/// then a sleep to more than [`HELD_SLACK`] ahead returns as soon as a push
/// is raised (so the test's controls and sessions are admitted) and
/// otherwise waits (a condition, polled; 300 s, failure only); a sleep
/// within it (an admitted item's instant, 1 ns after the push) moves the
/// wall at once, so an admitted item is dispatched. A push the driver takes
/// before it sleeps is admitted then, never missed. Once released, every
/// sleep moves the wall to its deadline at once. No result depends on wall
/// time.
/// How far a held run's wall may move without a push: past an admitted
/// item's instant, short of the scenario's next event.
const HELD_SLACK: xynthex_driver::scheduler::WallNanos = 1_000;

#[derive(Clone)]
struct HeldWall {
    wall: xynthex_driver::scheduler::ScriptedWall,
    released: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl HeldWall {
    fn new() -> Self {
        Self {
            wall: xynthex_driver::scheduler::ScriptedWall::new(0).0,
            released: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl xynthex_driver::scheduler::WallSource for HeldWall {
    fn now(&mut self) -> xynthex_driver::scheduler::WallNanos {
        self.wall.now()
    }
    fn sleep_until(
        &mut self,
        deadline: xynthex_driver::scheduler::WallNanos,
        signal: Option<&xynthex_driver::scheduler::PushSignal>,
    ) -> xynthex_driver::scheduler::Woke {
        use std::sync::atomic::Ordering;
        let near = deadline <= self.wall.now().saturating_add(HELD_SLACK);
        if let Some(signal) = signal
            && !near
        {
            for _ in 0..3_000_000 {
                if signal.is_raised() {
                    return xynthex_driver::scheduler::Woke::Push;
                }
                if self.released.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
            assert!(
                self.released.load(Ordering::SeqCst),
                "the test never released the run"
            );
        }
        self.wall.sleep_until(deadline, signal)
    }
}

/// One HTTP/1.1 POST with a JSON body and a bearer token; the status line.
fn post(addr: SocketAddr, path: &str, token: &str, body: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(
        s,
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    text.lines().next().unwrap_or_default().to_owned()
}

/// gateway.md 6.4, 11 (XM4-16): run control through the REST operator
/// endpoint. An account token is refused (403) and a bad `k` too (400);
/// the operator's speed change (202) is taped as `SpeedChange` and
/// re-anchors the pacing (a second `anchor` line in `diag/`); its stop
/// (202) seals the run as `Stopped`, and it replays. The run is held
/// ([`HeldWall`], never released) until the stop ends it: no wall timing.
#[test]
fn the_rest_operator_endpoint_controls_the_run() {
    use xynthex_scenarios::run_files::input_from_bytes;
    use xynthex_tape::reader::InputReader;
    let mut cfg = config("rest-control", 1);
    cfg.scenario = light(RFullConfig::seconds(7, 1), &cfg.scenario);
    // A failure-only bound on the open's answer (gateway.md 5.2).
    cfg.gateway.open_wait = std::time::Duration::from_secs(600);
    cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
    cfg.gateway.tokens = vec![(EXT, "pw".into())];
    cfg.gateway.operator = Some(("op-token".into(), 1));
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let (_tx, rx) = channel();
    let probe = std::thread::spawn(move || {
        let addr = ws_addr(&ready_rx.recv().unwrap());
        let account = post(addr, "/api/v1/run/stop", "pw", "");
        // ADR 0033: the run writes its state where the operator reads it.
        let state = get(addr, "/api/v1/admin/state", Some("op-token"));
        assert!(state.0.contains(" 200 "), "{state:?}");
        let state: serde_json::Value = serde_json::from_str(&state.1).unwrap();
        assert!(!state["actors"].as_array().unwrap().is_empty(), "{state}");
        let bad = post(addr, "/api/v1/run/speed", "op-token", r#"{"k":"0"}"#);
        let speed = post(addr, "/api/v1/run/speed", "op-token", r#"{"k":"2"}"#);
        let stop = post(addr, "/api/v1/run/stop", "op-token", "");
        (account, speed, bad, stop)
    });
    let served = serve_with(
        &cfg,
        HeldWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).unwrap();
        },
    )
    .unwrap();
    let (account, speed, bad, stop) = probe.join().unwrap();
    assert!(account.contains(" 403 "), "{account}");
    assert!(speed.contains(" 202 "), "{speed}");
    assert!(bad.contains(" 400 "), "{bad}");
    assert!(stop.contains(" 202 "), "{stop}");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    // Taped: the speed change is an input of the run.
    let file = std::fs::File::open(cfg.run_dir.join("inputs.xt")).unwrap();
    let mut reader = InputReader::new(std::io::BufReader::new(file));
    let mut changes = Vec::new();
    while let Some(r) = reader.next_input().unwrap() {
        if let Ok(xynthex_core::venue::VenueInput::SpeedChange(k)) = input_from_bytes(&r.body) {
            changes.push(k);
        }
    }
    assert_eq!(changes, [Decimal::from(2)]);
    // Re-anchored: the start's anchor and the change's.
    let driver = std::fs::read_to_string(cfg.run_dir.join("diag/driver.jsonl")).unwrap();
    assert!(
        driver
            .lines()
            .filter(|l| l.contains("\"kind\":\"anchor\""))
            .count()
            >= 2,
        "{driver}"
    );
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
}

/// One HTTP/1.1 PUT, as [`post`]; the status line and the body.
fn put(addr: SocketAddr, path: &str, token: &str, body: &str) -> (String, String) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    write!(
        s,
        "PUT {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
    (
        text.lines().next().unwrap_or_default().to_owned(),
        body.to_owned(),
    )
}

/// ADR 0033 section 3: a roster and a speed kept through the operator's
/// REST during a run are what the next run starts with, and a run of a
/// changed population replays from its manifest.
#[test]
fn a_roster_kept_in_a_run_starts_the_next_one() {
    use xynthex_scenarios::roster::{restore_roster, stored_speed};
    let runs = fresh("roster-runs");
    std::fs::create_dir_all(&runs).unwrap();
    let live = |name: &str| {
        let mut cfg = config(name, 1);
        cfg.scenario = RFullConfig {
            external: cfg.scenario.external.clone(),
            external_feeds: cfg.scenario.external_feeds.clone(),
            ..RFullConfig::hosted_market(7, 1)
        };
        cfg.gateway.open_wait = std::time::Duration::from_secs(600);
        cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
        cfg.gateway.tokens = vec![(EXT, "pw".into())];
        cfg.gateway.operator = Some(("op-token".into(), 1));
        cfg.continuity.accounts = Some(runs.join("accounts.json"));
        cfg
    };
    // Runs `cfg` until `work`, given the edge's address, is done.
    let during = |cfg: &ServeConfig, whole: bool, work: fn(SocketAddr) -> serde_json::Value| {
        let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
        let (_tx, rx) = channel();
        let wall = HeldWall::new();
        let released = std::sync::Arc::clone(&wall.released);
        let probe = std::thread::spawn(move || {
            let addr = ws_addr(&ready_rx.recv().unwrap());
            let seen = work(addr);
            if whole {
                released.store(true, std::sync::atomic::Ordering::SeqCst);
            } else {
                post(addr, "/api/v1/run/stop", "op-token", "");
            }
            seen
        });
        let served = serve_with(
            cfg,
            wall,
            &rx,
            |_| Vec::new(),
            |bound| ready_tx.send(bound.to_vec()).unwrap(),
        )
        .unwrap();
        (served, probe.join().unwrap())
    };
    let first = live("roster-first");
    // One no run can use (N236): the state says so until a good one is kept.
    std::fs::write(runs.join("roster.json"), "{").unwrap();
    let (_, kept) = during(&first, false, |addr| {
        let path = "/api/v1/admin/roster";
        let problem = || {
            let (_, body) = get(addr, "/api/v1/admin/state", Some("op-token"));
            let state: serde_json::Value = serde_json::from_str(&body).unwrap();
            state.get("rosterProblem").cloned()
        };
        let damaged = serde_json::json!({
            "reason": "the file of the saved actors is damaged", "file": true
        });
        assert_eq!(problem(), Some(damaged));
        assert!(get(addr, path, None).0.contains(" 401 "));
        assert!(get(addr, path, Some("pw")).0.contains(" 403 "));
        let (_, body) = get(addr, path, Some("op-token"));
        let mut doc: serde_json::Value = serde_json::from_str(&body).unwrap();
        let list = doc["actors"].as_array_mut().unwrap();
        list.retain(|a| a["id"] != "mm-perp-7");
        // A maker of several books (ADR 0034).
        list.push(serde_json::json!({
            "id": "mm-desk-1", "name": "mm-desk-1", "enabled": true, "actor": {
                "type": "desk",
                "books": ["spot", "perpetual", "future", "option"],
                "linear": {
                    "levels": 3, "step": 5, "size": "1", "limit": "50",
                    "halfSpread": "0.00035", "skew": "0.0005",
                    "requoteMove": "0.0001", "refillNs": 100_000_000
                },
                "options": {
                    "size": 10, "halfSpread": "0.015", "skew": "0.02",
                    "limit": 100, "requoteMove": "0.001",
                    "requoteNs": 1_000_000_000
                },
                "hedge": {
                    "book": "future", "band": "1", "limit": "50",
                    "gapNs": 1_000_000_000
                }
            }
        }));
        for a in list.iter_mut() {
            if a["id"] == "retail-1" {
                a["enabled"] = false.into();
            }
        }
        let body = |revision: &str| {
            serde_json::json!({ "revision": revision, "actors": doc["actors"] }).to_string()
        };
        assert!(put(addr, path, "pw", &body("0")).0.contains(" 403 "));
        assert!(put(addr, path, "op-token", &body("9")).0.contains(" 409 "));
        let none = r#"{"revision":"0","actors":[]}"#;
        assert!(put(addr, path, "op-token", none).0.contains(" 400 "));
        // Without the key it is not a return to the factory roster.
        let cut = r#"{"revision":"0"}"#;
        assert!(put(addr, path, "op-token", cut).0.contains(" 400 "));
        let speed = post(addr, "/api/v1/run/speed", "op-token", r#"{"k":"2"}"#);
        assert!(speed.contains(" 202 "), "{speed}");
        let (status, answer) = put(addr, path, "op-token", &body("0"));
        assert!(status.contains(" 200 "), "{status} {answer}");
        assert_eq!(problem(), None);
        serde_json::from_str(&answer).unwrap()
    });
    assert_eq!(kept["revision"], "1");
    assert_eq!(stored_speed(&runs), Ok(Some(Decimal::from(2))));

    let mut second = live("roster-second");
    let said = restore_roster(&mut second.scenario, &runs);
    assert_eq!(said.as_deref(), Some("roster of revision 1"));
    let (served, state) = during(&second, false, |addr| {
        let (_, body) = get(addr, "/api/v1/admin/state", Some("op-token"));
        serde_json::from_str(&body).unwrap()
    });
    let actors = state["actors"].as_array().unwrap();
    assert_eq!(actors.len(), 105, "one maker and one trader fewer, a desk");
    let has = |id: &str| actors.iter().any(|a| a["entry"] == id);
    assert!(has("retail-2") && !has("retail-1") && !has("mm-perp-7"));
    assert!(has("mm-desk-1"));
    assert_eq!(
        served.manifest.fundamental.version,
        xynthex_scenarios::run_files::RFULL_CONFIG_SCHEMA_MARKET_RESERVES
    );
    let results = served.manifest.results.as_ref().unwrap();
    let replayed = replay_rfull_dir(&second.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    let changes = xynthex_scenarios::live_actors::CHANGES_FILE;
    assert!(!second.run_dir.join(changes).exists());

    // Section 4: changed while it runs, it replays and is marked.
    let mut third = live("roster-third");
    third.scenario.measured = SimDuration(2_000_000_000);
    restore_roster(&mut third.scenario, &runs);
    let (served, doc) = during(&third, true, |addr| {
        let path = "/api/v1/admin/roster";
        let (_, body) = get(addr, path, Some("op-token"));
        let mut doc: serde_json::Value = serde_json::from_str(&body).unwrap();
        for a in doc["actors"].as_array_mut().unwrap() {
            if a["id"] == "mm-perp-2" {
                a["enabled"] = false.into();
            }
        }
        let close = r#"{"revision":"1","actor":"mm-perp-2"}"#;
        let status = post(addr, "/api/v1/admin/roster/close", "op-token", close);
        assert!(status.contains(" 400 "), "{status}");
        let status = post(addr, "/api/v1/admin/roster/close", "pw", close);
        assert!(status.contains(" 403 "), "{status}");
        let now = serde_json::json!({
            "revision": "1", "actors": doc["actors"], "now": ["mm-perp-2"],
        });
        let (status, answer) = put(addr, path, "op-token", &now.to_string());
        assert!(status.contains(" 200 "), "{status} {answer}");
        serde_json::from_str(&answer).unwrap()
    });
    assert_eq!(doc["revision"], "2");
    assert_eq!(doc["live"]["actors"][0]["id"], "mm-perp-2");
    let results = served.manifest.results.as_ref().unwrap();
    let replayed = replay_rfull_dir(&third.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    let mark = std::fs::read_to_string(third.run_dir.join(changes)).unwrap();
    let mark: serde_json::Value = serde_json::from_str(&mark).unwrap();
    assert_eq!(mark["changes"][0]["actor"], "mm-perp-2");
    assert_eq!(mark["runId"], served.manifest.run.run_id.as_str());
}

/// XM4-15 through `serve` (XM4-20's frontend test needs it): an account's
/// WS token that is also its secret proves the account, so its account
/// view is answered and its `openSession` opens an order session
/// (`sessionInfo`), taped as the run's `SessionOpen`. The run is held
/// ([`HeldWall`]) until the session is open.
#[test]
fn an_account_token_opens_an_order_session() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let mut cfg = config("ws-orders", 1);
    cfg.scenario = light(RFullConfig::seconds(7, 1), &cfg.scenario);
    // A failure-only bound on the open's answer (gateway.md 5.2).
    cfg.gateway.open_wait = std::time::Duration::from_secs(600);
    cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
    cfg.gateway.tokens = vec![(EXT, "pw".into())];
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let (_tx, rx) = channel();
    let wall = HeldWall::new();
    let release = std::sync::Arc::clone(&wall.released);
    let probe = std::thread::spawn(move || {
        let addr = ws_addr(&ready_rx.recv().unwrap());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
                .await
                .expect("connect");
            let until = async |ws: &mut tokio_tungstenite::WebSocketStream<_>, ty: &str| loop {
                match tokio::time::timeout(std::time::Duration::from_secs(300), ws.next()).await {
                    Ok(Some(Ok(Message::Text(t)))) => {
                        let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                        if v["type"] == ty || v["type"] == "error" {
                            return v;
                        }
                    }
                    Ok(Some(Ok(_))) => {}
                    other => panic!("no {ty}: {other:?}"),
                }
            };
            ws.send(Message::text(
                r#"{"type":"hello","protocol":1,"token":"pw"}"#,
            ))
            .await
            .unwrap();
            let welcome = until(&mut ws, "welcome").await;
            ws.send(Message::text(
                r#"{"type":"subscribe","id":1,"scope":"account"}"#,
            ))
            .await
            .unwrap();
            let snapshot = until(&mut ws, "accountSnapshot").await;
            ws.send(Message::text(
                r#"{"type":"openSession","id":2,"cod":"off"}"#,
            ))
            .await
            .unwrap();
            let info = until(&mut ws, "sessionInfo").await;
            release.store(true, std::sync::atomic::Ordering::SeqCst);
            (welcome, snapshot, info)
        })
    });
    let served = serve_with(
        &cfg,
        wall,
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).unwrap();
        },
    )
    .unwrap();
    let (welcome, snapshot, info) = probe.join().unwrap();
    assert_eq!(welcome["account"], EXT.0, "{welcome}");
    assert_eq!(snapshot["type"], "accountSnapshot", "{snapshot}");
    assert_eq!(info["type"], "sessionInfo", "{info}");
    let results = served.manifest.results.as_ref().unwrap();
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    let file = std::fs::File::open(cfg.run_dir.join("inputs.xt")).unwrap();
    let mut reader = xynthex_tape::reader::InputReader::new(std::io::BufReader::new(file));
    let mut opens = 0;
    while let Some(r) = reader.next_input().unwrap() {
        if let Ok(xynthex_core::venue::VenueInput::SessionOpen(_)) =
            xynthex_scenarios::run_files::input_from_bytes(&r.body)
        {
            opens += 1;
        }
    }
    assert_eq!(opens, 1, "the open is on the tape");
}

/// `serve` with no console: the console's sender is
/// gone before the run starts, so its channel is disconnected at once; the
/// control loop waits on the REST endpoint's channel instead (no spin), and
/// the operator's REST stop still ends the run, which seals as `Stopped`
/// and replays. (L2, a control refused once the run ended, is a unit test
/// of `ServeControl` in `serve.rs`.)
#[test]
fn serve_with_no_console_is_run_by_rest() {
    let mut cfg = config("no-console", 1);
    cfg.scenario = light(RFullConfig::seconds(7, 1), &cfg.scenario);
    cfg.gateway.listeners = vec![(Protocol::Ws, ANY_PORT.parse().unwrap())];
    cfg.gateway.tokens = vec![(EXT, "pw".into())];
    cfg.gateway.operator = Some(("op-token".into(), 1));
    let (ready_tx, ready_rx) = channel::<Vec<(Protocol, SocketAddr)>>();
    let (addr_tx, addr_rx) = channel::<SocketAddr>();
    let (console, rx) = channel();
    drop(console);
    let probe = std::thread::spawn(move || {
        let addr = ws_addr(&ready_rx.recv().unwrap());
        addr_tx.send(addr).unwrap();
        post(addr, "/api/v1/run/stop", "op-token", "")
    });
    let served = serve_with(
        &cfg,
        HeldWall::new(),
        &rx,
        |_| Vec::new(),
        |bound| {
            ready_tx.send(bound.to_vec()).unwrap();
        },
    )
    .unwrap();
    let stop = probe.join().unwrap();
    assert!(stop.contains(" 202 "), "{stop}");
    let results = served.manifest.results.as_ref().unwrap();
    assert_eq!(results.end, EndReason::Stopped);
    let replayed = replay_rfull_dir(&cfg.run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    let _ = addr_rx.recv().unwrap();
}
