//! Lockstep (XM5-08): the tests of `docs/design/lockstep.md` 10, with a
//! scripted controller over the scenario of `lockstep_support`.

mod lockstep_support;

use lockstep_support::*;
use xynthex_core::orders::{Side, Tif};
use xynthex_driver::agent::{AgentCommand, limit};
use xynthex_driver::feed::LatencyModel;
use xynthex_driver::lockstep::{Actions, LockstepError, Step};
use xynthex_driver::scheduler::{AbortCause, RunEnd, ScheduleError};
use xynthex_tape::manifest::{ClockMode, EndReason, LockstepEnd, Tier};
use xynthex_types::{AgentId, ClOrdId, InstrumentId, Lots, SimDuration, SimTime, Ticks};

const SEED: u64 = 7;

fn hashes(m: &xynthex_tape::Manifest) -> ([u8; 32], [u8; 32]) {
    let r = m.results.as_ref().expect("sealed");
    (r.input_hash, r.output_hash)
}

fn new_order(cl_ord_id: Option<ClOrdId>) -> AgentCommand {
    AgentCommand::New {
        instrument: InstrumentId(1),
        side: Side::Buy,
        qty: Lots(1),
        kind: limit(Ticks(100), Tif::Gtc),
        cl_ord_id,
    }
}

fn decision(run: &mut Lr) -> xynthex_driver::lockstep::Decision<Ev, Out, Replica> {
    match run.run_until_decision().unwrap() {
        Step::Decision(d) => d,
        Step::Ended(r) => panic!("ended: {r:?}"),
    }
}

