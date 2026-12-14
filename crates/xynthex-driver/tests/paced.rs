//! XM4-05 acceptance on the driver alone (`docs/design/gateway.md` 3 and
//! 11): the pacing map under a scripted wall source, I10 on the pacing
//! component, I11 and the AFAP order under lag, `Wait::IngressArrived`, the
//! bounds of `k`, the speed change through the loop and the lag sample.

mod support;

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use support::*;
use xynthex_driver::scheduler::{
    Afap, ClockMode, EventQueue, JsonLines, OrderKey, Paced, PacedDiag, PacedLine, PushSignal,
    ScriptedWall, Slowed, Speed, SpeedError, SystemStep, SystemWall, Wait, WallScript,
};
use xynthex_types::{Decimal, SimTime};

const MS: u64 = 1_000_000;

fn speed(mantissa: i64, scale: u32) -> Speed {
    Speed::new(Decimal::new(mantissa, scale)).unwrap()
}

/// A paced mode at `k` from simulated time 0, on a scripted wall at 0.
fn scripted(k: Speed) -> (Paced<ScriptedWall>, WallScript) {
    let (wall, script) = ScriptedWall::new(0);
    (Paced::new(wall, k, SimTime(0)), script)
}

/// I10 (gateway.md 11): at the dispatch reading `w_d` of a speed change,
/// `t_now` under the old map and under the new one differ by at most 1 ns,
/// with the run lagging (`w_d` later than the change's ideal instant), for
/// `k_new < k_old` and `k_new > k_old`, also with factors that do not
/// divide evenly. The time a lagging run reached is not given back.
#[test]
fn i10_the_map_is_continuous_at_the_re_anchor_under_lag() {
    let cases = [
        (speed(10, 0), speed(2, 0)),
        (speed(10, 0), speed(333, 3)),
        (speed(2, 0), speed(50, 0)),
        (speed(7, 1), speed(1_234_567, 6)),
        (speed(1, 3), speed(1_000_000, 0)),
    ];
    for (old, new) in cases {
        let (mut paced, script) = scripted(old);
        paced.start();
        let t = SimTime(1_000 * MS);
        let ideal = paced.wall_of(t).unwrap();
        // The core falls behind: the change is dispatched 400 ms of wall
        // time after its ideal instant.
        let w_d = ideal + 400 * MS;
        script.set(w_d);
        assert_eq!(paced.wait_until(t), Wait::Reached);
        let (lag, late) = paced.lag();
        assert_eq!((lag, late), (400 * MS, 1));
        let before = paced.t_now_at(w_d);
        assert!(before >= t);
        paced.on_speed_change(new);
        assert_eq!(paced.anchor(), Some((w_d, before)));
        assert_eq!(paced.speed(), new);
        let after = paced.t_now_at(w_d);
        assert!(before.0.abs_diff(after.0) <= 1, "{old:?} -> {new:?}");
        // The anchor of the first design, (wall_old(t), t), would have moved
        // t_now at w_d to t + lag * k_new: not this one.
        assert!(after >= before);
        // The new map runs at k_new from the re-anchor on.
        let later = paced.t_now_at(w_d + MS);
        let expected = u64::try_from((Decimal::from(MS) * new.value()).floor().mantissa()).unwrap();
        assert_eq!(later.0 - after.0, expected);
    }
}

/// `wait_until` returns `IngressArrived` when a push precedes `wall(t)`,
/// leaves the scripted wall where it was, and reaches `t` afterwards.
#[test]
fn a_push_before_the_deadline_returns_ingress_arrived() {
    let signal = PushSignal::new();
    let (wall, script) = ScriptedWall::new(0);
    let mut paced = Paced::new(wall, speed(1, 0), SimTime(0)).with_signal(signal.clone());
    paced.start();
    signal.raise();
    assert_eq!(paced.wait_until(SimTime(5 * MS)), Wait::IngressArrived);
    assert_eq!(script.get(), 0);
    assert!(!signal.is_raised(), "the wait takes the signal");
    assert_eq!(paced.wait_until(SimTime(5 * MS)), Wait::Reached);
    assert_eq!(script.get(), 5 * MS);
    assert_eq!(paced.lag(), (0, 0));
}

