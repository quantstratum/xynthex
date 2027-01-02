//! The `xynthex replay` command on a real run directory.

use std::fs::{self, OpenOptions};
use std::path::Path;
use std::process::{Command, Output};
use xynthex_core::scenario_margin::MarginRule;
use xynthex_scenarios::rm2::{Rm2Config, run};
use xynthex_scenarios::run_files::{
    CONFIG_SCHEMA, CONFIG_SCHEMA_FEEDS, CONFIG_SCHEMA_LOCKSTEP, CONFIG_SCHEMA_LOCKSTEP_EXT,
    MIN_CONFIG_SCHEMA, RunFileError, config_of, fingerprint_input, replay_run_dir, write_run,
};
use xynthex_tape::TapeError;
use xynthex_tape::manifest::Manifest;
use xynthex_tape::manifest::StopCondition;
use xynthex_tape::run::{INPUTS, MANIFEST};
use xynthex_types::xenc::to_bytes;
use xynthex_types::{SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

fn fresh(name: &str) -> support::RunDir {
    support::RunDir::new(name)
}

fn replay(dir: &Path) -> Output {
    support::fingerprint_guard(
        Command::new(env!("CARGO_BIN_EXE_xynthex"))
            .arg("replay")
            .arg(dir)
            .output()
            .unwrap(),
    )
}

#[test]
fn the_command_accepts_a_run_and_refuses_a_torn_one() {
    for arbitrageur in [true, false] {
        let mut cfg = Rm2Config::short(7);
        cfg.arbitrageur = arbitrageur;
        let live = run(&cfg);
        let dir = fresh(&format!("cmd-{arbitrageur}"));
        let results = write_run(&dir, &cfg, &live, fingerprint_input())
            .unwrap()
            .results
            .unwrap();
        let out = replay(&dir);
        assert!(out.status.success(), "{out:?}");
        let hex: String = results
            .output_hash
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(String::from_utf8_lossy(&out.stdout).contains(&hex));
        let file = OpenOptions::new()
            .write(true)
            .open(dir.join(INPUTS))
            .unwrap();
        file.set_len(file.metadata().unwrap().len() - 3).unwrap();
        assert_eq!(replay(&dir).status.code(), Some(1));
    }
}

#[test]
fn the_command_rejects_bad_usage() {
    let out = Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .arg("nope")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

/// The configuration of `golden_rm2_tiny` (`tests/goldens.rs`): not one of
/// the R-M2 short configurations.
fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

/// The output hash stored for `golden_rm2_tiny` in `tests/goldens.rs`.
const TINY_OUTPUT: &str = "321a58e6ca5fd1323d15bee96bfc3aa8edd9fea4f67aedfc0b3be072700a4330";

fn tiny_dir(name: &str) -> support::RunDir {
    let cfg = tiny();
    let dir = fresh(name);
    write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    dir
}

/// CORE 10.3 step 2: the venue comes from the manifest, so a directory that
/// is not a short R-M2 replays.
#[test]
fn the_command_replays_a_golden_tiny_directory_to_its_stored_hash() {
    let dir = tiny_dir("cmd-tiny");
    let out = replay(&dir);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("replay ok: output hash {TINY_OUTPUT}")
    );
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config, tiny());
}

/// Rewrites the manifest of `dir` after `alter`, with a valid manifest hash
/// and, when the altered manifest has one, its `RunId` (XM5-07: replay
/// checks it).
fn rewrite(dir: &Path, alter: impl FnOnce(&mut Manifest)) {
    let path = dir.join(MANIFEST);
    let (mut manifest, _) = Manifest::from_file(&fs::read(&path).unwrap()).unwrap();
    alter(&mut manifest);
    if let Ok(id) = xynthex_tape::identity::run_id_of(&manifest) {
        manifest.run.run_id = id;
    }
    fs::write(&path, manifest.to_file().unwrap().0).unwrap();
}

/// The command's refusal of `dir`, and the library's typed error for it.
fn refusal(dir: &Path) -> RunFileError {
    let out = replay(dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let Err(e) = replay_run_dir(dir, &fingerprint_input()) else {
        panic!("not refused");
    };
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        format!("replay refused: {e:?}")
    );
    e
}

