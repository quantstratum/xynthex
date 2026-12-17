//! XM4-20, X-M4 gate item 9 (`docs/plan/x-m4.md` section 6; D3 (b)): an
//! external SBE client trades on the R-M4 gate variant over FIXP. The run
//! is `serve_with` on the lockstep scripted wall of item 3, with the SBE
//! order entry edge (`xynthex_sbe::fixp::FixpEdge`) started through
//! `start_edges` until `serve` starts it itself. No check depends on wall
//! time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use xynthex_driver::scheduler::{ScriptedWall, Speed};
use xynthex_gateway::diag::Protocol;
use xynthex_sbe_client::{COD_OFF, Client, ClientConfig, Instruments, gate_script, gate_steps};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rm4::{EXTERNAL, GATE};
use xynthex_scenarios::serve::{GatewayConfig, ServeConfig, serve_with};
use xynthex_types::{Decimal, InstrumentKind};

use crate::rm4_gate::{Lockstep, LockstepWall, run_dir, served_in};

const SECRET: &[u8] = b"sbe-gate-secret";
/// Six rounds: 18 market orders, the resting order, its cancel and the
/// oversize order, at least `GATE.n_ext` session-owned inputs.
const ROUNDS: usize = 6;

/// The SBE scripted run's stored hashes (gate item 9, as item 3's). A core
/// change that moves them updates them in the same MR.
const GOLDEN_SBE_INPUT: &str = "deca2254ed2f5e2af8d5bb9e16b15d2b66e31c9bbc13890648ff8a0c08471e4c";
const GOLDEN_SBE_OUTPUT: &str = "063504b58a4cdaf97f97ad17f4b57fc1b904b843489c1fb91acbe83224897eea";

#[async_trait::async_trait]
impl xynthex_sbe_client::Pace for Lockstep {
    async fn before(&self, step: usize) {
        // A condition, polled: never a wall-clock hold.
        while self.released.load(Ordering::SeqCst) <= step {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }
}

/// The step after `base` steps, offset by `by`, as a pace.
struct Offset<'a>(&'a Lockstep, usize);

#[async_trait::async_trait]
impl xynthex_sbe_client::Pace for Offset<'_> {
    async fn before(&self, step: usize) {
        xynthex_sbe_client::Pace::before(self.0, step + self.1).await;
    }
}

/// The instruments the client should find, from the run's own tape: the
/// venue after the run's start instant (when the client read the
/// definitions, the driver parked there): the active perpetual, the
/// active option leaf that expires last, the perpetual's largest order,
/// and a resting price of 1 USDC in ticks. The client reads its own from
/// the SBE definitions feed; this checks them.
fn listed_at_start(dir: &std::path::Path, cfg: &RFullConfig) -> Instruments {
    use xynthex_core::router::InstrumentStatus;
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(dir).unwrap();
    let mut specs = Vec::new();
    let _ = xynthex_scenarios::rfull::replay_visiting_inputs(
        cfg,
        &recorded,
        |_, _, _| {},
        |_, t, venue| {
            if t != cfg.start {
                return;
            }
            let router = venue.exchange().exchange().router();
            specs = (0..router.len())
                .filter_map(|i| router.slot(xynthex_types::InstrumentId(u32::try_from(i).ok()?)))
                .filter(|s| s.status == InstrumentStatus::Active)
                .map(|s| s.spec.spec().clone())
                .collect();
        },
    )
    .unwrap();
    let perp = specs
        .iter()
        .find(|s| s.kind == InstrumentKind::Perpetual)
        .expect("a perpetual");
    let option = specs
        .iter()
        .filter(|s| matches!(s.kind, InstrumentKind::Option { .. }))
        .max_by_key(|s| (s.dated.as_ref().map(|d| d.expiry), std::cmp::Reverse(s.id)))
        .expect("an option");
    let one: u64 = (Decimal::ONE / perp.tick).try_into().expect("ticks");
    Instruments {
        perp: perp.id.0,
        option: option.id.0,
        perp_max_qty: perp.max_qty.0,
        resting_ticks: one,
    }
}

/// What the SBE run gives.
struct SbeRun {
    ids: Instruments,
    dir: std::path::PathBuf,
    served: xynthex_scenarios::serve::Served,
    received: Vec<xynthex_sbe_client::Msg>,
    reopened: bool,
}

