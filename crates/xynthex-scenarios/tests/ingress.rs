//! XM4-06 on the venue (`docs/design/gateway.md` 3.4 and 4.2): operator
//! speed changes and a stop pushed through ingress during a paced R-M2
//! run reach the real venue as taped class 0 inputs, re-anchor the pacing
//! map, end the run, and the sealed tape replays under AFAP and from its
//! run directory to the recorded output hash.

use xynthex_core::venue::VenueInput;
use xynthex_driver::scheduler::{
    Afap, ClockMode, Ingress, IngressClock, IngressLimits, NoSession, OperatorHandle, Paced,
    RunEnd, ScriptedWall, Slowed, Speed, Wait, WallNanos,
};
use xynthex_scenarios::rm2::{Rm2Config, START, replay_venue_paced, run_with_ingress};
use xynthex_scenarios::run_files::{fingerprint_input, replay_dir, write_run};
use xynthex_types::{Decimal, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

/// The operator: pushes on the waits named in `plan`, by call number.
struct Operator<M> {
    inner: M,
    handle: OperatorHandle<NoSession>,
    plan: Vec<(usize, Option<Decimal>)>,
    calls: usize,
}

impl<M: ClockMode> ClockMode for Operator<M> {
    fn start(&mut self) {
        self.inner.start();
    }
    fn wait_until(&mut self, t: SimTime) -> Wait {
        self.calls += 1;
        if let Some(i) = self.plan.iter().position(|(n, _)| *n == self.calls) {
            match self.plan.remove(i).1 {
                Some(k) => self.handle.speed_change(k).unwrap(),
                None => self.handle.stop().unwrap(),
            };
        }
        self.inner.wait_until(t)
    }
    fn on_speed_change(&mut self, k: Speed) {
        self.inner.on_speed_change(k);
    }
    fn on_seal(&mut self) {
        self.inner.on_seal();
    }
}

impl<M: IngressClock> IngressClock for Operator<M> {
    fn t_now(&mut self) -> (SimTime, WallNanos) {
        self.inner.t_now()
    }
    fn wait_ingress(&mut self) -> Wait {
        self.inner.wait_ingress()
    }
}

#[test]
fn speed_changes_and_a_stop_through_ingress_reach_the_venue_and_replay() {
    let cfg = tiny();
    let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), START);
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(wall, Speed::new(Decimal::from(100)).unwrap(), START)
        .with_signal(ingress.signal());
    let mut mode = Operator {
        inner: Slowed {
            inner: paced,
            script,
            cost: 2_000_000,
        },
        handle: ingress.handles().operator(),
        plan: vec![
            (50, Some(Decimal::new(5, 1))),
            (400, Some(Decimal::from(5_000))),
            (2_000, None),
        ],
        calls: 0,
    };
    let live = run_with_ingress(&cfg, &mut mode, &mut ingress);
    assert!(mode.plan.is_empty(), "the run ended before the plan");
    // The two changes are taped, with the normalised factor the mode used,
    // and the operator's stop ended the run before its scheduled end.
    let changes: Vec<Decimal> = live
        .tape
        .recorded
        .iter()
        .filter_map(|r| match r.input {
            VenueInput::SpeedChange(k) => Some(k),
            _ => None,
        })
        .collect();
    assert_eq!(changes, [Decimal::new(5, 1), Decimal::from(5_000)]);
    assert_eq!(
        mode.inner.inner.speed(),
        Speed::new(Decimal::from(5_000)).unwrap()
    );
    let results = live.tape.sealed.unwrap();
    // XM4-16: the driver tells the operator's stop from the scheduled one.
    assert!(matches!(
        results.end,
        RunEnd::Stopped {
            by_operator: true,
            ..
        }
    ));
    assert!(results.final_t.unwrap() < SimTime(cfg.duration.0));
    assert!(ingress.undispatched().is_empty());
    assert_eq!(
        live.tape
            .outputs
            .iter()
            .filter(|l| l.contains("SpeedChanged"))
            .count(),
        2
    );
    // Replay under AFAP gives the recorded outputs.
    let (_, encoded, _) = replay_venue_paced(&cfg, &live.tape.recorded, &mut Afap).unwrap();
    assert_eq!(encoded, live.tape.encoded);
    // And from the run directory, to the recorded output hash.
    let dir = support::RunDir::new("ingress-speed");
    let manifest = write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    // The operator's stop is recorded as `Stopped` (CORE 10.2, XM4-16).
    assert_eq!(
        manifest.results.as_ref().map(|r| r.end.clone()),
        Some(xynthex_tape::manifest::EndReason::Stopped)
    );
    let written = manifest.results.unwrap();
    let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, written.output_hash);
}
