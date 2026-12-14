//! XM4-08 (`docs/design/gateway.md` 10 and 11; CORE 10.1): the `diag/` side
//! file of a paced R-M2 run with ingress.
//!
//! - Nothing in `diag/` enters a hash: runs with a working, a failing and
//!   no `diag/` give the same hashes (a failed write never stops or changes
//!   the run).
//! - I6: the sealed tape replays under AFAP to the recorded output hash with
//!   `diag/` deleted, and replay never opens `diag/` (an unreadable one
//!   changes nothing).
//! - I15: two runs that differ only in transport timestamps and wall
//!   timings give the same input hash, and their `diag/` differ.
//! - No password or token of the gateway configuration reaches any file of
//!   the run directory; CompIDs may.
//!
//! The live runs carry operator items (speed changes and the stop) through
//! ingress; the session records of XM4-07a are spliced into the tape (see
//! `i6_and_i15_with_session_records_on_the_tape`).

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::OrderCommand;
use xynthex_core::sessions::{CloseReason, SessionClose, SessionOpen};
use xynthex_core::venue::VenueInput;
use xynthex_driver::diag::DriverDiag;
use xynthex_driver::scheduler::{
    ClockMode, Ingress, IngressClock, IngressLimits, NoSession, OperatorHandle, OrderKey, Paced,
    RunEnd, ScriptedWall, Slowed, Speed, Wait, WallNanos,
};
use xynthex_gateway::diag::{
    ClientText, DiagConfig, GatewayLine, GatewayWriter, LogonId, LogonResult, Protocol,
    write_config,
};
use xynthex_scenarios::rm2::{
    Recorded, Rm2Config, Rm2Run, START, replay_venue_external, run_with_ingress,
};
use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
use xynthex_tape::diag::{DIAG, DiagFile, GATEWAY};
use xynthex_types::{AccountId, Decimal, SessionId, SimDuration, SimTime};

fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

fn fresh(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The operator: speed changes at two waits and a stop at a third.
struct Operator<M> {
    inner: M,
    handle: OperatorHandle<NoSession>,
    calls: usize,
}

impl<M: ClockMode> ClockMode for Operator<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.calls += 1;
        match self.calls {
            50 => drop(self.handle.speed_change(Decimal::new(5, 1))),
            400 => drop(self.handle.speed_change(Decimal::from(5_000))),
            2_000 => drop(self.handle.stop()),
            _ => {}
        }
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Operator<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

/// One paced run with ingress. `diag`: where the driver writes, if
/// anywhere; `wall0` and `cost` set the scripted wall timings.
fn paced_run(cfg: &Rm2Config, diag: Option<DriverDiag>, wall0: u64, cost: u64) -> Rm2Run {
    let k = Speed::new(Decimal::from(100)).unwrap();
    let (wall, script) = ScriptedWall::new(wall0);
    match diag {
        Some(d) => {
            let mut ingress: Ingress<NoSession, DriverDiag> =
                Ingress::with_diag(IngressLimits::default(), START, d.clone());
            let paced = Paced::with_diag(wall, k, START, d).with_signal(ingress.signal());
            let mut mode = Operator {
                inner: Slowed {
                    inner: paced,
                    script,
                    cost,
                },
                handle: ingress.handles().operator(),
                calls: 0,
            };
            run_with_ingress(cfg, &mut mode, &mut ingress)
        }
        None => {
            let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), START);
            let paced = Paced::new(wall, k, START).with_signal(ingress.signal());
            let mut mode = Operator {
                inner: Slowed {
                    inner: paced,
                    script,
                    cost,
                },
                handle: ingress.handles().operator(),
                calls: 0,
            };
            run_with_ingress(cfg, &mut mode, &mut ingress)
        }
    }
}

/// Writes the run directory; `diag/`, written during the run in `staging`,
/// is moved into it (`serve` creates the run directory first, XM4-16).
fn sealed(
    dir: &Path,
    cfg: &Rm2Config,
    live: &Rm2Run,
    staging: Option<&Path>,
) -> ([u8; 32], [u8; 32]) {
    let results = write_run(dir, cfg, live, fingerprint_input())
        .unwrap()
        .results
        .unwrap();
    if let Some(staging) = staging {
        fs::rename(staging, dir.join(DIAG)).unwrap();
    }
    (results.input_hash, results.output_hash)
}

