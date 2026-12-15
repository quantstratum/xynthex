//! XM4-07b-2 follow-up: I6 and I15 (`docs/design/gateway.md` 10, 11) with
//! session items through live ingress, not spliced into a tape.
//!
//! - I6: a paced R-M2 run in which a session opens, trades and closes
//!   through the queue, with `diag/` written by the driver and the gateway;
//!   its sealed tape replays from the run directory to the recorded output
//!   hash with `diag/` present and with `diag/` deleted.
//! - I15: two such runs with the same scripted wall but different transport
//!   timestamps and receive times in `diag/gateway.jsonl` (and different
//!   execution ids) give the same input and output hashes, and their
//!   `diag/` differ. The wall script stays fixed: a session item's
//!   admission time follows the wall (gateway.md 4.2), so a different wall
//!   is a different, equally valid, tape.
//!
//! I15 here is a harness, not yet a test that can fail:
//! no transport time passes through live code, since the gateway
//! lines are written beside two identical runs. The FIX acceptor (XM4-10)
//! and `serve` (XM4-16) rerun it on the real edge, as for the secrets
//! test in `tests/diag.rs`. What it checks today: the two runs' tapes and
//! their `driver.jsonl` (apart from the execution line) are equal.

use std::fs;
use std::path::{Path, PathBuf};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side};
use xynthex_core::sessions::{CloseReason, ExternalAccount};
use xynthex_core::venue::VenueInput;
use xynthex_driver::diag::DriverDiag;
use xynthex_driver::scheduler::{
    ClockMode, Ingress, IngressClock, IngressLimits, Paced, ScriptedWall, Slowed, Speed, Wait,
    WallNanos,
};
use xynthex_gateway::diag::{
    ClientText, GatewayLine, GatewayWriter, LogonId, LogonResult, Protocol,
};
use xynthex_scenarios::live::{DeclaredHandles, IngressSession};
use xynthex_scenarios::rm2::{Rm2Config, Rm2Run, START};
use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
use xynthex_tape::diag::{DIAG, DiagFile, GATEWAY};
use xynthex_types::{
    AccountId, BaseQ, CashQ, ClOrdId, Decimal, FeedId, InstrumentId, Lots, SessionId, SimDuration,
    SimTime,
};

const EXT: AccountId = AccountId(100);

fn cfg() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg.external = vec![ExternalAccount {
        account: EXT,
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 1_000,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    cfg
}

fn fresh(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The edge: opens a session, buys twice at market, closes.
struct Edge<M> {
    inner: M,
    handles: DeclaredHandles,
    instrument: InstrumentId,
    qty: Lots,
    calls: usize,
}

impl<M> Edge<M> {
    fn push(&mut self) {
        self.calls += 1;
        let buy = |cl| {
            IngressSession::Command(OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Session(SessionId(1)),
                account: EXT,
                cl_ord_id: ClOrdId(cl),
                instrument: self.instrument,
                side: Side::Buy,
                qty: self.qty,
                kind: OrderKind::Market,
            }))
        };
        let session = || self.handles.session(SessionId(1), EXT).unwrap();
        match self.calls {
            200 => {
                self.handles
                    .pending(EXT)
                    .unwrap()
                    .open(IngressSession::Open {
                        cancel_on_disconnect: true,
                    })
                    .map_err(|(e, _)| e)
                    .unwrap();
            }
            400 => drop(session().command(buy(1)).unwrap()),
            600 => drop(session().command(buy(2)).unwrap()),
            800 => drop(
                session()
                    .close(IngressSession::Close(CloseReason::Logout))
                    .unwrap(),
            ),
            _ => {}
        }
    }
}

impl<M: ClockMode> ClockMode for Edge<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.push();
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Edge<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

/// A live run with the driver's `diag/` in `staging`, on a fixed wall
/// script.
fn live(cfg: &Rm2Config, staging: &Path, execution: &str) -> Rm2Run {
    let (instrument, qty) = xynthex_scenarios::rm2::run(cfg)
        .tape
        .recorded
        .iter()
        .find_map(|r| match &r.input {
            VenueInput::Order(xynthex_core::exchange::CoreInput::Order(OrderCommand::New(o))) => {
                Some((o.instrument, o.qty))
            }
            _ => None,
        })
        .unwrap();
    let d = DriverDiag::create(staging, execution);
    let mut ingress: Ingress<IngressSession, DriverDiag> =
        Ingress::with_diag(IngressLimits::default(), START, d.clone());
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::with_diag(wall, Speed::new(Decimal::from(100)).unwrap(), START, d)
        .with_signal(ingress.signal());
    let mut mode = Edge {
        inner: Slowed {
            inner: paced,
            script,
            cost: 2_000_000,
        },
        handles: DeclaredHandles::new(ingress.handles(), &cfg.external),
        instrument,
        qty,
        calls: 0,
    };
    xynthex_scenarios::rm2::try_run_with_ingress(cfg, &mut mode, &mut ingress).unwrap()
}

