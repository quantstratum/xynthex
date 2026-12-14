//! XM4-12 end to end on the core (release gate, in the `rm3` binary): R-M3
//! over 7 compressed days, with rolls and expiries, served live with the
//! hub on its own thread (the shape of `serve`) and one declared feed. A
//! FIX session subscribes to the instrument list (`x`, `263 = 1`) through
//! the production `ViewSource` (`HubRequest::Subscribe`). Every message it
//! reads validates against the published dictionary; every instrument the
//! hub's released view defined reaches it in a `y`, with the hub's tick,
//! and every expiry as an `f` with `SecurityTradingStatus 18`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use xynthex_core::router::InstrumentStatus;
use xynthex_core::sessions::ExternalAccount;
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::{
    ClockMode, IngressClock, IngressLimits, Paced, ScriptedWall, Slowed, Speed, Wait, WallNanos,
};
use xynthex_fix::{FixConfig, FixEdge};
use xynthex_gateway::feeds::{COLLATERAL_HELD, TRADES_KEPT};
use xynthex_gateway::hub::{self, Hub};
use xynthex_gateway::{Credentials, Registry};
use xynthex_scenarios::rfull::{RFullConfig, run_with_ingress_and_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, SimDuration, SimTime};

const ACCOUNT: AccountId = AccountId(900);
const COMP: &str = "DEFCLIENT";

type Msg = BTreeMap<u32, String>;

/// The clock mode of the run, held at its first waits until the FIX
/// session has its snapshot (bounded in wall time).
struct Held<M> {
    inner: M,
    ready: Arc<AtomicBool>,
    since: Option<std::time::Instant>,
}

impl<M: ClockMode> ClockMode for Held<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        if !self.ready.load(Ordering::SeqCst) {
            let since = *self.since.get_or_insert_with(std::time::Instant::now);
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "the FIX session did not subscribe"
            );
            std::thread::sleep(Duration::from_millis(1));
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

impl<M: IngressClock> IngressClock for Held<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

fn frame(msg_type: &str, seq: u64, body: &[(u32, String)]) -> Vec<u8> {
    let mut b = format!(
        "35={msg_type}\x0149={COMP}\x0156=XYNTHEX\x0134={seq}\x0152={}\x01",
        sending_time()
    );
    for (tag, value) in body {
        b.push_str(&format!("{tag}={value}\x01"));
    }
    let mut out = format!("8=FIX.4.4\x019={}\x01{b}", b.len()).into_bytes();
    let sum: u32 = out.iter().map(|&c| u32::from(c)).sum::<u32>() % 256;
    out.extend_from_slice(format!("10={sum:03}\x01").as_bytes());
    out
}

/// `SendingTime (52)` now, in UTC: the engine refuses a stale one.
fn sending_time() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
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

fn find_end(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 7 <= buf.len() {
        if (i == 0 || buf[i - 1] == 1) && buf[i..].starts_with(b"10=") {
            return buf[i..].iter().position(|&c| c == 1).map(|p| i + p + 1);
        }
        i += 1;
    }
    None
}

fn published() -> &'static ironfix_dictionary::Dictionary {
    static DICT: std::sync::OnceLock<ironfix_dictionary::Dictionary> = std::sync::OnceLock::new();
    DICT.get_or_init(|| {
        let xml = include_str!("../../../xynthex-fix/dict/xynthex-fix44.xml");
        ironfix_dictionary::Dictionary::from_quickfix_xml(xml).expect("the published dictionary")
    })
}

/// Reads frames into `out` until the stream ends; each application message
/// is validated against the published dictionary.
/// The client's writing side: one stream and its `MsgSeqNum`, shared by
/// the test and the reader (which answers the edge's `TestRequest`s).
#[derive(Clone)]
struct Writer {
    io: Arc<tokio::sync::Mutex<tokio::io::WriteHalf<DuplexStream>>>,
    seq: Arc<std::sync::atomic::AtomicU64>,
}

impl Writer {
    async fn send(&self, msg_type: &str, body: &[(u32, String)]) -> std::io::Result<()> {
        let mut io = self.io.lock().await;
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        io.write_all(&frame(msg_type, seq, body)).await
    }
}