#[test]
fn an_altered_config_block_is_refused_with_a_typed_error() {
    // A byte of the stored block changed in place: the manifest hash.
    let dir = tiny_dir("cmd-altered-byte");
    let path = dir.join(MANIFEST);
    let mut bytes = fs::read(&path).unwrap();
    let (manifest, _) = Manifest::from_file(&bytes).unwrap();
    let block = &manifest.initial_config.bytes;
    let at = bytes
        .windows(block.len())
        .position(|w| w == block.as_slice())
        .unwrap();
    bytes[at] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(matches!(
        refusal(&dir),
        RunFileError::Tape(TapeError::Corrupt { .. })
    ));

    // The cases below carry a valid manifest hash. A block that is not the
    // encoding of a configuration:
    let dir = tiny_dir("cmd-altered-truncated");
    rewrite(&dir, |m| {
        m.initial_config.bytes.pop();
    });
    assert!(matches!(
        refusal(&dir),
        RunFileError::ConfigBlock {
            block: "initial_config",
            ..
        }
    ));

    // The debug text of config schema 1.
    let dir = tiny_dir("cmd-altered-text");
    rewrite(&dir, |m| {
        for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
            b.version = 1;
        }
        m.initial_config.bytes = format!("{:?}", tiny()).into_bytes();
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::ConfigSchema {
            block: "initial_config",
            schema: 1,
            version: 1
        }
    );
    assert_eq!((MIN_CONFIG_SCHEMA, CONFIG_SCHEMA), (2, 7));

    // A version above the newest the reader reads (CORE 10.2): schema 8,
    // written only for a run with external feeds (XM4-09e), schema 9, only
    // for a lockstep run (XM5-14), and schema 10, only for a lockstep run
    // with a second agent or a rate limit (XM5-14b), are read.
    assert_eq!(CONFIG_SCHEMA_FEEDS, CONFIG_SCHEMA + 1);
    assert_eq!(CONFIG_SCHEMA_LOCKSTEP, CONFIG_SCHEMA_FEEDS + 1);
    assert_eq!(CONFIG_SCHEMA_LOCKSTEP_EXT, CONFIG_SCHEMA_LOCKSTEP + 1);
    let newer = CONFIG_SCHEMA_LOCKSTEP_EXT + 1;
    let dir = tiny_dir("cmd-altered-newer");
    rewrite(&dir, |m| {
        for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
            b.version = newer;
        }
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::ConfigSchema {
            block: "initial_config",
            schema: 1,
            version: newer
        }
    );

    // Blocks of different versions.
    let dir = tiny_dir("cmd-altered-mixed");
    rewrite(&dir, |m| m.agents.version = CONFIG_SCHEMA + 1);
    assert_eq!(
        refusal(&dir),
        RunFileError::ConfigSchema {
            block: "agents",
            schema: 2,
            version: CONFIG_SCHEMA + 1
        }
    );

    // The block of another configuration: the first strike, a `u64` after
    // three durations and the length of the strikes, is 100.
    let dir = tiny_dir("cmd-altered-strike");
    let strike = 3 * 8 + 4;
    rewrite(&dir, |m| {
        let bytes = &mut m.initial_config.bytes;
        assert_eq!(bytes[strike..strike + 8], to_bytes(&100_u64).unwrap());
        bytes[strike..strike + 8].copy_from_slice(&to_bytes(&101_u64).unwrap());
    });
    // The instrument set in the block is still the one of strike 100.
    assert_eq!(refusal(&dir), RunFileError::ConfigMismatch);

    // A whole block of another configuration, consistent in itself: the
    // recorded listing is not that configuration's.
    let dir = tiny_dir("cmd-altered-swapped");
    let mut other = tiny();
    other.strikes = vec![101];
    let donor = fresh("cmd-altered-donor");
    let donor = write_run(&donor, &other, &run(&other), fingerprint_input()).unwrap();
    rewrite(&dir, |m| m.initial_config = donor.initial_config.clone());
    let (swapped, _) = Manifest::from_file(&fs::read(dir.join(MANIFEST)).unwrap()).unwrap();
    assert_eq!(config_of(&swapped).unwrap(), other);
    assert_eq!(refusal(&dir), RunFileError::ListingMismatch { seq: 1 });

    // Values no venue can be built from.
    let dir = tiny_dir("cmd-altered-invalid");
    rewrite(&dir, |m| {
        m.initial_config.bytes[strike..strike + 8].copy_from_slice(&to_bytes(&0_u64).unwrap());
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig { field: "strikes" }
    );

    // The agents and the fundamental blocks are checked the same way.
    let dir = tiny_dir("cmd-altered-agents");
    rewrite(&dir, |m| m.agents.bytes.clear());
    assert!(matches!(
        refusal(&dir),
        RunFileError::ConfigBlock {
            block: "agents",
            ..
        }
    ));
    let dir = tiny_dir("cmd-altered-fundamental");
    rewrite(&dir, |m| m.fundamental.schema = 9);
    assert_eq!(
        refusal(&dir),
        RunFileError::ConfigSchema {
            block: "fundamental",
            schema: 9,
            version: CONFIG_SCHEMA
        }
    );
}

/// A decoded but extreme configuration, in a manifest with a valid hash, is
/// an `InvalidConfig`: it never reaches a constructor that would panic.
#[test]
fn an_extreme_config_in_a_valid_manifest_is_refused_without_a_panic() {
    // The largest whole millisecond.
    let far = u64::MAX - u64::MAX % 1_000_000;
    let strike = 3 * 8 + 4;
    let put = |bytes: &mut [u8], at: usize, v: u64| {
        bytes[at..at + 8].copy_from_slice(&to_bytes(&v).unwrap());
    };

    let dir = tiny_dir("cmd-extreme-strike");
    rewrite(&dir, |m| put(&mut m.initial_config.bytes, strike, u64::MAX));
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig { field: "strikes" }
    );

    // An expiry beyond `SimTime`, and one whose sum with a window overflows.
    for (n, expiry) in [far, far / 2 + 500_000].into_iter().enumerate() {
        let dir = tiny_dir(&format!("cmd-extreme-expiry-{n}"));
        rewrite(&dir, |m| put(&mut m.initial_config.bytes, 0, expiry));
        assert_eq!(
            refusal(&dir),
            RunFileError::InvalidConfig { field: "expiry" }
        );
    }

    let dir = tiny_dir("cmd-extreme-funding");
    rewrite(&dir, |m| {
        put(&mut m.initial_config.bytes, 16, far - far % 60_000_000_000);
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig { field: "funding" }
    );

    let dir = tiny_dir("cmd-extreme-stop");
    rewrite(&dir, |m| m.run.stop = StopCondition::AtTime(SimTime(far)));
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig { field: "duration" }
    );

    // The step is in the fundamental block, after the process tag, six
    // decimals and the start.
    let dir = tiny_dir("cmd-extreme-step");
    rewrite(&dir, |m| put(&mut m.fundamental.bytes, 2 + 6 * 17 + 8, far));
    assert_eq!(refusal(&dir), RunFileError::InvalidConfig { field: "step" });
}

