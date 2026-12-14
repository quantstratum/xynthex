//! The hub's inbox (gateway.md 6.1; XM4-09 review R1, R3): edges sending
//! requests without pause cannot starve the driver's notices, and a
//! replica fault ends the hub thread, so the driver's next notice fails;
//! a driver keeping the notice queue full cannot starve the requests
//! either (the request floor).

use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::HubSink;
use xynthex_gateway::hub::{
    Hub, HubRequest, NOTICES_PER_FLOOR_REQUEST, Next, REQUESTS_PER_NOTICE, inbox, spawn,
};
use xynthex_types::SimTime;

/// Requests and notices as the hub takes them from an inbox whose request
/// queue is kept full (requesters sending without pause), with `pending`
/// notices kept queued: after each notice the hub takes, the driver
/// queues another, and after each request another requester's is queued.
/// Returns, for `notices` notices taken, the requests served after each.
/// Single-threaded and counted, not timed: a loaded runner cannot skew it.
fn requests_after_each_notice(capacity: usize, pending: usize, notices: usize) -> Vec<usize> {
    assert!(pending >= 1 && pending <= capacity);
    let request_capacity = 64;
    let (mut sink, requests, inbox) = inbox::<VenueOutput>(capacity, request_capacity);
    let mut sent = 0_u64;
    for _ in 0..pending {
        sent += 1;
        sink.committed(sent, SimTime(sent), &[]).unwrap();
    }
    let ask = || {
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        requests.try_send(HubRequest::Status { reply: tx }).unwrap();
    };
    for _ in 0..request_capacity {
        ask();
    }
    let mut after = vec![0_usize];
    let mut taken = 0_usize;
    while after.len() <= notices {
        match inbox.next() {
            Next::Notice(_) => {
                taken += 1;
                after.push(0);
                // The driver refills the slot the hub just freed.
                sent += 1;
                sink.committed(sent, SimTime(sent), &[]).unwrap();
            }
            Next::Request(_) => {
                let since = after.last_mut().unwrap();
                *since += 1;
                // Bounded: a starved driver fails here instead of spinning.
                assert!(*since <= request_capacity, "notices starved by requests");
                ask();
            }
            Next::DriverGone => panic!("the driver is here"),
        }
    }
    assert_eq!(taken, notices, "every notice taken");
    assert_eq!(sink.waits(), 0, "the driver never blocked on a full queue");
    // The first entry counts the requests before the first notice.
    after.remove(0);
    after.pop();
    after
}

/// R1, while a notice is pending and the driver does not wait (the notice
/// queue not full): the hub serves at most [`REQUESTS_PER_NOTICE`] requests
/// between two notices, so requesters sending without pause cannot starve
/// the driver; and it serves that many, so the driver cannot starve them.
/// Before the fix, the requests were served before any pending notice.
#[test]
fn requesters_cannot_starve_the_driver() {
    let after = requests_after_each_notice(4, 2, 1_000);
    assert!(
        after.iter().all(|&n| n == REQUESTS_PER_NOTICE),
        "requests between notices: {:?}",
        &after[..after.len().min(16)]
    );
}

/// R1, while the driver waits (the notice queue full): no request is
/// served between notices but at the floor, one per
/// [`NOTICES_PER_FLOOR_REQUEST`] notices, with the request queue full.
#[test]
fn a_waiting_driver_is_served_first_but_for_the_floor() {
    let floor = NOTICES_PER_FLOOR_REQUEST;
    let after = requests_after_each_notice(4, 4, 10 * floor);
    for (i, &n) in after.iter().enumerate() {
        let expected = usize::from((i + 1) % floor == 0);
        assert_eq!(n, expected, "requests after notice {}", i + 1);
    }
    assert_eq!(after.iter().sum::<usize>(), 10 - 1);
}

/// The request floor: with the notice queue kept full (the driver refills
/// it after every notice the hub takes), a queued request is served after
/// exactly [`NOTICES_PER_FLOOR_REQUEST`] notices, then the floor starts
/// again; no notice is lost or reordered.
#[test]
fn a_full_notice_queue_still_serves_requests_at_the_floor() {
    let capacity = 4;
    let (mut sink, requests, notices) = inbox::<VenueOutput>(capacity, 4);
    let mut sent = 0_u64;
    for _ in 0..capacity {
        sent += 1;
        sink.committed(sent, SimTime(sent), &[]).unwrap();
    }
    let ask = || {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        requests.try_send(HubRequest::Status { reply: tx }).unwrap();
        rx
    };
    let _first = ask();
    let _second = ask();
    let mut taken = 0_u64;
    let mut served_after = Vec::new();
    while served_after.len() < 2 {
        match notices.next() {
            Next::Notice(_) => {
                taken += 1;
                sent += 1;
                // The slot just freed: the queue is full again.
                sink.committed(sent, SimTime(sent), &[]).unwrap();
            }
            Next::Request(_) => served_after.push(taken),
            Next::DriverGone => panic!("the driver is here"),
        }
        assert!(taken <= 3 * NOTICES_PER_FLOOR_REQUEST as u64, "starved");
    }
    let n = NOTICES_PER_FLOOR_REQUEST as u64;
    assert_eq!(served_after, [n, 2 * n]);
    assert_eq!(sink.waits(), 0, "the driver never waited in this test");
}

/// R3: a notice out of seq order faults the replica; the hub thread ends,
/// and the driver's next notice fails with `HubGone`.
#[test]
fn a_replica_fault_ends_the_hub_thread() {
    let (mut sink, _requests, notices) = inbox::<VenueOutput>(4, 4);
    let hub = spawn(notices, Hub::without_sessions());
    sink.committed(1, SimTime(1), &[]).unwrap();
    sink.committed(3, SimTime(3), &[]).unwrap();
    let hub = hub.join().unwrap();
    assert!(hub.fault().is_some());
    assert!(sink.committed(4, SimTime(4), &[]).is_err());
}
