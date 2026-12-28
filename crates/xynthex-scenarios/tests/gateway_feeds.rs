//! XM4-09, third part: declared external feeds and their releases
//! (`docs/design/gateway.md` 6.2, 13.2). I17 with a fixed and a drawn
//! latency; sets that grow with listings; the tape unchanged by the feeds;
//! the feeds recorded in the R-FULL manifest (version 5); `EveryDelta`
//! only.

use std::collections::BTreeSet;
use xynthex_driver::external::{EXTERNAL_FEED_OWNER, ExternalFeed, ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, Latency, LatencyModel};
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_kernels::rng::Domain;
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_hub, run_with_options};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA, RFULL_CONFIG_SCHEMA_FEEDS, fingerprint_input, rfull_config_of,
    rfull_manifest,
};
use xynthex_types::{InstrumentId, SimDuration, SimTime};

const MS: u64 = 1_000_000;

#[derive(Default)]
struct Recording {
    committed: Vec<(u64, SimTime, Vec<Out>)>,
    releases: Vec<(u32, u64, SimTime)>,
}

impl HubSink<Out> for Recording {
    fn dispatched(&mut self, _trace: Trace, _seq: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.committed.push((seq, t, outputs.to_vec()));
        Ok(())
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.releases.push((feed, seq, t));
        Ok(())
    }
    fn sealed(&mut self, _results: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

fn feeds() -> Vec<ExternalFeedSpec> {
    vec![
        ExternalFeedSpec {
            id: 1,
            set: FeedSet::Listed,
            latency: LatencyModel::Fixed(SimDuration(3 * MS)),
            conflation: Conflation::EveryDelta,
        },
        ExternalFeedSpec {
            id: 2,
            set: FeedSet::Listed,
            latency: LatencyModel::Exponential {
                floor: SimDuration(MS),
                mean: SimDuration(4 * MS),
            },
            conflation: Conflation::EveryDelta,
        },
        ExternalFeedSpec {
            id: 3,
            set: FeedSet::Fixed(BTreeSet::from([InstrumentId(0)])),
            latency: LatencyModel::Fixed(SimDuration(0)),
            conflation: Conflation::EveryDelta,
        },
    ]
}

/// I17: each feed's releases are the schedule `max(t + latency, previous)`
/// of the inputs that carry its outputs, in seq order, whatever the
/// latency; the tape is the run's without feeds.
#[test]
fn releases_follow_the_feed_schedule_and_leave_the_tape() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    cfg.external_feeds = feeds();
    let mut sink = Recording::default();
    let live = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sink);
    assert_eq!(live.tape.input_hash, plain.tape.input_hash);
    assert_eq!(live.tape.output_hash, plain.tape.output_hash);
    let end = live.results.unwrap().final_t.unwrap();
    for spec in feeds() {
        // The schedule from the committed outputs alone, without
        // `ExternalFeed` (probe P7): each feed input's
        // instant `max(t + d, previous instant)`, one draw per feed input on
        // the feed's own stream, then one release per instant carrying the
        // last input that landed on it.
        let mut filter = FeedFilter::new(&spec.set);
        let mut latency = Latency::new(
            spec.latency,
            cfg.seed,
            Domain::LAT_MD,
            EXTERNAL_FEED_OWNER | spec.id,
        );
        let mut expected: Vec<(u64, SimTime)> = Vec::new();
        let mut prev: Option<SimTime> = None;
        for (seq, t, outputs) in &sink.committed {
            let mut any = false;
            for o in outputs {
                any |= filter.admit(&o.0);
            }
            if !any {
                continue;
            }
            let d = latency.draw().unwrap();
            let at = prev.map_or(SimTime(t.0 + d.0), |p| SimTime(t.0 + d.0).max(p));
            prev = Some(at);
            match expected.last_mut() {
                Some(last) if last.1 == at => last.0 = *seq,
                _ => expected.push((*seq, at)),
            }
        }
        // Releases dispatched before the run's last input are all there;
        // later ones were pending at the stop and never dispatched.
        let got: Vec<(u64, SimTime)> = sink
            .releases
            .iter()
            .filter(|(f, ..)| *f == spec.id)
            .map(|(_, seq, t)| (*seq, *t))
            .collect();
        let expected: Vec<(u64, SimTime)> =
            expected.into_iter().filter(|(_, at)| *at <= end).collect();
        assert_eq!(got.len(), expected.len(), "feed {}", spec.id);
        assert_eq!(got, expected, "feed {}", spec.id);
        // One release per instant: instants and seqs strictly increase.
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1));
        assert!(
            got.len() > 10,
            "feed {} released {} times",
            spec.id,
            got.len()
        );
        if spec.id == 1 {
            // A growing set: options listed by the run joined the feed.
            assert!(filter.members().len() > 100, "{}", filter.members().len());
        }
    }
    // The drawn latency is drawn: not always its floor.
    let committed_t = |seq: u64| sink.committed[usize::try_from(seq - 1).unwrap()].1;
    assert!(
        sink.releases
            .iter()
            .filter(|(f, ..)| *f == 2)
            .any(|(_, seq, t)| t.0 > committed_t(*seq).0 + MS)
    );
}

#[test]
fn external_feeds_are_recorded_in_the_manifest() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA);
    cfg.external_feeds = feeds();
    let m = rfull_manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(m.initial_config.version, RFULL_CONFIG_SCHEMA_FEEDS);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
}

#[test]
fn an_external_feed_must_be_every_delta() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    let mut feeds = feeds();
    feeds[0].conflation = Conflation::TopOfBook {
        interval: SimDuration(MS),
    };
    cfg.external_feeds = feeds;
    assert_eq!(cfg.validate(), Err("external_feeds"));
    cfg.external_feeds = vec![feeds_dup(), feeds_dup()];
    assert_eq!(cfg.validate(), Err("external_feeds"));
}

/// An external account's feed is checked against the declared external
/// feeds before any constructor (XM4-09c, coordinator decision): a feed
/// that is not declared is refused with `external.feed`; a run that
/// declares no feed (R-FULL version 4, XM4-07b) is not checked, so its run
/// files still read.
#[test]
fn an_external_accounts_feed_must_be_declared() {
    use xynthex_core::sessions::ExternalAccount;
    use xynthex_types::{AccountId, BaseQ, CashQ, FeedId};
    let account = |feed| ExternalAccount {
        account: AccountId(100),
        cash: CashQ(10_000_000_000_000),
        base: BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(feed),
    };
    let mut cfg = RFullConfig::seconds(7, 1);
    cfg.external = vec![account(9)];
    assert_eq!(cfg.validate(), Ok(()), "version 4: no feed declared");
    cfg.external_feeds = feeds();
    assert_eq!(cfg.validate(), Err("external.feed"));
    cfg.external = vec![account(2)];
    assert_eq!(cfg.validate(), Ok(()));
}

fn feeds_dup() -> ExternalFeedSpec {
    ExternalFeedSpec {
        id: 9,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(0)),
        conflation: Conflation::EveryDelta,
    }
}

// ---- The hub's released views (13.2), I19, I13 and I29 ----

use std::collections::BTreeMap;
use std::sync::Arc;
use xynthex_core::orders::Side;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::external::FeedFilter;
use xynthex_gateway::feeds::{COLLATERAL_HELD, MdMessage, TRADES_KEPT};
use xynthex_gateway::hub::{Hub, InlineHub};
use xynthex_gateway::outbound::{ConnectionKind, Outbound};
use xynthex_types::{Lots, Ticks};

type Book = BTreeMap<(InstrumentId, Side, Ticks), Lots>;

/// A client of one feed: what the released messages build.
#[derive(Default)]
struct Client {
    book: Book,
    defined: BTreeSet<InstrumentId>,
    inst_seq: BTreeMap<InstrumentId, u64>,
    def_seq: u64,
    marks: BTreeMap<InstrumentId, xynthex_core::reference::MarkEvent>,
    /// Every trade heard, per instrument (a client from the start only).
    trades: BTreeMap<InstrumentId, Vec<xynthex_core::outputs::Trade>>,
    funding: BTreeMap<InstrumentId, xynthex_core::funding::FundingRecord>,
    expired: BTreeSet<InstrumentId>,
    ref_seq: u64,
    reference: RefValues,
    /// Joined from a snapshot: its trade history is the snapshot's.
    late: bool,
    checked: u32,
}