/// One scripted SBE run of the gate variant through `serve_with`: the gate
/// script, then a new Negotiate and Establish on the same account after
/// the Terminate (gate item 9), each push a lockstepped step.
fn sbe_run(tag: &str) -> SbeRun {
    use std::sync::mpsc::channel;
    let scenario = RFullConfig::rm4_reduced(7, GATE.reduced_minutes);
    let dir = run_dir(&format!("sbe-{tag}"));
    let w0 = 5_000;
    let ns = 1_000_000_000_u64;
    let lock = Arc::new(Lockstep {
        released: AtomicUsize::new(0),
    });
    // The script's steps, then the second session's Establish and its
    // Terminate.
    let total = gate_steps(ROUNDS) + 2;
    let steps: Vec<u64> = (0..total)
        .map(|i| w0 + (30 + 10 * i as u64) * ns / GATE.k_scripted)
        .collect();
    let (wall, script) = ScriptedWall::new(w0);
    let wall = LockstepWall {
        wall,
        script,
        lock: Arc::clone(&lock),
        steps: Arc::new(steps),
        opened: Arc::new(AtomicBool::new(false)),
        parked: Arc::new(AtomicBool::new(false)),
    };
    let parked = Arc::clone(&wall.parked);
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        previous_run: None,
        scenario,
        run_dir: dir.clone(),
        speed: Speed::new(Decimal::from(GATE.k_scripted)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXTERNAL, SECRET.to_vec())],
            // serve's own SBE order entry edge (start_sbe, XM4-13b).
            // serve's own SBE market data (13.5): the client reads its
            // instruments there, logging on with the account's token.
            listeners: vec![
                (Protocol::Sbe, "127.0.0.1:0".parse().unwrap()),
                (Protocol::SbeMd, "127.0.0.1:0".parse().unwrap()),
            ],
            tokens: vec![(EXTERNAL, String::from_utf8(SECRET.to_vec()).unwrap())],
            // The Establish waits for the core's open behind the paced
            // driver: start_sbe takes the edge's handshake timeout from
            // open_wait, here a failure-only bound well above a loaded
            // runner's lag, not R6's 10 s (gateway.md 5.2).
            open_wait: std::time::Duration::from_secs(300),
            ..GatewayConfig::default()
        },
    };
    let (_controls, rx) = channel();
    let (addr_tx, addr_rx) = channel();
    let (reg_tx, reg_rx) = channel::<Arc<xynthex_gateway::Registry>>();
    let server = std::thread::spawn(move || {
        serve_with(
            &cfg,
            wall,
            &rx,
            |ctx| {
                let _ = reg_tx.send(Arc::clone(&ctx.registry));
                Vec::new()
            },
            move |bound| {
                let _ = addr_tx.send(sbe_addrs(bound));
            },
        )
    });
    let (addr, md_addr) = addr_rx
        .recv_timeout(std::time::Duration::from_secs(300))
        .expect("serve's SBE edges are bound");
    let registry = reg_rx.recv().expect("the registry");
    // The client negotiates once the driver is parked at the wall's start
    // (a condition, polled; 300 s, failure only).
    for _ in 0..3_000_000 {
        if parked.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    assert!(parked.load(Ordering::SeqCst), "the driver parked");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let config = |session: u8| ClientConfig {
        account: EXTERNAL.0,
        cod: COD_OFF,
        secret: SECRET.to_vec(),
        session: [session; 16],
    };
    let (received, reopened, ids) = rt.block_on(async {
        // The instruments, as an external client learns them: the SBE
        // definitions feed (13.5), not the test.
        let ids = xynthex_sbe_client::instruments_from_market_data(md_addr, SECRET)
            .await
            .expect("the definitions");
        let client = Client::connect(&config(1), addr)
            .await
            .expect("established");
        let received = gate_script(client, ids, ROUNDS, &*lock)
            .await
            .expect("the script");
        // Gate item 9: a new Establish on the same account after the
        // Terminate is accepted by the core; then its own Terminate.
        // A fresh Negotiate (new UUID, new transport), released as its
        // own step once the hub has seen the first session's
        // `SessionClosed` (the registry frees the slot there); no retry.
        let after = gate_steps(ROUNDS);
        xynthex_sbe_client::Pace::before(&*lock, after).await;
        for _ in 0..300_000 {
            if registry.sessions_of(EXTERNAL) == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert_eq!(
            registry.sessions_of(EXTERNAL),
            0,
            "the first session closed"
        );
        let again = Client::connect(&config(2), addr).await;
        let reopened = again.is_ok();
        if let Ok(again) = again {
            xynthex_sbe_client::Pace::before(&Offset(&lock, after), 1).await;
            let _ = again.terminate().await;
        }
        (received, reopened, ids)
    });
    let served = served_in(server.join().unwrap(), &dir);
    SbeRun {
        ids,
        dir,
        served,
        received,
        reopened,
    }
}

/// Gate item 9: the external SBE client trades on the gate variant. It
/// gets fills against the in-process agents and a taped admission
/// rejection; the fills it received equal its account's fills on the tape
/// (by `ExecID`); a Terminate then a new Establish on the same account is
/// accepted by the core (two opens, two closes on the tape); the run
/// replays to its recorded output hash. A second run gives the same hashes.
#[test]
#[ignore = "release gate: make gate"]
fn rm4_sbe_client_trades_and_replays() {
    use xynthex_core::venue::VenueInput;
    use xynthex_scenarios::run_files::{
        fingerprint_input, read_unverified_inputs, replay_rfull_dir,
    };
    let a = sbe_run("a");
    let b = sbe_run("b");
    let (ra, rb) = (
        a.served.manifest.results.as_ref().expect("sealed"),
        b.served.manifest.results.as_ref().expect("sealed"),
    );
    assert_eq!(
        (ra.input_hash, ra.output_hash),
        (rb.input_hash, rb.output_hash),
        "deterministic"
    );
    assert!(
        a.reopened,
        "a new Establish after the Terminate is accepted"
    );
    let replayed = replay_rfull_dir(&a.dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, ra.output_hash, "the replay");
    // The definitions feed named the instruments listed at the start.
    let listed = listed_at_start(&a.dir, &replayed.config);
    assert_eq!(
        (
            a.ids.perp,
            a.ids.option,
            a.ids.perp_max_qty,
            a.ids.resting_ticks
        ),
        (
            listed.perp,
            listed.option,
            listed.perp_max_qty,
            listed.resting_ticks
        ),
        "the definitions feed agrees with the listing at the start"
    );
    // COD as requested: off.
    assert_eq!(
        a.received
            .first()
            .and_then(xynthex_sbe_client::Msg::session_info)
            .map(|(_, c)| c),
        Some(COD_OFF)
    );
    let tape = SbeTape::of(&a.dir, &replayed.config);
    // H1: two sessions, a fresh one after the first's close.
    assert_eq!(tape.opened.len(), 2, "two SessionOpened: {:?}", tape.opened);
    assert_ne!(tape.opened[0], tape.opened[1], "a new SessionId");
    assert_eq!(tape.open_rejected, 0, "no SessionOpenRejected");
    assert_eq!(
        tape.closed,
        [
            (tape.opened[0], xynthex_core::sessions::CloseReason::Logout),
            (tape.opened[1], xynthex_core::sessions::CloseReason::Logout)
        ],
        "one close per accepted open, each a Logout"
    );
    // M1: the client's fills equal its sessions' fills on the tape, by
    // ExecID per SessionId.
    let fills: std::collections::BTreeSet<(u32, String)> = xynthex_sbe_client::fills(&a.received)
        .into_iter()
        .map(|(session, exec, _)| (session, exec))
        .collect();
    assert!(!fills.is_empty(), "a fill against the in-process agents");
    assert_eq!(
        fills, tape.fills,
        "the client's fills are its session's fills on the tape"
    );
    // M3: the oversize order is the core's taped `Rejected`
    // (QuantityOutOfRange), not an edge refusal.
    assert!(
        tape.rejected
            .contains(&xynthex_core::outputs::RejectReason::QuantityOutOfRange),
        "a taped QuantityOutOfRange: {:?}",
        tape.rejected
    );
    assert!(xynthex_sbe_client::admission_rejected(&a.received));
    // M2: item 3's non-vacuity on this tape.
    let recorded = read_unverified_inputs(&a.dir).unwrap();
    let count = |f: fn(&VenueInput) -> bool| recorded.iter().filter(|(_, _, i)| f(i)).count();
    assert!(count(|i| matches!(i, VenueInput::SessionOpen(_))) >= 1);
    assert!(count(|i| matches!(i, VenueInput::SessionClose(_))) >= 1);
    let session_inputs = count(|i| {
        matches!(
            i,
            VenueInput::Order(xynthex_core::exchange::CoreInput::Order(
                xynthex_core::orders::OrderCommand::New(xynthex_core::orders::NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: xynthex_core::orders::Owner::Session(_),
                    ..
                }) | xynthex_core::orders::OrderCommand::Cancel(
                    xynthex_core::orders::CancelOrder {
                        owner: xynthex_core::orders::Owner::Session(_),
                        ..
                    }
                )
            ))
        )
    });
    assert!(
        session_inputs >= GATE.n_ext,
        "{session_inputs} session inputs"
    );
    let manifest = &a.served.manifest;
    assert_eq!(manifest.run.tier, xynthex_tape::manifest::Tier::External);
    assert!(manifest.run.external_participants);
    assert!(
        xynthex_tape::compat::check_resim(manifest, &manifest.build, &manifest.dependencies.agents)
            .is_err(),
        "resim refuses an external run"
    );
    eprintln!(
        "RM4_SBE fills={} messages={} input_hash={} output_hash={}",
        fills.len(),
        a.received.len(),
        crate::rm4_gate::hex(&ra.input_hash),
        crate::rm4_gate::hex(&ra.output_hash)
    );
    assert_eq!(
        crate::rm4_gate::hex(&ra.input_hash),
        GOLDEN_SBE_INPUT,
        "input hash"
    );
    assert_eq!(
        crate::rm4_gate::hex(&ra.output_hash),
        GOLDEN_SBE_OUTPUT,
        "output hash"
    );
    for d in [&a.dir, &b.dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// What the SBE run's tape says, from a replay of its inputs.
struct SbeTape {
    /// `SessionOpened` ids, in order.
    opened: Vec<u32>,
    open_rejected: usize,
    /// `SessionClosed`, in order.
    closed: Vec<(u32, xynthex_core::sessions::CloseReason)>,
    /// The fills of session-owned orders: `(session, seq.index)`.
    fills: std::collections::BTreeSet<(u32, String)>,
    /// The reasons of session-owned `Rejected`.
    rejected: Vec<xynthex_core::outputs::RejectReason>,
}

impl SbeTape {
    fn of(dir: &std::path::Path, cfg: &RFullConfig) -> Self {
        use xynthex_core::orders::Owner;
        use xynthex_core::outputs::CoreOutput;
        use xynthex_core::venue::VenueOutput;
        let recorded = xynthex_scenarios::run_files::read_unverified_inputs(dir).unwrap();
        let mut t = Self {
            opened: Vec::new(),
            open_rejected: 0,
            closed: Vec::new(),
            fills: std::collections::BTreeSet::new(),
            rejected: Vec::new(),
        };
        let mut owner_of = std::collections::BTreeMap::new();
        let _ =
            xynthex_scenarios::rfull::replay_visiting(cfg, &recorded, |seq, index, o| match o {
                VenueOutput::SessionOpened { session, .. } => t.opened.push(session.0),
                VenueOutput::SessionOpenRejected { .. } => t.open_rejected += 1,
                VenueOutput::SessionClosed {
                    session, reason, ..
                } => t.closed.push((session.0, *reason)),
                VenueOutput::Core(CoreOutput::Accepted {
                    order,
                    owner: Owner::Session(s),
                    ..
                }) => {
                    owner_of.insert(*order, s.0);
                }
                VenueOutput::Core(CoreOutput::Fill(f)) => {
                    if let Some(s) = owner_of.get(&f.order) {
                        t.fills.insert((*s, format!("{seq}.{index}")));
                    }
                }
                VenueOutput::Core(CoreOutput::Rejected {
                    owner: Owner::Session(_),
                    reason,
                    ..
                }) => t.rejected.push(reason.clone()),
                _ => {}
            })
            .unwrap();
        t
    }
}

/// Gate item 9 live: the gate variant served by `serve_with` on the system
/// wall at the host's `k_live` (as item 2's), the SBE order entry edge and
/// market data started through `start_edges`; the external SBE client in
/// its own process (`xynthex-sbe-client`) reads its instruments from the
/// definitions feed, negotiates, establishes and runs the script; then the
/// operator's stop seals the run, which replays to its recorded output
/// hash. Gated: the script completed, the run replays, tier External. The
/// fill count is reported, not gated (live admission instants are not
/// scripted).
#[test]
#[ignore = "release gate: make gate"]
fn rm4_live_sbe_client_trades_and_replays() {
    use std::sync::mpsc::channel;
    use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir};
    use xynthex_scenarios::serve::Control;
    let dir = run_dir("sbe-live");
    let (throughput_milli, k_live) = crate::rm4_gate::host_k_live();
    eprintln!(
        "RM4_SBE_LIVE_K measured AFAP throughput {}.{:03}; k_live {k_live}",
        throughput_milli / 1000,
        throughput_milli % 1000
    );
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        previous_run: None,
        scenario: RFullConfig::rm4_reduced(7, GATE.live_minutes),
        run_dir: dir.clone(),
        speed: Speed::new(Decimal::from(k_live)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXTERNAL, SECRET.to_vec())],
            // serve's own SBE order entry edge (start_sbe, XM4-13b).
            // serve's own SBE market data (13.5): the client reads its
            // instruments there, logging on with the account's token.
            listeners: vec![
                (Protocol::Sbe, "127.0.0.1:0".parse().unwrap()),
                (Protocol::SbeMd, "127.0.0.1:0".parse().unwrap()),
            ],
            tokens: vec![(EXTERNAL, String::from_utf8(SECRET.to_vec()).unwrap())],
            // The Establish waits for the core's open behind the paced
            // driver: start_sbe takes the edge's handshake timeout from
            // open_wait, here a failure-only bound well above a loaded
            // runner's lag, not R6's 10 s (gateway.md 5.2).
            open_wait: std::time::Duration::from_secs(300),
            ..GatewayConfig::default()
        },
    };
    let (controls, rx) = channel();
    let (addr_tx, addr_rx) = channel();
    let server = std::thread::spawn(move || {
        serve_with(
            &cfg,
            xynthex_driver::scheduler::SystemWall::new(),
            &rx,
            |_| Vec::new(),
            move |bound| {
                let _ = addr_tx.send(sbe_addrs(bound));
            },
        )
    });
    let (order, md) = addr_rx
        .recv_timeout(std::time::Duration::from_secs(300))
        .expect("serve's SBE edges are bound");
    let mut cmd = std::process::Command::new(crate::rm4_gate::client_bin("XYNTHEX_SBE_CLIENT_BIN"));
    cmd.args([
        order.to_string(),
        md.to_string(),
        EXTERNAL.0.to_string(),
        String::from_utf8(SECRET.to_vec()).unwrap(),
        "6".into(),
    ]);
    let out = crate::rm4_gate::run_process(cmd, &controls);
    let _ = controls.send(Control::Stop);
    let served = served_in(server.join().unwrap(), &dir);
    assert!(
        out.status.success(),
        "the client completed its script: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let results = served.manifest.results.as_ref().expect("sealed");
    let replayed = replay_rfull_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash, "the replay");
    assert_eq!(
        served.manifest.run.tier,
        xynthex_tape::manifest::Tier::External
    );
    assert_eq!(served.manifest.run.speed_factor, Decimal::from(k_live));
    eprintln!(
        "RM4_SBE_LIVE fills={} rejected={} (reported, not gated)",
        stdout.lines().filter(|l| l.starts_with("fill ")).count(),
        stdout.lines().any(|l| l == "rejected")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The addresses `serve` bound for its SBE order entry edge and its SBE
/// market data.
fn sbe_addrs(
    bound: &[(Protocol, std::net::SocketAddr)],
) -> (std::net::SocketAddr, std::net::SocketAddr) {
    let of = |want: Protocol| {
        bound
            .iter()
            .find(|(p, _)| *p == want)
            .map(|(_, a)| *a)
            .expect("serve bound the SBE edge")
    };
    (of(Protocol::Sbe), of(Protocol::SbeMd))
}
