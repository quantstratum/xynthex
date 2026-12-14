//! XM4-11b end to end on the real core (release gate, in the `rm3`
//! binary): the live liquidation of `live_liquidation.rs` with a FIX
//! session open on the liquidated account beside the registry session that
//! sends the account's recorded orders. Every message the FIX client reads
//! validates against the published dictionary; the liquidation reaches it
//! as `U3` `Started` and `Ended` with the outcome, the venue's plan orders
//! as `8`s with `ClOrdID L<n>` and `OwnerSession 0`, and, without the fund,
//! the account's ADL closes as `8`s with the ADL fields. After the run a
//! `U1` from 1 replays the same reports from the account's store.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use xynthex_core::exchange::CoreInput;
use xynthex_core::orders::{OrderCommand, Owner};
use xynthex_core::sessions::ExternalAccount;
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::scheduler::{
    Afap, ClockMode, HubGone, HubSink, IngressClock, IngressLimits, Paced, RunResults,
    ScriptedWall, Slowed, Speed, Trace, Wait, WallNanos,
};
use xynthex_fix::inbound::Listed;
use xynthex_fix::{FixConfig, FixEdge, Listing, ViewSource};
use xynthex_gateway::hub::{InlineHub, VenueOutputs};
use xynthex_gateway::{
    Authenticated, Credentials, GatewaySession, LogonOutcome, PendingLogon, Registry, RequestRef,
};
use xynthex_scenarios::rfull::{LEVERED, RFullConfig, run_with_ingress_and_hub, run_with_mode};
use xynthex_types::{AccountId, BaseQ, CashQ, Decimal, FeedId, InstrumentId, SimTime};

const ACCOUNT: AccountId = AccountId(LEVERED);
const COMP: &str = "LIQCLIENT";

type Msg = BTreeMap<u32, String>;

/// The instruments listed so far, learnt from the committed outputs before
/// the hub routes them, so the FIX edge's catalog knows every instrument a
/// record names.
#[derive(Clone, Default)]
struct Catalog(Arc<Mutex<BTreeMap<InstrumentId, Listed>>>);

impl ViewSource for Catalog {
    fn listed(&self, _feed: u32) -> Listing {
        Listing::Released(self.0.lock().unwrap().clone())
    }
}

/// The inline hub, with the listings noted for the catalog first.
struct Noting {
    inline: InlineHub,
    catalog: Catalog,
}

impl<O: VenueOutputs + Clone> HubSink<O> for Noting {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        HubSink::<O>::dispatched(&mut self.inline, trace, seq)
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[O]) -> Result<(), HubGone> {
        {
            let mut listed = self.catalog.0.lock().unwrap();
            for o in outputs {
                if let VenueOutput::Listed(spec, ..) = o.venue_output() {
                    let s = spec.spec();
                    listed.insert(
                        s.id,
                        Listed {
                            id: s.id,
                            symbol: s.symbol.clone(),
                            tick: s.tick,
                        },
                    );
                }
            }
        }
        self.inline.committed(seq, t, outputs)
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        HubSink::<O>::released(&mut self.inline, feed, seq, t)
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        HubSink::<O>::sealed(&mut self.inline, results)
    }
}

/// The order sender: a registry session pushing the recorded orders as
/// simulated time reaches them, once the FIX session is open.
struct Edge<M> {
    inner: M,
    registry: Arc<Registry>,
    auth: Option<Authenticated>,
    pending: Option<PendingLogon>,
    session: Option<GatewaySession>,
    orders: VecDeque<(SimTime, OrderCommand)>,
    fix_open: Arc<AtomicBool>,
    since: Option<std::time::Instant>,
}

impl<M> Edge<M> {
    fn step(&mut self, t: SimTime) {
        // The FIX session opens first (on its own runtime): the run waits
        // for it in wall time, bounded.
        if !self.fix_open.load(Ordering::SeqCst) {
            let since = *self.since.get_or_insert_with(std::time::Instant::now);
            assert!(
                since.elapsed() < Duration::from_secs(20),
                "the FIX session did not open"
            );
            std::thread::sleep(Duration::from_millis(1));
            return;
        }
        if let Some(auth) = self.auth.take() {
            self.pending = Some(self.registry.logon(auth, Some(false)).unwrap());
        }
        if let Some(p) = &self.pending
            && let Some(outcome) = p.try_answer()
        {
            self.pending = None;
            match outcome {
                LogonOutcome::Opened(s) => self.session = Some(s),
                other => panic!("the logon failed: {other:?}"),
            }
        }
        let Some(session) = &self.session else {
            return;
        };
        while self.orders.front().is_some_and(|(at, _)| *at <= t) {
            let (_, command) = self.orders.pop_front().unwrap();
            session.command(command, RequestRef::default()).unwrap();
        }
        let _ = session.reports().drain();
    }
}

