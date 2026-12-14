//! The agent API (XM2-15a, CORE 5.4, 5.6).

use xynthex_core::orders::{OrderCommand, Side, Tif};
use xynthex_driver::agent::{
    AgentApi, AgentArrival, AgentCommand, AgentDescriptor, AgentSlot, ArrivalSink,
    FUNDAMENTAL_TIER, SubmitError, limit, run_tier,
};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, ClOrdId, InstrumentId, Lots, OrderId, SimDuration, SimTime, Ticks,
};

/// A sink over a real queue at a fixed instant.
struct Sink {
    now: SimTime,
    queue: EventQueue<(), AgentArrival, ()>,
    pushed: Vec<(SimTime, AgentArrival)>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        self.now
    }
    fn push_arrival(
        &mut self,
        t: SimTime,
        arrival: AgentArrival,
    ) -> Result<OrderKey, ScheduleError> {
        let key = self.queue.push_arrival(t, arrival)?;
        self.pushed.push((t, arrival));
        Ok(key)
    }
}

fn descriptor(tier: Tier, think: u64) -> AgentDescriptor {
    AgentDescriptor {
        kind: "test".to_owned(),
        crate_name: "xynthex-driver".to_owned(),
        version: "0".to_owned(),
        tier,
        think: SimDuration(think),
    }
}

fn new_order(cl_ord_id: Option<ClOrdId>) -> AgentCommand {
    AgentCommand::New {
        instrument: InstrumentId(0),
        side: Side::Buy,
        qty: Lots(1),
        kind: limit(Ticks(100), Tif::Gtc),
        cl_ord_id,
    }
}

fn sink(now: u64) -> Sink {
    Sink {
        now: SimTime(now),
        queue: EventQueue::new(),
        pushed: Vec::new(),
    }
}

#[test]
fn commands_arrive_after_think_plus_latency_with_increasing_cl_ord_ids() {
    let mut slot = AgentSlot::new(
        AgentId(3),
        AccountId(7),
        descriptor(Tier::CrossPlatform, 5),
        SimDuration(10),
    );
    let mut s = sink(1_000);
    let mut api = AgentApi::new(&mut slot, &mut s);
    assert_eq!(api.submit(new_order(None)).unwrap(), Some(ClOrdId(1)));
    assert_eq!(api.submit(new_order(None)).unwrap(), Some(ClOrdId(2)));
    assert_eq!(
        api.submit(AgentCommand::Cancel { order: OrderId(9) })
            .unwrap(),
        None
    );
    assert_eq!(
        api.submit(new_order(Some(ClOrdId(2)))).unwrap_err(),
        SubmitError::DuplicateClOrdId(ClOrdId(2))
    );
    assert_eq!(
        api.submit(new_order(Some(ClOrdId(10)))).unwrap(),
        Some(ClOrdId(10))
    );
    assert_eq!(api.submit(new_order(None)).unwrap(), Some(ClOrdId(11)));
    // Every arrival is a class 3 core command at now + 15 ns, in order.
    let ids: Vec<u64> = s
        .pushed
        .iter()
        .map(|(t, a)| {
            assert_eq!(*t, SimTime(1_015));
            assert_eq!(a.agent, AgentId(3));
            match a.command {
                OrderCommand::New(o) => {
                    assert_eq!(o.account, AccountId(7));
                    o.cl_ord_id.0
                }
                _ => 0,
            }
        })
        .collect();
    assert_eq!(ids, [1, 2, 0, 10, 11]);
}

#[test]
fn a_zero_latency_still_arrives_one_nanosecond_later() {
    let mut slot = AgentSlot::new(
        AgentId(1),
        AccountId(1),
        descriptor(Tier::CrossPlatform, 0),
        SimDuration(0),
    );
    let mut s = sink(50);
    AgentApi::new(&mut slot, &mut s)
        .submit(new_order(None))
        .unwrap();
    assert_eq!(s.pushed[0].0, SimTime(51));
}

#[test]
fn the_run_tier_is_the_weakest() {
    let agents = [
        descriptor(Tier::CrossPlatform, 0),
        descriptor(Tier::SamePlatform, 0),
    ];
    assert_eq!(run_tier(FUNDAMENTAL_TIER, &agents), Tier::SamePlatform);
    assert_eq!(
        run_tier(FUNDAMENTAL_TIER, &agents[..1]),
        Tier::CrossPlatform
    );
    assert_eq!(run_tier(Tier::External, &agents[..1]), Tier::External);
}

#[test]
fn an_overflowing_think_plus_latency_is_refused_without_an_arrival() {
    let mut slot = AgentSlot::new(
        AgentId(1),
        AccountId(1),
        descriptor(Tier::CrossPlatform, u64::MAX),
        SimDuration(1),
    );
    let mut s = sink(0);
    let mut api = AgentApi::new(&mut slot, &mut s);
    assert!(matches!(
        api.submit(new_order(None)),
        Err(SubmitError::Schedule(ScheduleError::TimeExhausted { .. }))
    ));
    assert!(
        api.submit(AgentCommand::Cancel { order: OrderId(1) })
            .is_err()
    );
    assert!(s.pushed.is_empty());
}