/// The reference values a feed carries (13.2): last index, the forward of
/// each unsettled expiry, every fixing, every settlement price.
#[derive(Debug, Default, PartialEq)]
struct RefValues {
    index: Option<xynthex_core::reference::IndexEvent>,
    forwards: BTreeMap<SimTime, xynthex_core::venue::ForwardEvent>,
    fixings: Vec<xynthex_core::reference::Fixing>,
    settlements: BTreeMap<SimTime, xynthex_types::Decimal>,
}

impl Client {
    fn ref_next(&mut self, seq: u64) {
        assert_eq!(seq, self.ref_seq + 1, "refSeq gap");
        self.ref_seq = seq;
    }
    fn next(&mut self, id: InstrumentId, seq: u64) {
        let last = self.inst_seq.entry(id).or_insert(0);
        assert_eq!(seq, *last + 1, "instSeq gap on {id:?}");
        *last = seq;
    }
    fn apply(&mut self, m: &MdMessage) {
        match m {
            MdMessage::Definition { def_seq, spec, .. } => {
                assert_eq!(*def_seq, self.def_seq + 1, "defSeq gap");
                self.def_seq = *def_seq;
                self.defined.insert(spec.spec().id);
            }
            MdMessage::Status {
                def_seq,
                instrument,
                status,
                ..
            } => {
                assert_eq!(*def_seq, self.def_seq + 1, "defSeq gap");
                self.def_seq = *def_seq;
                assert_eq!(*status, xynthex_core::router::InstrumentStatus::Expired);
                self.expired.insert(*instrument);
            }
            MdMessage::BookDelta {
                inst_seq,
                instrument,
                levels,
                queues,
            } => {
                // ADR 0032: each level's orders sum to its quantity.
                assert_eq!(levels.len(), queues.len());
                for ((side, price, qty), queue) in levels.iter().zip(queues) {
                    let sum: u64 = queue.iter().map(|o| o.qty.0).sum();
                    assert_eq!(sum, qty.0, "{instrument} {side:?} {price:?}");
                }
                assert!(
                    self.defined.contains(instrument),
                    "a delta before its definition"
                );
                self.next(*instrument, *inst_seq);
                for (side, price, qty) in levels {
                    let key = (*instrument, *side, *price);
                    if qty.0 == 0 {
                        self.book.remove(&key);
                    } else {
                        self.book.insert(key, *qty);
                    }
                }
            }
            MdMessage::Trade {
                inst_seq, trade, ..
            } => {
                self.next(trade.instrument, *inst_seq);
                self.trades
                    .entry(trade.instrument)
                    .or_default()
                    .push(*trade);
            }
            MdMessage::Mark { inst_seq, mark, .. } => {
                self.next(mark.instrument, *inst_seq);
                self.marks.insert(mark.instrument, *mark);
            }
            MdMessage::Funding {
                inst_seq, funding, ..
            } => {
                self.next(funding.instrument, *inst_seq);
                self.funding.insert(funding.instrument, funding.clone());
            }
            MdMessage::Index { ref_seq, index, .. } => {
                self.ref_next(*ref_seq);
                self.reference.index = Some(*index);
            }
            MdMessage::Forward {
                ref_seq, forward, ..
            } => {
                self.ref_next(*ref_seq);
                self.reference.forwards.insert(forward.expiry, *forward);
            }
            MdMessage::Fixing {
                ref_seq, fixing, ..
            } => {
                self.ref_next(*ref_seq);
                self.reference.fixings.push(*fixing);
            }
            MdMessage::Settlement {
                ref_seq,
                expiry,
                price,
                ..
            } => {
                self.ref_next(*ref_seq);
                self.reference.settlements.insert(*expiry, *price);
                self.reference.forwards.remove(expiry);
            }
            _ => {}
        }
    }
}

/// The feed's view at `seq` from the committed outputs alone: an
/// independent reading of 13.2.
#[derive(Default)]
struct Reference {
    book: Book,
    defined: BTreeSet<InstrumentId>,
    marks: BTreeMap<InstrumentId, xynthex_core::reference::MarkEvent>,
    trades: BTreeMap<InstrumentId, Vec<xynthex_core::outputs::Trade>>,
    funding: BTreeMap<InstrumentId, xynthex_core::funding::FundingRecord>,
    expired: BTreeSet<InstrumentId>,
    values: RefValues,
}