/// The version 4 reference record of an X-M2 run: 1 s, `fundamental`.
fn x_m2_reference() -> Vec<u8> {
    let mut out = to_bytes(&(SimDuration(1_000_000_000), 0_u8)).unwrap();
    out.extend(to_bytes(&xynthex_types::InstrumentId(0)).unwrap());
    out.extend(to_bytes(&rust_decimal::Decimal::ZERO).unwrap());
    out.extend(to_bytes(&None::<rust_decimal::Decimal>).unwrap());
    out
}

/// The version 5 risk record of an X-M2 run: `xynthex-m2/1`, this build's
/// margin-rs pin, no `pm.*`, no `liq.*`, no fund.
fn x_m2_risk() -> Vec<u8> {
    let core = fingerprint_input().core_set;
    let margin = core
        .as_slice()
        .iter()
        .find(|c| c.name == "margin-rs")
        .expect("margin-rs is in the core set");
    let mut out = to_bytes(&"xynthex-m2/1".to_owned()).unwrap();
    out.extend(to_bytes(&margin.version).unwrap());
    out.extend(to_bytes(&margin.checksum).unwrap());
    out.extend([0, 0, 0]);
    out
}

/// Rewrites a version 7 manifest with no external account as version 6:
/// the empty external list (a zero `u32` length) leaves the initial config.
fn to_v6(m: &mut Manifest) {
    assert_eq!(m.initial_config.version, 7);
    let bytes = &mut m.initial_config.bytes;
    assert!(bytes.ends_with(&[0, 0, 0, 0]));
    bytes.truncate(bytes.len() - 4);
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 6;
    }
}

