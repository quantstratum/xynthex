//! R-M2 through real files: the replay oracle, a torn tape and a refused
//! fingerprint.

use std::fs::OpenOptions;
use xynthex_core::exchange::CoreInput;
use xynthex_core::ledger::{Cause, replay_journal};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side};
use xynthex_core::venue::VenueInput;
use xynthex_scenarios::rm2::{
    MAX_HORIZON, MAX_STRIKE, NOISE, Recorded, ReplayError, Rm2Config, Rm2Run, constants,
    replay_venue, replay_venue_checked, run,
};
use xynthex_scenarios::run_files::{CONFIG_SCHEMA, constants_bytes};
use xynthex_scenarios::run_files::{
    RunFileError, check_journal_balances, config_of, fingerprint_input, manifest, replay_dir,
    replay_run_dir, write_run,
};
use xynthex_tape::OutputMode;
use xynthex_tape::TapeError;
use xynthex_tape::manifest::{Block, Manifest, hash_bytes};
use xynthex_tape::run::{INPUTS, RunWriter};
use xynthex_types::xenc::{SortedVec, to_bytes};
use xynthex_types::{AgentId, ClOrdId, Decimal, InstrumentId, Lots, SimDuration};

#[path = "support/mod.rs"]
mod support;

fn fresh(name: &str) -> support::RunDir {
    support::RunDir::new(name)
}

#[test]
fn a_run_directory_replays_to_the_sealed_hash() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    let dir = fresh("rm2-round-trip");
    let manifest = write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    let results = manifest.results.unwrap();
    let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    assert_eq!(replayed.output_hash, results.output_hash);
    assert_eq!(replayed.outputs, live.tape.outputs);
    assert_eq!(replayed.recorded.len(), live.tape.recorded.len());
    // Plan section 6 item 3, on the replayed venue.
    let ledger = replayed.venue.exchange().ledger();
    ledger.check_zero_sum().unwrap();
    assert_eq!(ledger.balances(), live.venue.exchange().ledger().balances());

    // A truncated input tape is refused.
    let torn = fresh("rm2-torn");
    write_run(&torn, &cfg, &live, fingerprint_input()).unwrap();
    let file = OpenOptions::new()
        .write(true)
        .open(torn.join(INPUTS))
        .unwrap();
    file.set_len(file.metadata().unwrap().len() - 3).unwrap();
    assert!(matches!(
        replay_dir(&torn, &cfg, &fingerprint_input()),
        Err(RunFileError::Tape(_))
    ));

    // Another core fingerprint is refused.
    let mut other = fingerprint_input();
    other.rustc = "0.0.0".to_owned();
    assert!(matches!(
        replay_dir(&dir, &cfg, &other),
        Err(RunFileError::Tape(TapeError::Incompatible { .. }))
    ));

    // Another configuration is refused.
    assert!(matches!(
        replay_dir(&dir, &Rm2Config::short(8), &fingerprint_input()),
        Err(RunFileError::ConfigMismatch)
    ));
}

#[test]
fn the_journal_on_the_tape_rebuilds_the_final_balances() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    assert_eq!(live.zero_sum_broken, None);
    let dir = fresh("rm2-journal");
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    let ledger = live.venue.exchange().ledger();
    assert_eq!(replayed.journal, ledger.journal());
    let has = |c: Cause| replayed.journal.iter().any(|e| e.cause == c);
    for cause in [Cause::Endowment, Cause::Premium, Cause::Fee, Cause::Realise] {
        assert!(has(cause), "no {cause:?} entry");
    }
    assert!(
        has(Cause::Exercise) || has(Cause::FuturesSettlement),
        "no settlement entry"
    );
}

#[test]
fn a_changed_output_is_an_output_hash_mismatch() {
    let cfg = Rm2Config::short(7);
    let mut live = run(&cfg);
    live.tape.encoded.last_mut().unwrap().1.push(0);
    let dir = fresh("rm2-output-mismatch");
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert!(matches!(
        replay_dir(&dir, &cfg, &fingerprint_input()),
        Err(RunFileError::OutputHashMismatch)
    ));
}