/// The same on the production wall source: a push from another thread
/// wakes a sleep that would otherwise last a minute.
#[test]
fn a_push_wakes_a_real_sleep() {
    let signal = PushSignal::new();
    let mut paced =
        Paced::new(SystemWall::new(), speed(1, 0), SimTime(0)).with_signal(signal.clone());
    paced.start();
    let producer = {
        let signal = signal.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            signal.raise();
        })
    };
    let start = Instant::now();
    assert_eq!(paced.wait_until(SimTime(60_000 * MS)), Wait::IngressArrived);
    assert!(start.elapsed() < Duration::from_secs(30));
    producer.join().unwrap();
    // A short deadline on the real source is reached.
    assert_eq!(paced.wait_until(SimTime(0)), Wait::Reached);
}

#[test]
fn k_outside_the_range_is_refused() {
    for bad in ["0", "-1", "0.0009", "1000000.000001", "1000001"] {
        let k: Decimal = bad.parse().unwrap();
        assert_eq!(Speed::new(k), Err(SpeedError::OutOfRange(k)), "{bad}");
    }
    let fine: Decimal = "1.0000001".parse().unwrap();
    assert_eq!(Speed::new(fine), Err(SpeedError::TooPrecise(fine)));
    for good in ["0.001", "1", "960", "1000000", "2.500000", "0.123456"] {
        assert!(Speed::new(good.parse().unwrap()).is_ok(), "{good}");
    }
}

/// A shared `diag/` sink, so the test reads it after the run.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<PacedLine>>>);

impl PacedDiag for Lines {
    fn line(&mut self, line: PacedLine) {
        self.0.lock().unwrap().push(line);
    }
}

/// A run with every class, class 4 chains, and two speed changes.
fn bench_queue(bench: &mut Bench) -> EventQueue<Ctl, u32, Del> {
    bench.core.script = Box::new(|_, input| {
        if matches!(
            input.event,
            xynthex_driver::scheduler::CoreEvent::Arrival(_)
        ) {
            vec![Out {
                fatal: false,
                deliver_at: Some(SimTime(input.key.t.0 + 3 * MS)),
            }]
        } else {
            Vec::new()
        }
    });
    let mut q = EventQueue::new();
    bench.driver.seed(&mut q);
    q.push_delivery(
        SimTime(0),
        Del::Timer {
            left: 20,
            after: 7 * MS,
        },
    )
    .unwrap();
    for i in 0..10 {
        q.push_delivery(
            SimTime(i * 11 * MS),
            Del::Decide {
                id: u32::try_from(i).unwrap(),
                after: MS,
            },
        )
        .unwrap();
    }
    q.reserve_fundamental(SimTime(50 * MS)).unwrap();
    q.push_control(SimTime(40 * MS), Ctl::Speed(speed(5, 1)))
        .unwrap();
    q.push_control(SimTime(90 * MS), Ctl::Speed(speed(40, 0)))
        .unwrap();
    q.push_control(SimTime(150 * MS), Ctl::Stop).unwrap();
    q
}

fn calendars() -> Vec<Recurring> {
    vec![Recurring {
        step: SystemStep::Marks,
        start: SimTime(5 * MS),
        every: 13 * MS,
        count: 12,
    }]
}

/// The steps of a run under `mode`.
fn run_steps<M: ClockMode>(mode: &mut M) -> Vec<Step> {
    let mut bench = Bench::new(calendars());
    let q = bench_queue(&mut bench);
    dispatcher(q, 1_000)
        .run(
            &mut bench.driver,
            &mut bench.core,
            &mut bench.tape,
            &mut bench.setter,
            mode,
        )
        .unwrap();
    bench.steps()
}