/// The gateway's lines of one run: the transport times are `received0`
/// based and differ between runs; the client's `SendingTime` differs too.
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
        account: Some(EXT.0),
        id: LogonId::CompIds {
            sender: ClientText::from("CLIENT1"),
            target: ClientText::from("XYNTHEX"),
        },
        result: LogonResult::Accepted,
    });
    for trace in 1..=4 {
        g.line(&GatewayLine::Transport {
            trace,
            msg_seq_num: Some(trace + 1),
            sending_time: Some(ClientText::from(
                format!("20261112-10:00:{:02}.{received0:03}", trace).as_str(),
            )),
            received: received0 + trace * 1_000,
            sbe_times: None,
        });
    }
    assert_eq!(g.finish(received0 + 10_000).lost(), 0);
}

/// Writes the run directory and moves `diag/` into it; returns the input
/// and output hashes.
fn sealed(dir: &Path, cfg: &Rm2Config, live: &Rm2Run, staging: &Path) -> ([u8; 32], [u8; 32]) {
    let manifest = write_run(dir, cfg, live, fingerprint_input()).unwrap();
    assert!(manifest.run.external_participants);
    fs::rename(staging, dir.join(DIAG)).unwrap();
    let r = manifest.results.unwrap();
    (r.input_hash, r.output_hash)
}

fn traded(live: &Rm2Run) -> bool {
    live.tape
        .outputs
        .iter()
        .any(|l| l.contains("Fill(") && l.contains("account: AccountId(100)"))
}

#[test]
fn i6_a_live_session_run_replays_with_diag_deleted() {
    let cfg = cfg();
    let root = fresh("live-diag-i6");
    let staging = root.join("staging");
    let run = live(&cfg, &staging, "exec-i6");
    assert!(traded(&run));
    let dir = root.join("run");
    let (_, output) = sealed(&dir, &cfg, &run, &staging);
    let driver = fs::read_to_string(dir.join(DIAG).join("driver.jsonl")).unwrap();
    assert!(driver.contains("\"kind\":\"admission\""), "{driver}");
    // The close is taped and its `SessionClosed` is an output.
    assert!(
        run.tape
            .recorded
            .iter()
            .any(|r| format!("{:?}", r.input).contains("SessionClose {")),
        "no taped close"
    );
    assert!(
        run.tape.outputs.iter().any(|l| l.contains("SessionClosed")),
        "no SessionClosed"
    );
    assert_eq!(
        replay_dir(&dir, &cfg, &fingerprint_input())
            .unwrap()
            .output_hash,
        output
    );
    fs::remove_dir_all(dir.join(DIAG)).unwrap();
    assert_eq!(
        replay_dir(&dir, &cfg, &fingerprint_input())
            .unwrap()
            .output_hash,
        output
    );
}

#[test]
fn i15_live_session_transport_times_change_diag_not_the_tape() {
    let cfg = cfg();
    let root = fresh("live-diag-i15");
    let mut hashes = Vec::new();
    let mut gateways = Vec::new();
    let mut drivers = Vec::new();
    for (i, received0) in [10u64, 55_555].into_iter().enumerate() {
        let staging = root.join(format!("staging-{i}"));
        let execution = format!("exec-{i}");
        let run = live(&cfg, &staging, &execution);
        assert!(traded(&run));
        gateway(&staging, &execution, received0);
        let dir = root.join(format!("run-{i}"));
        hashes.push(sealed(&dir, &cfg, &run, &staging));
        gateways.push(fs::read_to_string(dir.join(DIAG).join(GATEWAY)).unwrap());
        let driver = fs::read_to_string(dir.join(DIAG).join("driver.jsonl")).unwrap();
        let (execution_lines, rest): (Vec<String>, Vec<String>) = driver
            .lines()
            .map(str::to_owned)
            .partition(|l| l.contains("\"kind\":\"execution\""));
        assert_eq!(execution_lines.len(), 1, "{driver}");
        assert!(!rest.is_empty());
        drivers.push(rest);
    }
    assert_eq!(drivers[0], drivers[1], "driver.jsonl differs");
    assert_eq!(hashes[0].0, hashes[1].0, "the input hashes differ");
    assert_eq!(hashes[0].1, hashes[1].1, "the output hashes differ");
    assert_ne!(gateways[0], gateways[1], "the two diag/ are equal");
}
