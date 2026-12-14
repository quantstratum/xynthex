//! XM4-09: the hub's book replica equals the core books at every seq
//! (I14), as a differential test on an R-M2 run with its agents trading.
//! Pass one runs R-M2 and keeps each input's outputs as the driver sent
//! them to the hub; pass two feeds those same notices to a fresh hub while
//! a fresh venue applies the taped inputs one at a time, and compares the
//! hub's replica with the core's books after every input. The replica is
//! never handed out (I19): the hub answers only whether it differs. The
//! same check on R-M3 and on a liquidation variant is in the gate
//! (`tests/rm3.rs`).

use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubNotice, HubSink, RunResults, Trace};
use xynthex_gateway::hub::Hub;
use xynthex_gateway::replica::Levels;
use xynthex_scenarios::rm2::{Out, Rm2Config, external_venue, run_with_hub};
use xynthex_types::{InstrumentId, Seq, SimDuration, SimTime};

/// Pass one's sink: each input's outputs, as the hub would get them.
#[derive(Default)]
struct Committed(Vec<(u64, SimTime, Vec<Out>)>);

impl HubSink<Out> for Committed {
    fn dispatched(&mut self, _trace: Trace, _seq: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, seq: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.0.push((seq, t, outputs.to_vec()));
        Ok(())
    }
    fn sealed(&mut self, _results: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

/// Every level of every book the router holds.
fn core_levels(venue: &xynthex_core::venue::Venue) -> Levels {
    let router = venue.exchange().exchange().router();
    let mut core = Levels::new();
    for n in 0..4_096 {
        let id = InstrumentId(n);
        if let Some(slot) = router.slot(id) {
            for (side, price, qty) in slot.book.levels().unwrap() {
                core.insert((id, side, price), qty);
            }
        }
    }
    core
}

#[test]
fn the_replica_equals_the_core_books_at_every_seq() {
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(120_000).unwrap();
    let mut sink = Committed::default();
    let live = run_with_hub(&cfg, &mut Afap, &mut sink);
    let recorded = &live.tape.recorded;
    assert_eq!(sink.0.len(), recorded.len());
    let (mut venue, mut setter) = external_venue(&cfg, &[]);
    let mut hub = Hub::without_sessions();
    let mut non_empty = 0_usize;
    for (r, (seq, t, outputs)) in recorded.iter().zip(&sink.0) {
        assert_eq!(r.seq, *seq);
        setter.set(r.key.t).unwrap();
        let _ = venue.apply(Seq(r.seq), r.key.t, &r.input);
        hub.on_notice(&HubNotice::Committed {
            seq: *seq,
            t: *t,
            outputs: outputs.clone(),
        });
        let core = core_levels(&venue);
        assert_eq!(hub.replica_differs_from(&core), None, "at seq {seq}");
        if !core.is_empty() {
            non_empty += 1;
        }
    }
    assert_eq!(hub.fault(), None);
    assert!(
        non_empty * 2 > recorded.len(),
        "the books were mostly empty"
    );
    // A gap in the committed seqs is refused, not applied (review F5).
    hub.on_notice(&HubNotice::Committed::<VenueOutput> {
        seq: recorded.len() as u64 + 2,
        t: SimTime(0),
        outputs: Vec::new(),
    });
    assert!(hub.fault().is_some());
}

/// XM8-16 (review m3): on an R-M2 run, the per-position margins the hub
/// attaches to each collateral view, priced from what it followed at
/// commit, sum to that view's `im` and `mm` exactly: the core's own figures
/// for the same input. Under the scenario rule the hub lists none.
#[test]
fn hub_margins_sum_to_the_core_view_under_m2() {
    use xynthex_core::scenario_margin::{MarginRule, PmParams};
    use xynthex_gateway::feeds::HeldViews;
    use xynthex_scenarios::serve::hub_margin;
    let mut cfg = Rm2Config::short(7);
    cfg.duration = SimDuration::from_millis(120_000).unwrap();
    assert_eq!(cfg.margin_rule, MarginRule::M2);
    let mut sink = Committed::default();
    let _ = run_with_hub(&cfg, &mut Afap, &mut sink);
    let accounts: std::collections::BTreeSet<_> = sink
        .0
        .iter()
        .flat_map(|(_, _, outs)| outs.iter())
        .filter_map(|o| match &o.0 {
            VenueOutput::Collateral(v) => Some(v.account),
            _ => None,
        })
        .collect();
    assert!(!accounts.is_empty());
    let mut held = HeldViews::new(accounts.iter().map(|a| (*a, 1)), 1_024);
    held.set_margin(hub_margin(&MarginRule::M2));
    // R-M2 lists its instruments before the run: no `Listed` output names them.
    let (venue, _) = external_venue(&cfg, &[]);
    let ledger = venue.exchange().ledger();
    for n in 0..4_096 {
        if let Some(spec) = ledger.instrument_spec(InstrumentId(n)) {
            held.define(spec.clone());
        }
    }
    let (mut views, mut priced) = (0_usize, 0_usize);
    for (seq, t, outputs) in &sink.0 {
        held.on_committed(*seq, *t, outputs.iter().map(|o| &o.0));
        for h in held.release(|_| Some(None)) {
            let im: i128 = h.margins.iter().map(|m| m.1).sum();
            let mm: i128 = h.margins.iter().map(|m| m.2).sum();
            assert_eq!((im, mm), (h.view.im, h.view.mm), "view of seq {}", h.seq);
            views += 1;
            if !h.margins.is_empty() {
                priced += 1;
            }
        }
    }
    assert!(
        views > 0 && priced > 0,
        "{views} views, {priced} with margins"
    );
    assert_eq!(
        hub_margin(&MarginRule::ScenarioPm(PmParams::default())),
        None
    );
}
