//! XM4-05 on the scenarios (`docs/design/gateway.md` 3 and 11): I2 on
//! R-FULL under a scripted wall source, the replay contract of a tape with
//! speed changes, and the lag sample in `diag/`. The R-M2 goldens under
//! paced mode are in `goldens.rs`, next to their pinned hashes.

use std::fs::{self, File};
use xynthex_core::venue::{VenueInput, VenueOutput};
use xynthex_driver::scheduler::{Afap, JsonLines, OrderKey, Paced, ScriptedWall, Slowed, Speed};
use xynthex_scenarios::rfull::{RFullConfig, run_with_mode as rfull_run};
use xynthex_scenarios::rm2::{
    Recorded, Rm2Config, START, replay_venue_paced, run as rm2_run, run_with_mode,
};
use xynthex_scenarios::run_files::{input_bytes, input_from_bytes};
use xynthex_scenarios::stable::Stable;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{Decimal, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

fn speed(k: i64, scale: u32) -> Speed {
    Speed::new(Decimal::new(k, scale)).unwrap()
}

fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

/// I2 on R-FULL: a paced run with no ingress gives the AFAP input and
/// output hashes, at two `k`, one lagging.
#[test]
fn i2_r_full_paced_gives_the_afap_hashes() {
    let cfg = RFullConfig::seconds(7, 2);
    let afap = rfull_run(&cfg, &mut Afap, false);
    let (wall, script) = ScriptedWall::new(0);
    let mut paced = Paced::new(wall, speed(2, 0), cfg.start);
    let even = rfull_run(&cfg, &mut paced, false);
    assert_eq!(paced.lag(), (0, 0));
    let span = cfg.end().0 - cfg.start.0;
    assert!(script.get() >= span / 2);
    let (wall, script) = ScriptedWall::new(0);
    let mut slow = Slowed {
        inner: Paced::new(wall, speed(1_000, 0), cfg.start),
        script,
        cost: 100_000,
    };
    let lagging = rfull_run(&cfg, &mut slow, false);
    assert!(slow.inner.lag().1 > 0, "the run did not lag");
    for run in [&even, &lagging] {
        assert_eq!(run.tape.input_hash, afap.tape.input_hash);
        assert_eq!(run.tape.output_hash, afap.tape.output_hash);
        assert_eq!(run.results, afap.results);
    }
}

/// The recorded inputs of tiny R-M2 with two operator speed changes taped
/// among them, each at `t_last + 1 ns` as class 0 (gateway.md 4.2), and
/// the sequence renumbered.
fn with_speed_changes(recorded: &[Recorded]) -> Vec<Recorded> {
    let mut out: Vec<Recorded> = Vec::new();
    let mut changes = [Decimal::new(25, 2), Decimal::from(500)].into_iter();
    let mut next_change = 0;
    for (i, r) in recorded.iter().enumerate() {
        out.push(r.clone());
        let gap = recorded
            .get(i + 1)
            .is_some_and(|n| n.key.t.0 > r.key.t.0 + 1);
        if gap
            && i >= next_change
            && i > 10
            && let Some(k) = changes.next()
        {
            out.push(Recorded {
                seq: 0,
                key: OrderKey {
                    t: SimTime(r.key.t.0 + 1),
                    class: 0,
                    sub: 0,
                    ins: 0,
                },
                input: VenueInput::SpeedChange(k),
            });
            next_change = i + recorded.len() / 3;
        }
    }
    for (n, r) in out.iter_mut().enumerate() {
        r.seq = u64::try_from(n).unwrap() + 1;
    }
    out
}

/// The replay contract (gateway.md 3.4): a tape with speed changes replays
/// to the same outputs under AFAP and paced at different `k` and with
/// different scripted wall readings, lagging or not. The changes are taped,
/// each with its one `SpeedChanged` output, and no wall time is.
#[test]
fn a_tape_with_speed_changes_replays_the_same_under_any_pacing() {
    let cfg = tiny();
    let live = rm2_run(&cfg);
    let tape = with_speed_changes(&live.tape.recorded);
    assert_eq!(tape.len(), live.tape.recorded.len() + 2);
    let (lines, encoded, _) = replay_venue_paced(&cfg, &tape, &mut Afap).unwrap();
    let changed: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("SpeedChanged"))
        .collect();
    assert_eq!(changed.len(), 2, "{changed:?}");
    // Every other output is the one of the tape without the changes, by
    // content and in order. Only the input numbers moved, so each `Seq(n)`
    // they carry is mapped back to the original input's number first.
    let (base, ..) = replay_venue_paced(&cfg, &live.tape.recorded, &mut Afap).unwrap();
    let original: std::collections::BTreeMap<u64, u64> = tape
        .iter()
        .filter(|r| !matches!(r.input, VenueInput::SpeedChange(_)))
        .zip(&live.tape.recorded)
        .map(|(new, old)| (new.seq, old.seq))
        .collect();
    let content = |l: &String| l.split_once(' ').map(|(_, rest)| rest.to_owned());
    let others: Vec<_> = lines
        .iter()
        .filter(|l| !l.contains("SpeedChanged"))
        .map(|l| content(l).map(|c| renumber(&c, &original)))
        .collect();
    let base: Vec<_> = base.iter().map(content).collect();
    assert_eq!(others.len(), base.len());
    for (a, b) in others.iter().zip(&base) {
        assert_eq!(a, b);
    }
    // The stop is not waited for: the last waited input is the one before.
    let last_t = tape
        .iter()
        .rev()
        .find(|r| !matches!(r.input, VenueInput::Stop))
        .unwrap()
        .key
        .t;
    for (k, start, cost) in [
        (speed(1, 0), 0, 0),
        (speed(60, 0), 987_654_321, 0),
        (speed(1_000, 0), 0, 2_000_000),
        (speed(1_234_567, 3), 42, 50_000_000),
    ] {
        let (wall, script) = ScriptedWall::new(start);
        let mut mode = Slowed {
            inner: Paced::new(wall, k, START),
            script,
            cost,
        };
        let (l, e, _) = replay_venue_paced(&cfg, &tape, &mut mode).unwrap();
        // The replay waited: the scripted wall reached the wall instant of
        // the last input under the final map, and a run that does not lag
        // slept to get there.
        let reached = mode.script.get();
        assert!(reached >= mode.inner.wall_of(last_t).unwrap());
        if cost == 0 {
            assert!(reached > start, "k {k:?}: no wait");
            assert_eq!(mode.inner.lag().1, 0);
        }
        assert_eq!(e, encoded, "k {k:?}, wall from {start}, cost {cost}");
        assert_eq!(l, lines);
        // Each taped change re-anchored the replay: the factor is the last.
        assert_eq!(mode.inner.speed(), speed(500, 0));
    }
    let output = VenueOutput::SpeedChanged(Decimal::new(25, 2));
    assert!(lines.iter().any(|l| l.ends_with(&format!("{output:?}"))));
}