#[test]
fn an_unsealed_directory_is_refused() {
    let cfg = Rm2Config::short(7);
    let dir = fresh("rm2-unsealed");
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    drop(RunWriter::create(&dir, m, OutputMode::Persist, false).unwrap());
    assert!(matches!(
        replay_dir(&dir, &cfg, &fingerprint_input()),
        Err(RunFileError::Unsealed)
    ));
}

/// The evidence for plan section 6 item 3 is
/// `spot_and_funding_entries_round_trip_through_the_tape`: R-M2 short alone
/// has no spot entry and an empty funding event.
///
/// R-M2 short's inputs with one spot and one perpetual market buy added
/// after the market maker's first quotes, so the run has real spot and
/// funding flows. R-M2 short itself and its hashes stay as they are.
fn with_taker_flow(cfg: &Rm2Config) -> Rm2Run {
    let taker = |id: u64, instrument: u32| {
        VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(NOISE.0)),
            account: NOISE,
            cl_ord_id: ClOrdId(u64::MAX - id),
            instrument: InstrumentId(instrument),
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Market,
        })))
    };
    with_inputs(cfg, vec![taker(0, 0), taker(1, 1)])
}

/// R-M2 short's inputs with `extra` added after the market maker's first
/// quotes, replayed so its outputs are this build's.
fn with_inputs(cfg: &Rm2Config, extra: Vec<VenueInput>) -> Rm2Run {
    let mut live = run(cfg);
    let first_t = live
        .tape
        .recorded
        .iter()
        .find(|r| matches!(r.input, VenueInput::Order(_)))
        .unwrap()
        .key
        .t;
    let at = live
        .tape
        .recorded
        .iter()
        .position(|r| r.key.t > first_t)
        .unwrap();
    let template = live.tape.recorded[at - 1].key;
    let mut recorded = std::mem::take(&mut live.tape.recorded);
    recorded.splice(
        at..at,
        extra.into_iter().map(|input| Recorded {
            seq: 0,
            key: template,
            input,
        }),
    );
    for (i, r) in recorded.iter_mut().enumerate() {
        r.seq = i as u64 + 1;
    }
    let (outputs, encoded, venue) = replay_venue(cfg, &recorded).unwrap();
    live.tape.recorded = recorded;
    live.tape.outputs = outputs;
    live.tape.encoded = encoded;
    live.venue = venue;
    live
}

#[test]
fn spot_and_funding_entries_round_trip_through_the_tape() {
    let cfg = Rm2Config::short(7);
    let live = with_taker_flow(&cfg);
    let dir = fresh("rm2-taker-flow");
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
    let count = |c: Cause| replayed.journal.iter().filter(|e| e.cause == c).count();
    assert!(count(Cause::SpotTrade) > 0, "no spot entry");
    assert!(count(Cause::Funding) > 0, "no funding entry");
    let ledger = replayed.venue.exchange().ledger();
    ledger.check_zero_sum().unwrap();
    let mut expected = ledger.balances();
    expected.retain(|_, b| *b != [0, 0]);
    let mut rebuilt = replay_journal(&replayed.journal).unwrap();
    rebuilt.retain(|_, b| *b != [0, 0]);
    assert_eq!(rebuilt, expected);
}

#[test]
fn a_journal_that_misses_a_movement_is_a_balances_mismatch() {
    let cfg = Rm2Config::short(7);
    let live = with_taker_flow(&cfg);
    let ledger = live.venue.exchange().ledger();
    let (last, rest) = ledger.journal().split_last().unwrap();
    assert!(last.amount != 0);
    check_journal_balances(ledger.journal(), ledger.balances()).unwrap();
    assert_eq!(
        check_journal_balances(rest, ledger.balances()),
        Err(RunFileError::BalancesMismatch)
    );
}

#[test]
fn a_failed_check_stops_the_replay_at_that_input() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    let result = replay_venue_checked(&cfg, &live.tape.recorded, |_, seq| seq != 5);
    assert_eq!(result.err(), Some(ReplayError::ZeroSum { seq: 5 }));
}

#[test]
fn the_fingerprint_pins_the_core_sources_and_the_core_set() {
    let input = fingerprint_input();
    let trees: Vec<_> = input
        .source_trees
        .as_slice()
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        trees,
        [
            "xynthex-core",
            "xynthex-kernels",
            "xynthex-tape",
            "xynthex-types"
        ]
    );
    let set = input.core_set.as_slice();
    assert_eq!(set.len(), 19);
    assert!(
        set.iter()
            .any(|c| c.name == "libm" && !c.checksum.is_empty())
    );
}