fn reference(
    spec: &ExternalFeedSpec,
    committed: &[(u64, SimTime, Vec<Out>)],
    seq: u64,
) -> Reference {
    let mut filter = FeedFilter::new(&spec.set);
    let mut r = Reference::default();
    for (_, _, outputs) in committed.iter().take_while(|(s, ..)| *s <= seq) {
        for o in outputs {
            if !filter.admit(&o.0) {
                continue;
            }
            match &o.0 {
                VenueOutput::Listed(spec, ..) => {
                    r.defined.insert(spec.spec().id);
                }
                VenueOutput::Core(CoreOutput::Level(d)) if r.defined.contains(&d.instrument) => {
                    let key = (d.instrument, d.side, d.price);
                    if d.qty.0 == 0 {
                        r.book.remove(&key);
                    } else {
                        r.book.insert(key, d.qty);
                    }
                }
                VenueOutput::Core(CoreOutput::Trade(t)) if r.defined.contains(&t.instrument) => {
                    r.trades.entry(t.instrument).or_default().push(*t);
                }
                VenueOutput::Mark(m) if r.defined.contains(&m.instrument) => {
                    r.marks.insert(m.instrument, *m);
                }
                VenueOutput::Funding(f) if r.defined.contains(&f.instrument) => {
                    r.funding.insert(f.instrument, f.clone());
                }
                VenueOutput::Index(i) => r.values.index = Some(*i),
                VenueOutput::Forward(f) if !r.values.settlements.contains_key(&f.expiry) => {
                    r.values.forwards.insert(f.expiry, *f);
                }
                VenueOutput::Fixing(f) => r.values.fixings.push(*f),
                VenueOutput::Expiry(e) => {
                    r.values.settlements.insert(e.expiry, e.price);
                    r.values.forwards.remove(&e.expiry);
                    for st in &e.settlements {
                        if r.defined.contains(&st.instrument) {
                            r.expired.insert(st.instrument);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    r
}

/// The inline hub with feeds, a subscriber per feed (one never drained),
/// and the committed outputs kept for the reference.
struct Harness {
    inline: InlineHub,
    rec: Recording,
    live: Vec<(u32, Outbound<Arc<MdMessage>>, Client)>,
    stalled: Outbound<Arc<MdMessage>>,
    late: Option<(u32, Outbound<Arc<MdMessage>>, Client)>,
    releases: u32,
}

impl HubSink<Out> for Harness {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        HubSink::<Out>::dispatched(&mut self.inline, trace, seq)
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.rec.committed(seq, t, outputs)?;
        self.inline.committed(seq, t, outputs)
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        self.rec.released(feed, seq, t)?;
        HubSink::<Out>::released(&mut self.inline, feed, seq, t)?;
        self.releases += 1;
        // A late subscriber joins between two releases of feed 1, from a
        // snapshot of the released view.
        if self.releases == 100 && self.late.is_none() {
            let q = Outbound::new(ConnectionKind::Subscriber, 1 << 20, || {});
            let snap = self
                .inline
                .hub_mut()
                .feed_mut(1)
                .unwrap()
                .subscribe(q.clone())
                .unwrap();
            let mut c = Client::default();
            for (id, inst) in &snap.instruments {
                c.defined.insert(*id);
                c.inst_seq.insert(*id, inst.inst_seq);
                for ((side, price), qty) in &inst.levels {
                    c.book.insert((*id, *side, *price), *qty);
                }
            }
            c.def_seq = snap.def_seq;
            c.ref_seq = snap.ref_seq;
            c.late = true;
            for (id, inst) in &snap.instruments {
                if let Some(x) = &inst.funding {
                    c.funding.insert(*id, x.clone());
                }
                if inst.status == xynthex_core::router::InstrumentStatus::Expired {
                    c.expired.insert(*id);
                }
            }
            self.late = Some((1, q, c));
        }
        let all = self
            .live
            .iter_mut()
            .chain(self.late.iter_mut())
            .filter(|(f, ..)| *f == feed);
        for (f, q, client) in all {
            for m in q.drain() {
                client.apply(&m);
                if let MdMessage::ReleaseEnd { feed_seq, .. } = *m {
                    assert_eq!(feed_seq, seq);
                    let spec = feeds().into_iter().find(|s| s.id == *f).unwrap();
                    let r = reference(&spec, &self.rec.committed, seq);
                    assert_eq!(client.book, r.book, "feed {f} book at release {seq}");
                    assert_eq!(client.defined, r.defined, "feed {f} instruments at {seq}");
                    for (id, m) in &client.marks {
                        assert_eq!(r.marks.get(id), Some(m), "feed {f} mark at {seq}");
                    }
                    for (id, x) in &client.funding {
                        assert_eq!(r.funding.get(id), Some(x), "feed {f} funding at {seq}");
                    }
                    assert_eq!(client.expired, r.expired, "feed {f} statuses at {seq}");
                    if !client.late {
                        assert_eq!(client.trades, r.trades, "feed {f} trades at {seq}");
                        assert_eq!(client.reference, r.values, "feed {f} reference at {seq}");
                    }
                    client.checked += 1;
                }
            }
        }
        Ok(())
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        HubSink::<Out>::sealed(&mut self.inline, results)
    }
}

/// I19 and the content of 13.2: at every release end, each subscriber's
/// state, from the start or from a snapshot, equals the feed's view
/// rebuilt from the committed outputs up to the released `seq`; and a
/// subscriber that never reads is dropped without touching the tape
/// (I13).
#[test]
fn subscribers_see_the_released_view_and_a_stalled_one_changes_nothing() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    let mut hub = Hub::without_sessions()
        .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let mut live = Vec::new();
    for spec in feeds() {
        let q = Outbound::new(ConnectionKind::Subscriber, 1 << 20, || {});
        let _ = hub.feed_mut(spec.id).unwrap().subscribe(q.clone());
        live.push((spec.id, q, Client::default()));
    }
    let stalled = Outbound::new(ConnectionKind::Subscriber, 16, || {});
    let _ = hub.feed_mut(1).unwrap().subscribe(stalled.clone());
    let mut h = Harness {
        inline: InlineHub::of(hub),
        rec: Recording::default(),
        live,
        stalled,
        late: None,
        releases: 0,
    };
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut h);
    assert_eq!(run.tape.input_hash, plain.tape.input_hash);
    assert_eq!(run.tape.output_hash, plain.tape.output_hash);
    for (f, _, c) in &h.live {
        assert!(c.checked > 10, "feed {f} checked {} releases", c.checked);
    }
    // L1: a settled expiry keeps no fixings in the view.
    for (f, ..) in &h.live {
        let st = h.inline.hub().feed(*f).unwrap().state();
        assert!(
            !st.settlements.is_empty() || *f != 1,
            "feed 1 saw a settlement"
        );
        assert!(
            st.fixings.keys().all(|e| !st.settlements.contains_key(e)),
            "feed {f}"
        );
    }
    // The client's extra reads are not vacuous.
    let heard = |f: &dyn Fn(&Client) -> bool| h.live.iter().any(|(_, _, c)| f(c));
    assert!(
        heard(&|c| c.trades.values().any(|t| !t.is_empty())),
        "trades"
    );
    assert!(heard(&|c| !c.funding.is_empty()), "funding");
    assert!(heard(&|c| !c.expired.is_empty()), "statuses");
    assert!(heard(&|c| c.reference.index.is_some()), "index");
    assert!(heard(&|c| !c.reference.fixings.is_empty()), "fixings");
    assert!(
        heard(&|c| !c.reference.settlements.is_empty()),
        "settlements"
    );
    assert!(heard(&|c| c.ref_seq > 0), "refSeq");
    let (_, _, late) = h.late.as_ref().expect("the late subscriber");
    assert!(late.checked > 10);
    assert_eq!(
        h.stalled.state(),
        xynthex_gateway::outbound::OutboundState::Dropped
    );
    // The released view lags the at-commit replica: feed 1 has a latency.
    assert!(h.rec.releases.iter().any(|(f, s, t)| *f == 1 && t.0 > h.rec.committed[usize::try_from(*s - 1).unwrap()].1.0));
}

/// I29 at the hub API: a collateral view waits for its account's feed to
/// release every earlier input with feed outputs; a quiet feed lets it go
/// at once; held views are a bounded FIFO; at the seal they are dropped.
#[test]
fn held_collateral_views_follow_their_feed() {
    use xynthex_gateway::feeds::HeldViews;
    let account = xynthex_types::AccountId(7);
    let view = |seq: u64| {
        VenueOutput::Collateral(xynthex_core::ledger::collateral::CollateralView {
            account,
            cash_usdc: i128::from(seq),
            xyz: 0,
            equity: 0,
            collateral: 0,
            im: 0,
            mm: 0,
            state: xynthex_core::ledger::collateral::AccountState::Healthy,
            debt: 0,
        })
    };
    let mut held = HeldViews::new([(account, 1)], 2);
    let q = Outbound::new(ConnectionKind::Subscriber, 64, || {});
    held.subscribe(account, q.clone());
    // Feed 1 has input 4 unreleased: the views of 5 and 6 wait.
    held.on_committed(5, SimTime(5), [&view(5)]);
    held.on_committed(6, SimTime(6), [&view(6)]);
    assert!(held.release(|_| Some(Some(4))).is_empty());
    assert_eq!(held.held(account), 2);
    // A third overflows the FIFO of two: the oldest goes, counted.
    held.on_committed(7, SimTime(7), [&view(7)]);
    assert_eq!(held.dropped(account), 1);
    // Feed 1 releases through 6: the views of 6 go, 7 waits on input 7.
    let sent = held.release(|_| Some(Some(7)));
    assert_eq!(sent.iter().map(|h| h.seq).collect::<Vec<_>>(), [6]);
    // A quiet feed (nothing pending) releases at once, in seq order.
    let sent = held.release(|_| Some(None));
    assert_eq!(sent.iter().map(|h| h.seq).collect::<Vec<_>>(), [7]);
    assert_eq!(q.drain().iter().map(|h| h.seq).collect::<Vec<_>>(), [6, 7]);
    // The equity curve (XM8-16): one point per simulated second, the last
    // view of it (6 and 7 share second 0).
    let curve = held.equity_history(account);
    assert_eq!(curve.len(), 1);
    assert_eq!(curve[0].t, SimTime(7));
    // At the seal, held views are dropped.
    held.on_committed(9, SimTime(9), [&view(9)]);
    assert!(held.release(|_| Some(Some(8))).is_empty());
    held.seal();
    assert!(held.release(|_| Some(None)).is_empty());
}

/// A REST read: `View` answers the released view without subscribing, and
/// `None` for an unknown feed.
#[test]
fn a_view_request_reads_the_released_view() {
    use xynthex_gateway::hub::HubRequest;
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let (tx, rx) = std::sync::mpsc::sync_channel(2);
    hub.on_request(HubRequest::View {
        feed: 1,
        reply: tx.clone(),
    });
    hub.on_request(HubRequest::View {
        feed: 99,
        reply: tx,
    });
    let known = rx.recv().unwrap().expect("feed 1");
    assert_eq!(known.feed_seq, 0);
    assert!(rx.recv().unwrap().is_none());
    assert_eq!(hub.feed(1).unwrap().subscribers(), 0);
}

/// At the seal every subscriber gets one `Sealed` with the last release,
/// and nothing after it.
#[test]
fn subscribers_hear_the_seal() {
    use xynthex_driver::scheduler::{HubNotice, RunEnd, RunResults};
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let q = Outbound::new(ConnectionKind::Subscriber, 64, || {});
    let _ = hub.feed_mut(1).unwrap().subscribe(q.clone());
    hub.on_notice::<VenueOutput>(&HubNotice::Sealed {
        results: RunResults {
            end: RunEnd::Stopped {
                seq: 0,
                by_operator: false,
            },
            last_seq: 0,
            final_t: None,
        },
    });
    let got = q.drain();
    assert_eq!(got.len(), 1);
    assert!(matches!(
        *got[0],
        MdMessage::Sealed {
            feed_seq: 0,
            release_t: None
        }
    ));
    assert_eq!(hub.feed(1).unwrap().subscribers(), 0);
}

// ---- From the probes P1 to P6 ----

const EXT: xynthex_types::AccountId = xynthex_types::AccountId(100);

fn spec(id: u32, latency: LatencyModel) -> ExternalFeedSpec {
    ExternalFeedSpec {
        id,
        set: FeedSet::Listed,
        latency,
        conflation: Conflation::EveryDelta,
    }
}

fn collateral(account: xynthex_types::AccountId, n: u64) -> VenueOutput {
    VenueOutput::Collateral(xynthex_core::ledger::collateral::CollateralView {
        account,
        cash_usdc: i128::from(n),
        xyz: 0,
        equity: 0,
        collateral: 0,
        im: 0,
        mm: 0,
        state: xynthex_core::ledger::collateral::AccountState::Healthy,
        debt: 0,
    })
}

fn index_output(n: u64) -> VenueOutput {
    VenueOutput::Index(xynthex_core::reference::IndexEvent {
        t: SimTime(n),
        value: xynthex_types::Decimal::from(100),
        stale: false,
        stale_count: 0,
    })
}

/// M1 (P1): an account whose feed is not declared is refused when the hub
/// is built; with the feed declared its view waits for the feed's
/// release. Below the hub, a feed with no view releases nothing: the
/// account's views are held and dropped, never sent (fail closed).
#[test]
fn an_account_whose_feed_has_no_view_fails_closed() {
    use xynthex_driver::scheduler::HubNotice;
    use xynthex_gateway::feeds::{HeldCollateral, HeldViews};
    use xynthex_gateway::hub::{HubRequest, UndeclaredFeed};
    assert_eq!(
        Hub::without_sessions()
            .with_feeds(&[], [(EXT, 9)], TRADES_KEPT, COLLATERAL_HELD)
            .err(),
        Some(UndeclaredFeed {
            account: EXT,
            feed: 9
        })
    );
    let feeds = [spec(9, LatencyModel::Fixed(SimDuration(3 * MS)))];
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds, [(EXT, 9)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let q: Outbound<Arc<HeldCollateral>> = Outbound::new(ConnectionKind::Subscriber, 64, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: proof(EXT),
        queue: q.clone(),
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 1,
        t: SimTime(1),
        outputs: vec![index_output(1), collateral(EXT, 1)],
    });
    assert!(q.drain().is_empty(), "held until the feed releases input 1");
    hub.on_notice::<VenueOutput>(&HubNotice::Release {
        feed: 9,
        seq: 1,
        t: SimTime(1 + 3 * MS),
    });
    assert_eq!(q.drain().len(), 1);
    // A feed with no view: held, the FIFO drops the oldest, nothing goes.
    let mut held = HeldViews::new([(EXT, 9)], 2);
    let q = Outbound::new(ConnectionKind::Subscriber, 64, || {});
    held.subscribe(EXT, q.clone());
    for n in 1..=3 {
        held.on_committed(n, SimTime(n), [&collateral(EXT, n)]);
        assert!(held.release(|_| None).is_empty());
    }
    assert_eq!((held.held(EXT), held.dropped(EXT)), (2, 1));
    assert!(q.drain().is_empty());
}

/// I29 through a run, with a real external account and its declared feed
/// (P6): every held view delivered has no earlier committed input of the
/// feed unreleased, by an independent filter, and views are delivered (a
/// hub that never released, or released at commit, fails here).
struct I29 {
    inline: InlineHub,
    q: Outbound<Arc<xynthex_gateway::feeds::HeldCollateral>>,
    filter: FeedFilter,
    feed_inputs: Vec<u64>,
    released: u64,
    delivered: u64,
    violations: u64,
}

impl I29 {
    fn check(&mut self) {
        for h in self.q.drain() {
            self.delivered += 1;
            let need = self.feed_inputs.iter().rev().find(|s| **s <= h.seq);
            if need.is_some_and(|n| *n > self.released) {
                self.violations += 1;
            }
        }
    }
}

impl HubSink<Out> for I29 {
    fn dispatched(&mut self, trace: Trace, seq: u64) -> Result<(), HubGone> {
        HubSink::<Out>::dispatched(&mut self.inline, trace, seq)
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        let mut any = false;
        for o in outputs {
            any |= self.filter.admit(&o.0);
        }
        if any {
            self.feed_inputs.push(seq);
        }
        self.inline.committed(seq, t, outputs)?;
        self.check();
        Ok(())
    }
    fn released(&mut self, feed: u32, seq: u64, t: SimTime) -> Result<(), HubGone> {
        HubSink::<Out>::released(&mut self.inline, feed, seq, t)?;
        self.released = seq;
        self.check();
        Ok(())
    }
    fn sealed(&mut self, results: &RunResults) -> Result<(), HubGone> {
        HubSink::<Out>::sealed(&mut self.inline, results)
    }
}

#[test]
fn held_views_through_a_run_with_a_declared_account() {
    use xynthex_gateway::hub::HubRequest;
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external = vec![xynthex_core::sessions::ExternalAccount {
        account: EXT,
        cash: xynthex_types::CashQ(10_000_000_000_000),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(1),
    }];
    let feed = spec(
        1,
        LatencyModel::Exponential {
            floor: SimDuration(MS),
            mean: SimDuration(4 * MS),
        },
    );
    cfg.external_feeds = vec![feed.clone()];
    assert_eq!(cfg.validate_serve(), Ok(()));
    let accounts = cfg.external.iter().map(|e| (e.account, e.feed.0));
    let mut hub = Hub::without_sessions()
        .with_feeds(&cfg.external_feeds, accounts, TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let q = Outbound::new(ConnectionKind::Subscriber, 1 << 20, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: proof(EXT),
        queue: q.clone(),
    });
    let mut h = I29 {
        inline: InlineHub::of(hub),
        q,
        filter: FeedFilter::new(&feed.set),
        feed_inputs: Vec::new(),
        released: 0,
        delivered: 0,
        violations: 0,
    };
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut h);
    assert!(run.results.is_some());
    assert_eq!(h.violations, 0, "a view went out before its feed's release");
    assert!(h.delivered > 0, "views delivered: {}", h.delivered);
    // `serve` refuses external accounts with no declared feed.
    cfg.external_feeds.clear();
    assert_eq!(cfg.validate(), Ok(()), "a version 4 run still reads");
    assert_eq!(cfg.validate_serve(), Err("external_feeds"));
}

/// M2 (P2): latencies, the feed count and fixed sets are bounded.
#[test]
fn feed_settings_are_bounded() {
    use xynthex_driver::external::{
        ExternalFeedError, MAX_EXTERNAL_FEEDS, MAX_FEED_LATENCY, validate,
    };
    let over = SimDuration(MAX_FEED_LATENCY.0 + 1);
    for (latency, ok) in [
        (LatencyModel::Fixed(MAX_FEED_LATENCY), true),
        (LatencyModel::Fixed(SimDuration(u64::MAX)), false),
        (LatencyModel::Fixed(over), false),
        (
            LatencyModel::Exponential {
                floor: SimDuration(u64::MAX - 1),
                mean: SimDuration(4 * MS),
            },
            false,
        ),
        (
            LatencyModel::Exponential {
                floor: SimDuration(MS),
                mean: over,
            },
            false,
        ),
    ] {
        let got = validate(&[spec(1, latency)]);
        assert_eq!(got.is_ok(), ok, "{latency:?}");
        if !ok {
            assert_eq!(got, Err(ExternalFeedError::Latency(1)));
            let mut cfg = RFullConfig::seconds(7, 1);
            cfg.external_feeds = vec![spec(1, latency)];
            assert_eq!(cfg.validate(), Err("external_feeds"));
        }
    }
    let many: Vec<ExternalFeedSpec> = (0..=u32::try_from(MAX_EXTERNAL_FEEDS).unwrap())
        .map(|i| spec(i, LatencyModel::Fixed(SimDuration(MS))))
        .collect();
    assert_eq!(validate(&many[1..]), Ok(()));
    assert_eq!(validate(&many), Err(ExternalFeedError::Count));
    let mut empty = spec(1, LatencyModel::Fixed(SimDuration(MS)));
    empty.set = FeedSet::Fixed(BTreeSet::new());
    assert_eq!(validate(&[empty]), Err(ExternalFeedError::FixedSet(1)));
}

/// M2: a feed has one release per instant. Inputs whose releases land on
/// the same instant (clamped by the previous release, or a fixed latency
/// at one `t`) share one `FeedRelease`, which covers the last of them, so
/// at most `MAX_EXTERNAL_FEEDS` releases count toward
/// `class4_per_instant`, and the releases stay in seq order (I17).
#[test]
fn one_release_per_feed_and_instant() {
    let mut feed = ExternalFeed::new(&spec(1, LatencyModel::Fixed(SimDuration(5))), 7);
    let out = [index_output(1)];
    assert_eq!(
        feed.on_outputs(SimTime(10), 1, &out).unwrap(),
        Some(SimTime(15))
    );
    assert_eq!(feed.on_outputs(SimTime(10), 2, &out).unwrap(), None);
    assert_eq!(feed.release_seq(SimTime(15)), Some(2));
    assert_eq!(
        feed.on_outputs(SimTime(11), 3, &out).unwrap(),
        Some(SimTime(16))
    );
    feed.released(SimTime(15));
    assert_eq!(feed.release_seq(SimTime(15)), None);
    assert_eq!(feed.release_seq(SimTime(16)), Some(3));
}

/// M4 (P4) and L6: closed subscribers are pruned on subscribe, a feed takes
/// at most `MAX_SUBSCRIBERS`, an unknown feed and an undeclared account are
/// refused, and after the seal a feed subscriber gets `Sealed` at once and
/// an account view connection is closed.
#[test]
fn subscribers_are_pruned_capped_and_told_of_the_seal() {
    use xynthex_driver::scheduler::{HubNotice, RunEnd};
    use xynthex_gateway::feeds::{MAX_SUBSCRIBERS, SubscribeRefused};
    use xynthex_gateway::hub::HubRequest;
    use xynthex_gateway::outbound::OutboundState;
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(0)))];
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let subscribe = |hub: &mut Hub, feed: u32, q: &Outbound<Arc<MdMessage>>| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        hub.on_request(HubRequest::Subscribe {
            feed,
            queue: q.clone(),
            reply: tx,
        });
        rx.recv().unwrap()
    };
    for _ in 0..10_000 {
        let q = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        assert!(subscribe(&mut hub, 1, &q).is_ok());
        q.close();
    }
    assert!(
        hub.feed(1).unwrap().subscribers() <= 1,
        "closed queues pruned"
    );
    let live: Vec<_> = (0..MAX_SUBSCRIBERS)
        .map(|_| Outbound::new(ConnectionKind::Subscriber, 8, || {}))
        .collect();
    for q in &live {
        assert!(subscribe(&mut hub, 1, q).is_ok());
    }
    let extra = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    assert_eq!(
        subscribe(&mut hub, 1, &extra).err(),
        Some(SubscribeRefused::Full)
    );
    assert_eq!(
        subscribe(&mut hub, 2, &extra).err(),
        Some(SubscribeRefused::UnknownFeed)
    );
    // An undeclared account's view connection is closed at once.
    let other = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: proof(xynthex_types::AccountId(5)),
        queue: other.clone(),
    });
    assert_eq!(other.state(), OutboundState::Closed);
    let views = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: proof(EXT),
        queue: views.clone(),
    });
    assert_eq!(views.state(), OutboundState::Open);
    hub.on_notice::<VenueOutput>(&HubNotice::Sealed {
        results: RunResults {
            end: RunEnd::Stopped {
                seq: 0,
                by_operator: false,
            },
            last_seq: 0,
            final_t: None,
        },
    });
    assert_eq!(views.state(), OutboundState::Closed, "the seal closes it");
    let after = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    assert!(subscribe(&mut hub, 1, &after).is_ok());
    assert!(matches!(
        after.drain().as_slice(),
        [m] if matches!(**m, MdMessage::Sealed { .. })
    ));
    let late_views = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: proof(EXT),
        queue: late_views.clone(),
    });
    assert_eq!(late_views.state(), OutboundState::Closed);
}