/// CORE 10.2: a version 6 manifest (no external accounts) still reads and
/// replays to its stored hash.
#[test]
fn a_version_6_configuration_still_replays_golden_tiny() {
    let dir = tiny_dir("cmd-v6");
    rewrite(&dir, to_v6);
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config, tiny());
    assert!(replay(&dir).status.success());
}

/// Rewrites a version 6 manifest of a run with `fundamental` and no
/// relation arbitrageur as version 5: the absent volatility record (one
/// zero byte) leaves the initial config, the absent relation record (one
/// zero byte) the agents block.
fn to_v5(m: &mut Manifest) {
    if m.initial_config.version == 7 {
        to_v6(m);
    }
    assert_eq!(m.initial_config.version, 6);
    for b in [&mut m.initial_config.bytes, &mut m.agents.bytes] {
        assert_eq!(b.pop(), Some(0));
    }
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 5;
    }
}

/// Rewrites a version 5 manifest of an X-M2 run (M2 rule, no liquidation,
/// no fund) as version 4: the risk record goes.
fn to_v4(m: &mut Manifest) {
    if m.initial_config.version >= 6 {
        to_v5(m);
    }
    assert_eq!(m.initial_config.version, 5);
    let tail = x_m2_risk();
    let bytes = &mut m.initial_config.bytes;
    assert!(bytes.ends_with(&tail));
    bytes.truncate(bytes.len() - tail.len());
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 4;
    }
}

/// Rewrites a version 4 manifest of a declared X-M2 run as version 3: the
/// reference record goes; the block ends with the grid record, `None` (one
/// zero byte) for `declared`.
fn to_v3(m: &mut Manifest) {
    if m.initial_config.version >= 5 {
        to_v4(m);
    }
    assert_eq!(m.initial_config.version, 4);
    let tail = x_m2_reference();
    let bytes = &mut m.initial_config.bytes;
    assert!(bytes.ends_with(&tail));
    bytes.truncate(bytes.len() - tail.len());
    assert_eq!(bytes.last(), Some(&0));
    for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
        b.version = 3;
    }
}

/// CORE 10.2 "Config schema versions": a reader accepts versions 2 and 3,
/// which mean `declared` and the X-M2 reference values, and the directory
/// still replays to its stored hash.
#[test]
fn a_version_2_configuration_still_replays_golden_tiny() {
    let dir = tiny_dir("cmd-v2");
    rewrite(&dir, |m| {
        to_v3(m);
        m.initial_config.bytes.pop();
        for b in [&mut m.initial_config, &mut m.agents, &mut m.fundamental] {
            b.version = 2;
        }
    });
    let out = replay(&dir);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("replay ok: output hash {TINY_OUTPUT}")
    );
    assert_eq!(
        replay_run_dir(&dir, &fingerprint_input()).unwrap().config,
        tiny()
    );
}

/// The grid record of version 3, in field order (CORE 10.2 "Lifecycle
/// parameters"): the real calendar and the ECON 3.9 defaults.
fn grid_bytes() -> Vec<u8> {
    let day = 86_400_000_000_000_u64;
    let mut out = vec![1_u8];
    out.extend(to_bytes(&(SimDuration(day), SimTime(0), 0_u64)).unwrap());
    out.extend(
        to_bytes(&(
            SimDuration(8 * 3_600_000_000_000),
            SimDuration(3_600_000_000_000),
        ))
        .unwrap(),
    );
    out.extend(to_bytes(&true).unwrap());
    out.extend(to_bytes(&rust_decimal::Decimal::ONE_THOUSAND).unwrap());
    out.extend(to_bytes(&40_u32).unwrap());
    out.extend(to_bytes(&vec![100_u32, 250, 500]).unwrap());
    out.extend(to_bytes(&vec![7_u64, 35]).unwrap());
    out.extend(to_bytes(&Some(SimDuration(day))).unwrap());
    out
}

