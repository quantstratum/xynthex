//! XM2-03 acceptance: the CORE 2.2 table as the only order, classes and
//! sub-steps in order, the class 0 to 3 versus class 4 split (rule 6), the
//! write-ahead step (CORE 2.3), the book clock (CORE 3.2) and how a run
//! ends.

mod support;

use proptest::prelude::*;
use support::*;
use xynthex_driver::scheduler::{
    AbortCause, Afap, CoreEvent, EventQueue, OrderKey, RunEnd, RunError, RunResults, ScheduleError,
    Slot, SystemStep, TapeStage,
};
use xynthex_types::SimTime;

const MS: u64 = 1_000_000;

fn ms(n: u64) -> SimTime {
    SimTime(n * MS)
}

type Queue = EventQueue<Ctl, u32, Del>;

/// Runs to the end. On success, checks that the tape was sealed exactly
/// once, as the last step, with the results the run returned.
fn run(bench: &mut Bench, queue: Queue, limit: u64) -> Result<RunEnd, RunError<TapeFailed>> {
    let results = dispatcher(queue, limit).run(
        &mut bench.driver,
        &mut bench.core,
        &mut bench.tape,
        &mut bench.setter,
        &mut Afap,
    )?;
    let steps = bench.steps();
    assert_eq!(steps.iter().filter(|s| is_seal(s)).count(), 1);
    assert_eq!(steps.last(), Some(&Step::Seal(results)));
    let last_seq = applied(&steps).last().map_or(0, |(seq, _)| *seq);
    assert_eq!(results.last_seq, last_seq);
    Ok(results.end)
}

#[test]
fn core_gets_all_and_only_classes_0_to_3_and_agents_all_and_only_class_4() {
    let mut bench = Bench::new(Vec::new());
    // Each arrival's output is reported back at t + 2 ns.
    bench.core.script = Box::new(|_, input| match input.event {
        CoreEvent::Arrival(_) => vec![Out {
            fatal: false,
            deliver_at: Some(SimTime(input.key.t.0 + 2)),
        }],
        _ => Vec::new(),
    });
    let mut q = Queue::new();
    q.push_delivery(ms(1), Del::Decide { id: 7, after: 1 })
        .unwrap();
    q.push_arrival(ms(1), 1).unwrap();
    q.reserve_system(ms(1), SystemStep::Marks).unwrap();
    q.reserve_fundamental(ms(1)).unwrap();
    q.push_control(ms(1), Ctl::Other(0)).unwrap();
    q.push_delivery(ms(2), Del::Report(0)).unwrap();
    let end = run(&mut bench, q, 100).unwrap();

    let steps = bench.steps();
    let core = applied(&steps);
    let agents = delivered(&steps);
    assert!(core.iter().all(|(_, k)| k.class <= 3));
    assert!(agents.iter().all(|k| k.class == 4));
    // seq is 1, 2, 3... with no gap.
    let seqs: Vec<u64> = core.iter().map(|(s, _)| *s).collect();
    assert_eq!(
        seqs,
        (1..=u64::try_from(core.len()).unwrap()).collect::<Vec<_>>()
    );
    // Control, fundamental, marks, arrival 1; then the agent's command 7 at
    // 1 ms + 1 ns; then the reports.
    let slots: Vec<Option<Slot>> = core.iter().map(|(_, k)| k.slot()).collect();
    assert_eq!(
        slots,
        [
            Some(Slot::Control),
            Some(Slot::Fundamental),
            Some(Slot::System(SystemStep::Marks)),
            Some(Slot::Arrival),
            Some(Slot::Arrival),
        ]
    );
    assert_eq!(core[4].1.t, SimTime(MS + 1));
    // Decide at 1 ms, report of arrival 1 at 1 ms + 2, report of command 7
    // at 1 ms + 3, the seeded report at 2 ms.
    let times: Vec<u64> = agents.iter().map(|k| k.t.0).collect();
    assert_eq!(times, [MS, MS + 2, MS + 3, 2 * MS]);
    assert_eq!(end, RunEnd::Completed { last_seq: 5 });
}