#[test]
fn a_changed_core_source_is_refused_on_replay() {
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    let dir = fresh("rm2-changed-core");
    write_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    let mut other = fingerprint_input();
    let mut trees = other.source_trees.as_slice().to_vec();
    trees[0].1.push('x');
    other.source_trees = SortedVec::new(trees).unwrap();
    let Err(RunFileError::Tape(TapeError::Incompatible { field, .. })) =
        replay_dir(&dir, &cfg, &other)
    else {
        panic!("not refused");
    };
    assert_eq!(field, "core_fingerprint.source_trees.xynthex-core");
}

fn variants() -> Vec<Rm2Config> {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let base = Rm2Config::short(7);
    let mut tiny = base.clone();
    tiny.duration = m(3);
    tiny.expiry = m(2);
    tiny.funding = m(1);
    tiny.strikes = vec![100];
    let mut control = base.clone();
    control.arbitrageur = false;
    let mut quiet = Rm2Config::short(8);
    quiet.noise_every = 0;
    quiet.tau = Decimal::new(25, 3);
    quiet.step = SimDuration::from_millis(250).unwrap();
    quiet.window = m(2);
    vec![base, tiny, control, quiet]
}

/// CORE 10.2: the initial config, agents and fundamental groups are filled,
/// give the configuration back, and enter the manifest hash.
#[test]
fn the_config_blocks_are_typed_and_enter_the_manifest_hash() {
    for cfg in variants() {
        let recorded = manifest(&cfg, fingerprint_input()).unwrap();
        assert_eq!(config_of(&recorded).unwrap(), cfg);
        // Canonical: the same configuration gives the same bytes.
        assert_eq!(recorded, manifest(&cfg, fingerprint_input()).unwrap());
        let hash = recorded.to_file().unwrap().1;
        let blocks: [fn(&mut Manifest) -> &mut Block; 3] = [
            |m| &mut m.initial_config,
            |m| &mut m.agents,
            |m| &mut m.fundamental,
        ];
        for block in blocks {
            let mut other = recorded.clone();
            let b = block(&mut other);
            assert!(!b.bytes.is_empty());
            assert_eq!(b.version, CONFIG_SCHEMA);
            b.bytes[0] ^= 1;
            assert_ne!(other.to_file().unwrap().1, hash);
        }
    }
    assert_eq!(fingerprint_input().config_schema, CONFIG_SCHEMA);
}

/// Each field of the configuration is in a block or in the run group.
#[test]
fn every_config_field_changes_the_manifest() {
    let base = Rm2Config::short(7);
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let changes: [fn(&mut Rm2Config, SimDuration); 10] = [
        |c, _| c.seed = 8,
        |c, d| c.duration = d,
        |c, d| c.expiry = d,
        |c, d| c.window = d,
        |c, d| c.funding = d,
        |c, _| c.step = SimDuration::from_millis(200).unwrap(),
        |c, _| c.strikes.push(103),
        |c, _| c.tau = Decimal::ONE,
        |c, _| c.arbitrageur = false,
        |c, _| c.noise_every = 4,
    ];
    let recorded = manifest(&base, fingerprint_input()).unwrap();
    for change in changes {
        let mut cfg = base.clone();
        change(&mut cfg, m(5));
        assert_ne!(cfg, base);
        let other = manifest(&cfg, fingerprint_input()).unwrap();
        assert_ne!(other, recorded);
        assert_eq!(config_of(&other).unwrap(), cfg);
    }
}