/// P5: the threaded hub with feeds, a stalled subscriber and a small
/// notice queue leaves the tape as the run without feeds made it.
#[test]
fn the_threaded_hub_with_feeds_leaves_the_tape() {
    use xynthex_gateway::hub::{inbox, spawn};
    let mut cfg = RFullConfig::seconds(7, 2);
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    cfg.external_feeds = vec![
        spec(1, LatencyModel::Fixed(SimDuration(3 * MS))),
        spec(
            2,
            LatencyModel::Exponential {
                floor: SimDuration(MS),
                mean: SimDuration(4 * MS),
            },
        ),
    ];
    let mut hub = Hub::without_sessions()
        .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let stalled = Outbound::new(ConnectionKind::Subscriber, 16, || {});
    let _ = hub.feed_mut(1).unwrap().subscribe(stalled.clone());
    let (mut sink, _requests, notices) = inbox::<Out>(4, 4);
    let handle = spawn(notices, hub);
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sink);
    let hub = handle.join().unwrap();
    assert_eq!(run.tape.input_hash, plain.tape.input_hash);
    assert_eq!(run.tape.output_hash, plain.tape.output_hash);
    assert!(hub.feed(1).unwrap().state().feed_seq > 0);
    assert!(hub.feed(2).unwrap().state().feed_seq > 0);
}