#[test]
fn every_input_is_taped_before_it_is_applied_with_the_book_clock_of_its_t() {
    let mut bench = Bench::new(Vec::new());
    bench.core.script = Box::new(|_, _| {
        vec![Out {
            fatal: false,
            deliver_at: None,
        }]
    });
    let mut q = Queue::new();
    for (i, t) in [0, 999_999, MS, 5 * MS + 1, 5 * MS + 999_999, 7 * MS]
        .into_iter()
        .enumerate()
    {
        q.push_arrival(SimTime(t), u32::try_from(i).unwrap())
            .unwrap();
    }
    run(&mut bench, q, 1).unwrap();
    let steps = bench.steps();
    let mut expected = Vec::new();
    for (seq, key) in applied(&steps) {
        expected.push(Step::AppendInput { seq, key });
        expected.push(Step::Apply {
            seq,
            key,
            clock_ms: key.t.0 / MS,
        });
        expected.push(Step::AppendOutputs { seq, n: 1 });
        expected.push(Step::Route { key });
        expected.push(Step::Calendar { key });
    }
    assert_eq!(&steps[..steps.len() - 1], expected);
    assert!(is_seal(&steps[steps.len() - 1]));
    assert_eq!(bench.clock.millis(), 7);
}

#[test]
fn a_failed_input_append_applies_nothing_and_leaves_the_clock() {
    let mut bench = Bench::new(Vec::new());
    bench.tape.fail = FailAt::AppendInput(2);
    let mut q = Queue::new();
    q.push_arrival(ms(3), 1).unwrap();
    q.push_arrival(ms(9), 2).unwrap();
    let err = run(&mut bench, q, 1).unwrap_err();
    assert_eq!(
        err,
        RunError::Tape {
            seq: 2,
            stage: TapeStage::AppendInput,
            error: TapeFailed
        }
    );
    let steps = bench.steps();
    assert_eq!(applied(&steps).len(), 1);
    assert!(!steps.iter().any(is_seal));
    assert_eq!(bench.clock.millis(), 3);
}

#[test]
fn a_failed_output_append_stops_unsealed_after_the_apply() {
    let mut bench = Bench::new(Vec::new());
    bench.tape.fail = FailAt::AppendOutputs(1);
    let mut q = Queue::new();
    q.push_arrival(ms(3), 1).unwrap();
    q.push_arrival(ms(4), 2).unwrap();
    let err = run(&mut bench, q, 1).unwrap_err();
    assert_eq!(
        err,
        RunError::Tape {
            seq: 1,
            stage: TapeStage::AppendOutputs,
            error: TapeFailed
        }
    );
    let steps = bench.steps();
    assert_eq!(applied(&steps).len(), 1);
    assert!(
        !steps
            .iter()
            .any(|s| matches!(s, Step::Route { .. } | Step::Seal(_)))
    );
}

#[test]
fn a_failed_seal_is_a_tape_error() {
    let mut bench = Bench::new(Vec::new());
    bench.tape.fail = FailAt::Seal;
    let mut q = Queue::new();
    q.push_arrival(ms(1), 1).unwrap();
    assert_eq!(
        run(&mut bench, q, 1).unwrap_err(),
        RunError::Tape {
            seq: 1,
            stage: TapeStage::Seal,
            error: TapeFailed
        }
    );
}