/// Test 1: a lockstep run replays its input tape under AFAP to the recorded
/// `output_hash`; a copy with one flipped action byte is refused.
#[test]
fn a_lockstep_run_replays_to_its_output_hash() {
    let setup = Setup::standard(&[A]);
    let mut run = start(&setup, "replay", SEED);
    let (results, decisions) = drive(&mut run, &setup);
    drop(run);
    assert!(!decisions.is_empty());
    assert_eq!(
        results.run.end,
        RunEnd::Stopped {
            seq: results.run.last_seq,
            by_operator: false
        }
    );
    let d = dir(&format!("replay-{SEED}"));
    replay(&d).unwrap();
    // registry.md 2.1: the lockstep run names its execution in `diag/`.
    let diag = std::fs::read_to_string(d.join("diag").join("driver.jsonl")).unwrap();
    let first = diag.lines().next().unwrap();
    assert!(
        first.starts_with(r#"{"execution_id":"#) && first.contains(r#""kind":"execution""#),
        "{first}"
    );

    // One flipped byte in the body of an action of A.
    let copy = dir("replay-flipped");
    let _ = std::fs::remove_dir_all(&copy);
    std::fs::create_dir_all(&copy).unwrap();
    for f in std::fs::read_dir(&d).unwrap() {
        let f = f.unwrap();
        // `diag/` is not needed for replay (CORE 10.1).
        if f.path().is_file() {
            std::fs::copy(f.path(), copy.join(f.file_name())).unwrap();
        }
    }
    let action = inputs(&d)
        .into_iter()
        .find_map(|(_, _, i)| match &i {
            In::Order(a) if a.agent == A => Some(body(&i)),
            _ => None,
        })
        .expect("an action of A");
    let path = copy.join(xynthex_tape::run::INPUTS);
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes
        .windows(action.len())
        .position(|w| w == action)
        .expect("the action's body");
    bytes[at + action.len() - 1] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert!(replay(&copy).is_err());
}

/// The preconditions of test 2 hold in the reference run of `setup`.
fn ties_are_present(name: &str) {
    let arrivals = arrivals(&dir(&format!("{name}-{SEED}")));
    let at = |t: u64| -> Vec<u32> {
        arrivals
            .iter()
            .filter(|(u, _)| *u == t)
            .map(|(_, a)| *a)
            .collect()
    };
    let instants: std::collections::BTreeSet<u64> = arrivals.iter().map(|(t, _)| *t).collect();
    // An agent that submits before A at the same `t`, with a tie.
    assert!(
        instants.iter().any(|t| {
            let v = at(*t);
            let b = v.iter().position(|a| *a == B.0);
            let a = v.iter().rposition(|a| *a == A.0);
            matches!((b, a), (Some(b), Some(a)) if b < a)
        }),
        "a tie of B before A"
    );
    // An agent called between two decision deliveries of A, with a tie.
    assert!(
        instants.iter().any(|t| {
            let v = at(*t);
            let first = v.iter().position(|a| *a == A.0);
            let last = v.iter().rposition(|a| *a == A.0);
            matches!((first, last), (Some(f), Some(l)) if v[f..l].contains(&D.0))
        }),
        "a tie of D between two arrivals of A"
    );
    // A drawn latency: A's arrivals are not all at one offset.
    let offsets: std::collections::BTreeSet<u64> = arrivals
        .iter()
        .filter(|(_, a)| *a == A.0)
        .map(|(t, _)| t % 10)
        .collect();
    assert!(offsets.len() > 1, "drawn latency {offsets:?}");
    // A decision instant equal to an arrival instant of A.
    assert!(
        offsets.contains(&0),
        "an arrival of A at a decision instant"
    );
    // A report to A on a decision instant, after its delivery there: an
    // arrival of A at offset 8 is reported 2 ns later, pushed after the
    // timer at that instant.
    assert!(offsets.contains(&8), "a report of A at a decision instant");
    // A feed message on a decision instant after the delivery: an order at
    // offset 9 is published 1 ns later.
    assert!(
        arrivals.iter().any(|(t, _)| t % 10 == 9),
        "a feed message at a decision instant"
    );
}

/// Test 2: a controller that returns the decisions of an in-process agent
/// gives the hashes of the run where that agent is in process, with the
/// tie cases; with two controlled agents too; A is delivered inside the
/// wake hook, which calls C, A, D and A2 in turn, and D is called between
/// A's wake delivery and its timer delivery at the same `t`.
#[test]
fn a_controller_of_an_in_process_agent_gives_its_hashes() {
    for (name, controlled) in [("eq-one", vec![A]), ("eq-two", vec![A, A2])] {
        let setup = Setup::standard(&controlled);
        let reference = format!("{name}-ref");
        let (expected, _) = in_process(&setup, &reference, SEED);
        ties_are_present(&reference);
        let mut run = start(&setup, name, SEED);
        let (results, decisions) = drive(&mut run, &setup);
        drop(run);
        let got = sealed(&dir(&format!("{name}-{SEED}")));
        assert_eq!(hashes(&got), hashes(&expected), "{name}");
        // Equal tapes, but a controlled run and an in-process run of one
        // configuration never share a `RunId` (DES-SCEN 6.1).
        assert_ne!(got.run.run_id, expected.run.run_id, "{name}");
        assert_eq!(results.run.last_seq, expected.results.unwrap().input_count);
        assert!(
            decisions
                .iter()
                .any(|d| d.agents.iter().any(|(_, v)| v.len() == 2))
        );
    }
}

/// Test 3: a controlled agent that submits nothing gives the hashes of the
/// run where it is an in-process agent that never submits.
#[test]
fn a_silent_controlled_agent_changes_nothing() {
    let setup = Setup::standard(&[A]).silent(A);
    let (expected, _) = in_process(&setup, "silent-ref", SEED);
    let mut run = start(&setup, "silent", SEED);
    let mut n = 0;
    loop {
        match run.run_until_decision().unwrap() {
            Step::Ended(_) => break,
            Step::Decision(d) => {
                n += 1;
                run.submit(&silent_actions(&d)).unwrap();
            }
        }
    }
    drop(run);
    assert!(n > 0);
    assert_eq!(
        hashes(&sealed(&dir(&format!("silent-{SEED}")))),
        hashes(&expected)
    );
}

/// Test 4: the manifest records the lockstep run.
#[test]
fn the_manifest_records_lockstep() {
    let setup = Setup::standard(&[A, A2]);
    let mut run = start(&setup, "manifest", SEED);
    let mut logics = setup.controller();
    for _ in 0..3 {
        let d = decision(&mut run);
        run.submit(&actions_of(&mut logics, &d)).unwrap();
    }
    let results = run.end(LockstepEnd::Truncated).unwrap();
    let m = sealed(&dir(&format!("manifest-{SEED}")));
    assert_eq!(m.run.clock_mode, ClockMode::Lockstep);
    assert_eq!(m.run.tier, Tier::External);
    assert!(!m.run.external_participants);
    let l = m.lockstep.as_ref().unwrap();
    assert_eq!(l.max_commands, 3);
    assert_eq!(l.controlled().collect::<Vec<_>>(), [A.0, A2.0]);
    assert_eq!(l.role, xynthex_tape::manifest::EvalRole::Training);
    let r = m.results.as_ref().unwrap();
    assert_eq!(r.end, EndReason::Stopped);
    let o = r.lockstep.as_ref().unwrap();
    assert_eq!(o.end, Some(LockstepEnd::Truncated));
    assert_eq!(o.decisions.as_slice(), [(A.0, 3), (A2.0, 3)]);
    assert_eq!(&results.lockstep, o);
    // An AFAP run has no lockstep group.
    let (afap, _) = in_process(&setup, "manifest-ref", SEED);
    assert!(afap.lockstep.is_none() && afap.results.unwrap().lockstep.is_none());
    assert_eq!(afap.run.clock_mode, ClockMode::Afap);
}

fn last_input(name: &str) -> (u64, u8, In) {
    inputs(&dir(name)).pop().unwrap()
}

/// Test 5: every way a lockstep run ends.
#[test]
fn ending_a_lockstep_run() {
    let setup = Setup::standard(&[A]);
    let stop = In::Stop(Ctl { operator: true });

    // In Running, after a submit: the stop at `t_last + 1 ns`, `Stopped`.
    let mut run = start(&setup, "end-running", SEED);
    let mut logics = setup.controller();
    let mut d = decision(&mut run);
    run.submit(&actions_of(&mut logics, &d)).unwrap();
    d = decision(&mut run);
    run.submit(&actions_of(&mut logics, &d)).unwrap();
    let r = run.end(LockstepEnd::Terminated).unwrap();
    assert!(matches!(
        r.run.end,
        RunEnd::Stopped {
            by_operator: true,
            ..
        }
    ));
    assert_eq!(
        last_input(&format!("end-running-{SEED}")),
        (d.t.0 + 1, 0, stop.clone())
    );
    assert_eq!(r.run.final_t, Some(SimTime(d.t.0 + 1)));
    let name = format!("end-running-{SEED}");
    assert_eq!(sealed(&dir(&name)).results.unwrap().end, EndReason::Stopped);
    replay(&dir(&name)).unwrap();
    assert_eq!(run.run_until_decision(), Err(LockstepError::Sealed));

    // In Pending: the decision's actions are not taped.
    let mut run = start(&setup, "end-pending", SEED);
    let d = decision(&mut run);
    let r = run.end(LockstepEnd::Terminated).unwrap();
    let name = format!("end-pending-{SEED}");
    let all = inputs(&dir(&name));
    assert_eq!(all.last().unwrap(), &(d.t.0 + 1, 0, stop.clone()));
    assert!(
        !all.iter()
            .any(|(_, _, i)| matches!(i, In::Order(a) if a.agent == A))
    );
    assert_eq!(r.lockstep.end, Some(LockstepEnd::Terminated));
    replay(&dir(&name)).unwrap();

    // Before the first dispatch: the stop at the run start.
    let mut run = start(&setup, "end-first", SEED);
    run.end(LockstepEnd::Abandoned).unwrap();
    let name = format!("end-first-{SEED}");
    assert_eq!(inputs(&dir(&name)), [(setup.start, 0, stop.clone())]);
    replay(&dir(&name)).unwrap();

    // The scheduled stop queued at `t_last + 1 ns` wins the tie: the run
    // ends `Completed`, the lockstep end is recorded, no second stop.
    let mut tie = Setup::standard(&[A]);
    tie.specs.retain(|s| s.id == A.0);
    tie.wake_period = 0;
    tie.stop_at = Some(11);
    let mut run = start(&tie, "end-tie", SEED);
    assert_eq!(decision(&mut run).t, SimTime(10));
    let r = run.end(LockstepEnd::Terminated).unwrap();
    assert!(matches!(
        r.run.end,
        RunEnd::Stopped {
            by_operator: false,
            ..
        }
    ));
    let name = format!("end-tie-{SEED}");
    assert_eq!(
        inputs(&dir(&name)),
        [(11, 0, In::Stop(Ctl { operator: false }))]
    );
    let m = sealed(&dir(&name));
    let res = m.results.unwrap();
    assert_eq!(res.end, EndReason::Completed);
    assert_eq!(res.lockstep.unwrap().end, Some(LockstepEnd::Terminated));
    replay(&dir(&name)).unwrap();

    // The scenario stop: `Ended`, `Completed`, no lockstep end.
    let mut run = start(&setup, "end-scheduled", SEED);
    let (r, _) = drive(&mut run, &setup);
    assert!(matches!(
        r.run.end,
        RunEnd::Stopped {
            by_operator: false,
            ..
        }
    ));
    assert_eq!(r.lockstep.end, None);
    let res = sealed(&dir(&format!("end-scheduled-{SEED}")))
        .results
        .unwrap();
    assert_eq!(res.end, EndReason::Completed);

    // Dropping a Running run seals it as `end(Abandoned)`.
    let mut run = start(&setup, "end-drop", SEED);
    let d = decision(&mut run);
    run.submit(&silent_actions(&d)).unwrap();
    drop(run);
    let name = format!("end-drop-{SEED}");
    let res = sealed(&dir(&name)).results.unwrap();
    assert_eq!(res.end, EndReason::Stopped);
    assert_eq!(res.lockstep.unwrap().end, Some(LockstepEnd::Abandoned));
    replay(&dir(&name)).unwrap();
}

/// Test 6: every error of lockstep.md 7. A refused `submit` changes
/// nothing: a later valid one gives the hashes of a run with no refused
/// call.
#[test]
fn every_error_and_refusals_change_nothing() {
    let setup = Setup::standard(&[A, A2]);
    let mut run = start(&setup, "errors", SEED);
    assert_eq!(run.submit(&Vec::new()), Err(LockstepError::NotPending));
    let mut logics = setup.controller();
    let mut d = decision(&mut run);
    // A wake instant, where A and A2 have two deliveries each.
    while d.agents.len() < 2 || d.agents[0].1.len() < 2 {
        run.submit(&actions_of(&mut logics, &d)).unwrap();
        d = decision(&mut run);
    }
    assert_eq!(run.run_until_decision(), Err(LockstepError::Pending));
    let two = |a: Vec<(usize, Vec<AgentCommand>)>, b: Vec<(usize, Vec<AgentCommand>)>| -> Actions {
        vec![(A, a), (A2, b)]
    };
    let ok = || vec![(0, vec![new_order(None)])];
    let refused: Vec<(Actions, LockstepError<xynthex_tape::TapeError>)> = vec![
        (
            vec![(A, ok()), (A2, ok()), (B, ok())],
            LockstepError::NotInDecision(B),
        ),
        (vec![(A, ok())], LockstepError::Missing(A2)),
        (
            vec![(A, ok()), (A, ok()), (A2, ok())],
            LockstepError::Repeated(A),
        ),
        (vec![(A2, ok()), (A, ok())], LockstepError::OutOfOrder),
        (
            two(vec![(2, vec![])], vec![]),
            LockstepError::UnknownDelivery { agent: A, index: 2 },
        ),
        (
            two(vec![(1, vec![]), (0, vec![])], vec![]),
            LockstepError::DeliveryOrder { agent: A, index: 0 },
        ),
        (
            two(vec![(0, vec![new_order(None); 4])], vec![]),
            LockstepError::TooManyCommands {
                agent: A,
                index: 0,
                n: 4,
                max: 3,
            },
        ),
        (
            two(vec![], vec![(0, vec![new_order(Some(ClOrdId(0)))])]),
            LockstepError::DuplicateClOrdId(A2, ClOrdId(0)),
        ),
        (
            two(
                vec![
                    (0, vec![new_order(Some(ClOrdId(u64::MAX)))]),
                    (1, vec![new_order(None)]),
                ],
                vec![],
            ),
            LockstepError::ClOrdIdExhausted(A),
        ),
    ];
    for (actions, error) in refused {
        assert_eq!(run.submit(&actions), Err(error));
    }
    // The decision is still held: the controller's actions go through and
    // the run has the hashes of one with no refused call.
    run.submit(&actions_of(&mut logics, &d)).unwrap();
    loop {
        match run.run_until_decision().unwrap() {
            Step::Ended(_) => break,
            Step::Decision(d) => run.submit(&actions_of(&mut logics, &d)).unwrap(),
        }
    }
    assert_eq!(run.submit(&Vec::new()), Err(LockstepError::Sealed));
    assert!(matches!(
        run.end(LockstepEnd::Abandoned),
        Err(LockstepError::Sealed)
    ));
    drop(run);
    let mut clean = start(&setup, "errors-clean", SEED);
    drive(&mut clean, &setup);
    drop(clean);
    assert_eq!(
        hashes(&sealed(&dir(&format!("errors-{SEED}")))),
        hashes(&sealed(&dir(&format!("errors-clean-{SEED}"))))
    );

    // Exactly `max_commands` commands for one delivery are accepted.
    let mut run = start(&setup, "errors-max", SEED);
    let d = decision(&mut run);
    let mut actions = silent_actions(&d);
    actions[0].1[0].1 = vec![new_order(None); 3];
    run.submit(&actions).unwrap();
}

/// Test 6, `TimeExhausted`: an arrival instant of `submit`, and the stop
/// instant of `end`, that overflow simulated time abort the run with cause
/// `Schedule`, sealed; the next call is refused as `Sealed`.
#[test]
fn time_exhausted_aborts_and_seals() {
    let mut far = Setup::standard(&[A]);
    far.specs.retain(|s| s.id == A.0);
    far.specs[0].think = u64::MAX;
    far.specs[0].latency = LatencyModel::Fixed(SimDuration(1));
    far.wake_period = 0;
    let mut run = start(&far, "time-submit", SEED);
    let d = decision(&mut run);
    let mut actions = silent_actions(&d);
    actions[0].1[0].1 = vec![new_order(None)];
    let Err(LockstepError::TimeExhausted(r)) = run.submit(&actions) else {
        panic!("not exhausted");
    };
    assert_eq!(
        r.run.end,
        RunEnd::Aborted {
            last_seq: 0,
            cause: AbortCause::Schedule(ScheduleError::TimeExhausted { now: d.t })
        }
    );
    let m = sealed(&dir(&format!("time-submit-{SEED}")));
    assert!(matches!(m.results.unwrap().end, EndReason::Aborted { .. }));
    assert!(inputs(&dir(&format!("time-submit-{SEED}"))).is_empty());
    assert_eq!(run.submit(&actions), Err(LockstepError::Sealed));

    // `end` with the last dispatched event at the last instant.
    let mut last = Setup::standard(&[A]);
    last.specs.retain(|s| s.id == A.0);
    last.wake_period = 0;
    last.stop_at = None;
    last.start = u64::MAX - 10;
    let mut run = start(&last, "time-end", SEED);
    assert_eq!(decision(&mut run).t, SimTime(u64::MAX));
    let Err(LockstepError::TimeExhausted(r)) = run.end(LockstepEnd::Terminated) else {
        panic!("not exhausted");
    };
    assert!(matches!(
        r.run.end,
        RunEnd::Aborted {
            cause: AbortCause::Schedule(ScheduleError::TimeExhausted { .. }),
            ..
        }
    ));
    assert_eq!(r.lockstep.end, Some(LockstepEnd::Terminated));
    assert_eq!(run.run_until_decision(), Err(LockstepError::Sealed));
}

/// Test 7: two controlled agents with decision deliveries at one `t` form
/// one decision, in the order of their first ones, each with all its
/// deliveries; reports and feed messages make no decision.
#[test]
fn controlled_agents_at_one_instant_form_one_batch() {
    let setup = Setup::standard(&[A, A2]);
    let mut run = start(&setup, "batch", SEED);
    let mut logics = setup.controller();
    let mut decisions = Vec::new();
    let mut live_differs = false;
    loop {
        match run.run_until_decision().unwrap() {
            Step::Ended(_) => break,
            Step::Decision(d) => {
                // In Pending the live replica is the state at the end of
                // `t`; the observation is the snapshot as of the delivery.
                let last = &d.agents[0].1.last().unwrap().feed;
                live_differs |= run.feed(A).unwrap() != last;
                run.submit(&actions_of(&mut logics, &d)).unwrap();
                decisions.push(d);
            }
        }
    }
    assert!(
        live_differs,
        "a feed message after a delivery at its instant"
    );
    assert!(!decisions.is_empty());
    let mut reports = 0;
    for d in &decisions {
        // Decisions are timer and wake instants only: reports and feed
        // messages make none, even those on a decision instant.
        assert_eq!(d.t.0 % 10, 0, "{:?}", d.t);
        let ids: Vec<AgentId> = d.agents.iter().map(|(a, _)| *a).collect();
        assert_eq!(ids, [A, A2]);
        // At a wake instant the wake (armed earlier) sorts before the
        // timers: each agent has its wake delivery, then its timer.
        let expected: &[Ev] = if d.t.0 % 20 == 0 {
            &[Ev::Wake, Ev::Timer]
        } else {
            &[Ev::Timer]
        };
        for (_, deliveries) in &d.agents {
            let events: Vec<Ev> = deliveries.iter().map(|x| x.event).collect();
            assert_eq!(events, expected);
            reports += deliveries.iter().map(|x| x.reports.len()).sum::<usize>();
        }
    }
    assert!(reports > 0, "reports come with decisions");
}

/// A controlled agent declares tier `External`.
#[test]
fn a_controlled_slot_must_be_external() {
    use std::num::NonZeroU64;
    use xynthex_driver::agent::{AgentDescriptor, AgentSlot};
    use xynthex_driver::lockstep::{NotExternal, Shim};
    let slot = |tier| {
        AgentSlot::new(
            A,
            xynthex_types::AccountId(2),
            AgentDescriptor {
                kind: "k".to_owned(),
                crate_name: "c".to_owned(),
                version: "0".to_owned(),
                tier,
                think: SimDuration(0),
            },
            SimDuration(1),
        )
    };
    let max = NonZeroU64::MIN;
    assert!(Shim::<Ev, Out, Replica>::new(max, [slot(Tier::External)]).is_ok());
    assert_eq!(
        Shim::<Ev, Out, Replica>::new(max, [slot(Tier::CrossPlatform)]).err(),
        Some(NotExternal(A))
    );
}

/// A tape failure leaves the run unsealed and every later call is refused
/// as `Sealed`.
#[test]
fn a_tape_failure_leaves_the_run_unsealed() {
    let mut setup = Setup::standard(&[A]);
    setup.fail_at = Some(2);
    let mut run = start(&setup, "tape-fail", SEED);
    let mut logics = setup.controller();
    let error = loop {
        match run.run_until_decision() {
            Ok(Step::Decision(d)) => run.submit(&actions_of(&mut logics, &d)).unwrap(),
            Ok(Step::Ended(r)) => panic!("ended: {r:?}"),
            Err(e) => break e,
        }
    };
    assert!(matches!(error, LockstepError::Run(_)), "{error:?}");
    assert_eq!(run.run_until_decision(), Err(LockstepError::Sealed));
    assert!(matches!(
        run.end(LockstepEnd::Abandoned),
        Err(LockstepError::Sealed)
    ));
    drop(run);
    assert!(sealed(&dir(&format!("tape-fail-{SEED}"))).results.is_none());
}

/// The class 4 limit reached at a decision instant aborts the run and
/// discards the held decision.
#[test]
fn the_class4_limit_discards_a_held_decision() {
    let mut setup = Setup::standard(&[A]);
    // At t = 10: the timers of B, A (a decision) and A2; the third aborts.
    setup.class4 = 2;
    let mut run = start(&setup, "class4", SEED);
    let Step::Ended(r) = run.run_until_decision().unwrap() else {
        panic!("a decision survived the abort");
    };
    assert_eq!(
        r.run.end,
        RunEnd::Aborted {
            last_seq: 0,
            cause: AbortCause::Class4Limit {
                t: SimTime(10),
                limit: 2
            }
        }
    );
    assert_eq!(r.lockstep.decisions.as_slice(), [(A.0, 0)]);
    assert_eq!(run.submit(&Vec::new()), Err(LockstepError::Sealed));
}

/// Test 8: two episodes with different seeds have different run
/// directories, and each replays on its own. Each `RunId` is UUIDv5 of the
/// scenario hash and its seed (CORE 7.1, XM5-06), so the two differ, and a
/// second run of one seed has the first one's.
#[test]
fn episodes_are_runs() {
    let setup = Setup::standard(&[A]);
    let mut ids = Vec::new();
    for seed in [1, 2] {
        let mut run = start(&setup, "episode", seed);
        drive(&mut run, &setup);
        drop(run);
        let d = dir(&format!("episode-{seed}"));
        let m = sealed(&d);
        assert_eq!(m.run.seed, seed);
        ids.push(m.run.run_id.clone());
        replay(&d).unwrap();
    }
    assert_ne!(ids[0], ids[1]);
    let mut run = start(&setup, "episode-again", 1);
    drive(&mut run, &setup);
    drop(run);
    assert_eq!(sealed(&dir("episode-again-1")).run.run_id, ids[0]);
}

/// A drawn inbound latency on the in-process path draws from the agent's
/// `LAT_IN` stream; a `Fixed` model draws nothing and arrives at
/// `t + think + L` as before.
#[test]
fn in_process_latency_is_drawn_or_fixed() {
    let (fixed, _) = in_process(&Setup::standard(&[]), "fixed-a", 3);
    let (again, _) = in_process(&Setup::standard(&[]), "fixed-b", 3);
    assert_eq!(hashes(&fixed), hashes(&again));
    let b: Vec<u64> = arrivals(&dir("fixed-a-3"))
        .into_iter()
        .filter(|(_, a)| *a == B.0)
        .map(|(t, _)| t % 10)
        .collect();
    assert!(!b.is_empty() && b.iter().all(|o| *o == 0));
    let (other, _) = in_process(&Setup::standard(&[]), "fixed-c", 4);
    assert_ne!(hashes(&fixed), hashes(&other));
}