/// The lag sample of a lagging paced run is in `diag/driver.jsonl`, and the
/// tape is the AFAP one.
#[test]
fn the_lag_sample_is_in_diag() {
    let cfg = tiny();
    let dir = support::RunDir::new("paced-diag");
    fs::create_dir_all(dir.join("diag")).unwrap();
    let path = dir.join("diag").join("driver.jsonl");
    let diag = JsonLines::new(File::create(&path).unwrap());
    let (wall, script) = ScriptedWall::new(0);
    let mut slow = Slowed {
        inner: Paced::with_diag(wall, speed(1_000, 0), START, diag),
        script,
        cost: 1_000_000,
    };
    let live = run_with_mode(&cfg, &mut slow);
    assert_eq!(slow.inner.diag().errors(), 0);
    drop(slow);
    let afap = rm2_run(&cfg);
    assert_eq!(live.tape.encoded, afap.tape.encoded);
    let text = fs::read_to_string(&path).unwrap();
    let first = text.lines().next().unwrap();
    assert!(first.starts_with("{\"kind\":\"anchor\""), "{first}");
    let lags: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("\"kind\":\"lag\""))
        .collect();
    assert!(lags.len() >= 2, "{text}");
    assert!(!lags.last().unwrap().contains("\"late\":0"));
}

/// The speed change record and its output in `xenc`: input tag 16 and
/// output tag 14, carrying `k` and nothing else. The golden vectors are
/// XM4-07a's (gateway.md 11).
#[test]
fn the_speed_change_records_round_trip() {
    let k = Decimal::new(25, 2);
    let input = VenueInput::SpeedChange(k);
    let bytes = input_bytes(&input).unwrap();
    assert_eq!(bytes[0], 16);
    assert_eq!(&bytes[1..], to_bytes(&k).unwrap());
    assert_eq!(input_from_bytes(&bytes).unwrap(), input);
    let output = to_bytes(&Stable(&VenueOutput::SpeedChanged(k))).unwrap();
    assert_eq!(output[0], 14);
    assert_eq!(&output[1..], to_bytes(&k).unwrap());
}