/// I11, I2 and the replay contract on the driver: under any `k`, any
/// scripted wall, lagging or not, the run takes the same steps in the same
/// order as AFAP, speed changes included; nothing is skipped.
#[test]
fn i11_paced_runs_lagging_or_not_take_the_afap_steps() {
    let afap = run_steps(&mut Afap);
    assert_eq!(applied(&afap).len(), 26);
    for (k, cost) in [
        (speed(1, 0), 0),
        (speed(1, 0), 50 * MS),
        (speed(1_000, 0), 0),
        (speed(1_000, 0), MS),
        (speed(25, 3), 10 * MS),
    ] {
        let (wall, script) = ScriptedWall::new(1_234_567);
        let lines = Lines::default();
        let paced = Paced::with_diag(wall, k, SimTime(0), lines.clone());
        let mut mode = Slowed {
            inner: paced,
            script,
            cost,
        };
        let steps = run_steps(&mut mode);
        assert_eq!(steps, afap, "k {k:?}, cost {cost}");
        let lines = lines.0.lock().unwrap();
        let anchors: Vec<_> = lines
            .iter()
            .filter_map(|l| match l {
                PacedLine::Anchor { k, .. } => Some(*k),
                _ => None,
            })
            .collect();
        // The start anchor, then one per speed change, in order.
        assert_eq!(anchors, [k.value(), Decimal::new(5, 1), Decimal::from(40)]);
        let late = match lines.last() {
            Some(PacedLine::Lag(s)) => s.late,
            other => panic!("the seal writes a lag sample last, got {other:?}"),
        };
        assert_eq!(late > 0, cost > 0, "k {k:?}, cost {cost}");
    }
}

/// The scripted wall duration of a run that does not lag is at least the
/// simulated duration over `k`, piecewise across the speed changes.
#[test]
fn a_non_lagging_run_takes_at_least_its_simulated_time_over_k() {
    let k = speed(4, 0);
    let (wall, script) = ScriptedWall::new(0);
    let mut paced = Paced::new(wall, k, SimTime(0));
    let mut bench = Bench::new(calendars());
    let mut q = EventQueue::new();
    bench.driver.seed(&mut q);
    q.push_control(SimTime(150 * MS), Ctl::Stop).unwrap();
    dispatcher(q, 1_000)
        .run(
            &mut bench.driver,
            &mut bench.core,
            &mut bench.tape,
            &mut bench.setter,
            &mut paced,
        )
        .unwrap();
    assert_eq!(paced.lag(), (0, 0));
    assert!(script.get() >= 150 * MS / 4);
    assert_eq!(script.get(), 150 * MS / 4);
}

/// The speed change re-anchors after it is taped and applied: the anchor
/// reading is the wall at its dispatch, and its `t0` is the old map's value
/// there.
#[test]
fn a_speed_change_re_anchors_after_it_is_applied() {
    let (wall, script) = ScriptedWall::new(0);
    let lines = Lines::default();
    let paced = Paced::with_diag(wall, speed(2, 0), SimTime(0), lines.clone());
    let mut mode = Slowed {
        inner: paced,
        script: script.clone(),
        cost: 30 * MS,
    };
    let mut bench = Bench::new(Vec::new());
    // Applying the change takes 7 ms of scripted wall. The tape append comes
    // before the apply, so a re-anchor before either would read 50 ms.
    let during = script.clone();
    bench.core.script = Box::new(move |_, _| {
        during.advance(7 * MS);
        Vec::new()
    });
    let mut q = EventQueue::new();
    q.push_control(SimTime(100 * MS), Ctl::Speed(speed(10, 0)))
        .unwrap();
    let results = dispatcher(q, 10)
        .run(
            &mut bench.driver,
            &mut bench.core,
            &mut bench.tape,
            &mut bench.setter,
            &mut mode,
        )
        .unwrap();
    assert_eq!(results.last_seq, 1);
    let steps = bench.steps();
    assert!(matches!(
        steps[0],
        Step::AppendInput {
            seq: 1,
            key: OrderKey { class: 0, .. }
        }
    ));
    // The change's ideal instant is 50 ms of wall; the scripted cost put
    // the wait at 30 ms, so the sleep moved the wall to 50 ms. The apply
    // then took it to 57 ms, where the re-anchor read it: w_d = 57 ms and
    // t0 = t_now_old(57 ms) = 114 ms.
    let lines = lines.0.lock().unwrap();
    let anchors: Vec<_> = lines
        .iter()
        .filter(|l| matches!(l, PacedLine::Anchor { .. }))
        .copied()
        .collect();
    assert_eq!(
        anchors,
        [
            PacedLine::Anchor {
                w0: 0,
                t0: SimTime(0),
                k: Decimal::from(2)
            },
            PacedLine::Anchor {
                w0: 57 * MS,
                t0: SimTime(114 * MS),
                k: Decimal::from(10)
            },
        ]
    );
}