/// The threaded hub: a subscription through the bounded request channel
/// while the run goes on gets a snapshot and then released messages from
/// the next release on; a subscriber that never reads is dropped; the tape
/// is the run's without a hub (I13).
#[test]
fn the_threaded_hub_answers_subscriptions_between_notices() {
    use xynthex_gateway::hub::{HubRequest, inbox, spawn};
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = feeds();
    let plain = run_with_options(&cfg, &mut Afap, false, HostOptions::BENCH);
    let (mut sender, req_tx, notices) = inbox::<Out>(64, 8);
    let hub = spawn(
        notices,
        Hub::without_sessions()
            .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
            .unwrap(),
    );
    let reader = Outbound::new(ConnectionKind::Subscriber, 1 << 22, || {});
    let stalled = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    let subscriber = {
        let (reader, stalled) = (reader.clone(), stalled.clone());
        std::thread::spawn(move || {
            // Mid run: wait until the hub has applied
            // a fair part of the run, through the request queue (the notice
            // queue of 64 keeps the driver from running far ahead).
            loop {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                if req_tx.try_send(HubRequest::Status { reply: tx }).is_ok() {
                    let status = rx.recv().unwrap();
                    assert!(status.sealed.is_none(), "the run ended before input 2,000");
                    if status.seq > 2_000 {
                        break;
                    }
                }
                std::thread::yield_now();
            }
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            req_tx
                .try_send(HubRequest::Subscribe {
                    feed: 1,
                    queue: reader,
                    reply: tx,
                })
                .unwrap();
            let snapshot = rx.recv().unwrap().expect("feed 1");
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            req_tx
                .try_send(HubRequest::Subscribe {
                    feed: 1,
                    queue: stalled,
                    reply: tx,
                })
                .unwrap();
            let _ = rx.recv().unwrap();
            snapshot
        })
    };
    let live = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sender);
    drop(sender);
    let hub = hub.join().unwrap();
    let snapshot = subscriber.join().unwrap();
    assert_eq!(live.tape.input_hash, plain.tape.input_hash);
    assert_eq!(live.tape.output_hash, plain.tape.output_hash);
    // The subscriber joined mid run: its snapshot is a released view, and
    // the first release it hears is a later one; it heard the rest of the
    // run, up to the final view.
    assert!(snapshot.feed_seq > 0, "joined after some releases");
    let messages = reader.drain();
    let ends: Vec<u64> = messages
        .iter()
        .filter_map(|m| match **m {
            MdMessage::ReleaseEnd { feed_seq, .. } => Some(feed_seq),
            _ => None,
        })
        .collect();
    assert!(
        ends.len() > 10,
        "releases after the snapshot: {}",
        ends.len()
    );
    assert!(ends[0] > snapshot.feed_seq);
    assert_eq!(
        ends.last().copied(),
        Some(hub.feed(1).unwrap().state().feed_seq)
    );
    // The subscriber that never reads overflowed its 8 and was dropped;
    // the tape did not move.
    assert_eq!(
        stalled.state(),
        xynthex_gateway::outbound::OutboundState::Dropped
    );
}