/// Under `grid` every field is required: a record cut short is refused as
/// a block that does not decode. A complete one decodes and is validated;
/// R-M2 lists the declared set, so it is refused as an invalid
/// configuration, not as a decoding error.
#[test]
fn a_grid_record_needs_every_field() {
    let grid = grid_bytes();
    for cut in [1, 9, grid.len() - 1] {
        let dir = tiny_dir(&format!("cmd-grid-cut-{cut}"));
        rewrite(&dir, |m| {
            to_v3(m);
            m.initial_config.bytes.pop();
            m.initial_config.bytes.extend_from_slice(&grid[..cut]);
        });
        assert!(
            matches!(
                refusal(&dir),
                RunFileError::ConfigBlock {
                    block: "initial_config",
                    ..
                }
            ),
            "cut at {cut}"
        );
    }
    let dir = tiny_dir("cmd-grid-whole");
    rewrite(&dir, |m| {
        to_v3(m);
        m.initial_config.bytes.pop();
        m.initial_config.bytes.extend_from_slice(&grid);
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig {
            field: "lifecycle.listing"
        }
    );
    // A grid field out of its domain is named before that.
    let dir = tiny_dir("cmd-grid-odd-count");
    let mut odd = grid.clone();
    let count_at = 1
        + 8 * 5
        + 1
        + to_bytes(&rust_decimal::Decimal::ONE_THOUSAND)
            .unwrap()
            .len();
    odd[count_at..count_at + 4].copy_from_slice(&41_u32.to_le_bytes());
    rewrite(&dir, |m| {
        to_v3(m);
        m.initial_config.bytes.pop();
        m.initial_config.bytes.extend_from_slice(&odd);
    });
    assert_eq!(
        refusal(&dir),
        RunFileError::InvalidConfig { field: "strikes" }
    );
}

/// Version 3 still reads: `declared`, 1 s and `fundamental`.
#[test]
fn a_version_3_configuration_still_replays_golden_tiny() {
    let dir = tiny_dir("cmd-v3");
    rewrite(&dir, to_v3);
    let out = replay(&dir);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("replay ok: output hash {TINY_OUTPUT}")
    );
    assert_eq!(
        replay_run_dir(&dir, &fingerprint_input()).unwrap().config,
        tiny()
    );
}

/// A version 3 block that is not the X-M2 reference cannot exist: a run
/// with another option mark interval writes version 4, and reading it as 3
/// is refused as a configuration mismatch.
#[test]
fn version_4_carries_the_reference_run_parameters() {
    let mut cfg = tiny();
    cfg.option_mark_interval = SimDuration(2_000_000_000);
    let dir = fresh("cmd-v4-reference");
    let written = write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    assert_eq!(written.initial_config.version, 7);
    assert_eq!(config_of(&written).unwrap(), cfg);
    assert!(replay(&dir).status.success());
}

/// CORE 10.2: a version 5 manifest (no volatility or relation record)
/// reads as `fundamental` with no relation arbitrageur, and still replays
/// to its stored hash.
#[test]
fn a_version_5_configuration_still_replays_golden_tiny() {
    let dir = tiny_dir("cmd-v5");
    rewrite(&dir, to_v5);
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config, tiny());
    assert!(replay(&dir).status.success());
}

/// XM3-20a: a run with `option_mark.vol_source = book` writes config
/// schema 6 with its `book_vol.*`, decodes to the same configuration and
/// replays from its directory.
#[test]
fn schema_6_carries_the_book_volatility_source() {
    use xynthex_core::book_vol::{BookVolParams, VolSource};
    let mut cfg = tiny();
    cfg.vol_source = VolSource::Book(BookVolParams::default());
    let dir = fresh("cmd-v6-book");
    let written = write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    assert_eq!(written.initial_config.version, 7);
    assert_eq!(config_of(&written).unwrap(), cfg);
    assert!(replay(&dir).status.success());
}

/// CORE 10.2: a version 4 manifest (no risk record) reads as the M2 rule
/// with no liquidation and no fund, and still replays to its stored hash.
#[test]
fn a_version_4_configuration_still_replays_golden_tiny() {
    let dir = tiny_dir("cmd-v4");
    rewrite(&dir, to_v4);
    let replayed = replay_run_dir(&dir, &fingerprint_input()).unwrap();
    assert_eq!(replayed.config, tiny());
    assert_eq!(replayed.config.margin_rule, MarginRule::M2);
    assert!(replay(&dir).status.success());
}

