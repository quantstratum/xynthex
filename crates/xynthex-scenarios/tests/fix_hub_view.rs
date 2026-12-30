//! XM4-11a: the FIX edge's production `ViewSource`, `HubRequest::View`
//! over a hub running on its own thread (`hub::spawn`, the shape of a
//! `serve` run), during an R-FULL run with one declared feed. The edge's
//! catalog (S2) is the feed's released view: each instrument's id, symbol
//! and tick as the hub holds them; an undeclared feed is unknown.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
use xynthex_driver::feed::{Conflation, LatencyModel};
use xynthex_driver::scheduler::Afap;
use xynthex_fix::{Listing, ViewSource};
use xynthex_gateway::feeds::{COLLATERAL_HELD, TRADES_KEPT};
use xynthex_gateway::hub::{self, Hub};
use xynthex_scenarios::rfull::{HostOptions, RFullConfig, run_with_hub};
use xynthex_scenarios::rm2::Out;
use xynthex_types::SimDuration;

#[test]
fn the_hub_view_source_answers_the_released_view() {
    let mut cfg = RFullConfig::rm3_days(7, 1);
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(0)),
        conflation: Conflation::EveryDelta,
    }];
    let hub = Hub::without_sessions()
        .with_feeds(&cfg.external_feeds, [], TRADES_KEPT, COLLATERAL_HELD)
        .unwrap();
    let (mut sink, requests, inbox) = hub::inbox::<Out>(1024, 64);
    let hub_thread = hub::spawn(inbox, hub);

    // Before the first release the view is empty: no answer, never a list
    // without the instrument (QA P49).
    assert_eq!(requests.listed(1), Listing::NoAnswer);
    assert!(matches!(
        requests.definitions(1),
        xynthex_fix::Definitions::NoAnswer
    ));

    // An edge thread asks as a connection task would, until the hub ends.
    let done = Arc::new(AtomicBool::new(false));
    let edge = {
        let done = Arc::clone(&done);
        std::thread::spawn(move || {
            let mut last = None;
            let mut unknown_answered = false;
            while !done.load(Ordering::SeqCst) {
                if let Listing::Released(view) = requests.listed(1)
                    && !view.is_empty()
                {
                    last = Some(view);
                }
                if requests.listed(99) == Listing::UnknownFeed {
                    unknown_answered = true;
                }
            }
            (last, unknown_answered)
        })
    };
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::BENCH, &mut sink);
    assert!(run.results.is_some(), "the run completes");
    let hub = hub_thread.join().unwrap();
    done.store(true, Ordering::SeqCst);
    let (last, unknown) = edge.join().unwrap();

    let last = last.expect("the edge read a released view with instruments");
    assert!(unknown, "an undeclared feed is unknown");
    let held = &hub.feed(1).unwrap().state().instruments;
    for (id, listed) in &last {
        assert_eq!(listed.id, *id);
        let spec = held[id].spec.spec();
        assert_eq!(
            (listed.symbol.as_str(), listed.tick),
            (spec.symbol.as_str(), spec.tick),
            "instrument {id:?}"
        );
    }
}