#[test]
fn a_fatal_output_is_taped_then_the_run_seals_and_nothing_else_runs() {
    let mut bench = Bench::new(Vec::new());
    bench.core.script = Box::new(|seq, input| {
        vec![
            Out {
                fatal: false,
                deliver_at: Some(input.key.t),
            },
            Out {
                fatal: seq == 2,
                deliver_at: None,
            },
        ]
    });
    let mut q = Queue::new();
    q.push_arrival(ms(1), 1).unwrap();
    q.push_arrival(ms(1), 2).unwrap();
    // Pending at the same instant: never delivered.
    q.push_delivery(ms(1), Del::Report(9)).unwrap();
    q.push_arrival(ms(2), 3).unwrap();
    assert_eq!(run(&mut bench, q, 10).unwrap(), RunEnd::Fatal { seq: 2 });
    let steps = bench.steps();
    let fatal_at = steps
        .iter()
        .position(|s| *s == Step::AppendOutputs { seq: 2, n: 2 })
        .unwrap();
    assert_eq!(steps.len(), fatal_at + 2);
    assert!(is_seal(&steps[fatal_at + 1]));
    assert!(delivered(&steps).is_empty());
}

#[test]
fn a_stop_is_applied_and_sealed_and_nothing_after_it_runs_even_at_the_same_t() {
    let mut bench = Bench::new(vec![Recurring {
        step: SystemStep::Index,
        start: ms(0),
        every: MS,
        count: u32::MAX,
    }]);
    let mut q = Queue::new();
    bench.driver.seed(&mut q);
    q.push_control(ms(5), Ctl::Stop).unwrap();
    // Same instant, later classes: never dispatched.
    q.push_arrival(ms(5), 1).unwrap();
    q.push_delivery(ms(5), Del::Report(1)).unwrap();
    // The lazy calendar never empties the queue: the stop ends the run.
    let end = run(&mut bench, q, 10).unwrap();
    let steps = bench.steps();
    let core = applied(&steps);
    // Index at 0..=4 ms, then the stop at 5 ms (class 0 before 2.1).
    assert_eq!(core.len(), 6);
    assert_eq!(
        end,
        RunEnd::Stopped {
            seq: 6,
            by_operator: false,
        }
    );
    assert_eq!(core[5].1.slot(), Some(Slot::Control));
    assert!(delivered(&steps).is_empty());
    let after_stop = steps
        .iter()
        .position(|s| *s == Step::AppendOutputs { seq: 6, n: 0 })
        .unwrap();
    assert_eq!(steps.len(), after_stop + 2);
    assert!(is_seal(&steps[after_stop + 1]));
}

#[test]
fn an_agent_re_arming_a_timer_at_now_hits_the_class_4_limit() {
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_delivery(
        ms(3),
        Del::Timer {
            left: u32::MAX,
            after: 0,
        },
    )
    .unwrap();
    let end = run(&mut bench, q, 50).unwrap();
    assert_eq!(
        end,
        RunEnd::Aborted {
            last_seq: 0,
            cause: AbortCause::Class4Limit {
                t: ms(3),
                limit: 50
            }
        }
    );
    let steps = bench.steps();
    assert_eq!(delivered(&steps).len(), 50);
}

#[test]
fn the_class_4_limit_counts_per_instant() {
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    // 3 timers at each of 1, 2 and 3 ms, then one step forward: never more
    // than 3 at one instant.
    for t in [ms(1), ms(2), ms(3)] {
        q.push_delivery(t, Del::Timer { left: 2, after: 0 })
            .unwrap();
    }
    assert_eq!(
        run(&mut bench, q, 3).unwrap(),
        RunEnd::Completed { last_seq: 0 }
    );
    assert_eq!(delivered(&bench.steps()).len(), 9);
}

#[test]
fn a_rejected_hook_request_aborts_the_run_and_seals() {
    let mut bench = Bench::new(Vec::new());
    bench.driver.route_extra = Some(Box::new(|cx| {
        let before = SimTime(cx.now().0 - 1);
        cx.push_delivery(before, Del::Report(0)).map(|_| ())
    }));
    let mut q = Queue::new();
    q.push_arrival(ms(2), 1).unwrap();
    let end = run(&mut bench, q, 1).unwrap();
    assert_eq!(
        end,
        RunEnd::Aborted {
            last_seq: 1,
            cause: AbortCause::Schedule(ScheduleError::TooSoon {
                t: SimTime(2 * MS - 1),
                slot: Slot::Delivery,
                earliest: ms(2)
            })
        }
    );
}