/// A configuration at the bounds of `validate` builds a venue, and one
/// past them is refused: a manifest read from a file cannot make the replay
/// panic.
#[test]
fn a_valid_configuration_builds_a_venue() {
    type Change = fn(&mut Rm2Config);
    const MS: SimDuration = SimDuration(1_000_000);
    let valid: [Change; 9] = [
        |c| c.strikes = vec![1, MAX_STRIKE],
        |c| c.strikes = (1..=1_024).collect(),
        |c| c.expiry = MAX_HORIZON,
        |c| (c.expiry, c.window) = (MS, MS),
        |c| c.funding = MAX_HORIZON,
        |c| (c.duration, c.expiry, c.window) = (MAX_HORIZON, MAX_HORIZON, MAX_HORIZON),
        |c| (c.step, c.window) = (MAX_HORIZON, MS),
        |c| c.tau = Decimal::from(MAX_STRIKE),
        |c| (c.seed, c.noise_every) = (u64::MAX, u64::MAX),
    ];
    for change in valid {
        let mut cfg = Rm2Config::short(7);
        change(&mut cfg);
        cfg.validate().unwrap();
        assert_eq!(
            config_of(&manifest(&cfg, fingerprint_input()).unwrap()).unwrap(),
            cfg
        );
        replay_venue(&cfg, &[]).unwrap();
    }
    let invalid: [(Change, &str); 15] = [
        (|c| c.duration = SimDuration(0), "duration"),
        (
            |c| c.duration = SimDuration(MAX_HORIZON.0 + MS.0),
            "duration",
        ),
        (|c| c.expiry = SimDuration(1), "expiry"),
        (|c| c.expiry = SimDuration(MAX_HORIZON.0 + MS.0), "expiry"),
        (|c| c.window = SimDuration(c.expiry.0 + MS.0), "window"),
        (|c| c.funding = MS, "funding"),
        (|c| c.funding = SimDuration(MAX_HORIZON.0 * 2), "funding"),
        (|c| c.step = SimDuration(0), "step"),
        (|c| c.step = SimDuration(u64::MAX - u64::MAX % MS.0), "step"),
        (|c| c.strikes.clear(), "strikes"),
        (|c| c.strikes = vec![0], "strikes"),
        (|c| c.strikes = vec![2, 2], "strikes"),
        (|c| c.strikes = vec![1, MAX_STRIKE + 1], "strikes"),
        (|c| c.tau = Decimal::NEGATIVE_ONE, "tau"),
        (|c| c.tau = Decimal::MAX, "tau"),
    ];
    for (change, field) in invalid {
        let mut cfg = Rm2Config::short(7);
        change(&mut cfg);
        assert_eq!(cfg.validate(), Err(field));
    }
}

/// The scenario's constants (fees, margin rates, reference and funding
/// parameters, endowments, latency models) are in the initial config block,
/// and `xynthex-scenarios` is outside the core fingerprint. This hash pins
/// their encoding at config schema version 2; version 3 (XM3-06) adds the
/// lifecycle fields and keeps these constants.
///
/// If it changes, do not update it in place: add a config schema version
/// (`CONFIG_SCHEMA`, CORE 10.2), keep version 2 readable with these
/// constants, and pin the new version's hash next to this one.
#[test]
fn the_scenario_constants_of_config_schema_2_are_pinned() {
    let bytes = constants_bytes(&constants()).unwrap();
    let hex: String = hash_bytes(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        hex, "3a9a4ea19eee45726baf7deda08d01698c2f3f3de4e085192d57aeca3f4a71f2",
        "the constants of config schema 2 changed"
    );
    // The block carries them, so they enter the manifest hash. Versions 3
    // to 6 keep the same constants; 3 appends the grid record, absent (one
    // zero byte) for `declared`, and 4 the reference record.
    let recorded = manifest(&Rm2Config::short(7), fingerprint_input()).unwrap();
    assert_eq!(recorded.initial_config.version, 7);
    // Version 7 appends the external accounts, none (a zero `u32` length).
    let (ext, block) = recorded
        .initial_config
        .bytes
        .split_at(recorded.initial_config.bytes.len() - 4);
    assert_eq!(block, [0, 0, 0, 0]);
    let block = ext;
    // Version 6 appends the volatility record, absent (one zero byte) for
    // `fundamental`.
    let (vol, block) = block.split_last().unwrap();
    assert_eq!(*vol, 0);
    // Version 5 appends the risk record: the rule id, the margin-rs
    // version and checksum, and three absent options (no `pm.*`, `liq.*`
    // or fund).
    let margin = fingerprint_input()
        .core_set
        .as_slice()
        .iter()
        .find(|c| c.name == "margin-rs")
        .cloned()
        .unwrap();
    let risk = to_bytes(&"xynthex-m2/1".to_owned()).unwrap().len()
        + to_bytes(&margin.version).unwrap().len()
        + to_bytes(&margin.checksum).unwrap().len()
        + 3;
    // Version 4 appends the reference record: 8 + 1 + 4 bytes, a decimal
    // and an absent option.
    let reference = 8 + 1 + 4 + to_bytes(&Decimal::ZERO).unwrap().len() + 1;
    let rest = &block[..block.len() - risk - reference];
    let (last, rest) = rest.split_last().unwrap();
    assert_eq!(*last, 0);
    assert!(rest.ends_with(&bytes));
}

