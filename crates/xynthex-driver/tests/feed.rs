//! Latency, feeds and report routing (XM2-15b, CORE 5.3, 5.5, 9 items 6
//! and 7).

use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::{CoreOutput, LevelDelta, Terminal};
use xynthex_driver::feed::{
    Conflation, Feed, FeedMessage, Latency, LatencyModel, ReportRouter, Top,
};
use xynthex_kernels::rng::Domain;
use xynthex_types::{AgentId, ClOrdId, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks};

const I: InstrumentId = InstrumentId(0);

fn level(side: Side, price: u128, qty: u64) -> CoreOutput {
    CoreOutput::Level(LevelDelta {
        instrument: I,
        side,
        price: Ticks(price),
        qty: Lots(qty),
    })
}

fn exp(mean: u64) -> LatencyModel {
    LatencyModel::Exponential {
        floor: SimDuration(1_000),
        mean: SimDuration(mean),
    }
}

#[test]
fn draws_repeat_for_a_seed_and_streams_are_independent() {
    let draws = |domain, owner, n| {
        let mut l = Latency::new(exp(50_000), 42, domain, owner);
        (0..n).map(|_| l.draw().unwrap().0).collect::<Vec<_>>()
    };
    let a = draws(Domain::LAT_OUT, 1, 20);
    assert_eq!(a, draws(Domain::LAT_OUT, 1, 20));
    assert!(a.iter().all(|ns| *ns >= 1_000));
    assert_ne!(a, draws(Domain::LAT_OUT, 2, 20));
    assert_ne!(a, draws(Domain::LAT_IN, 1, 20));
    // A fixed model reads no stream.
    let mut f = Latency::new(LatencyModel::Fixed(SimDuration(7)), 42, Domain::LAT_IN, 1);
    assert_eq!(f.draw().unwrap(), SimDuration(7));
}

/// CORE 9 item 7: one feed's draws do not move another agent's draws.
#[test]
fn a_feed_does_not_change_an_agents_report_latency() {
    let run = |with_feed: bool| {
        let mut router = ReportRouter::new([(AgentId(1), exp(10_000))], 9);
        let mut feed = Feed::new(1, [I], Conflation::EveryDelta, exp(20_000), 9).unwrap();
        let mut at = Vec::new();
        for n in 0..10_u64 {
            let t = SimTime(n * 1_000_000);
            let out = vec![
                CoreOutput::Accepted {
                    order: OrderId(n + 1),
                    owner: Owner::Agent(AgentId(1)),
                    cl_ord_id: ClOrdId(n + 1),
                    instrument: I,
                    limit: Ticks(100),
                    side: xynthex_core::orders::Side::Buy,
                    qty: xynthex_types::Lots(1),
                    display: None,
                },
                level(Side::Buy, 100, n + 1),
            ];
            if with_feed {
                feed.on_outputs(t, &out).unwrap();
            }
            at.extend(
                router
                    .on_outputs(t, &out)
                    .unwrap()
                    .into_iter()
                    .map(|(_, when, _)| when),
            );
        }
        at
    };
    assert_eq!(run(true), run(false));
}

/// A feed without its source delivers the same messages at the same
/// instants, whatever its conflation, and keeps the same replica.
#[test]
fn a_feed_without_its_source_delivers_the_same() {
    let tops = Conflation::TopOfBook {
        interval: SimDuration(3_000),
    };
    for conflation in [Conflation::EveryDelta, tops] {
        let mut whole = Feed::new(1, [I], conflation, exp(20_000), 9).unwrap();
        let mut lean = whole.clone().without_source();
        for n in 0..400_u64 {
            let side = if n % 3 == 0 { Side::Buy } else { Side::Sell };
            let out = [level(side, 100 + u128::from(n * 7 % 11), n % 4)];
            let t = SimTime(n * 1_000);
            let sent = whole.on_outputs(t, &out).unwrap();
            assert_eq!(lean.on_outputs(t, &out).unwrap(), sent);
            if let Some((_, message)) = sent {
                whole.deliver(&message);
                lean.deliver(&message);
            }
            assert_eq!(lean.top(I), whole.top(I));
            assert_eq!(lean.levels(I, side), whole.levels(I, side));
        }
    }
}

