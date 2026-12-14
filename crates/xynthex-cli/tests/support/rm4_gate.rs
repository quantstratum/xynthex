//! XM4-20 part A, the R-M4 checks of the X-M4 gate (`docs/plan/x-m4.md`
//! section 6; release gate, in the `rm3` binary so `make gate` runs them).
//! No check depends on wall timing: the paced runs read a scripted wall.

use std::fs::{self, File};
use xynthex_driver::scheduler::{Afap, JsonLines, Paced, ScriptedWall, Slowed, Speed};
use xynthex_scenarios::rfull::RFullConfig;
use xynthex_scenarios::rfull::run_with_mode;
use xynthex_scenarios::rm4::GATE;
use xynthex_types::Decimal;

/// Item 1 on the gate variant (`rm4_gate_reduced`, team lead 2026-11-13:
/// the full listing costs hours, so it runs nightly): R-M4 paced at the
/// declared `k` on a scripted wall and AFAP, same seed, give the same input
/// and output hashes. Not vacuous: the
/// scripted wall advanced at least the simulated span over `k`, the lag
/// report is in `diag/`, and the largest lag is under `lag_max`.
#[test]
#[ignore = "release gate: make gate"]
fn rm4_paced_gives_the_afap_hashes() {
    paced_gives_the_afap_hashes(
        &RFullConfig::rm4_reduced(7, GATE.reduced_minutes),
        "reduced",
    );
}

/// Item 1 (c), nightly (`make gate-rm4-full`, schedule only): the full
/// R-M4 listing over `GATE.full_minutes` simulated minutes, paced at the
/// declared `k` on a scripted wall and AFAP, as the gate variant above.
#[test]
#[ignore = "nightly: make gate-rm4-full"]
fn nightly_rm4_full_listing_paced_gives_the_afap_hashes() {
    paced_gives_the_afap_hashes(&RFullConfig::rm4(7, GATE.full_minutes), "full");
}

/// `cfg` paced at `k_scripted` on a scripted wall and AFAP: equal hashes,
/// the wall advanced the span over `k`, a lag report, lag under `lag_max`.
fn paced_gives_the_afap_hashes(cfg: &RFullConfig, tag: &str) {
    let cfg = cfg.clone();
    let afap = run_with_mode(&cfg, &mut Afap, false);
    let dir = run_dir(&format!("paced-{tag}"));
    fs::create_dir_all(dir.join("diag")).unwrap();
    let path = dir.join("diag").join("driver.jsonl");
    let (wall, script) = ScriptedWall::new(0);
    let k = Speed::new(Decimal::from(GATE.k_scripted)).unwrap();
    let mut paced = Slowed {
        inner: Paced::with_diag(
            wall,
            k,
            cfg.start,
            JsonLines::new(File::create(&path).unwrap()),
        ),
        script,
        cost: 1,
    };
    let live = run_with_mode(&cfg, &mut paced, false);
    let (late, max) = paced.inner.lag();
    let wall_span = paced.script.get();
    drop(paced);
    assert_eq!(live.tape.input_hash, afap.tape.input_hash);
    assert_eq!(live.tape.output_hash, afap.tape.output_hash);
    assert_eq!(live.results, afap.results);
    let span = cfg.end().0 - cfg.start.0;
    assert!(
        wall_span >= span / GATE.k_scripted,
        "the scripted wall advanced {wall_span} for {span} simulated"
    );
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.lines().any(|l| l.contains("\"kind\":\"lag\"")),
        "a lag report in diag/"
    );
    assert!(
        max <= GATE.lag_max_ns,
        "lag {max} ns over {} ns ({late} late)",
        GATE.lag_max_ns
    );
    let _ = fs::remove_dir_all(&dir);
}

/// The gate variant is not vacuous (team lead, 2026-11-13): within its
/// window it lists after the start, fixes, expires and rolls.
#[test]
#[ignore = "release gate: make gate"]
fn rm4_reduced_spans_a_listing_and_a_fixing() {
    use xynthex_core::venue::VenueOutput;
    use xynthex_driver::scheduler::{HubGone, HubSink, RunResults, Trace};
    use xynthex_gateway::hub::VenueOutputs;
    use xynthex_scenarios::rfull::{HostOptions, run_with_hub};
    use xynthex_types::SimTime;
    #[derive(Default)]
    struct Count {
        first: Option<u64>,
        listed_later: u64,
        fixings: u64,
        expiries: u64,
        rolls: u64,
    }
    impl<O: VenueOutputs> HubSink<O> for Count {
        fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
            Ok(())
        }
        fn committed(&mut self, seq: u64, _: SimTime, outputs: &[O]) -> Result<(), HubGone> {
            let first = *self.first.get_or_insert(seq);
            for o in outputs {
                match o.venue_output() {
                    VenueOutput::Listed(..) if seq > first => self.listed_later += 1,
                    VenueOutput::Fixing(_) => self.fixings += 1,
                    VenueOutput::Expiry(_) => self.expiries += 1,
                    VenueOutput::Roll(_) => self.rolls += 1,
                    _ => {}
                }
            }
            Ok(())
        }
        fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
            Ok(())
        }
    }
    let minutes: u64 = std::env::var("RM4_MINUTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let cfg = RFullConfig::rm4_reduced(7, minutes);
    let mut c = Count::default();
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut c);
    assert!(c.listed_later > 0, "a listing after the start");
    assert!(c.fixings > 0, "a fixing");
    assert!(c.expiries > 0 && c.rolls > 0, "an expiry and its roll");
}