/// An account view connection's proof, as an edge gets it from a token
/// check (13.8.4).
fn proof(account: xynthex_types::AccountId) -> xynthex_gateway::AccountProof {
    xynthex_gateway::Credentials::new([(account, b"pw".to_vec())])
        .unwrap()
        .authenticate(account, b"pw")
        .unwrap()
        .view_proof()
}

/// An account view request carries the proof
/// of the connection's authentication, so it reads only that account; an
/// unsubscribe closes and removes the queue at once.
#[test]
fn account_views_need_a_proof_and_unsubscribe_ends_at_once() {
    use xynthex_gateway::hub::{HubRequest, Subscription};
    use xynthex_gateway::outbound::OutboundState;
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(0)))];
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let p = proof(EXT);
    assert_eq!(p.account(), EXT);
    let views = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    hub.on_request(HubRequest::AccountViews {
        proof: p,
        queue: views.clone(),
    });
    assert_eq!(views.state(), OutboundState::Open);
    let md = Outbound::new(ConnectionKind::Subscriber, 8, || {});
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    hub.on_request(HubRequest::Subscribe {
        feed: 1,
        queue: md.clone(),
        reply: tx,
    });
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(hub.feed(1).unwrap().subscribers(), 1);
    hub.on_request(HubRequest::Unsubscribe(Subscription::Feed {
        feed: 1,
        queue: md.clone(),
    }));
    assert_eq!(md.state(), OutboundState::Closed);
    assert_eq!(hub.feed(1).unwrap().subscribers(), 0, "removed at once");
    hub.on_request(HubRequest::Unsubscribe(Subscription::AccountViews {
        account: EXT,
        queue: views.clone(),
    }));
    assert_eq!(views.state(), OutboundState::Closed);
}

/// An account keeps at most `MAX_ACCOUNT_VIEWS` held view
/// connections; closed ones do not count. (The record watchers' cap, with
/// a store, is in the gateway's unit tests.)
#[test]
fn account_view_connections_are_capped_per_account() {
    use xynthex_gateway::feeds::MAX_ACCOUNT_VIEWS;
    use xynthex_gateway::hub::HubRequest;
    use xynthex_gateway::outbound::OutboundState;
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(0)))];
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let view = |hub: &mut Hub| {
        let v = Outbound::new(ConnectionKind::Subscriber, 8, || {});
        hub.on_request(HubRequest::AccountViews {
            proof: proof(EXT),
            queue: v.clone(),
        });
        v
    };
    let views: Vec<_> = (0..MAX_ACCOUNT_VIEWS).map(|_| view(&mut hub)).collect();
    assert!(views.iter().all(|q| q.state() == OutboundState::Open));
    assert_eq!(
        view(&mut hub).state(),
        OutboundState::Closed,
        "beyond the cap"
    );
    views[0].close();
    assert_eq!(
        view(&mut hub).state(),
        OutboundState::Open,
        "a closed one frees its place"
    );
}

/// One snapshot per release, shared by every
/// subscriber and view request until the next release.
#[test]
fn a_snapshot_is_shared_until_the_next_release() {
    use xynthex_driver::scheduler::HubNotice;
    let mut hub = Hub::without_sessions()
        .with_feeds(&feeds(), [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let f = hub.feed_mut(1).unwrap();
    let a = f
        .subscribe(Outbound::new(ConnectionKind::Subscriber, 8, || {}))
        .unwrap();
    let b = f.snapshot();
    assert!(Arc::ptr_eq(&a, &b));
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 1,
        t: SimTime(1),
        outputs: vec![index_output(1)],
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Release {
        feed: 1,
        seq: 1,
        t: SimTime(2),
    });
    let c = hub.feed_mut(1).unwrap().snapshot();
    assert!(!Arc::ptr_eq(&a, &c));
    assert_eq!(c.feed_seq, 1);
}

/// XM4-09e: R-M2 declares external feeds as R-FULL
/// does. The tape is the run's without feeds, the hub hears releases, the
/// manifest is written at config schema 8 only with feeds (7 otherwise)
/// and reads back, and the accounts' feed is checked against the feeds.
#[test]
fn rm2_declares_external_feeds() {
    use xynthex_scenarios::rm2::{Rm2Config, run_with_hub as rm2_run_with_hub};
    use xynthex_scenarios::run_files::{
        CONFIG_SCHEMA, CONFIG_SCHEMA_FEEDS, config_of, fingerprint_input, manifest,
    };
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    let plain = rm2_run_with_hub(&cfg, &mut Afap, &mut ());
    cfg.external_feeds = vec![spec(1, LatencyModel::Fixed(SimDuration(3 * MS)))];
    let mut rec = Recording::default();
    let live = rm2_run_with_hub(&cfg, &mut Afap, &mut rec);
    assert_eq!(live.tape.inputs, plain.tape.inputs);
    assert_eq!(live.tape.outputs, plain.tape.outputs);
    assert!(rec.releases.len() > 10, "{}", rec.releases.len());
    assert!(
        rec.releases
            .windows(2)
            .all(|w| w[0].1 < w[1].1 && w[0].2 < w[1].2)
    );
    let with = manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(with.initial_config.version, CONFIG_SCHEMA_FEEDS);
    assert_eq!(config_of(&with).unwrap(), cfg);
    let mut without = cfg.clone();
    without.external_feeds.clear();
    let m7 = manifest(&without, fingerprint_input()).unwrap();
    assert_eq!(m7.initial_config.version, CONFIG_SCHEMA);
    assert_eq!(config_of(&m7).unwrap(), without);
    // An account's feed must be declared once feeds are; serve needs one.
    let account = |feed| xynthex_core::sessions::ExternalAccount {
        account: EXT,
        cash: xynthex_types::CashQ(10_000_000_000_000),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(feed),
    };
    let mut c = cfg.clone();
    c.external = vec![account(9)];
    assert_eq!(c.validate(), Err("external.feed"));
    c.external = vec![account(1)];
    assert_eq!(c.validate_serve(), Ok(()));
    c.external_feeds.clear();
    assert_eq!(c.validate(), Ok(()), "a schema 7 run still reads");
    assert_eq!(c.validate_serve(), Err("external_feeds"));
}

/// XM4-09e (13.8.4): the hub's `AccountSnapshot` request, edge neutral
/// (WS, FIX and SBE ask it the same way): for a declared account it answers
/// the state and registers both queues in one step, its collateral the last
/// released view (I29); an undeclared account and a sealed run are
/// refused, with both queues closed.
#[test]
fn the_hub_answers_an_account_snapshot() {
    use std::sync::Arc;
    use xynthex_driver::scheduler::{HubNotice, IngressLimits, RunEnd};
    use xynthex_gateway::Registry;
    use xynthex_gateway::hub::HubRequest;
    use xynthex_gateway::outbound::OutboundState;
    use xynthex_gateway::reports::SnapshotRefused;
    let account = xynthex_core::sessions::ExternalAccount {
        account: EXT,
        cash: xynthex_types::CashQ(10_000_000_000_000),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(1),
    };
    let (_ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), SimTime(0), (), [account]);
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(3)))];
    let mut hub = Hub::new(Arc::clone(&registry))
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let ask = |hub: &mut Hub, who| {
        let (records, views) = (
            Outbound::new(ConnectionKind::Subscriber, 64, || {}),
            Outbound::new(ConnectionKind::Subscriber, 64, || {}),
        );
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        hub.on_request(HubRequest::AccountSnapshot {
            proof: proof(who),
            queue: records.clone(),
            views: Some(views.clone()),
            reply: tx,
        });
        (rx.recv().unwrap(), records, views)
    };
    let (answer, records, views) = ask(&mut hub, xynthex_types::AccountId(5));
    assert_eq!(answer.err(), Some(SnapshotRefused::NoStore));
    assert_eq!(records.state(), OutboundState::Closed);
    assert_eq!(views.state(), OutboundState::Closed);
    // A view committed and released goes out; the snapshot carries it.
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 1,
        t: SimTime(1),
        outputs: vec![index_output(1), collateral(EXT, 7)],
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Release {
        feed: 1,
        seq: 1,
        t: SimTime(4),
    });
    let (answer, records, views) = ask(&mut hub, EXT);
    let snap = answer.unwrap();
    assert_eq!(snap.collateral.as_ref().map(|h| h.seq), Some(1));
    assert!(snap.orders.is_empty() && snap.positions.is_empty());
    assert_eq!(
        (records.state(), views.state()),
        (OutboundState::Open, OutboundState::Open)
    );
    // The next released view reaches the snapshot's views queue.
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 2,
        t: SimTime(5),
        outputs: vec![index_output(5), collateral(EXT, 8)],
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Release {
        feed: 1,
        seq: 2,
        t: SimTime(8),
    });
    assert_eq!(views.drain().iter().map(|h| h.seq).collect::<Vec<_>>(), [2]);
    hub.on_notice::<VenueOutput>(&HubNotice::Sealed {
        results: RunResults {
            end: RunEnd::Stopped {
                seq: 2,
                by_operator: false,
            },
            last_seq: 2,
            final_t: None,
        },
    });
    assert_eq!(records.state(), OutboundState::Closed, "the seal closes it");
    let (answer, ..) = ask(&mut hub, EXT);
    assert_eq!(answer.err(), Some(SnapshotRefused::Sealed));
}