#[test]
fn an_agent_command_arrives_at_least_1_ns_after_its_decision() {
    // At now: rejected.
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_delivery(ms(4), Del::Decide { id: 1, after: 0 })
        .unwrap();
    assert_eq!(
        run(&mut bench, q, 1).unwrap(),
        RunEnd::Aborted {
            last_seq: 0,
            cause: AbortCause::Schedule(ScheduleError::TooSoon {
                t: ms(4),
                slot: Slot::Arrival,
                earliest: SimTime(4 * MS + 1)
            })
        }
    );
    // At the last instant there is no now + 1 ns.
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_delivery(SimTime(u64::MAX), Del::Decide { id: 1, after: 0 })
        .unwrap();
    assert_eq!(
        run(&mut bench, q, 1).unwrap(),
        RunEnd::Aborted {
            last_seq: 0,
            cause: AbortCause::Schedule(ScheduleError::TimeExhausted {
                now: SimTime(u64::MAX)
            })
        }
    );
}

#[test]
fn two_requests_for_one_sub_step_make_one_input() {
    // Two calendars with fixings at the same instants (two expiries).
    let twap = |start| Recurring {
        step: SystemStep::Twap,
        start,
        every: MS,
        count: 3,
    };
    let mut bench = Bench::new(vec![twap(ms(1)), twap(ms(1))]);
    let mut q = Queue::new();
    bench.driver.seed(&mut q);
    assert_eq!(q.len(), 1);
    run(&mut bench, q, 1).unwrap();
    let core = applied(&bench.steps());
    let times: Vec<SimTime> = core.iter().map(|(_, k)| k.t).collect();
    assert_eq!(times, [ms(1), ms(2), ms(3)]);
}

#[test]
fn a_calendar_cannot_re_reserve_the_sub_step_it_is_in() {
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.reserve_system(ms(1), SystemStep::Funding).unwrap();
    let d = dispatcher(q, 1);
    // A driver whose calendar re-reserves the dispatched slot.
    struct Again(Driver);
    impl xynthex_driver::scheduler::Hooks<Ctl, u32, Del, Out> for Again {
        type Input = Input;
        fn assemble(&mut self, key: OrderKey, event: CoreEvent<Ctl, u32>) -> Input {
            self.0.assemble(key, event)
        }
        fn route(
            &mut self,
            cx: &mut xynthex_driver::scheduler::RouteCx<'_, Ctl, u32, Del>,
            key: OrderKey,
            outputs: &[Out],
        ) -> Result<(), ScheduleError> {
            self.0.route(cx, key, outputs)
        }
        fn on_dispatched(
            &mut self,
            cx: &mut xynthex_driver::scheduler::CalendarCx<'_, Ctl, u32, Del>,
            key: OrderKey,
        ) -> Result<(), ScheduleError> {
            cx.reserve_system(key.t, SystemStep::Funding).map(|_| ())
        }
        fn on_delivery(
            &mut self,
            cx: &mut xynthex_driver::scheduler::AgentCx<'_, Ctl, u32, Del>,
            key: OrderKey,
            delivery: Del,
        ) -> Result<(), ScheduleError> {
            self.0.on_delivery(cx, key, delivery)
        }
    }
    let mut hooks = Again(Driver::new(bench.log.clone(), Vec::new()));
    let results = d
        .run(
            &mut hooks,
            &mut bench.core,
            &mut bench.tape,
            &mut bench.setter,
            &mut Afap,
        )
        .unwrap();
    assert_eq!(
        results.end,
        RunEnd::Aborted {
            last_seq: 1,
            cause: AbortCause::Schedule(ScheduleError::AlreadyDispatched {
                t: ms(1),
                slot: Slot::System(SystemStep::Funding)
            })
        }
    );
}