/// The client's steps, released by the driver at fixed simulated instants
/// (lockstep): the driver blocks after each release until the edge's push
/// raises the ingress signal, so every command is admitted at a known
/// instant whatever the speed of the client or the host.
pub(crate) struct Lockstep {
    pub(crate) released: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl xynthex_fix_client::Pace for Lockstep {
    async fn before(&self, step: usize) {
        // A condition, polled: never a wall-clock hold.
        loop {
            if self.released.load(std::sync::atomic::Ordering::SeqCst) > step {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }
}

/// The wall of the scripted run, given to `serve_with` (XM4-20 item 3):
/// a scripted wall in lockstep with the client. Its first sleep parks the
/// driver at the wall's start until the session's open is pushed (the
/// client logs on only once the driver is parked, so the open is always
/// admitted there, whatever the speed of the client or the host); then a
/// sleep whose deadline reaches the next step's instant sets the wall to
/// it, releases the step and waits for its push. Every other sleep moves
/// the wall to its deadline at once, as `ScriptedWall` does. Its clones
/// share one reading and one script, as `serve_with` requires.
#[derive(Clone)]
pub(crate) struct LockstepWall {
    pub(crate) wall: ScriptedWall,
    pub(crate) script: xynthex_driver::scheduler::WallScript,
    pub(crate) lock: std::sync::Arc<Lockstep>,
    /// The wall instant of each step.
    pub(crate) steps: std::sync::Arc<Vec<xynthex_driver::scheduler::WallNanos>>,
    pub(crate) opened: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The driver is parked in the first sleep: the client may log on.
    pub(crate) parked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl LockstepWall {
    /// A bounded poll on a condition, never a wall-clock hold.
    fn await_push(&self, signal: &xynthex_driver::scheduler::PushSignal, what: &str) {
        // 300 s: a failure-only bound, for a loaded host.
        for _ in 0..3_000_000 {
            if signal.is_raised() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        panic!(
            "no push for {what} (released {})",
            self.lock.released.load(std::sync::atomic::Ordering::SeqCst)
        );
    }
}

impl xynthex_driver::scheduler::WallSource for LockstepWall {
    fn now(&mut self) -> xynthex_driver::scheduler::WallNanos {
        self.wall.now()
    }
    fn sleep_until(
        &mut self,
        deadline: xynthex_driver::scheduler::WallNanos,
        signal: Option<&xynthex_driver::scheduler::PushSignal>,
    ) -> xynthex_driver::scheduler::Woke {
        use std::sync::atomic::Ordering;
        use xynthex_driver::scheduler::Woke;
        let Some(signal) = signal else {
            return self.wall.sleep_until(deadline, None);
        };
        if !self.opened.swap(true, Ordering::SeqCst) {
            // The Logon's open.
            self.parked.store(true, Ordering::SeqCst);
            self.await_push(signal, "the session's open");
            return Woke::Push;
        }
        if signal.is_raised() {
            return Woke::Push;
        }
        let next = self.lock.released.load(Ordering::SeqCst);
        if let Some(&at) = self.steps.get(next)
            && at <= deadline
        {
            self.script.set(at);
            self.lock.released.store(next + 1, Ordering::SeqCst);
            self.await_push(signal, "a scripted step");
            return Woke::Push;
        }
        self.wall.sleep_until(deadline, Some(signal))
    }
}

/// What a scripted external run gives.
struct Scripted {
    /// Its run directory, sealed by `serve`.
    dir: std::path::PathBuf,
    served: xynthex_scenarios::serve::Served,
    received: Vec<xynthex_fix_client::Msg>,
}

/// The scripted run's stored hashes (gate item 3). A core change that moves
/// them updates them in the same MR.
const GOLDEN_INPUT: &str = "3781f83269cd191b5eca35f9e025f81276e9980bc1d487f38f13a61549c10b90";
const GOLDEN_OUTPUT: &str = "c05e4ecc36acaf9440fa863998f2250d53528990c5ea00388a709aa9c564a371";

/// The rounds of the gate script in the scripted run.
const ROUNDS: usize = 6;

/// One scripted external run of the gate variant (item 3) through
/// `serve_with` on a [`LockstepWall`] starting at `w0`: the FIX listener on
/// 127.0.0.1:0, the gate script through the IronFix Initiator over TCP,
/// lockstepped; the run ends at its scheduled end.
fn scripted_run(w0: xynthex_driver::scheduler::WallNanos, tag: &str) -> Scripted {
    use std::sync::Arc;
    use std::sync::mpsc::channel;
    use xynthex_fix_client::{Client, ClientConfig, gate_script, gate_steps};
    use xynthex_gateway::diag::Protocol;
    use xynthex_scenarios::rm4::EXTERNAL;
    use xynthex_scenarios::serve::{GatewayConfig, ServeConfig, serve_with};
    let scenario = RFullConfig::rm4_reduced(7, GATE.reduced_minutes);
    let dir = run_dir(&format!("scripted-{tag}"));
    // One step every 10 simulated seconds from the run's 30th second, at
    // its wall instant on the scripted wall (paced at `k_scripted` from
    // `w0`).
    let ns = 1_000_000_000_u64;
    let lock = Arc::new(Lockstep {
        released: std::sync::atomic::AtomicUsize::new(0),
    });
    let steps: Vec<u64> = (0..gate_steps(ROUNDS))
        .map(|i| w0 + (30 + 10 * i as u64) * ns / GATE.k_scripted)
        .collect();
    let (wall, script) = ScriptedWall::new(w0);
    let wall = LockstepWall {
        wall,
        script,
        lock: Arc::clone(&lock),
        steps: Arc::new(steps),
        opened: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        parked: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let parked = Arc::clone(&wall.parked);
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        scenario,
        run_dir: dir.clone(),
        speed: Speed::new(Decimal::from(GATE.k_scripted)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXTERNAL, b"pw".to_vec())],
            listeners: vec![(Protocol::Fix, "127.0.0.1:0".parse().unwrap())],
            comp_ids: vec![("GATE".to_owned(), EXTERNAL)],
            ..GatewayConfig::default()
        },
    };
    let (_controls, rx) = channel();
    let (addr_tx, addr_rx) = channel();
    let server = std::thread::spawn(move || {
        serve_with(
            &cfg,
            wall,
            &rx,
            |_| Vec::new(),
            |addrs| {
                let fix = addrs
                    .iter()
                    .find(|(p, _)| *p == Protocol::Fix)
                    .map(|(_, a)| *a);
                let _ = addr_tx.send(fix);
            },
        )
    });
    let addr = addr_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("serve reported its listeners")
        .expect("a FIX listener");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    // The client logs on once the driver is parked at the wall's start (a
    // condition, polled; never a wall-clock hold).
    for _ in 0..600_000 {
        if parked.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    assert!(
        parked.load(std::sync::atomic::Ordering::SeqCst),
        "the driver parked at the wall's start"
    );
    let received = rt.block_on(async {
        let client = Client::connect(
            &ClientConfig {
                comp_id: "GATE".into(),
                target: "XYNTHEX".into(),
                account: EXTERNAL.0,
                password: "pw".into(),
            },
            addr,
        )
        .await
        .expect("the logon");
        gate_script(client, ROUNDS, &*lock)
            .await
            .expect("the script")
    });
    let served = served_in(server.join().unwrap(), &dir);
    Scripted {
        dir,
        served,
        received,
    }
}

/// The external account's fills on the tape of `dir`, as `seq.index` (the
/// `ExecID` of their `8`), from a replay of its inputs (not from the hub).
pub(crate) fn tape_fills(
    dir: &std::path::Path,
    cfg: &RFullConfig,
) -> std::collections::BTreeSet<String> {
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(dir).unwrap();
    let mut fills = std::collections::BTreeSet::new();
    let _ = xynthex_scenarios::rfull::replay_visiting(cfg, &recorded, |seq, index, o| {
        if let VenueOutput::Core(CoreOutput::Fill(f)) = o
            && f.account == xynthex_scenarios::rm4::EXTERNAL
        {
            fills.insert(format!("{seq}.{index}"));
        }
    })
    .unwrap();
    fills
}

/// Item 6 on a run directory: the external account's fills and fee
/// postings, and the replay's zero sum checks after every input.
/// `cfg` is the run's own, read from its manifest by the replay.
/// Asserts the zero sum held after every recorded input.
pub(crate) fn external_ledger(dir: &std::path::Path, cfg: &RFullConfig) -> (usize, usize) {
    use xynthex_core::ledger::{Cause, LedgerAccount};
    use xynthex_core::outputs::CoreOutput;
    use xynthex_core::venue::VenueOutput;
    use xynthex_scenarios::rm4::EXTERNAL;
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(dir).unwrap();
    let (mut fills, mut fees) = (0, 0);
    let visited = xynthex_scenarios::rfull::replay_visiting(cfg, &recorded, |_, _, o| match o {
        VenueOutput::Core(CoreOutput::Fill(f)) if f.account == EXTERNAL => fills += 1,
        VenueOutput::Core(CoreOutput::Posting(e))
            if e.cause == Cause::Fee && e.debit == LedgerAccount::Participant(EXTERNAL) =>
        {
            fees += 1;
        }
        _ => {}
    })
    .unwrap();
    assert_eq!(visited.zero_sum_broken, None, "item 6: the zero sum");
    assert_eq!(
        visited.zero_sum_checks,
        recorded.len() as u64,
        "item 6: a zero sum check after every input"
    );
    (fills, fees)
}

/// The values of `field` on the `kind` lines of `diag/<file>`.
fn diag_values(dir: &std::path::Path, file: &str, kind: &str, field: &str) -> Vec<u64> {
    fs::read_to_string(dir.join("diag").join(file))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["kind"] == kind)
        .filter_map(|v| v[field].as_u64())
        .collect()
}

/// Item 3 (and 2 on the scripted run): a scripted external run of the
/// gate variant, served by `serve_with` on a scripted wall, is sealed as a
/// run directory and replays to its output hash; the session's inputs, its
/// fills (on the perpetual and on an option leaf) and its taped admission
/// rejection are on the tape; the manifest records the external tier and
/// `resim` refuses it. Item 5: a second run on a wall that starts
/// elsewhere (and with the client's own `SendingTime`s) gives the same
/// input and output hashes, while `diag/` differs in its wall readings.
#[test]
#[ignore = "release gate: make gate"]
fn rm4_scripted_external_run_replays() {
    use xynthex_core::venue::VenueInput;
    use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir};
    let (w0_a, w0_b) = (5_000, 7_000_000_000_000);
    let a = scripted_run(w0_a, "a");
    let b = scripted_run(w0_b, "b");
    let (ra, rb) = (
        a.served.manifest.results.as_ref().expect("sealed"),
        b.served.manifest.results.as_ref().expect("sealed"),
    );
    assert_eq!(ra.input_hash, rb.input_hash, "item 5: the input hash");
    assert_eq!(ra.output_hash, rb.output_hash, "item 5: the output hash");
    // Item 5: `diag/` differs in its wall readings, named: the driver's
    // anchor `w0` and the FIX edge's `edge_counts` `wall` (not the
    // listener's port, which no check reads).
    let anchors = |d| diag_values(d, "driver.jsonl", "anchor", "w0");
    let counts = |d| diag_values(d, "gateway.jsonl", "edge_counts", "wall");
    assert_eq!(anchors(&a.dir).first(), Some(&w0_a), "run a's anchor");
    assert_eq!(anchors(&b.dir).first(), Some(&w0_b), "run b's anchor");
    let (ca, cb) = (counts(&a.dir), counts(&b.dir));
    assert!(
        ca.len() == 1 && cb.len() == 1,
        "one edge_counts line in each diag/"
    );
    assert_ne!(ca, cb, "item 5: diag/ wall readings differ");
    // Item 5: the replay of item 3 passes with `diag/` deleted.
    fs::remove_dir_all(a.dir.join("diag")).unwrap();
    let replayed = replay_rfull_dir(&a.dir, &fingerprint_input()).unwrap();
    assert_eq!(
        replayed.output_hash, ra.output_hash,
        "item 3: replay, item 5: without diag/"
    );
    // Item 6 on the scripted run too, so it holds deterministically.
    let (ext_fills, ext_fees) = external_ledger(&a.dir, &replayed.config);
    assert!(ext_fills >= 1, "item 6: an external fill (scripted)");
    assert!(ext_fees >= 1, "item 6: an external fee posting (scripted)");
    let manifest = &a.served.manifest;
    assert_eq!(manifest.run.tier, xynthex_tape::manifest::Tier::External);
    assert!(manifest.run.external_participants);
    assert!(
        xynthex_tape::compat::check_resim(manifest, &manifest.build, &manifest.dependencies.agents)
            .is_err(),
        "resim refuses an external run"
    );
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(&a.dir).unwrap();
    let opens = recorded
        .iter()
        .filter(|(_, _, i)| matches!(i, VenueInput::SessionOpen(_)))
        .count();
    let closes = recorded
        .iter()
        .filter(|(_, _, i)| matches!(i, VenueInput::SessionClose(_)))
        .count();
    let session_inputs = recorded
        .iter()
        .filter(|(_, _, i)| match i {
            VenueInput::Order(xynthex_core::exchange::CoreInput::Order(c)) => {
                let owner = match c {
                    xynthex_core::orders::OrderCommand::New(o) => o.owner,
                    xynthex_core::orders::OrderCommand::Cancel(o) => o.owner,
                    xynthex_core::orders::OrderCommand::Replace(o) => o.owner,
                };
                matches!(owner, xynthex_core::orders::Owner::Session(_))
            }
            _ => false,
        })
        .count();
    assert_eq!(
        (opens, closes),
        (1, 1),
        "one SessionOpen and one SessionClose"
    );
    assert!(
        session_inputs >= GATE.n_ext,
        "{session_inputs} session inputs"
    );
    let fills: Vec<&xynthex_fix_client::Msg> = a
        .received
        .iter()
        .filter(|m| m.msg_type() == "8" && m.get(150) == Some("F"))
        .collect();
    assert!(fills.len() >= GATE.n_fill, "{} fills", fills.len());
    // The fills the client received equal its account's fills on the tape.
    let client_fills: std::collections::BTreeSet<String> = fills
        .iter()
        .filter_map(|m| m.get(17).map(str::to_owned))
        .collect();
    assert_eq!(
        client_fills,
        tape_fills(&a.dir, &replayed.config),
        "the client's fills are the tape's"
    );
    // One on a linear book (the perpetual) and one on an option leaf: the
    // two backends of CORE 8.1. The kinds come from the `y`s the client
    // received.
    let mut kinds = std::collections::BTreeMap::new();
    for y in a.received.iter().filter(|m| m.msg_type() == "y") {
        for i in xynthex_fix_client::instruments(y) {
            kinds.insert(i.id.clone(), (i.security_type, i.sub_type));
        }
    }
    let on = |want: &dyn Fn(&(String, String)) -> bool| {
        fills
            .iter()
            .any(|m| m.get(48).and_then(|id| kinds.get(id)).is_some_and(want))
    };
    assert!(on(&|k| k.1 == "PERP"), "a fill on the perpetual");
    assert!(on(&|k| k.0 == "OPT"), "a fill on an option leaf");
    let rejected = a
        .received
        .iter()
        .filter(|m| m.msg_type() == "8" && m.get(39) == Some("8") && m.get(20002).is_some())
        .count();
    assert!(rejected >= 1, "a taped admission rejection");
    eprintln!(
        "RM4_SCRIPTED input_hash={} output_hash={} session_inputs={session_inputs} fills={} rejected={rejected}",
        hex(&ra.input_hash),
        hex(&ra.output_hash),
        fills.len()
    );
    // The goldens: one pair for both architectures (cross-platform identity
    // is a vision requirement; a mismatch is a bug, not a second golden).
    assert_eq!(hex(&ra.input_hash), GOLDEN_INPUT, "input hash");
    assert_eq!(hex(&ra.output_hash), GOLDEN_OUTPUT, "output hash");
    for d in [&a.dir, &b.dir] {
        let _ = fs::remove_dir_all(d);
    }
}

/// A run directory `name` under `CARGO_TARGET_TMPDIR`, in a directory of
/// this process: not the system temp directory, whose
/// entries a host may remove during a run. The directory and its
/// `diag/` staging are removed first; `serve` creates them.
pub(crate) fn run_dir(name: &str) -> std::path::PathBuf {
    let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("rm4-gate-{}", std::process::id()));
    fs::create_dir_all(&base).unwrap();
    let dir = base.join(name);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(base.join(format!("{name}.diag-staging")));
    dir
}

/// `serve`'s result for the run in `dir`; a failure because the run's
/// directory or its parent went away during the run says so.
pub(crate) fn served_in(
    result: Result<xynthex_scenarios::serve::Served, xynthex_scenarios::serve::ServeError>,
    dir: &std::path::Path,
) -> xynthex_scenarios::serve::Served {
    result.unwrap_or_else(|e| {
        let parent = dir.parent().unwrap();
        assert!(
            parent.exists(),
            "run dir vanished: {} was removed during the run ({e:?})",
            parent.display()
        );
        panic!("serve failed for {}: {e:?}", dir.display())
    })
}

pub(crate) fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The live run's speed for this host (team lead, 2026-11-13): the gate
/// variant's AFAP throughput measured here first (simulated seconds per
/// wall second, in thousandths), and `k_live` half of it, at most
/// `GATE.k_live` and at least 1, so the paced driver keeps up on a slow
/// or loaded host and the client's steps do not spread geometrically. The
/// measurement chooses the pace only; no assertion depends on it.
pub(crate) fn host_k_live() -> (u128, u64) {
    let cfg = RFullConfig::rm4_reduced(7, GATE.reduced_minutes);
    let start = std::time::Instant::now();
    let _ = run_with_mode(&cfg, &mut Afap, false);
    let wall = start.elapsed().as_nanos().max(1);
    let simulated = u128::from(cfg.end().0 - cfg.start.0);
    let throughput_milli = simulated * 1000 / wall;
    let k = u64::try_from(throughput_milli / 2000)
        .unwrap_or(u64::MAX)
        .clamp(1, GATE.k_live);
    (throughput_milli, k)
}

/// The path of an external test client's binary, from `var`: the clients
/// live in their own packages, never in `serve`'s dependency graph, and
/// `make gate` builds them and names them (XYNTHEX_FIX_CLIENT_BIN,
/// XYNTHEX_SBE_CLIENT_BIN).
pub(crate) fn client_bin(var: &str) -> std::path::PathBuf {
    let path = std::env::var_os(var).unwrap_or_else(|| {
        panic!("{var} is not set: run `make gate`, which builds the client and sets it")
    });
    let path = std::path::PathBuf::from(path);
    assert!(path.is_file(), "{var} names no file: {}", path.display());
    path
}

/// What the client process gave.
pub(crate) struct ClientOut {
    pub(crate) status: std::process::ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// The longest the live client may take to finish its script: a
/// failure-only bound, far over a loaded runner's need (seconds on the M4)
/// and well under a CI job's timeout. On a host so slow that the paced
/// driver falls further behind at every step (the client waits on each
/// answer, so its steps spread geometrically), the test fails here naming
/// the step the client is on, instead of running until the job is killed.
const CLIENT_BOUND: std::time::Duration = std::time::Duration::from_secs(600);

/// Runs the external FIX client against `addr` in its own process,
/// collecting its output; past [`CLIENT_BOUND`] it is killed, the run is
/// stopped, and the test fails with the client's last step.
fn run_client(
    addr: &std::net::SocketAddr,
    controls: &std::sync::mpsc::Sender<xynthex_scenarios::serve::Control>,
) -> ClientOut {
    let mut cmd = std::process::Command::new(crate::rm4_gate::client_bin("XYNTHEX_FIX_CLIENT_BIN"));
    cmd.args([
        addr.to_string(),
        "GATE".into(),
        xynthex_scenarios::rm4::EXTERNAL.0.to_string(),
        "pw".into(),
        "6".into(),
    ]);
    run_process(cmd, controls)
}

/// Runs an external client process, collecting its output; past
/// [`CLIENT_BOUND`] it is killed, the run is stopped, and the test fails
/// with the client's last line on standard error.
pub(crate) fn run_process(
    mut cmd: std::process::Command,
    controls: &std::sync::mpsc::Sender<xynthex_scenarios::serve::Control>,
) -> ClientOut {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the client process");
    let collect = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = r.read_to_end(&mut v);
            v
        })
    };
    let stdout = collect(Box::new(child.stdout.take().unwrap()));
    // Its steps, kept as they come, so a stuck client can be named.
    let steps = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let stderr = {
        let steps = std::sync::Arc::clone(&steps);
        let mut r = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                steps.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        })
    };
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("the client's status") {
            break status;
        }
        if start.elapsed() > CLIENT_BOUND {
            let _ = child.kill();
            let _ = child.wait();
            let _ = controls.send(xynthex_scenarios::serve::Control::Stop);
            let text = String::from_utf8_lossy(&steps.lock().unwrap()).into_owned();
            let last = text.lines().last().unwrap_or("no step yet").to_owned();
            panic!(
                "the client did not finish its script within {CLIENT_BOUND:?}; its last line: {last}\n{text}"
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let _ = stderr.join();
    let stderr = steps.lock().unwrap().clone();
    // The client's step times, for the log (its pace on this host).
    eprint!("{}", String::from_utf8_lossy(&stderr));
    ClientOut {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr,
    }
}

/// Items 2 and 3 live: the gate variant served by `serve` with a FIX
/// listener on 127.0.0.1:0 at the declared live `k`; the external FIX
/// client in its own process (`xynthex-fix-client`, the IronFix Initiator
/// over TCP) logs on, lists the instruments and runs the gate script; then
/// the operator's class 0 stop seals the run, and its directory replays to
/// the recorded output hash. Gated: the client completed its script and the
/// replay equals the recording. The fill count is reported, not gated (the
/// live run's admission instants are not scripted). No wall-clock bound
/// beyond generous safety limits.
#[test]
#[ignore = "release gate: make gate"]
fn rm4_live_fix_client_trades_and_replays() {
    use std::sync::mpsc::channel;
    use xynthex_gateway::diag::Protocol;
    use xynthex_scenarios::rm4::EXTERNAL;
    use xynthex_scenarios::run_files::{fingerprint_input, replay_rfull_dir};
    use xynthex_scenarios::serve::{Control, GatewayConfig, ServeConfig, serve_with};
    let run_dir = run_dir("live");
    let (throughput_milli, k_live) = host_k_live();
    eprintln!(
        "RM4_LIVE_K measured AFAP throughput {}.{:03} simulated s per wall s; k_live {k_live}",
        throughput_milli / 1000,
        throughput_milli % 1000
    );
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        // A duration the run cannot reach: it ends only by the operator's
        // stop, sent once the client's script is done (a lagging driver on
        // a loaded host delays the client, never ends its session).
        scenario: RFullConfig::rm4_reduced(7, GATE.live_minutes),
        run_dir: run_dir.clone(),
        speed: Speed::new(Decimal::from(k_live)).unwrap(),
        gateway: GatewayConfig {
            secrets: vec![(EXTERNAL, b"pw".to_vec())],
            listeners: vec![(Protocol::Fix, "127.0.0.1:0".parse().unwrap())],
            comp_ids: vec![("GATE".to_owned(), EXTERNAL)],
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
            |addrs| {
                let fix = addrs
                    .iter()
                    .find(|(p, _)| *p == Protocol::Fix)
                    .map(|(_, a)| *a);
                let _ = addr_tx.send(fix);
            },
        )
    });
    let addr = addr_rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("serve reported its listeners")
        .expect("a FIX listener");
    let out = run_client(&addr, &controls);
    let _ = controls.send(Control::Stop);
    let served = served_in(server.join().unwrap(), &run_dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let gw = fs::read_to_string(run_dir.join("diag").join("gateway.jsonl")).unwrap_or_default();
        eprintln!(
            "RM4_LIVE_DEBUG end={:?} early={:?}",
            served.end, served.early
        );
        for l in gw
            .lines()
            .filter(|l| l.contains("close") || l.contains("logout") || l.contains("Logout"))
        {
            eprintln!("RM4_LIVE_DEBUG {l}");
        }
        eprintln!("RM4_LIVE_DEBUG client messages={}", stdout.lines().count());
        eprintln!(
            "RM4_LIVE_DEBUG stderr {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(
        out.status.success(),
        "the client completed its script: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let fills = stdout
        .lines()
        .filter(|l| l.contains("\"35\":\"8\"") && l.contains("\"150\":\"F\""))
        .count();
    let results = served.manifest.results.as_ref().expect("sealed");
    assert!(matches!(
        served.end,
        xynthex_driver::scheduler::RunEnd::Stopped {
            by_operator: true,
            ..
        }
    ));
    // The chosen speed is recorded (information only): the replay below
    // runs AFAP from the tape and does not read it, so it holds at any k.
    assert_eq!(served.manifest.run.speed_factor, Decimal::from(k_live));
    assert_eq!(
        served.manifest.run.clock_mode,
        xynthex_tape::manifest::ClockMode::Paced
    );
    let replayed = replay_rfull_dir(&run_dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash, "item 3: replay");
    // Item 6: the ledger reconciles to zero in every currency after every
    // input, the external account included; not vacuous: the external
    // account has a fill and a fee posting.
    let (ext_fills, ext_fees) = external_ledger(&run_dir, &replayed.config);
    assert!(ext_fills >= 1, "item 6: an external fill");
    assert!(ext_fees >= 1, "item 6: an external fee posting");
    assert_eq!(
        served.manifest.run.tier,
        xynthex_tape::manifest::Tier::External
    );
    eprintln!(
        "RM4_LIVE fills={fills} (reported, not gated; n_fill {}) messages={}",
        GATE.n_fill,
        stdout.lines().count()
    );
    let _ = fs::remove_dir_all(&run_dir);
}

/// The wall of the observer runs (item 4): a scripted wall that parks the
/// driver in its first sleep until `go` is set, so a reader subscribes
/// before the run moves; after that it is a plain `ScriptedWall`.
#[derive(Clone)]
struct GatedWall {
    wall: ScriptedWall,
    first: std::sync::Arc<std::sync::atomic::AtomicBool>,
    parked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    go: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl xynthex_driver::scheduler::WallSource for GatedWall {
    fn now(&mut self) -> xynthex_driver::scheduler::WallNanos {
        self.wall.now()
    }
    fn sleep_until(
        &mut self,
        deadline: xynthex_driver::scheduler::WallNanos,
        signal: Option<&xynthex_driver::scheduler::PushSignal>,
    ) -> xynthex_driver::scheduler::Woke {
        use std::sync::atomic::Ordering;
        if !self.first.swap(true, Ordering::SeqCst) {
            self.parked.store(true, Ordering::SeqCst);
            // A condition, polled; 300 s, a failure-only bound.
            assert!(
                poll(|| self.go.load(Ordering::SeqCst)),
                "the readers subscribed"
            );
        }
        self.wall.sleep_until(deadline, signal)
    }
}

/// Polls `cond` every 100 µs for at most 300 s (failure only).
fn poll(cond: impl Fn() -> bool) -> bool {
    for _ in 0..3_000_000 {
        if cond() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    cond()
}

/// An SBE market data reader at the run's end: the books it rebuilt and
/// the `releaseT` of its last `ReleaseEnd`.
struct SbeObserved {
    reader: xynthex_sbe::reader::Reader,
    last_release_t: u64,
}

/// One paced run of the gate variant through `serve_with` on a
/// [`GatedWall`], with the WS and SBE market data edges on 127.0.0.1:0
/// and, when `subscribe`, a WS reader and an SBE reader each subscribed to
/// every instrument of the operator's feed (the declared feed, every
/// listed instrument) before the run moves. Gives the run and the readers'
/// models.
#[allow(clippy::too_many_lines)] // one run, two readers
fn observed_run(
    subscribe: bool,
    tag: &str,
) -> (
    xynthex_scenarios::serve::Served,
    std::path::PathBuf,
    Option<(crate::ws_client::Client, SbeObserved)>,
) {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use tokio_tungstenite::tungstenite::Message;
    use xynthex_gateway::diag::Protocol;
    use xynthex_scenarios::rm4::FEED;
    use xynthex_scenarios::serve::{GatewayConfig, ServeConfig, serve_with};
    let dir = run_dir(&format!("observed-{tag}"));
    let (wall, _) = ScriptedWall::new(5_000);
    let wall = GatedWall {
        wall,
        first: Arc::new(AtomicBool::new(false)),
        parked: Arc::new(AtomicBool::new(false)),
        go: Arc::new(AtomicBool::new(false)),
    };
    let (parked, go) = (Arc::clone(&wall.parked), Arc::clone(&wall.go));
    let cfg = ServeConfig {
        continuity: xynthex_scenarios::serve::Continuity::default(),
        history: None,
        scenario: RFullConfig::rm4_reduced(7, GATE.reduced_minutes),
        run_dir: dir.clone(),
        speed: Speed::new(Decimal::from(GATE.k_scripted)).unwrap(),
        gateway: GatewayConfig {
            listeners: vec![
                (Protocol::Ws, "127.0.0.1:0".parse().unwrap()),
                (Protocol::SbeMd, "127.0.0.1:0".parse().unwrap()),
            ],
            operator: Some(("operator-token".to_owned(), FEED)),
            // Room for the whole run: no reader is a slow consumer.
            outbound_capacity: 1 << 22,
            ..GatewayConfig::default()
        },
    };
    let (_controls, rx) = channel();
    let (addr_tx, addr_rx) = channel();
    let server = std::thread::spawn(move || {
        serve_with(
            &cfg,
            wall,
            &rx,
            |_| Vec::new(),
            |addrs| {
                let of = |want: Protocol| addrs.iter().find(|(p, _)| *p == want).map(|(_, a)| *a);
                let _ = addr_tx.send((of(Protocol::Ws), of(Protocol::SbeMd)));
            },
        )
    });
    let (addr, sbe_addr) = addr_rx
        .recv_timeout(std::time::Duration::from_secs(300))
        .expect("serve reported its listeners");
    let (addr, sbe_addr) = (
        addr.expect("a WS listener"),
        sbe_addr.expect("an SBE market data listener"),
    );
    assert!(poll(|| parked.load(Ordering::SeqCst)), "the driver parked");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let reader = subscribe.then(|| {
        let mut ws = rt.block_on(async {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
                .await
                .expect("connect");
            ws.send(Message::text(
                r#"{"type":"hello","protocol":1,"token":"operator-token"}"#,
            ))
            .await
            .expect("hello");
            ws.send(Message::text(
                r#"{"type":"subscribe","id":1,"scope":"all"}"#,
            ))
            .await
            .expect("subscribe");
            ws
        });
        let (sub_tx, sub_rx) = std::sync::mpsc::channel();
        let task = rt.spawn(async move {
            let mut client = crate::ws_client::Client::default();
            let mut sub_tx = Some(sub_tx);
            let mut sealed = false;
            // Until the server closes at the seal; 300 s of silence is a
            // failure-only bound.
            while let Ok(Some(m)) =
                tokio::time::timeout(std::time::Duration::from_secs(300), ws.next()).await
            {
                let Ok(Message::Text(t)) = m else {
                    if matches!(m, Ok(Message::Close(_)) | Err(_)) {
                        break;
                    }
                    continue;
                };
                if t.contains("\"subscribed\"") {
                    if let Some(tx) = sub_tx.take() {
                        let _ = tx.send(());
                    }
                    continue;
                }
                if t.contains("\"type\":\"welcome\"") {
                    continue;
                }
                sealed |= t.contains("\"type\":\"runEnded\"");
                client.apply(&t);
            }
            (client, sealed)
        });
        sub_rx
            .recv_timeout(std::time::Duration::from_secs(300))
            .expect("subscribed");
        task
    });
    // The SBE reader: logged on and subscribed before the run moves.
    let sbe_reader = subscribe.then(|| {
        let conn = rt.block_on(sbe_subscribe(sbe_addr));
        rt.spawn(sbe_read(conn))
    });
    go.store(true, Ordering::SeqCst);
    let served = served_in(server.join().unwrap(), &dir);
    let client = reader.map(|task| {
        let (client, sealed) = rt.block_on(task).expect("reader");
        assert!(
            sealed,
            "the reader's stream ended at the seal (never dropped)"
        );
        client
    });
    let sbe = sbe_reader.map(|task| {
        let (observed, sealed) = rt.block_on(task).expect("SBE reader");
        assert!(
            sealed,
            "the SBE reader's stream ended at RunEnded (never dropped)"
        );
        observed
    });
    (served, dir, client.zip(sbe))
}

/// The SBE market data edge's bound on a wait: it only turns a hang into a
/// failure.
const SBE_BOUND: std::time::Duration = std::time::Duration::from_secs(300);

/// The next SBE frame within [`SBE_BOUND`]; `None` at a close.
async fn sbe_next(c: &mut ironsbe_transport::tcp::TcpConnection) -> Option<Vec<u8>> {
    tokio::time::timeout(SBE_BOUND, c.recv())
        .await
        .expect("an SBE frame within the bound")
        .ok()
        .flatten()
        .map(|f| f.to_vec())
}

fn sbe_template(f: &[u8]) -> u16 {
    ironsbe_core::header::MessageHeader::wrap(f, 0).template_id
}

/// Connects to the SBE market data edge as the operator, logs on
/// (`MdLogonAck`) and subscribes to every instrument (scope 1, `all`;
/// `SubscribeAck`; a `SubscribeReject` fails at once). Frames before the
/// ack are kept for the reader.
async fn sbe_subscribe(
    addr: std::net::SocketAddr,
) -> (ironsbe_transport::tcp::TcpConnection, Vec<Vec<u8>>) {
    use ironsbe_transport::tcp::{SbeFrameCodec, TcpConnection};
    use tokio_util::codec::Framed;
    use xynthex_sbe::codec;
    let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let peer = stream.peer_addr().expect("peer");
    let mut c = TcpConnection::from_framed(Framed::new(stream, SbeFrameCodec::new(1 << 20)), peer);
    let mut b = vec![0u8; 1024];
    let mut e = codec::MdLogonEncoder::wrap(&mut b, 0).expect("wrap");
    e.set_token(b"operator-token");
    let n = e.finish().expect("finish");
    b.truncate(n);
    c.send(&b).await.expect("logon");
    let ack = sbe_next(&mut c).await.expect("not closed");
    assert_eq!(
        sbe_template(&ack),
        codec::MdLogonAckDecoder::TEMPLATE_ID,
        "MdLogonAck"
    );
    let mut b = vec![0u8; 64];
    let mut e = codec::SubscribeEncoder::wrap(&mut b, 0).expect("wrap");
    e.set_request_id(1).set_scope(1);
    let _ = e.instruments_count(0).expect("group");
    let n = e.finish().expect("finish");
    b.truncate(n);
    c.send(&b).await.expect("subscribe");
    let mut early = Vec::new();
    loop {
        let f = sbe_next(&mut c).await.expect("not closed");
        let t = sbe_template(&f);
        assert_ne!(
            t,
            codec::SubscribeRejectDecoder::TEMPLATE_ID,
            "the subscription was rejected"
        );
        if t == codec::SubscribeAckDecoder::TEMPLATE_ID {
            break;
        }
        early.push(f);
    }
    (c, early)
}

/// Reads the subscribed SBE stream until `RunEnded` or a close; true
/// when it ended at `RunEnded`.
async fn sbe_read(
    (mut c, early): (ironsbe_transport::tcp::TcpConnection, Vec<Vec<u8>>),
) -> (SbeObserved, bool) {
    const RUN_ENDED: u16 = xynthex_sbe::codec::RunEndedDecoder::TEMPLATE_ID;
    let mut reader = xynthex_sbe::reader::Reader::default();
    let mut last_release_t = 0;
    let mut apply = |reader: &mut xynthex_sbe::reader::Reader, f: &[u8]| {
        let before = reader.releases;
        let t = reader.apply(f).expect("a valid SBE stream");
        if reader.releases != before {
            last_release_t = reader.last.1;
        }
        t
    };
    let mut sealed = false;
    for f in &early {
        sealed |= apply(&mut reader, f) == RUN_ENDED;
    }
    while !sealed {
        let Some(f) = sbe_next(&mut c).await else {
            break;
        };
        sealed = apply(&mut reader, &f) == RUN_ENDED;
    }
    (
        SbeObserved {
            reader,
            last_release_t,
        },
        sealed,
    )
}

/// Item 4: R-M4's gate variant paced twice through `serve_with`, with no
/// subscriber and with a WS reader and an SBE market data reader each
/// subscribed to every instrument; both give the AFAP input and output
/// hashes (CORE 9 item 6, CORE 1). Not vacuous: each reader received at
/// least `n_msg` messages, its stream ended at the seal, and the books it
/// rebuilt equal the core's books on the tape after the last input of its
/// last release (rebuilt by a replay, independent of the hub).
#[test]
#[ignore = "release gate: make gate"]
fn rm4_observers_leave_the_hashes() {
    let cfg = RFullConfig::rm4_reduced(7, GATE.reduced_minutes);
    let afap = xynthex_scenarios::rfull::run_with_mode(&cfg, &mut Afap, false);
    let (none, none_dir, _) = observed_run(false, "none");
    let (with, with_dir, readers) = observed_run(true, "ws-sbe");
    let hashes = |s: &xynthex_scenarios::serve::Served| {
        let r = s.manifest.results.as_ref().expect("sealed");
        (r.input_hash, r.output_hash)
    };
    let want = (afap.tape.input_hash, afap.tape.output_hash);
    assert_eq!(hashes(&none), want, "no subscriber: the AFAP hashes");
    assert_eq!(
        hashes(&with),
        want,
        "a WS reader and an SBE reader: the AFAP hashes"
    );
    let (client, sbe) = readers.expect("the readers");
    assert!(
        client.frames >= GATE.n_msg,
        "{} messages for n_msg {}",
        client.frames,
        GATE.n_msg
    );
    use xynthex_scenarios::observe::{books_after, release_seq_at};
    let seq = release_seq_at(
        &with_dir,
        &cfg,
        xynthex_scenarios::rm4::FEED,
        xynthex_types::SimTime(u64::try_from(client.last_release_t).unwrap()),
    )
    .unwrap()
    .expect("the release is on the schedule");
    let core = books_after(&with_dir, &cfg, seq).unwrap();
    assert!(!client.listed.is_empty(), "instruments listed");
    // The reader lists exactly the core's listed instruments at that
    // release, and every core book is compared.
    let core_ids: std::collections::BTreeSet<u32> = core.keys().copied().collect();
    assert_eq!(client.listed, core_ids, "the listed set at seq {seq}");
    for id in &core_ids {
        assert_eq!(
            client.books.get(id).cloned().unwrap_or_default(),
            core.get(id).cloned().unwrap_or_default(),
            "book {id} at seq {seq}"
        );
    }
    // The SBE reader, against the tape at its own last release.
    let reader = &sbe.reader;
    assert!(
        reader.frames >= u64::try_from(GATE.n_msg).unwrap(),
        "{} SBE frames for n_msg {}",
        reader.frames,
        GATE.n_msg
    );
    let sbe_seq = release_seq_at(
        &with_dir,
        &cfg,
        xynthex_scenarios::rm4::FEED,
        xynthex_types::SimTime(sbe.last_release_t),
    )
    .unwrap()
    .expect("the SBE release is on the schedule");
    // Both readers end at the run's last release.
    assert_eq!(sbe_seq, seq, "the SBE and WS readers' last release");
    let sbe_core = books_after(&with_dir, &cfg, sbe_seq).unwrap();
    assert!(!sbe_core.is_empty(), "instruments listed");
    let sbe_defined: std::collections::BTreeSet<u32> = reader.defined.keys().copied().collect();
    assert_eq!(
        sbe_defined,
        sbe_core
            .keys()
            .copied()
            .collect::<std::collections::BTreeSet<u32>>(),
        "the SBE defined set at seq {sbe_seq}"
    );
    let bid = xynthex_sbe::values::side(xynthex_core::orders::Side::Buy);
    for (id, want) in &sbe_core {
        let got: xynthex_scenarios::observe::Book = reader
            .books
            .get(id)
            .into_iter()
            .flatten()
            .map(|((side, price), qty)| {
                let side = if *side == bid {
                    xynthex_core::orders::Side::Buy
                } else {
                    xynthex_core::orders::Side::Sell
                };
                ((xynthex_ws::view::side_name(side).to_owned(), *price), *qty)
            })
            .collect();
        assert_eq!(&got, want, "SBE book {id} at seq {sbe_seq}");
    }
    // No book the core does not list at that release holds a level.
    for (id, book) in &reader.books {
        assert!(
            sbe_core.contains_key(id) || book.is_empty(),
            "SBE book {id} not listed at seq {sbe_seq}"
        );
    }
    eprintln!(
        "RM4_OBSERVED frames={} listed={} release_seq={seq} sbe_frames={} sbe_books={} sbe_release_seq={sbe_seq}",
        client.frames,
        client.listed.len(),
        reader.frames,
        sbe_core.len()
    );
    for d in [&none_dir, &with_dir] {
        let _ = fs::remove_dir_all(d);
    }
}