/// A run directory replays from its manifest alone.
#[test]
fn a_run_directory_replays_from_its_manifest() {
    let cfg = variants().remove(3);
    let live = run(&cfg);
    let dir = fresh("rm2-from-manifest");
    let results = write_run(&dir, &cfg, &live, fingerprint_input())
        .unwrap()
        .results
        .unwrap();
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config, cfg);
    assert_eq!(replayed.output_hash, results.output_hash);
    assert_eq!(replayed.outputs, live.tape.outputs);
}

/// Every end the driver returns has its recorded form, with no default to
/// `Completed` (XM4-09 review R2); a schedule rejection is recorded with its
/// error's encoding, which reads back (XM4-09c).
#[test]
fn every_driver_end_has_its_recorded_form() {
    use xynthex_driver::scheduler::{AbortCause as Driver, Position, RunEnd, ScheduleError, Slot};
    use xynthex_scenarios::run_files::end_reason;
    use xynthex_tape::manifest::{AbortCause as Recorded, EndReason};
    use xynthex_types::{Seq, SimTime};
    let aborted = |cause| RunEnd::Aborted { last_seq: 9, cause };
    assert_eq!(
        end_reason(RunEnd::Completed { last_seq: 9 }),
        EndReason::Completed
    );
    assert_eq!(
        end_reason(RunEnd::Stopped {
            seq: 9,
            by_operator: false,
        }),
        EndReason::Completed
    );
    // XM4-16: the operator's stop (run control) is recorded as `Stopped`.
    assert_eq!(
        end_reason(RunEnd::Stopped {
            seq: 9,
            by_operator: true,
        }),
        EndReason::Stopped
    );
    assert_eq!(
        end_reason(RunEnd::Fatal { seq: 4 }),
        EndReason::Fatal { seq: Seq(4) }
    );
    assert_eq!(
        end_reason(aborted(Driver::HubGone)),
        EndReason::Aborted {
            cause: Recorded::HubGone
        }
    );
    assert_eq!(
        end_reason(aborted(Driver::SeqExhausted)),
        EndReason::Aborted {
            cause: Recorded::SeqExhausted
        }
    );
    assert_eq!(
        end_reason(aborted(Driver::Class4Limit {
            t: SimTime(5),
            limit: 7
        })),
        EndReason::Aborted {
            cause: Recorded::Class4Limit {
                t: SimTime(5),
                limit: 7
            }
        }
    );
    let errors = [
        ScheduleError::Backwards {
            t: SimTime(3),
            slot: Slot::Arrival,
            watermark: Position {
                t: SimTime(4),
                class: 1,
                sub: 0,
            },
        },
        ScheduleError::AlreadyDispatched {
            t: SimTime(3),
            slot: Slot::Fundamental,
        },
        ScheduleError::TooSoon {
            t: SimTime(3),
            slot: Slot::Arrival,
            earliest: SimTime(4),
        },
        ScheduleError::TimeExhausted { now: SimTime(1) },
        ScheduleError::InsExhausted,
        ScheduleError::FeedOverflow {
            feed: 5,
            t: SimTime(3),
        },
    ];
    for error in errors {
        let EndReason::Aborted {
            cause: Recorded::Schedule { error: bytes },
        } = end_reason(aborted(Driver::Schedule(error)))
        else {
            panic!("{error:?} not recorded as a schedule rejection");
        };
        assert_eq!(ScheduleError::decode(&bytes), Some(error));
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(ScheduleError::decode(&longer), None);
        assert_eq!(ScheduleError::decode(&bytes[..bytes.len() - 1]), None);
    }
    // Goldens: the tag, then the fields; a time as 8
    // bytes little endian, a slot as its `(class, sub)`, a feed as 4 bytes.
    let le = |n: u64| n.to_le_bytes().to_vec();
    let golden: [(ScheduleError, Vec<u8>); 4] = [
        (
            ScheduleError::Backwards {
                t: SimTime(3),
                slot: Slot::Arrival,
                watermark: Position {
                    t: SimTime(4),
                    class: 1,
                    sub: 0,
                },
            },
            [vec![1], le(3), vec![3, 0], le(4), vec![1, 0]].concat(),
        ),
        (
            ScheduleError::AlreadyDispatched {
                t: SimTime(3),
                slot: Slot::Fundamental,
            },
            [vec![2], le(3), vec![1, 0]].concat(),
        ),
        (
            ScheduleError::TooSoon {
                t: SimTime(3),
                slot: Slot::Arrival,
                earliest: SimTime(4),
            },
            [vec![3], le(3), vec![3, 0], le(4)].concat(),
        ),
        (
            ScheduleError::FeedOverflow {
                feed: 5,
                t: SimTime(3),
            },
            [vec![6], vec![5, 0, 0, 0], le(3)].concat(),
        ),
    ];
    for (error, bytes) in golden {
        assert_eq!(error.encode(), bytes, "{error:?}");
        assert_eq!(ScheduleError::decode(&bytes), Some(error));
    }
    assert_eq!(ScheduleError::InsExhausted.encode(), [5]);
    // Golden: the tag, then `now` little endian.
    assert_eq!(
        ScheduleError::TimeExhausted { now: SimTime(1) }.encode(),
        [4, 1, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(ScheduleError::decode(&[0]), None);
    assert_eq!(ScheduleError::decode(&[]), None);
}

/// `RunId` (CORE 7.1, XM5-06): UUIDv5 of the scenario hash and the seed,
/// recomputable from the sealed manifest alone, equal for a second
/// recording of one configuration and seed, and different for another
/// seed. The tapes do not depend on it: the goldens keep their hashes.
#[test]
fn the_run_id_is_the_scenario_and_the_seed() {
    use xynthex_tape::identity::run_id_of;
    let cfg = Rm2Config::short(7);
    let live = run(&cfg);
    let a = fresh("rm2-run-id-a");
    let b = fresh("rm2-run-id-b");
    let ma = write_run(&a, &cfg, &live, fingerprint_input()).unwrap();
    let mb = write_run(&b, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(ma.run.run_id, mb.run.run_id);
    assert_eq!(ma.run.run_id, run_id_of(&ma).unwrap());
    let parsed = uuid::Uuid::parse_str(&ma.run.run_id).unwrap();
    assert_eq!(parsed.get_version_num(), 5);
    let other = manifest(&Rm2Config::short(8), fingerprint_input()).unwrap();
    assert_ne!(other.run.run_id, ma.run.run_id);
    // An R-FULL run: the same rule over its own blocks.
    let rfull = xynthex_scenarios::rfull::RFullConfig::rm3(7);
    let m = xynthex_scenarios::run_files::rfull_manifest(&rfull, fingerprint_input()).unwrap();
    assert_eq!(m.run.run_id, run_id_of(&m).unwrap());
    assert_ne!(m.run.run_id, ma.run.run_id);
}

/// `xynthex-m2/2`, `/3` (QA N25) and `/4` (QA N32) round-trip through a sealed
/// run directory's manifest and replay to the recorded outputs.
#[test]
fn m2_v2_manifest_round_trips() {
    use xynthex_core::scenario_margin::MarginRule;
    for (rule, name) in [
        (MarginRule::M2V2, "rm2-v2-manifest"),
        (MarginRule::M2V3, "rm2-v3-manifest"),
        (MarginRule::M2V4, "rm2-v4-manifest"),
    ] {
        let mut cfg = Rm2Config::short(7);
        cfg.margin_rule = rule;
        let live = run(&cfg);
        let dir = fresh(name);
        let results = write_run(&dir, &cfg, &live, fingerprint_input())
            .unwrap()
            .results
            .unwrap();
        let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
        assert_eq!(replayed.config, cfg);
        assert_eq!(replayed.output_hash, results.output_hash);
        assert_eq!(replayed.outputs, live.tape.outputs);
    }
}

/// A NOISE order of `side` and `qty` on instrument 1 with `flags`: a
/// limit at `price` ticks, or a market order for price 0.
fn flagged(
    id: u64,
    side: Side,
    price: u128,
    qty: u64,
    flags: xynthex_core::orders::OrderFlags,
) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags,
        owner: Owner::Agent(AgentId(NOISE.0)),
        account: NOISE,
        cl_ord_id: ClOrdId(u64::MAX - 100 - id),
        instrument: InstrumentId(1),
        side,
        qty: Lots(qty),
        kind: if price == 0 {
            OrderKind::Market
        } else {
            OrderKind::Limit {
                price: xynthex_types::Ticks(price),
                tif: xynthex_core::orders::Tif::Gtc,
            }
        },
    })))
}