/// XM3-13: a run under `xynthex-scenario-pm/1` with `liq.*` and a fund
/// writes config schema 5 with its risk record, decodes to the same
/// configuration, and replays from its directory to its stored hash. A
/// risk record with an unknown rule id is refused.
#[test]
fn schema_5_carries_the_rule_liquidation_and_fund() {
    use xynthex_core::liquidation::{FundParams, LiquidationParams, Target};
    use xynthex_core::scenario_margin::PmParams;
    let mut cfg = tiny();
    cfg.margin_rule = MarginRule::ScenarioPm(PmParams::default());
    cfg.liquidation = Some(LiquidationParams {
        max_slippage: rust_decimal::Decimal::new(5, 2),
        option_max_slippage: None,
        max_levels: 10,
        target: Target::Maintenance,
        order: xynthex_core::liquidation::Order::LargestMm,
        bankrupt_wait: None,
    });
    cfg.fund = Some(FundParams {
        endowment: 1_000_000_000,
        max_shift: rust_decimal::Decimal::new(10, 2),
    });
    let dir = fresh("cmd-v5-risk");
    let written = write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    assert_eq!(written.initial_config.version, 7);
    assert_eq!(config_of(&written).unwrap(), cfg);
    assert!(replay(&dir).status.success());
    // The rule id is pinned: another one is refused, not read as M2.
    let bytes = &written.initial_config.bytes;
    let id = b"xynthex-scenario-pm/1";
    let at = bytes.windows(id.len()).position(|w| w == id).unwrap();
    let mut altered = written.clone();
    altered.initial_config.bytes[at + id.len() - 1] = b'9';
    assert_eq!(
        config_of(&altered),
        Err(RunFileError::InvalidConfig {
            field: "margin.rule"
        })
    );
    // Another margin-rs pin is a typed refusal, not a configuration
    // mismatch.
    let version = fingerprint_input()
        .core_set
        .as_slice()
        .iter()
        .find(|c| c.name == "margin-rs")
        .unwrap()
        .version
        .clone();
    let at = bytes
        .windows(version.len())
        .position(|w| w == version.as_bytes())
        .unwrap();
    let mut other = written.clone();
    let last = at + version.len() - 1;
    other.initial_config.bytes[last] = if bytes[last] == b'9' { b'8' } else { b'9' };
    assert!(matches!(
        config_of(&other),
        Err(RunFileError::MarginRsPin { .. })
    ));
}

/// Schema 6 with every `book_vol.*` field off its default: a dropped or
/// swapped field cannot hide behind a default.
fn book_vol_off_defaults() -> xynthex_core::book_vol::BookVolParams {
    use rust_decimal::Decimal;
    xynthex_core::book_vol::BookVolParams {
        min_qty: xynthex_types::Lots(2),
        max_spread_rel: Decimal::new(2, 1),
        min_time_value: Decimal::new(2, 5),
        half_life: SimDuration(61_000_000_000),
        max_age: SimDuration(31_000_000_000),
        min_strikes: 4,
        arb_tol: Decimal::new(2, 9),
        sigma_max: Decimal::from(4),
        tol_v: Decimal::new(2, 12),
        n_max: 150,
        iv_dp: 7,
        iv_price_dp: 11,
    }
}

/// The relation record with every field off its usual value and distinct
/// slippages.
fn relations_off_defaults(cfg: &Rm2Config) -> xynthex_agents::relation_arb::RelArbParams {
    use rust_decimal::Decimal;
    use xynthex_agents::relation_arb::{RelArbParams, Relation, Slippage};
    RelArbParams {
        tau: Decimal::new(-15, 1),
        package: Decimal::new(2, 0),
        deadline: SimDuration(700_000_000),
        option_cap: Decimal::new(11, 2),
        funding_interval: cfg.funding,
        basis_intervals: 4,
        unwind_retries: 7,
        scan_interval: SimDuration(3_000_000_000),
        slippage: Slippage {
            spot: 1,
            perpetual: 2,
            future: 3,
            option: 4,
        },
        relations: [Relation::Calendar, Relation::Box].into_iter().collect(),
    }
}