/// `text` with every `Seq(n)` replaced by `Seq(map[n])`.
fn renumber(text: &str, map: &std::collections::BTreeMap<u64, u64>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("Seq(") {
        let (head, tail) = rest.split_at(at + 4);
        out.push_str(head);
        let end = tail.find(')').unwrap();
        let n: u64 = tail[..end].parse().unwrap();
        out.push_str(&map[&n].to_string());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// XM4-16 (gateway.md 3.3): the driver sends the hub its status (lag,
/// late count, `k`) at each lag sample, as a non-taped notice; a lagging
/// paced run's hub holds it, and the tape is the AFAP run's.
#[test]
fn the_hub_hears_the_driver_status() {
    use xynthex_gateway::hub::{Hub, InlineHub};
    use xynthex_scenarios::rfull::{HostOptions, run_with_hub};
    let cfg = RFullConfig::seconds(7, 1);
    let afap = rfull_run(&cfg, &mut Afap, false);
    let (wall, script) = ScriptedWall::new(0);
    let mut slow = Slowed {
        inner: Paced::new(wall, speed(1_000, 0), cfg.start),
        script,
        cost: 100_000,
    };
    let mut hub = InlineHub::of(Hub::without_sessions());
    let run = run_with_hub(&cfg, &mut slow, false, HostOptions::CHECKED, &mut hub);
    assert_eq!(run.tape.input_hash, afap.tape.input_hash);
    assert_eq!(run.tape.output_hash, afap.tape.output_hash);
    let status = hub.hub().status().driver.expect("a status notice");
    assert_eq!(status.k, speed(1_000, 0));
    assert!(status.lag.late > 0, "the run lagged");
    assert_eq!(
        status.lag.late,
        slow.inner.lag().1,
        "the last sample, at the seal"
    );
    // AFAP has no wall clock: no status.
    let mut quiet = InlineHub::of(Hub::without_sessions());
    let _ = run_with_hub(&cfg, &mut Afap, false, HostOptions::CHECKED, &mut quiet);
    assert!(quiet.hub().status().driver.is_none());
}

/// XM8-15a: a trigger command and its outputs in `xenc`: input tag 19 and
/// output tag 19; the command round trips.
#[test]
fn the_trigger_records_round_trip() {
    use xynthex_core::orders::{Owner, Side, Tif};
    use xynthex_core::triggers::{
        CancelTrigger, PlaceTrigger, TriggerChild, TriggerCommand, TriggerEvent, TriggerId,
        TriggerOp, TriggerSource,
    };
    use xynthex_types::{AccountId, AgentId, ClOrdId, InstrumentId, Lots, Ticks};
    let place = PlaceTrigger {
        owner: Owner::Agent(AgentId(1)),
        account: AccountId(1),
        cl_ord_id: ClOrdId(7),
        instrument: InstrumentId(2),
        side: Side::Sell,
        qty: Lots(3),
        source: TriggerSource::Mark,
        op: TriggerOp::AtOrBelow,
        level: Ticks(9_500),
        child: TriggerChild::Limit {
            price: Ticks(9_400),
            tif: Tif::Ioc,
        },
        reduce_only: true,
        oco: Some(4),
        leg: None,
    };
    let cancel = CancelTrigger {
        owner: place.owner,
        account: place.account,
        cl_ord_id: place.cl_ord_id,
    };
    for command in [TriggerCommand::Place(place), TriggerCommand::Cancel(cancel)] {
        let input = VenueInput::Trigger(command);
        let bytes = input_bytes(&input).unwrap();
        assert_eq!(bytes[0], 19);
        assert_eq!(input_from_bytes(&bytes).unwrap(), input);
    }
    let output = to_bytes(&Stable(&VenueOutput::Trigger(TriggerEvent::Deferred {
        id: TriggerId(5),
    })))
    .unwrap();
    assert_eq!(output, [19, 4, 5, 0, 0, 0, 0, 0, 0, 0]);
    // The other trigger outputs: id u64, account u32, client id u64,
    // reasons and enums as one byte, levels and prices u128, all little
    // endian.
    use xynthex_core::triggers::{TriggerCancelReason, TriggerReject};
    let bytes = |e| to_bytes(&Stable(&VenueOutput::Trigger(e))).unwrap();
    let id = TriggerId(5);
    let account = AccountId(1);
    assert_eq!(
        bytes(TriggerEvent::Accepted { id, trigger: place }),
        [
            19, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 2, 0,
            0, 0, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0, 1, 28, 37, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 1, 184, 36, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 4, 0, 0, 0, 0, 0, 0,
            0
        ]
    );
    assert_eq!(
        bytes(TriggerEvent::Fired {
            id,
            account,
            child: ClOrdId(7),
            qty: Lots(3),
        }),
        [
            19, 1, 5, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0,
            0
        ]
    );
    assert_eq!(
        bytes(TriggerEvent::Cancelled {
            id,
            account,
            reason: TriggerCancelReason::Oco,
        }),
        [19, 2, 5, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 3]
    );
    assert_eq!(
        bytes(TriggerEvent::Rejected {
            account,
            cl_ord_id: ClOrdId(7),
            reason: TriggerReject::NotOwner,
        }),
        [19, 3, 1, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 6]
    );
}