impl<M: ClockMode> ClockMode for Edge<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.step(t);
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
    /// Writes one message with the next `MsgSeqNum`; `Err` once the edge
    /// has closed the connection.
    async fn send(&self, msg_type: &str, body: &[(u32, String)]) -> std::io::Result<()> {
        let mut io = self.io.lock().await;
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        io.write_all(&frame(msg_type, seq, body)).await
    }
}

/// Reads frames into `out` until the stream ends; each application message
/// is validated against the published dictionary. A `TestRequest (1)` is
/// answered with its `Heartbeat (0)`, as a FIX client must (12.3): on a
/// slow host the run outlasts `HeartBtInt`, and a client that stays silent
/// is closed by the edge for a heartbeat timeout.
async fn read_all(
    mut io: tokio::io::ReadHalf<DuplexStream>,
    out: Arc<Mutex<Vec<Msg>>>,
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
            out.lock().unwrap().push(m);
        }
        match io.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The FIX variant of the live liquidation; `covered` as in
/// [`RFullConfig::rm3_liquidation`]. Returns what the FIX client read live
/// and in the `U1` replay after the run.
fn fix_live_liquidation(covered: bool) -> (Vec<Msg>, Vec<Msg>) {
    let mut variant = RFullConfig::rm3_liquidation(6, covered);
    variant.measured = xynthex_types::SimDuration(7 * xynthex_scenarios::rfull::RM3_DAY.0);
    let levered = variant.levered.expect("the variant's leveraged account");
    let plain = run_with_mode(&variant, &mut Afap, true);
    let orders: VecDeque<(SimTime, OrderCommand)> = plain
        .recorded
        .as_ref()
        .unwrap()
        .iter()
        .filter_map(|(_, key, input)| match input {
            VenueInput::Order(CoreInput::Order(c)) => {
                let owner = match c {
                    OrderCommand::New(o) => o.owner,
                    OrderCommand::Cancel(o) => o.owner,
                    OrderCommand::Replace(o) => o.owner,
                };
                (owner == Owner::Agent(xynthex_types::AgentId(LEVERED))).then_some((key.t, *c))
            }
            _ => None,
        })
        .collect();
    let mut cfg = variant.clone();
    cfg.levered = None;
    cfg.external = vec![ExternalAccount {
        account: ACCOUNT,
        cash: CashQ(levered.endowment),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 2,
        cancel_on_disconnect: false,
        feed: FeedId(0),
    }];
    let (mut ingress, registry) = Registry::with_ingress(
        IngressLimits::default(),
        cfg.start,
        (),
        cfg.external.clone(),
    );
    let credentials = Arc::new(Credentials::new([(ACCOUNT, b"pw".to_vec())]).unwrap());
    let catalog = Catalog::default();
    let config = FixConfig {
        target_comp_id: "XYNTHEX".to_owned(),
        // Two CompIDs for the two sessions; the second is the registry
        // session's, which never logs on over FIX.
        comp_ids: BTreeMap::from([(COMP.to_owned(), ACCOUNT), ("LIQSPARE".to_owned(), ACCOUNT)]),
        open_wait: Duration::from_secs(10),
        max_heartbeat_secs: xynthex_fix::DEFAULT_MAX_HEARTBEAT_SECS,
        max_connections: 2,
        cash_decimals: 6,
        xyz_quantum: "0.0001".to_owned(),
    };
    let fix = Arc::new(
        FixEdge::new(
            Arc::clone(&registry),
            Arc::clone(&credentials),
            config,
            Arc::new(catalog.clone()),
        )
        .unwrap(),
    );

    // The FIX client, on its own runtime.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (client, server) = tokio::io::duplex(1 << 20);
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
    let fix_open = Arc::new(AtomicBool::new(false));
    {
        let heard = Arc::clone(&heard);
        let fix_open = Arc::clone(&fix_open);
        let logon = [
            (98, "0".into()),
            (108, "30".into()),
            (141, "Y".into()),
            (553, ACCOUNT.0.to_string()),
            (554, "pw".into()),
        ];
        rt.block_on(async {
            writer.send("A", &logon).await.unwrap();
        });
        rt.spawn(async move {
            loop {
                if heard.lock().unwrap().iter().any(|m| m[&35] == "A") {
                    fix_open.store(true, Ordering::SeqCst);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
    }

    let auth = credentials.authenticate(ACCOUNT, b"pw").unwrap();
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(1_000)).unwrap(), cfg.start)
        .with_signal(ingress.signal());
    let mut edge = Edge {
        inner: Slowed {
            inner: paced,
            script,
            cost: 1,
        },
        registry: Arc::clone(&registry),
        auth: Some(auth),
        pending: None,
        session: None,
        orders,
        fix_open,
        since: None,
    };
    let mut hub = Noting {
        inline: InlineHub::new(Arc::clone(&registry)),
        catalog,
    };
    let live = run_with_ingress_and_hub(&cfg, &mut edge, &mut ingress, &mut hub);
    assert!(live.results.is_some(), "the run completes");
    assert!(edge.orders.is_empty(), "every recorded order was pushed");

    // Recover from 1. No wait for the live reports first: a replayed
    // message is told apart by its `AccountReportReqID`, not by when it
    // arrived.
    rt.block_on(async {
        writer
            .send("U1", &[(20003, "liq".into()), (20004, "1".into())])
            .await
            .expect("the session is open after the run");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let done = heard
                .lock()
                .unwrap()
                .iter()
                .any(|m| m[&35] == "U2" && m.get(&20005).map(String::as_str) == Some("1"));
            if done {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "the U1 answer");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The Logout ends the session; the edge closing first is expected
        // here, so a failed write is not an error.
        let _ = writer.send("5", &[]).await;
        drop(writer);
        let _ = tokio::time::timeout(Duration::from_secs(20), served).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reader).await;
    });
    let all = heard.lock().unwrap().clone();
    let replayed = |m: &Msg| m.get(&20003).map(String::as_str) == Some("liq");
    let live: Vec<Msg> = all.iter().filter(|m| !replayed(m)).cloned().collect();
    let replay: Vec<Msg> = all.iter().filter(|m| replayed(m)).cloned().collect();
    (live, replay)
}

fn u3<'a>(heard: &'a [Msg], status: &str) -> Vec<&'a Msg> {
    heard
        .iter()
        .filter(|m| m[&35] == "U3" && m[&20008] == status)
        .collect()
}