/// An account snapshot that asks for views on an account
/// with no feed is answered, with no collateral and its views queue closed
/// at once (no feed means no views, as for `AccountViews`), not refused.
#[test]
fn a_snapshot_of_an_account_with_no_feed_has_no_views() {
    use std::sync::Arc;
    use xynthex_driver::scheduler::IngressLimits;
    use xynthex_gateway::Registry;
    use xynthex_gateway::hub::HubRequest;
    use xynthex_gateway::outbound::OutboundState;
    let no_feed = xynthex_types::AccountId(101);
    let declared = |account, feed| xynthex_core::sessions::ExternalAccount {
        account,
        cash: xynthex_types::CashQ(10_000_000_000_000),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(feed),
    };
    let (_ingress, registry) = Registry::with_ingress(
        IngressLimits::default(),
        SimTime(0),
        (),
        [declared(EXT, 1), declared(no_feed, 0)],
    );
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(3)))];
    // Only EXT reads a declared feed.
    let mut hub = Hub::new(Arc::clone(&registry))
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let (records, views) = (
        Outbound::new(ConnectionKind::Subscriber, 8, || {}),
        Outbound::new(ConnectionKind::Subscriber, 8, || {}),
    );
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    hub.on_request(HubRequest::AccountSnapshot {
        proof: proof(no_feed),
        queue: records.clone(),
        views: Some(views.clone()),
        reply: tx,
    });
    let snap = rx.recv().unwrap().expect("answered, not refused");
    assert!(snap.collateral.is_none());
    assert_eq!(views.state(), OutboundState::Closed, "no feed, no views");
    assert_eq!(
        records.state(),
        OutboundState::Open,
        "the records still flow"
    );
}

