//! XM8-15a: the trigger cascade cap is recorded in the manifest, only when
//! it is not the default, and a replay builds its venue with it.

use xynthex_core::triggers::DEFAULT_CASCADE_CAP;
use xynthex_driver::scheduler::{Afap, OrderKey};
use xynthex_scenarios::Lines;
use xynthex_scenarios::rm2::{MM, PERP_ID, Recorded, Rm2Config, replay_venue_paced, run};
use xynthex_scenarios::run_files::{
    config_of, fingerprint_input, manifest, replay_run_dir, write_run,
};
use xynthex_tape::identity::scenario_hash;
use xynthex_tape::manifest::Manifest;
use xynthex_types::SimDuration;
use xynthex_types::xenc::{from_bytes, to_bytes};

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

/// The default cap writes no trigger block, so the manifest's bytes and
/// its scenario hash are those of a run before XM8-15a; another cap is a
/// trigger block that enters the scenario hash.
#[test]
fn only_a_non_default_cap_is_recorded() {
    let base = tiny();
    assert_eq!(base.trigger_cap, DEFAULT_CASCADE_CAP);
    let m = manifest(&base, fingerprint_input()).unwrap();
    assert_eq!(m.trigger_cap, None);
    let mut capped = base.clone();
    capped.trigger_cap = 3;
    let mc = manifest(&capped, fingerprint_input()).unwrap();
    assert_eq!(mc.trigger_cap, Some(3));
    assert_ne!(scenario_hash(&m).unwrap(), scenario_hash(&mc).unwrap());
    // Without the cap the encoding is a strict prefix: the block is the
    // only trailing addition.
    let mut stripped = mc.clone();
    stripped.trigger_cap = None;
    stripped.run.run_id = m.run.run_id.clone();
    assert_eq!(to_bytes(&stripped).unwrap(), to_bytes(&m).unwrap());
    // A recorded default is not canonical.
    let mut odd = m.clone();
    odd.trigger_cap = Some(DEFAULT_CASCADE_CAP);
    let back: Manifest = from_bytes(&to_bytes(&odd).unwrap()).unwrap();
    assert!(config_of(&back).is_err());
}

/// A cap of 3 round trips through the written manifest, and the replay
/// from the run directory builds its venue with it and reproduces the
/// sealed output hash.
#[test]
fn a_non_default_cap_round_trips_and_replays() {
    let mut cfg = tiny();
    cfg.trigger_cap = 3;
    let live = run(&cfg);
    let dir = support::RunDir::new("trigger-cap");
    let written = write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(written.trigger_cap, Some(3));
    let back: Manifest = from_bytes(&to_bytes(&written).unwrap()).unwrap();
    assert_eq!(back, written);
    assert_eq!(config_of(&back).unwrap().trigger_cap, 3);
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config.trigger_cap, 3);
    assert_eq!(replayed.venue.trigger_cascade_cap(), 3);
    assert_eq!(
        replayed.output_hash,
        written.results.as_ref().unwrap().output_hash
    );
}

/// The recorded inputs of `cfg`'s run with five triggers of the MM placed
/// at the end of the first instant that has a marks step: any later mark
/// crosses them all.
fn with_triggers(cfg: &Rm2Config) -> Vec<Recorded> {
    use xynthex_core::orders::{Owner, Side, Tif};
    use xynthex_core::triggers::{
        PlaceTrigger, TriggerChild, TriggerCommand, TriggerOp, TriggerSource,
    };
    use xynthex_core::venue::{VenueInput, VenueStep};
    use xynthex_types::{AgentId, ClOrdId, Lots, Ticks};
    let live = run(cfg);
    let recorded = live.tape.recorded;
    let first = recorded
        .iter()
        .find(|r| matches!(r.input, VenueInput::Step(VenueStep::Marks)))
        .unwrap()
        .key
        .t;
    let at = recorded.iter().position(|r| r.key.t > first).unwrap();
    let key = recorded[at - 1].key;
    let mut out: Vec<Recorded> = recorded[..at].to_vec();
    for n in 0..5_u64 {
        out.push(Recorded {
            seq: 0,
            key: OrderKey {
                t: first,
                class: 3,
                sub: 0,
                ins: key.ins,
            },
            input: VenueInput::Trigger(TriggerCommand::Place(PlaceTrigger {
                owner: Owner::Agent(AgentId(MM.get())),
                account: MM,
                cl_ord_id: ClOrdId(9_000_000 + n),
                instrument: PERP_ID,
                side: Side::Buy,
                qty: Lots(1),
                source: TriggerSource::Mark,
                op: TriggerOp::AtOrAbove,
                level: Ticks(1),
                child: TriggerChild::Limit {
                    price: Ticks(1),
                    tif: Tif::Ioc,
                },
                reduce_only: false,
                oco: None,
                leg: None,
            })),
        });
    }
    out.extend(recorded[at..].iter().cloned());
    let base = out[0].seq;
    for (n, r) in out.iter_mut().enumerate() {
        r.seq = base + n as u64;
    }
    out
}

/// A run with triggers replays to identical outputs, and its cap decides
/// them: caps 1 and 64 give different outputs, each the same on replay.
#[test]
fn a_run_with_triggers_replays_and_its_cap_decides_the_fires() {
    let mut one = tiny();
    one.trigger_cap = 1;
    let inputs = with_triggers(&one);
    let replay = |cfg: &Rm2Config| replay_venue_paced(cfg, &inputs, &mut Afap).unwrap();
    let (lines_1, encoded_1, venue_1) = replay(&one);
    let (again_1, encoded_again_1, _) = replay(&one);
    assert_eq!(lines_1, again_1);
    assert_eq!(encoded_1, encoded_again_1);
    assert_eq!(venue_1.trigger_cascade_cap(), 1);
    let fired = |lines: &Lines| lines.iter().filter(|l| l.contains("Fired")).count();
    let deferred = |lines: &Lines| lines.iter().filter(|l| l.contains("Deferred")).count();
    assert_eq!(fired(&lines_1), 5, "the deferred fire at later inputs");
    assert!(deferred(&lines_1) > 0);
    let default = tiny();
    let (lines_64, encoded_64, _) = replay(&default);
    let (again_64, _, _) = replay(&default);
    assert_eq!(lines_64, again_64);
    assert_eq!(fired(&lines_64), 5);
    assert_eq!(deferred(&lines_64), 0);
    assert_ne!(encoded_1, encoded_64);
}