#[test]
#[ignore = "release gate: make gate"]
fn fix_u3_liquidation_live_on_the_core() {
    let (live, replay) = fix_live_liquidation(true);
    let started = u3(&live, "0");
    let ended = u3(&live, "1");
    assert!(!started.is_empty(), "a Started U3");
    assert_eq!(
        ended.last().map(|m| m[&20009].as_str()),
        Some("ClosedCovered"),
        "{ended:?}"
    );
    for m in started.iter().chain(&ended) {
        assert_eq!(
            (m[&1].as_str(), m[&20006].as_str()),
            (ACCOUNT.0.to_string().as_str(), "0")
        );
        assert_eq!(m[&60].len(), "19700101-00:00:00.000000000".len());
    }
    // fix_8_liquidation_order: the plan's orders, the venue's (`L<n>`).
    let venue: Vec<&Msg> = live
        .iter()
        .filter(|m| m[&35] == "8" && m.get(&11).is_some_and(|c| c.starts_with('L')))
        .collect();
    assert!(!venue.is_empty(), "the plan's orders reached the session");
    assert!(venue.iter().all(|m| m[&20006] == "0"));
    // The replay shows the same U3s, with PossResend and the request.
    let replayed_u3: Vec<&Msg> = replay.iter().filter(|m| m[&35] == "U3").collect();
    assert_eq!(replayed_u3.len(), started.len() + ended.len());
    assert!(
        replayed_u3
            .iter()
            .all(|m| m[&97] == "Y" && m[&20003] == "liq")
    );
}

#[test]
#[ignore = "release gate: make gate"]
fn fix_8_adl_live_on_the_core() {
    let (live, _) = fix_live_liquidation(false);
    let ended = u3(&live, "1");
    assert_eq!(
        ended.last().map(|m| m[&20009].as_str()),
        Some("ClosedByAdl"),
        "{ended:?}"
    );
    let adl: Vec<&Msg> = live
        .iter()
        .filter(|m| m[&35] == "8" && m.contains_key(&20010))
        .collect();
    assert!(
        !adl.is_empty(),
        "the account's ADL closes reached the session"
    );
    for m in &adl {
        assert_eq!(
            (
                m[&150].as_str(),
                m[&37].as_str(),
                m[&58].as_str(),
                m[&20006].as_str()
            ),
            ("F", "NONE", "AutoDeleverage", "0"),
            "{m:?}"
        );
        assert!(!m.contains_key(&31), "no LastPx");
        assert_eq!(m[&32], m[&20010]);
    }
}