fn lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Fails every write after the first `ok`.
struct Failing {
    ok: usize,
}
impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.ok == 0 {
            return Err(std::io::Error::other("disk full"));
        }
        self.ok -= 1;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn diag_never_enters_a_hash_and_replay_never_reads_it() {
    let cfg = tiny();
    let root = fresh("diag-hashes");
    // A working diag/.
    let staging = root.join("staging");
    let working = DriverDiag::create(&staging, "exec-1");
    let live = paced_run(&cfg, Some(working.clone()), 0, 2_000_000);
    assert!(matches!(
        live.tape.sealed.unwrap().end,
        RunEnd::Stopped { .. }
    ));
    assert_eq!(working.lost(), Some(0));
    let run = root.join("run");
    let with = sealed(&run, &cfg, &live, Some(&staging));
    // A failing diag/: the run is the same, the lost lines are counted.
    let failing = DriverDiag::over(DiagFile::from_writer(Failing { ok: 5 }, "exec-2"));
    let live_f = paced_run(&cfg, Some(failing.clone()), 0, 2_000_000);
    assert!(failing.lost().unwrap() > 0);
    let failed = sealed(&root.join("run-failing"), &cfg, &live_f, None);
    // No diag/ at all.
    let live_n = paced_run(&cfg, None, 0, 2_000_000);
    let none = sealed(&root.join("run-none"), &cfg, &live_n, None);
    assert_eq!(with, failed);
    assert_eq!(with, none);
    assert_eq!(live.tape.encoded, live_f.tape.encoded);

    // The driver's file: the execution, anchors, admissions, dispatches
    // with their wall reading, and lag samples.
    let driver = lines(&run.join(DIAG).join("driver.jsonl"));
    assert_eq!(driver[0]["kind"], "execution");
    assert_eq!(driver[0]["execution_id"], "exec-1");
    for kind in ["anchor", "admission", "dispatch", "lag"] {
        assert!(driver.iter().any(|l| l["kind"] == kind), "no {kind} line");
    }
    assert!(
        driver
            .iter()
            .filter(|l| l["kind"] == "dispatch")
            .all(|l| l["wall"].is_u64())
    );

    // I6: with diag/ deleted, replay gives the recorded output hash.
    let fp = fingerprint_input();
    assert_eq!(replay_dir(&run, &cfg, &fp).unwrap().output_hash, with.1);
    let saved = root.join("saved-diag");
    fs::rename(run.join(DIAG), &saved).unwrap();
    assert_eq!(replay_dir(&run, &cfg, &fp).unwrap().output_hash, with.1);
    // Replay never opens diag/: an unreadable one, or a file in its place,
    // changes nothing.
    fs::create_dir(run.join(DIAG)).unwrap();
    fs::write(run.join(DIAG).join("driver.jsonl"), b"not json\n").unwrap();
    set_mode(&run.join(DIAG), 0o000);
    let replayed = replay_dir(&run, &cfg, &fp);
    set_mode(&run.join(DIAG), 0o755);
    assert_eq!(replayed.unwrap().output_hash, with.1);
    fs::remove_dir_all(run.join(DIAG)).unwrap();
    fs::write(run.join(DIAG), b"a file where diag/ was").unwrap();
    assert_eq!(replay_dir(&run, &cfg, &fp).unwrap().output_hash, with.1);
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// The gateway lines of one run, as the edges would send them: the
/// transport times differ between runs, the admissions do not.
fn gateway(diag_dir: &Path, execution: &str, received0: u64) {
    let mut g = GatewayWriter::new(DiagFile::create(diag_dir, GATEWAY, execution));
    g.line(&GatewayLine::Connection {
        connection: 1,
        protocol: Protocol::Fix,
        remote: ClientText::from("127.0.0.1:50000"),
        opened: received0,
        closed: None,
        authenticated: true,
    });
    g.line(&GatewayLine::Logon {
        wall: received0 + 1,
        connection: 1,
        account: Some(1),
        id: LogonId::CompIds {
            sender: ClientText::from("CLIENT1"),
            target: ClientText::from("XYNTHEX"),
        },
        result: LogonResult::Accepted,
    });
    for trace in 1..=3 {
        g.line(&GatewayLine::Transport {
            trace,
            msg_seq_num: Some(trace + 1),
            sending_time: Some(ClientText::from(
                format!("20261112-10:00:0{trace}.000").as_str(),
            )),
            received: received0 + trace * 1_000,
            sbe_times: None,
        });
    }
    let file = g.finish(received0 + 10_000);
    assert_eq!(file.lost(), 0);
}

#[test]
fn i15_transport_and_wall_timings_change_diag_not_the_tape() {
    let cfg = tiny();
    let root = fresh("diag-i15");
    let mut hashes = Vec::new();
    let mut texts = Vec::new();
    for (i, (wall0, cost, received0)) in [(0, 2_000_000, 10), (987_654_321, 3_000_000, 55_555)]
        .into_iter()
        .enumerate()
    {
        let staging = root.join(format!("staging-{i}"));
        let execution = format!("exec-{i}");
        let driver = DriverDiag::create(&staging, &execution);
        let live = paced_run(&cfg, Some(driver), wall0, cost);
        gateway(&staging, &execution, received0);
        let run = root.join(format!("run-{i}"));
        hashes.push(sealed(&run, &cfg, &live, Some(&staging)));
        texts.push((
            fs::read_to_string(run.join(DIAG).join("driver.jsonl")).unwrap(),
            fs::read_to_string(run.join(DIAG).join(GATEWAY)).unwrap(),
        ));
    }
    assert_eq!(hashes[0].0, hashes[1].0, "the input hashes differ");
    assert_eq!(hashes[0].1, hashes[1].1);
    assert_ne!(texts[0].0, texts[1].0);
    assert_ne!(texts[0].1, texts[1].1);
}

#[test]
fn no_password_or_token_reaches_the_run_directory() {
    // A harness, not yet a test that can fail (review F4): no API here
    // takes a password or a token, so these never reach any code, and the
    // search below can only pass. It becomes a real test when the FIX edge
    // (XM4-10) and `serve` (XM4-16) rerun it with real logons: a wrong
    // password, a token in the wrong field, a refused Logon whose error
    // text is logged.
    struct Account {
        comp_id: &'static str,
        password: &'static str,
        token: &'static str,
    }
    let accounts = [
        Account {
            comp_id: "CLIENT1",
            password: "hunter2-secret",
            token: "tok-6f1c9e2a",
        },
        Account {
            comp_id: "CLIENT2",
            password: "correct-horse",
            token: "tok-0b77d3f4",
        },
    ];
    let cfg = tiny();
    let root = fresh("diag-secrets");
    let staging = root.join("staging");
    let live = paced_run(
        &cfg,
        Some(DriverDiag::create(&staging, "exec")),
        0,
        2_000_000,
    );
    let config = DiagConfig {
        ingress_capacity: 4096,
        ingress_reserve: 64,
        in_flight: 256,
        hub_capacity: 1024,
        outbound_capacity: 256,
        listeners: vec![(Protocol::Fix, "127.0.0.1:9878".into())],
        stop_grace_ms: 5_000,
        report_retention: 10_000,
        max_connections: 64,
        operator_feed: None,
    };
    assert!(write_config(&staging, &config, "exec"));
    let mut g = GatewayWriter::new(DiagFile::create(&staging, GATEWAY, "exec"));
    for (n, a) in accounts.iter().enumerate() {
        g.line(&GatewayLine::Logon {
            wall: 1,
            connection: n as u64,
            account: Some(u32::try_from(n).unwrap()),
            id: LogonId::CompIds {
                sender: ClientText::from(a.comp_id),
                target: ClientText::from("XYNTHEX"),
            },
            result: LogonResult::Accepted,
        });
        g.line(&GatewayLine::Logon {
            wall: 2,
            connection: 10 + n as u64,
            account: Some(u32::try_from(n).unwrap()),
            id: LogonId::Token,
            result: LogonResult::Accepted,
        });
    }
    let _ = g.finish(3);
    let run = root.join("run");
    let _ = sealed(&run, &cfg, &live, Some(&staging));
    let mut all = Vec::new();
    for entry in walk(&run) {
        all.extend(fs::read(entry).unwrap());
    }
    let text = String::from_utf8_lossy(&all);
    for a in &accounts {
        assert!(
            !text.contains(a.password),
            "a password reached the run directory"
        );
        assert!(!text.contains(a.token), "a token reached the run directory");
    }
    assert!(text.contains("CLIENT1"), "CompIDs are allowed and logged");
    let config = lines(&run.join(DIAG).join("config.json"));
    assert_eq!(config[0]["ingress_capacity"], 4096);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Session records on the tape (XM4-07a), with `diag/` written during the
/// run. Live session items through ingress need a session arrival type in
/// R-M2 and external accounts declared in the manifest (XM4-07b); until
/// then the opens and closes are spliced into the taped inputs of two paced
/// runs with different wall and transport timings, as `tests/sessions.rs`
/// does.
///
/// I6: each tape replays under AFAP to the same outputs with its `diag/`
/// present or deleted. I15: the two tapes are equal and so are their
/// outputs, while their `diag/` differ.
#[test]
fn i6_and_i15_with_session_records_on_the_tape() {
    let cfg = tiny();
    let root = fresh("diag-sessions");
    let mut results = Vec::new();
    for (i, (wall0, cost, received0)) in [(0, 2_000_000, 10), (123_456_789, 3_000_000, 999)]
        .into_iter()
        .enumerate()
    {
        let diag_dir = root.join(format!("diag-{i}"));
        let execution = format!("exec-{i}");
        let live = paced_run(
            &cfg,
            Some(DriverDiag::create(&diag_dir, &execution)),
            wall0,
            cost,
        );
        gateway(&diag_dir, &execution, received0);
        let account = live
            .tape
            .recorded
            .iter()
            .find_map(|r| match &r.input {
                VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) => Some(o.account),
                _ => None,
            })
            .expect("an agent order");
        let tape = splice(
            &live.tape.recorded,
            &[(0, open(account)), (0, open(account)), (3, close(1))],
        );
        let ext = [(account, 2)];
        let (lines, with_diag, _) = replay_venue_external(&cfg, &tape, &ext).unwrap();
        assert!(lines.iter().any(|l| l.contains("SessionOpened")));
        assert!(lines.iter().any(|l| l.contains("SessionClosed")));
        fs::remove_dir_all(&diag_dir).unwrap();
        let (_, without, _) = replay_venue_external(&cfg, &tape, &ext).unwrap();
        assert_eq!(with_diag, without, "I6: diag/ changed a replay");
        results.push((tape, without, received0));
    }
    // I15: the taped inputs and the outputs are the same; diag/ was not.
    let inputs = |t: &[Recorded]| {
        t.iter()
            .map(|r| (r.key, r.input.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(inputs(&results[0].0), inputs(&results[1].0));
    assert_eq!(results[0].1, results[1].1);
}

/// `inserts` placed after the first agent order whose successor is far
/// enough, each at `t + n` ns with its class; seqs and `ins` renumbered
/// (the splice of `tests/sessions.rs`).
fn splice(recorded: &[Recorded], inserts: &[(u8, VenueInput)]) -> Vec<Recorded> {
    let gap = inserts.len() as u64 + 1;
    let i = recorded
        .windows(2)
        .position(|w| {
            w[0].key.t.0 + gap < w[1].key.t.0 && matches!(w[0].input, VenueInput::Order(_))
        })
        .expect("a gap");
    let t0 = recorded[i].key.t.0;
    let mut out: Vec<Recorded> = recorded[..=i].to_vec();
    for (n, (class, input)) in inserts.iter().enumerate() {
        out.push(Recorded {
            seq: 0,
            key: OrderKey {
                t: SimTime(t0 + n as u64 + 1),
                class: *class,
                sub: 0,
                ins: 0,
            },
            input: input.clone(),
        });
    }
    out.extend(recorded[i + 1..].iter().cloned());
    for (n, r) in out.iter_mut().enumerate() {
        r.seq = n as u64 + 1;
        r.key.ins = r.seq;
    }
    out
}

fn open(account: AccountId) -> VenueInput {
    VenueInput::SessionOpen(SessionOpen {
        account,
        cancel_on_disconnect: true,
    })
}

fn close(session: u32) -> VenueInput {
    VenueInput::SessionClose(SessionClose {
        session: SessionId(session),
        reason: CloseReason::Disconnect,
    })
}

/// Review F2: the diag vocabulary is outside the core fingerprint. The
/// fingerprint's source trees name no crate that holds a diag line type
/// (the driver and the gateway hold them), and the tape crate, which it covers, holds the
/// generic writer only.
#[test]
fn the_diag_vocabulary_is_outside_the_core_fingerprint() {
    let trees: Vec<String> = fingerprint_input()
        .source_trees
        .as_slice()
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    assert!(
        trees.iter().any(|n| n.contains("xynthex-tape")),
        "{trees:?}"
    );
    assert!(
        !trees.iter().any(|n| n.contains("xynthex-driver")),
        "{trees:?}"
    );
    // The gateway's vocabulary moved to `xynthex-gateway` (XM4-09e), which
    // the fingerprint does not cover either.
    assert!(
        !trees.iter().any(|n| n.contains("xynthex-gateway")),
        "{trees:?}"
    );
}