#[test]
fn a_stopped_run_is_terminal() {
    // Stop at 1 ms and an arrival at 2 ms. `run` consumes the dispatcher, so
    // the arrival can never be applied by a second call (the compile_fail
    // doctest on `Dispatcher::run` checks that a second call is rejected).
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_control(ms(1), Ctl::Stop).unwrap();
    q.push_arrival(ms(2), 1).unwrap();
    assert_eq!(
        run(&mut bench, q, 1).unwrap(),
        RunEnd::Stopped {
            seq: 1,
            by_operator: false,
        }
    );
    let steps = bench.steps();
    assert_eq!(applied(&steps).len(), 1);
    assert_eq!(
        steps.last(),
        Some(&Step::Seal(RunResults {
            end: RunEnd::Stopped {
                seq: 1,
                by_operator: false,
            },
            last_seq: 1,
            final_t: Some(ms(1)),
        }))
    );
}

#[test]
fn every_end_reaches_the_seal_with_its_cause() {
    // Completed: final_t is the last input's t, not the later delivery's.
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_arrival(ms(1), 1).unwrap();
    q.push_delivery(ms(3), Del::Report(0)).unwrap();
    run(&mut bench, q, 1).unwrap();
    assert_eq!(
        bench.steps().last(),
        Some(&Step::Seal(RunResults {
            end: RunEnd::Completed { last_seq: 1 },
            last_seq: 1,
            final_t: Some(ms(1)),
        }))
    );
    // Completed with nothing dispatched.
    let mut bench = Bench::new(Vec::new());
    run(&mut bench, Queue::new(), 1).unwrap();
    assert_eq!(
        bench.steps(),
        [Step::Seal(RunResults {
            end: RunEnd::Completed { last_seq: 0 },
            last_seq: 0,
            final_t: None,
        })]
    );
    // Fatal.
    let mut bench = Bench::new(Vec::new());
    bench.core.script = Box::new(|_, _| {
        vec![Out {
            fatal: true,
            deliver_at: None,
        }]
    });
    let mut q = Queue::new();
    q.push_arrival(ms(2), 1).unwrap();
    run(&mut bench, q, 1).unwrap();
    assert_eq!(
        bench.steps().last(),
        Some(&Step::Seal(RunResults {
            end: RunEnd::Fatal { seq: 1 },
            last_seq: 1,
            final_t: Some(ms(2)),
        }))
    );
    // Aborted on the class 4 limit, with only deliveries: no input, so no
    // final_t.
    let mut bench = Bench::new(Vec::new());
    let mut q = Queue::new();
    q.push_delivery(ms(4), Del::Timer { left: 5, after: 0 })
        .unwrap();
    run(&mut bench, q, 2).unwrap();
    assert_eq!(
        bench.steps().last(),
        Some(&Step::Seal(RunResults {
            end: RunEnd::Aborted {
                last_seq: 0,
                cause: AbortCause::Class4Limit { t: ms(4), limit: 2 },
            },
            last_seq: 0,
            final_t: None,
        }))
    );
}