#[test]
fn every_delta_keeps_the_replica_and_delivers_after_its_latency() {
    let mut feed = Feed::new(
        1,
        [I],
        Conflation::EveryDelta,
        LatencyModel::Fixed(SimDuration(5)),
        1,
    )
    .unwrap();
    let (at, msg) = feed
        .on_outputs(
            SimTime(10),
            &[level(Side::Buy, 100, 3), level(Side::Sell, 102, 2)],
        )
        .unwrap()
        .unwrap();
    assert_eq!(at, SimTime(15));
    assert!(matches!(&msg, FeedMessage::Deltas(d) if d.len() == 2));
    // Nothing shows before the delivery.
    assert_eq!(feed.level(I, Side::Buy, Ticks(100)), Lots(0));
    feed.deliver(&msg);
    assert_eq!(feed.level(I, Side::Buy, Ticks(100)), Lots(3));
    let (_, second) = feed
        .on_outputs(
            SimTime(20),
            &[level(Side::Buy, 101, 1), level(Side::Buy, 100, 0)],
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        feed.level(I, Side::Buy, Ticks(100)),
        Lots(3),
        "the second batch is not delivered yet"
    );
    feed.deliver(&second);
    assert_eq!(feed.level(I, Side::Buy, Ticks(100)), Lots(0));
    assert_eq!(
        feed.top(I),
        Top {
            instrument: I,
            bid: Some((Ticks(101), Lots(1))),
            ask: Some((Ticks(102), Lots(2)))
        }
    );
    // Another instrument is not on this feed.
    let other = CoreOutput::Level(LevelDelta {
        instrument: InstrumentId(9),
        side: Side::Buy,
        price: Ticks(1),
        qty: Lots(1),
    });
    assert!(feed.on_outputs(SimTime(30), &[other]).unwrap().is_none());
}

#[test]
fn top_of_book_is_conflated_to_its_interval() {
    let conflation = Conflation::TopOfBook {
        interval: SimDuration(100),
    };
    let mut feed = Feed::new(1, [I], conflation, LatencyModel::Fixed(SimDuration(0)), 1).unwrap();
    // Conflation follows the source, not the delivered replica.
    assert!(
        feed.on_outputs(SimTime(0), &[level(Side::Buy, 100, 1)])
            .unwrap()
            .is_some()
    );
    // Within the interval: held back.
    assert!(
        feed.on_outputs(SimTime(50), &[level(Side::Buy, 101, 1)])
            .unwrap()
            .is_none()
    );
    // The next batch after it delivers the current top.
    let (_, msg) = feed
        .on_outputs(SimTime(120), &[level(Side::Sell, 105, 4)])
        .unwrap()
        .unwrap();
    assert_eq!(
        msg,
        FeedMessage::Tops(vec![Top {
            instrument: I,
            bid: Some((Ticks(101), Lots(1))),
            ask: Some((Ticks(105), Lots(4)))
        }])
    );
    assert!(
        Feed::new(
            1,
            [I],
            Conflation::TopOfBook {
                interval: SimDuration(0)
            },
            LatencyModel::Fixed(SimDuration(0)),
            1
        )
        .is_err()
    );
}

#[test]
fn reports_go_to_the_owner_of_the_order() {
    let mut router = ReportRouter::new([(AgentId(1), LatencyModel::Fixed(SimDuration(3)))], 1);
    let out = vec![
        CoreOutput::Accepted {
            order: OrderId(1),
            owner: Owner::Agent(AgentId(1)),
            cl_ord_id: ClOrdId(1),
            instrument: I,
            limit: Ticks(1),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        },
        level(Side::Buy, 1, 1),
        CoreOutput::Done {
            order: OrderId(1),
            terminal: Terminal::Filled,
        },
        CoreOutput::Done {
            order: OrderId(2),
            terminal: Terminal::Filled,
        },
    ];
    let reports = router.on_outputs(SimTime(10), &out).unwrap();
    assert_eq!(reports.len(), 2);
    assert!(
        reports
            .iter()
            .all(|(a, at, _)| *a == AgentId(1) && *at == SimTime(13))
    );
}

/// A stochastic latency never lets a later batch overtake an earlier one.
#[test]
fn deliveries_stay_in_batch_order() {
    let mut feed = Feed::new(1, [I], Conflation::EveryDelta, exp(1_000_000), 5).unwrap();
    let mut last = SimTime(0);
    for n in 0..50_u64 {
        let (at, _) = feed
            .on_outputs(SimTime(n * 10), &[level(Side::Buy, 100, n + 1)])
            .unwrap()
            .unwrap();
        assert!(at >= last);
        last = at;
    }
}