/// Reads frames into `out` until the stream ends, validating each
/// application message, and answers a `TestRequest (1)` with its
/// `Heartbeat (0)` (12.3): on a slow host the run outlasts `HeartBtInt`,
/// and a silent client is closed by the edge (the gate failure).
async fn read_all(
    mut io: tokio::io::ReadHalf<DuplexStream>,
    out: Arc<Mutex<Vec<(Msg, String)>>>,
    writer: Writer,
) {
    use ironfix_core::InboundValidator;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        while let Some(end) = find_end(&buf) {
            let frame: Vec<u8> = buf.drain(..end).collect();
            let text = String::from_utf8_lossy(&frame).into_owned();
            let m: Msg = text
                .split('\x01')
                .filter(|f| !f.is_empty())
                .filter_map(|f| f.split_once('='))
                .map(|(t, v)| (t.parse().unwrap(), v.to_owned()))
                .collect();
            if !matches!(m[&35].as_str(), "0" | "1" | "A" | "5") {
                let raw = ironfix_tagvalue::Decoder::new(&frame).decode().unwrap();
                if let Err(e) = published().validate(&raw) {
                    panic!("{e:?} in {text}");
                }
            }
            if m[&35] == "1" {
                let id = m.get(&112).cloned().unwrap_or_default();
                let _ = writer.send("0", &[(112, id)]).await;
            }
            out.lock().unwrap().push((m, text));
        }
        match io.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Every `NoRelatedSym` entry of a `y` frame, by `SecurityID`, with its
/// tick (`MinPriceIncrement`).
fn listed_in(frame_text: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut id = None;
    for (t, v) in frame_text.split('\x01').filter_map(|f| f.split_once('=')) {
        match t {
            "48" => id = v.parse::<u32>().ok(),
            "969" => {
                if let Some(i) = id.take() {
                    out.push((i, v.to_owned()));
                }
            }
            _ => {}
        }
    }
    out
}

#[test]
#[ignore = "release gate: make gate"]
fn fix_definitions_follow_the_lifecycle() {
    let mut cfg = RFullConfig::rm3_days(7, 7);
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(0)),
        conflation: Conflation::EveryDelta,
    }];
    cfg.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(0),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    }];
    let (mut ingress, registry) = Registry::with_ingress(
        IngressLimits::default(),
        cfg.start,
        (),
        cfg.external.clone(),
    );
    let hub = Hub::new(Arc::clone(&registry))
        .with_feeds(
            &cfg.external_feeds,
            [(ACCOUNT, 1)],
            TRADES_KEPT,
            COLLATERAL_HELD,
        )
        .unwrap();
    let (mut sink, requests, inbox) = hub::inbox::<Out>(1024, 64);
    let hub_thread = hub::spawn(inbox, hub);
    let fix = Arc::new(
        FixEdge::new(
            Arc::clone(&registry),
            Arc::new(Credentials::new([(ACCOUNT, b"pw".to_vec())]).unwrap()),
            FixConfig {
                target_comp_id: "XYNTHEX".to_owned(),
                comp_ids: BTreeMap::from([(COMP.to_owned(), ACCOUNT)]),
                open_wait: Duration::from_secs(10),
                max_heartbeat_secs: xynthex_fix::DEFAULT_MAX_HEARTBEAT_SECS,
                max_connections: 1,
                cash_decimals: 6,
                xyz_quantum: "0.0001".to_owned(),
            },
            Arc::new(requests),
        )
        .unwrap(),
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, server) = tokio::io::duplex(1 << 22);
    let served = {
        let fix = Arc::clone(&fix);
        rt.spawn(async move { fix.serve_connection(server).await })
    };
    let (read, write) = tokio::io::split(client);
    let writer = Writer {
        io: Arc::new(tokio::sync::Mutex::new(write)),
        seq: Arc::new(std::sync::atomic::AtomicU64::new(1)),
    };
    let heard = Arc::new(Mutex::new(Vec::new()));
    let reader = rt.spawn(read_all(read, Arc::clone(&heard), writer.clone()));
    let ready = Arc::new(AtomicBool::new(false));
    {
        let heard = Arc::clone(&heard);
        let ready = Arc::clone(&ready);
        let logon = [
            (98, "0".into()),
            (108, "30".into()),
            (141, "Y".into()),
            (553, ACCOUNT.0.to_string()),
            (554, "pw".into()),
        ];
        let x = [(320, "all".into()), (559, "4".into()), (263, "1".into())];
        let writer = writer.clone();
        rt.block_on(async { writer.send("A", &logon).await.unwrap() });
        rt.spawn(async move {
            let mut asked = false;
            loop {
                let (logged, listed) = {
                    let h = heard.lock().unwrap();
                    (
                        h.iter().any(|(m, _): &(Msg, String)| m[&35] == "A"),
                        h.iter().any(|(m, _): &(Msg, String)| m[&35] == "y"),
                    )
                };
                if logged && !asked {
                    writer.send("x", &x).await.unwrap();
                    asked = true;
                }
                if listed {
                    ready.store(true, Ordering::SeqCst);
                    // Keep the writer open until the test ends.
                    tokio::time::sleep(Duration::from_secs(3_600)).await;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
    }
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1_000)).unwrap(), cfg.start)
        .with_signal(ingress.signal());
    let mut mode = Held {
        inner: Slowed {
            inner: paced,
            script,
            cost: 1,
        },
        ready,
        since: None,
    };
    let live = run_with_ingress_and_hub(&cfg, &mut mode, &mut ingress, &mut sink);
    assert!(live.results.is_some(), "the run completes");
    let hub = hub_thread.join().unwrap();
    let view = &hub.feed(1).unwrap().state().instruments;
    // The connection task writes what its subscription holds after the
    // seal: wait (bounded, polled) until every instrument of the view and
    // every expiry has reached the client, then check.
    let want_expired: BTreeSet<u32> = view
        .iter()
        .filter(|(_, i)| i.status == InstrumentStatus::Expired)
        .map(|(id, _)| id.0)
        .collect();
    let complete = |h: &[(Msg, String)]| {
        let mut ids = BTreeSet::new();
        for (m, text) in h.iter().filter(|(m, _)| m[&35] == "y") {
            if m[&560] == "0" {
                ids.extend(listed_in(text).into_iter().map(|(i, _)| i));
            }
        }
        let expired: BTreeSet<u32> = h
            .iter()
            .filter(|(m, _)| m[&35] == "f" && m[&326] == "18")
            .map(|(m, _)| m[&48].parse().unwrap())
            .collect();
        view.keys().all(|id| ids.contains(&id.0)) && want_expired.is_subset(&expired)
    };
    for _ in 0..20_000 {
        if complete(&heard.lock().unwrap()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(writer);
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(1), served).await;
        let _ = tokio::time::timeout(Duration::from_secs(1), reader).await;
    });
    let heard = heard.lock().unwrap().clone();

    let mut seen: BTreeMap<u32, String> = BTreeMap::new();
    let mut updates = 0;
    for (m, text) in heard.iter().filter(|(m, _)| m[&35] == "y") {
        assert_eq!(m[&560], "0", "{m:?}");
        if m[&146] == "1" {
            updates += 1;
        }
        seen.extend(listed_in(text));
    }
    for (id, inst) in view {
        let tick = seen
            .get(&id.0)
            .unwrap_or_else(|| panic!("instrument {id:?} never reached the client"));
        assert_eq!(*tick, inst.spec.spec().tick.normalize().to_string());
    }
    assert!(updates > 0, "listings after the snapshot arrived as y");
    let expired: BTreeSet<u32> = heard
        .iter()
        .filter(|(m, _)| m[&35] == "f" && m[&326] == "18")
        .map(|(m, _)| m[&48].parse().unwrap())
        .collect();
    let want: BTreeSet<u32> = view
        .iter()
        .filter(|(_, i)| i.status == InstrumentStatus::Expired)
        .map(|(id, _)| id.0)
        .collect();
    assert!(!want.is_empty(), "the run expires instruments");
    assert_eq!(expired, want);
}