#[test]
fn the_tape_gets_the_dispatched_key_not_the_assembled_one() {
    let mut bench = Bench::new(Vec::new());
    bench.driver.corrupt_key = true;
    let mut q = Queue::new();
    let a = q.push_arrival(ms(1), 1).unwrap();
    let b = q.reserve_system(ms(2), SystemStep::Funding).unwrap().key();
    run(&mut bench, q, 1).unwrap();
    let steps = bench.steps();
    let taped: Vec<OrderKey> = steps
        .iter()
        .filter_map(|s| match s {
            Step::AppendInput { key, .. } => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(taped, [a, b]);
    // The buggy assembler did change the core's copy.
    assert!(applied(&steps).iter().all(|(_, k)| k.ins >= 1_000));
}

/// One seeded event of the property test.
#[derive(Debug, Clone)]
enum Seed {
    Slot(usize, u64),
    Decide(u64, u64),
    Timer(u64, u32, u64),
}

fn seed_strategy() -> impl Strategy<Value = Seed> {
    prop_oneof![
        (0..12_usize, 0..4_u64).prop_map(|(slot, t)| Seed::Slot(slot, t)),
        (0..4_u64, 0..3_u64).prop_map(|(t, after)| Seed::Decide(t, after)),
        (0..4_u64, 0..3_u32, 0..2_u64).prop_map(|(t, left, after)| Seed::Timer(t, left, after)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Classes and sub-steps run in table order. Events are seeded in a
    /// random order, at a few shared instants (so ties within an instant
    /// are common), and agents push commands and timers while the run
    /// dispatches. The dispatched keys are strictly increasing, and each
    /// instant's rows come in the order of `Slot::ALL`.
    #[test]
    fn dispatch_follows_the_key_and_the_table(seeds in prop::collection::vec(seed_strategy(), 0..40)) {
        let mut bench = Bench::new(Vec::new());
        // Every input is reported back at t + 1 ns, so routing also pushes.
        bench.core.script = Box::new(|_, input| vec![Out {
            fatal: false,
            deliver_at: Some(SimTime(input.key.t.0 + 1)),
        }]);
        let mut q = Queue::new();
        let mut seeded: Vec<OrderKey> = Vec::new();
        for (i, seed) in seeds.iter().enumerate() {
            let id = u32::try_from(i).unwrap();
            let key = match *seed {
                Seed::Slot(slot, t) => match Slot::ALL[slot] {
                    Slot::Control => q.push_control(SimTime(t * 10), Ctl::Other(id)).unwrap(),
                    Slot::Fundamental => q.reserve_fundamental(SimTime(t * 10)).unwrap().key(),
                    Slot::System(step) => q.reserve_system(SimTime(t * 10), step).unwrap().key(),
                    Slot::Arrival => q.push_arrival(SimTime(t * 10), id).unwrap(),
                    Slot::Delivery => q.push_delivery(SimTime(t * 10), Del::Report(0)).unwrap(),
                },
                Seed::Decide(t, after) => q.push_delivery(SimTime(t * 10), Del::Decide { id, after: after + 1 }).unwrap(),
                Seed::Timer(t, left, after) => q.push_delivery(SimTime(t * 10), Del::Timer { left, after }).unwrap(),
            };
            if !seeded.contains(&key) {
                seeded.push(key);
            }
        }
        let end = run(&mut bench, q, 1_000).unwrap();
        let drained = matches!(end, RunEnd::Completed { .. });
        prop_assert!(drained, "run ended with {:?}", end);

        let steps = bench.steps();
        let mut dispatched: Vec<OrderKey> = Vec::new();
        for s in &steps {
            match s {
                Step::Apply { key, .. } | Step::Deliver { key, .. } => dispatched.push(*key),
                _ => {}
            }
        }
        // Strictly increasing keys: the pop order is the key order, pushes
        // during the run included.
        prop_assert!(dispatched.windows(2).all(|w| w[0] < w[1]));
        // Every seeded event ran exactly once, in key order.
        let mut sorted = seeded.clone();
        sorted.sort();
        let ran_seeded: Vec<OrderKey> = dispatched.iter().copied().filter(|k| seeded.contains(k)).collect();
        prop_assert_eq!(ran_seeded, sorted);
        // Within one instant, rows follow the table.
        let rank = |k: &OrderKey| Slot::ALL.iter().position(|s| Some(*s) == k.slot()).unwrap();
        for w in dispatched.windows(2) {
            if w[0].t == w[1].t {
                prop_assert!(rank(&w[0]) <= rank(&w[1]));
            }
        }
        // The split, and seq without gaps.
        let core = applied(&steps);
        prop_assert!(core.iter().all(|(_, k)| k.class <= 3));
        prop_assert!(delivered(&steps).iter().all(|k| k.class == 4));
        let seqs: Vec<u64> = core.iter().map(|(s, _)| *s).collect();
        prop_assert_eq!(seqs, (1..=u64::try_from(core.len()).unwrap()).collect::<Vec<_>>());
    }
}