/// Schema 6 round trips with every `book_vol.*` and every
/// relation field off its default.
#[test]
fn schema_6_round_trips_every_field() {
    use xynthex_core::book_vol::VolSource;
    use xynthex_scenarios::run_files::manifest;
    let mut cfg = tiny();
    cfg.vol_source = VolSource::Book(book_vol_off_defaults());
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(config_of(&m).unwrap(), cfg);
    let mut cfg = tiny();
    cfg.relation_arb = Some(relations_off_defaults(&cfg));
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(config_of(&m).unwrap(), cfg);
}

/// A schema 6 manifest whose `book_vol.*` or relation record
/// no venue or agent accepts is refused, typed, before any constructor:
/// a valid hash never crashes the replay (CORE 10.2).
#[test]
fn schema_6_values_out_of_domain_are_refused() {
    use xynthex_core::book_vol::VolSource;
    use xynthex_scenarios::run_files::manifest;
    let refused = |cfg: &Rm2Config| config_of(&manifest(cfg, fingerprint_input()).unwrap());
    for (alter, field) in [
        (
            (|p: &mut xynthex_core::book_vol::BookVolParams| p.half_life = SimDuration(0))
                as fn(&mut _),
            "book_vol.half_life",
        ),
        (|p| p.min_strikes = 0, "book_vol.min_strikes"),
    ] {
        let mut p = book_vol_off_defaults();
        alter(&mut p);
        let mut cfg = tiny();
        cfg.vol_source = VolSource::Book(p);
        assert_eq!(refused(&cfg), Err(RunFileError::InvalidConfig { field }));
    }
    let mut cfg = tiny();
    let mut p = relations_off_defaults(&cfg);
    p.package = rust_decimal::Decimal::ZERO;
    cfg.relation_arb = Some(p);
    assert_eq!(
        refused(&cfg),
        Err(RunFileError::InvalidConfig {
            field: "relation_arb.package"
        })
    );
}

/// The reference engine is built after the specific checks, so an
/// invalid option mark interval keeps its own name.
#[test]
fn an_invalid_option_mark_interval_keeps_its_name() {
    let mut cfg = tiny();
    cfg.option_mark_interval = SimDuration(1_500_000_000);
    assert_eq!(cfg.validate(), Err("option_mark_interval"));
}

/// On the R-M2 path too, an insurance endowment beyond
/// `FundParams::MAX_ENDOWMENT` is refused, typed, before the venue posts it.
#[test]
fn an_r_m2_endowment_beyond_the_bound_is_refused() {
    use xynthex_core::liquidation::FundParams;
    use xynthex_scenarios::run_files::manifest;
    let mut cfg = tiny();
    cfg.fund = Some(FundParams {
        endowment: i128::MAX,
        max_shift: rust_decimal::Decimal::new(10, 2),
    });
    assert_eq!(cfg.validate(), Err("insurance.endowment_usdc"));
    let m = manifest(&cfg, fingerprint_input()).unwrap();
    assert_eq!(
        config_of(&m),
        Err(RunFileError::InvalidConfig {
            field: "insurance.endowment_usdc"
        })
    );
}

/// The guard names a fingerprint refusal of the spawned binary for what it
/// is, and passes every other result through.
#[test]
fn the_fingerprint_guard_names_a_rebuilt_binary() {
    let refused = Command::new("sh")
        .args([
            "-c",
            "echo 'replay refused: Tape(Incompatible { field: \"core_fingerprint.source_trees.xynthex-core\" })' >&2; exit 1",
        ])
        .output()
        .unwrap();
    let message = std::panic::catch_unwind(|| support::fingerprint_guard(refused))
        .expect_err("a fingerprint refusal fails")
        .downcast::<String>()
        .unwrap();
    assert!(
        message.contains("built from another source state"),
        "{message}"
    );
    let other = Command::new("sh").args(["-c", "exit 1"]).output().unwrap();
    assert_eq!(support::fingerprint_guard(other).status.code(), Some(1));
}

/// A run directory is unique to the process and removed when dropped.
#[test]
fn run_directories_are_per_process_and_removed() {
    let path = {
        let dir = support::RunDir::new("hygiene-probe");
        std::fs::create_dir_all(dir.path()).unwrap();
        assert!(
            dir.path()
                .to_string_lossy()
                .ends_with(&format!("hygiene-probe-{}", std::process::id()))
        );
        dir.path().to_path_buf()
    };
    assert!(!path.exists());
}