/// ADR 0024: REST `GET /api/v1/account` and the WS `accountSnapshot` read
/// one hub snapshot through one conversion: asked at the same hub step,
/// the REST answer's `seq`, `t`, orders, triggers, positions, collateral
/// (each position's economics and an option's Greeks included),
/// liquidation and settlements are the WS frame's.
#[test]
fn rest_and_ws_read_one_account_snapshot() {
    use serde_json::{Value, json};
    use std::sync::mpsc::sync_channel;
    use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
    use xynthex_core::ledger::{SettlementRecord, SettlementRow};
    use xynthex_core::lifecycle::ExpiryRecord;
    use xynthex_core::orders::Owner;
    use xynthex_core::outputs::{Fill, Liquidity};
    use xynthex_core::reference::{ForwardRule, MarkBranch, MarkEvent, MarkForward};
    use xynthex_driver::scheduler::{HubNotice, IngressLimits};
    use xynthex_gateway::Registry;
    use xynthex_gateway::hub::HubRequest;
    use xynthex_types::{
        AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, ExecId, FeeScheduleId,
        InstrumentKind, InstrumentSpec, OptionRight, OrderId, Seq, SessionId, TradeId,
    };
    const DAY: u64 = 86_400_000_000_000;
    let (perp, call) = (InstrumentId(1), InstrumentId(2));
    let listed = |id: InstrumentId, kind: InstrumentKind, dated: Option<DatedTerms>| {
        let mut spec = InstrumentSpec {
            id,
            symbol: String::new(),
            kind,
            underlying: AssetCode::new("XYZ").unwrap(),
            quote: AssetCode::new("USDC").unwrap(),
            settlement: AssetCode::new("USDC").unwrap(),
            contract_size: Decimal::ONE,
            tick: Decimal::new(1, 2),
            lot: Decimal::new(1, 1),
            min_qty: Lots(1),
            max_qty: Lots(1_000),
            fee_schedule: FeeScheduleId(0),
            dated,
        };
        spec.symbol = spec.canonical_symbol().unwrap();
        let fees = FeeSchedule {
            maker_bps: Decimal::ZERO,
            taker_bps: Decimal::ZERO,
            basis: FeeBasis::Notional,
        };
        VenueOutput::Listed(spec.validate(CashQuantum::MICRO).unwrap(), Ticks(1), fees)
    };
    let expiry = SimTime(DAY * 30);
    let dated = DatedTerms {
        expiry,
        listing_time: SimTime(0),
        settlement_window: SimDuration(DAY),
        date_key: None,
    };
    let account = xynthex_core::sessions::ExternalAccount {
        account: EXT,
        cash: xynthex_types::CashQ(10_000_000_000_000),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(1),
    };
    let (_ingress, registry) =
        Registry::with_ingress(IngressLimits::default(), SimTime(0), (), [account]);
    let feeds = [spec(1, LatencyModel::Fixed(SimDuration(0)))];
    let mut hub = Hub::new(Arc::clone(&registry))
        .with_feeds(&feeds, [(EXT, 1)], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap()
        .with_margin(Some((
            xynthex_core::ledger::collateral::MarginParams::default(),
            CashQuantum::MICRO,
        )));
    let accepted = |order: u64, instrument| {
        VenueOutput::Core(CoreOutput::Accepted {
            order: OrderId(order),
            owner: Owner::Session(SessionId(1)),
            cl_ord_id: ClOrdId(order),
            instrument,
            limit: Ticks(10_000),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        })
    };
    let fill = |order: u64, instrument, price: u128, qty: u64, fee: i128| {
        VenueOutput::Core(CoreOutput::Fill(Fill {
            exec: ExecId {
                seq: Seq(2),
                index: 0,
            },
            trade: TradeId(order),
            order: OrderId(order),
            account: EXT,
            instrument,
            side: Side::Buy,
            liquidity: Liquidity::Taker,
            price: Ticks(price),
            qty: Lots(qty),
            leaves: Lots(0),
            fee,
            leg: None,
        }))
    };
    let mark = |instrument, value: Decimal, forward: Option<Decimal>| {
        VenueOutput::Mark(MarkEvent {
            instrument,
            t: SimTime(2),
            value,
            branch: MarkBranch::Model,
            forward: forward.map(|value| MarkForward {
                value,
                rule: ForwardRule::SameExpiry,
            }),
        })
    };
    let outputs = vec![
        listed(perp, InstrumentKind::Perpetual, None),
        listed(
            call,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Call,
            },
            Some(dated),
        ),
        index_output(1),
        // 3 perp lots at 100 USDC, 20 call lots at 5 USDC.
        accepted(11, perp),
        fill(11, perp, 10_000, 3, 15_000),
        accepted(12, call),
        fill(12, call, 500, 20, 1_000),
        mark(perp, Decimal::from(102), None),
        mark(call, Decimal::new(65, 1), Some(Decimal::from(101))),
        VenueOutput::Expiry(ExpiryRecord {
            expiry: SimTime(2),
            price: Decimal::from(99),
            samples: 1,
            fixings: Vec::new(),
            carried: None,
            stale_count: 0,
            legs: Vec::new(),
            settlements: vec![SettlementRecord {
                seq: Seq(2),
                t: SimTime(2),
                instrument: InstrumentId(9),
                expiry: SimTime(2),
                price: Decimal::from(99),
                rows: vec![SettlementRow {
                    account: EXT,
                    q: 1,
                    basis: 0,
                    transfer: 9_900_000,
                    realised: 0,
                }],
            }],
        }),
        collateral(EXT, 7),
    ];
    // The session first: the registry learns it after the input's records.
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 1,
        t: SimTime(1),
        outputs: vec![VenueOutput::SessionOpened {
            session: SessionId(1),
            account: EXT,
        }],
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Committed {
        seq: 2,
        t: SimTime(2),
        outputs,
    });
    hub.on_notice::<VenueOutput>(&HubNotice::Release {
        feed: 1,
        seq: 2,
        t: SimTime(2),
    });
    // Both asked at the same hub step.
    let (records, views) = (
        Outbound::new(ConnectionKind::Subscriber, 64, || {}),
        Outbound::new(ConnectionKind::Subscriber, 64, || {}),
    );
    let (tx, rx) = sync_channel(1);
    hub.on_request(HubRequest::AccountSnapshot {
        proof: proof(EXT),
        queue: records.clone(),
        views: Some(views.clone()),
        reply: tx,
    });
    let (rest_tx, rest_rx) = sync_channel(1);
    hub.on_request(HubRequest::AccountView {
        account: EXT,
        reply: rest_tx,
    });
    let mut conn = xynthex_ws::order_conn::OrderConn::new(None);
    let frames = conn
        .snapshot(1, Some(rx.recv().unwrap()), records, views, String::new())
        .expect("a snapshot");
    let ws: Value = serde_json::from_str(&frames[0]).unwrap();
    let snap = rest_rx.recv().unwrap().expect("a store");
    let rest = serde_json::to_value(xynthex_ws::account::AccountView::of_snapshot(&snap).answer())
        .unwrap();
    assert_eq!(ws["type"], "accountSnapshot");
    for k in ["seq", "t", "liquidation"] {
        assert_eq!(ws[k], rest[k], "{k}");
    }
    assert_eq!(
        ws.get("settled").cloned().unwrap_or(json!([])),
        rest["settled"]
    );
    // REST has the totals of the same collateral view, and counts the
    // positions the WS snapshot lists.
    let mut totals = ws["collateral"].clone();
    for k in ["margins", "positions"] {
        let row = totals.as_object_mut().unwrap().remove(k);
        assert!(row.is_some(), "the WS view has {k}");
    }
    assert_eq!(totals, rest["collateral"]);
    assert_eq!(rest["collateral"]["closed"]["realised"], "0", "{rest}");
    assert_eq!(rest["positionCount"], 2, "{rest}");
    assert_eq!(ws["positions"].as_array().map(Vec::len), Some(2), "{ws}");
    assert!(rest.get("positions").is_none() && rest.get("orders").is_none());
    assert_eq!(rest["seq"], "2");
    assert_eq!(rest["settled"][0]["cash"], "9900000", "{rest}");
    // The WS collateral view carries each position's economics, no Greeks.
    let econ = &ws["collateral"]["positions"];
    assert_eq!(econ.as_array().map(Vec::len), Some(2), "{ws}");
    // The perp: 0.3 units at 100, marked at 102: upnl 0.6 USDC.
    assert_eq!(
        (
            econ[0]["instrument"].as_u64(),
            econ[0]["positionId"].as_str()
        ),
        (Some(1), Some("1"))
    );
    assert_eq!(
        (
            econ[0]["entryPrice"].as_str(),
            econ[0]["upnl"].as_str(),
            econ[0]["fees"].as_str()
        ),
        (Some("100"), Some("600000"), Some("15000")),
        "{econ}"
    );
    assert!(econ[0].get("greeks").is_none() && econ[1].get("greeks").is_none());
    assert_eq!(econ[1]["entryPrice"].as_str(), Some("5"), "{econ}");
    // REST positions read the same view; the call's Greeks are priced on
    // request, at its mark 6.5 and the forward 101 published with it.
    let (tx, rx) = sync_channel(1);
    hub.on_request(HubRequest::Positions {
        account: EXT,
        reply: tx,
    });
    let state = rx.recv().unwrap().expect("collateral views");
    let view = state.view.clone().expect("a released view");
    assert_eq!(
        view.seq.to_string(),
        ws["collateral"]["seq"].as_str().unwrap()
    );
    let held = view
        .positions
        .iter()
        .find(|e| e.instrument == call)
        .expect("the call");
    let g = xynthex_gateway::positions::greeks_of(held, &state.specs[&call])
        .expect("an option's Greeks");
    assert_eq!(g.forward, Decimal::from(101));
    assert!(g.iv.is_some(), "{g:?}");
    assert!(
        g.unit.delta > Decimal::new(5, 1) && g.unit.delta < Decimal::ONE,
        "{g:?}"
    );
    assert_eq!(
        g.position.delta,
        (g.unit.delta * Decimal::from(2)).normalize()
    );
    // QA 35 N4: the totals per underlying are the portfolio's: the call's
    // Greeks plus the perpetual's delta, its 0.3 units of XYZ.
    let held_perp = view
        .positions
        .iter()
        .find(|e| e.instrument == perp)
        .expect("the perp");
    let linear = xynthex_gateway::positions::linear_greeks(held_perp, &state.specs[&perp])
        .expect("a linear position's delta");
    assert_eq!(linear.delta, Decimal::new(3, 1));
    assert!(xynthex_gateway::positions::linear_greeks(held, &state.specs[&call]).is_none());
    let totals = xynthex_gateway::positions::totals([
        (held_perp.underlying, linear),
        (held.underlying, g.position),
    ]);
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0].total.delta, g.position.delta + Decimal::new(3, 1));
    assert_eq!(totals[0].total.gamma, g.position.gamma);
    // Under the M2 rule the REST rows carry every position's margin.
    assert!(state.margined);
    // An account view that asked for Greeks: the same snapshot, with the
    // call's Greeks on its row and the portfolio's totals (ADR 0024
    // section 4).
    let mut asked = xynthex_ws::order_conn::OrderConn::new(None);
    asked.set_greeks(true);
    let frames = asked
        .snapshot(
            2,
            Some(Ok(snap)),
            Outbound::new(ConnectionKind::Subscriber, 64, || {}),
            Outbound::new(ConnectionKind::Subscriber, 64, || {}),
            String::new(),
        )
        .expect("a snapshot");
    let priced: Value = serde_json::from_str(&frames[0]).unwrap();
    let rows = &priced["collateral"]["positions"];
    assert!(rows[0].get("greeks").is_none(), "the perp's: {rows}");
    assert_eq!(rows[1]["greeks"]["forward"], "101");
    assert_eq!(
        rows[1]["greeks"]["position"]["delta"],
        g.position.delta.to_string()
    );
    assert_eq!(
        rows[1]["greeks"]["iv"],
        g.iv.expect("an iv").to_string(),
        "{rows}"
    );
    assert_eq!(priced["collateral"]["greeks"][0]["underlying"], "XYZ");
    assert_eq!(
        priced["collateral"]["greeks"][0]["delta"],
        totals[0].total.delta.to_string()
    );
    let mut without = priced["collateral"].clone();
    without.as_object_mut().unwrap().remove("greeks");
    without["positions"][1]
        .as_object_mut()
        .unwrap()
        .remove("greeks");
    assert_eq!(without, ws["collateral"], "nothing else changes");
}