/// Issues #20 to #22: a recorded run with flagged orders and a mass cancel
/// replays to its sealed hashes, and two recordings of it have the same
/// input and output hashes (the fingerprint of the run). A flagged order
/// is tag 22 on the input tape, a mass cancel 23; the run without them
/// keeps its tape.
#[test]
fn a_run_with_order_flags_replays_to_the_same_fingerprint() {
    use xynthex_core::orders::OrderFlags;
    use xynthex_scenarios::run_files::{input_bytes, input_from_bytes};
    let cfg = Rm2Config::short(7);
    let extra = || {
        vec![
            // Rests far from the market, then a post-only market order,
            // which always crosses and is refused.
            flagged(1, Side::Buy, 1, 1, OrderFlags::POST_ONLY),
            flagged(2, Side::Buy, 0, 1, OrderFlags::POST_ONLY),
            // NOISE bought one lot of instrument 1 above (if filled): a
            // reduce-only sell rests far away, a second one for more than
            // the position is refused.
            flagged(3, Side::Sell, 1_000_000_000, 1, OrderFlags::REDUCE_ONLY),
            flagged(4, Side::Sell, 1_000_000_000, 50, OrderFlags::REDUCE_ONLY),
            // ADR 0031: an iceberg order that rests, post only too, and one
            // that shows less than a hundredth of itself, refused.
            flagged(
                5,
                Side::Buy,
                1,
                100,
                OrderFlags {
                    display: Some(Lots(1)),
                    ..OrderFlags::POST_ONLY
                },
            ),
            flagged(
                6,
                Side::Buy,
                1,
                101,
                OrderFlags {
                    display: Some(Lots(1)),
                    ..OrderFlags::NONE
                },
            ),
            // Issue #22: NOISE's own sells on instrument 1 go, its triggers
            // with them; the report closes the input.
            VenueInput::Order(CoreInput::Order(OrderCommand::MassCancel(
                xynthex_core::orders::MassCancel {
                    owner: Owner::Agent(AgentId(NOISE.0)),
                    account: NOISE,
                    instrument: Some(InstrumentId(1)),
                    side: Some(Side::Sell),
                    triggers: true,
                },
            ))),
        ]
    };
    for input in extra() {
        let bytes = input_bytes(&input).unwrap();
        let mass = matches!(
            input,
            VenueInput::Order(CoreInput::Order(OrderCommand::MassCancel(_)))
        );
        assert_eq!(
            bytes[0],
            if mass { 23 } else { 22 },
            "a flagged order is tag 22, a mass cancel 23"
        );
        assert_eq!(input_from_bytes(&bytes).unwrap(), input);
    }
    let live = with_inputs(&cfg, extra());
    let rejected = live
        .tape
        .outputs
        .iter()
        .any(|o| format!("{o:?}").contains("PostOnlyWouldCross"));
    assert!(rejected, "the crossing post-only order is refused");
    assert!(
        live.tape
            .outputs
            .iter()
            .any(|o| format!("{o:?}").contains("MassCancelled")),
        "the mass cancel is answered"
    );
    let outputs = live.tape.outputs.clone();
    let mut hashes = Vec::new();
    for (name, run) in [("flags-a", live), ("flags-b", with_inputs(&cfg, extra()))] {
        let dir = fresh(name);
        let manifest = write_run(&dir, &cfg, &run, fingerprint_input()).unwrap();
        let results = manifest.results.unwrap();
        let replayed = replay_dir(&dir, &cfg, &fingerprint_input()).unwrap();
        assert_eq!(replayed.output_hash, results.output_hash);
        assert_eq!(replayed.outputs, outputs);
        hashes.push((results.input_hash, results.output_hash));
    }
    assert_eq!(hashes[0], hashes[1], "the same fingerprint twice");
}