/// The lag sample is written at most once per wall second and at the seal,
/// as JSON lines.
#[test]
fn lag_samples_are_rate_limited_and_written_at_the_seal() {
    let (wall, script) = ScriptedWall::new(0);
    let mut paced = Paced::with_diag(wall, speed(1, 0), SimTime(0), JsonLines::new(Vec::new()));
    paced.start();
    // 30 events, each dispatched 100 ms of wall late: 3 s of wall.
    for i in 1..=30u64 {
        script.set(i * 100 * MS + 100 * MS);
        assert_eq!(paced.wait_until(SimTime(i * 100 * MS)), Wait::Reached);
    }
    paced.on_seal();
    let text = String::from_utf8(paced.diag().get_ref().clone()).unwrap();
    let lags: Vec<&str> = text.lines().filter(|l| l.contains("\"lag\"")).collect();
    // At 0.2 s, 1.2 s and 2.2 s of wall, then the seal at 3.1 s.
    assert_eq!(lags.len(), 4, "{text}");
    assert!(lags[0].contains("\"current\":100000000"));
    assert!(lags[3].contains("\"wall\":3100000000"));
    assert!(lags[3].contains("\"late\":30"));
    assert!(
        text.lines()
            .next()
            .unwrap()
            .starts_with("{\"kind\":\"anchor\",\"w0\":0,\"t0\":\"0\",\"k\":\"1\"}")
    );
}

/// A wall source that overshoots every sleep by `over`, as a real clock
/// does.
struct Overshooting {
    reading: u64,
    over: u64,
}

impl xynthex_driver::scheduler::WallSource for Overshooting {
    fn now(&mut self) -> u64 {
        self.reading
    }
    fn sleep_until(
        &mut self,
        deadline: u64,
        _signal: Option<&PushSignal>,
    ) -> xynthex_driver::scheduler::Woke {
        self.reading = self.reading.max(deadline + self.over);
        xynthex_driver::scheduler::Woke::Deadline
    }
}

/// An event reached by a completed sleep is not late, even when the sleep
/// overshot; only an event whose deadline had passed on entry is. The lag
/// value still reports the overshoot.
#[test]
fn an_overshooting_sleep_is_not_counted_late() {
    let wall = Overshooting {
        reading: 0,
        over: 3 * MS,
    };
    let mut paced = Paced::new(wall, speed(1, 0), SimTime(0));
    paced.start();
    // Each sleep overshoots by 3 ms; the deadlines are 10 ms apart, so none
    // has passed on entry.
    for i in 1..=5 {
        assert_eq!(paced.wait_until(SimTime(i * 10 * MS)), Wait::Reached);
        assert_eq!(paced.lag(), (3 * MS, 0));
    }
    // The next deadline, 1 ms later, passed during the last overshoot.
    assert_eq!(paced.wait_until(SimTime(51 * MS)), Wait::Reached);
    assert_eq!(paced.lag(), (2 * MS, 1));
}

/// Once an event's deadline has passed, producers raising the signal in a
/// tight loop get at most one extra iteration per event: progress does not
/// depend on them stopping (gateway.md 3.2).
#[test]
fn a_tight_loop_of_pushes_costs_at_most_one_iteration_per_late_event() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let signal = PushSignal::new();
    let (wall, script) = ScriptedWall::new(0);
    let mut paced = Paced::new(wall, speed(1, 0), SimTime(0)).with_signal(signal.clone());
    paced.start();
    script.set(1_000 * MS);
    let stop = Arc::new(AtomicBool::new(false));
    let producers: Vec<_> = (0..4)
        .map(|_| {
            let (signal, stop) = (signal.clone(), Arc::clone(&stop));
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    signal.raise();
                }
            })
        })
        .collect();
    while !signal.is_raised() {
        thread::yield_now();
    }
    for i in 0..1_000 {
        let mut waits = 0;
        loop {
            waits += 1;
            if paced.wait_until(SimTime(i * MS)) == Wait::Reached {
                break;
            }
        }
        assert!(waits <= 2, "event {i}: {waits} waits");
    }
    stop.store(true, Ordering::Relaxed);
    for p in producers {
        p.join().unwrap();
    }
    // The same bound when the signal is raised before every wait.
    script.set(10_000 * MS);
    for i in 1_000..1_100 {
        signal.raise();
        assert_eq!(paced.wait_until(SimTime(i * MS)), Wait::IngressArrived);
        signal.raise();
        assert_eq!(paced.wait_until(SimTime(i * MS)), Wait::Reached);
    }
}
