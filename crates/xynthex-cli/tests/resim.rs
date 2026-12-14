//! `xynthex resim` (CORE 10.3, 11 item 2), the `RunId` check, the
//! `--allow-core-drift` flag of `xynthex replay`, lockstep runs and the
//! execution line of `diag/` (XM5-07).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use xynthex_scenarios::rm2::{Rm2Config, run};
use xynthex_scenarios::run_files::{RunFileError, fingerprint_input, replay_any, resim, write_run};
use xynthex_tape::TapeError;
use xynthex_tape::compat::Conformance;
use xynthex_tape::manifest::{CrateRef, EvalRole, Lockstep, Manifest, Tier};
use xynthex_tape::run::MANIFEST;
use xynthex_types::SimDuration;
use xynthex_types::xenc::SortedVec;

#[path = "support/mod.rs"]
mod support;

/// The configuration of `golden_rm2_tiny` (`xynthex-scenarios`
/// `tests/goldens.rs`).
fn tiny() -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).unwrap();
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg
}

/// The hashes stored for `golden_rm2_tiny`: unchanged by XM5-07.
const TINY_INPUT: &str = "6e9932c3c528e4e4c7a4681254400827d71ced32a1902ed0f2c5d1691a093efe";
const TINY_OUTPUT: &str = "e48fe583096ac0c4de00bf395a1d14e91f59189ead0f65856e848379b32a3202";

fn tiny_dir(name: &str) -> support::RunDir {
    let cfg = tiny();
    let dir = support::RunDir::new(name);
    write_run(&dir, &cfg, &run(&cfg), fingerprint_input()).unwrap();
    dir
}

fn xynthex(args: &[&str], path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .args(args)
        .arg(path)
        .output()
        .unwrap()
}

fn cmd(args: &[&str], path: &Path) -> Output {
    support::fingerprint_guard(xynthex(args, path))
}

fn read(dir: &Path) -> Manifest {
    Manifest::from_file(&fs::read(dir.join(MANIFEST)).unwrap())
        .unwrap()
        .0
}

/// Rewrites the manifest of `dir` after `alter`, with a valid manifest hash.
fn rewrite(dir: &Path, alter: impl FnOnce(&mut Manifest)) {
    let mut m = read(dir);
    alter(&mut m);
    fs::write(dir.join(MANIFEST), m.to_file().unwrap().0).unwrap();
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The command's refusal of `dir`, equal to the library's typed error.
fn resim_refusal(dir: &Path) -> RunFileError {
    let out = cmd(&["resim"], dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let e = resim(&read(dir), &fingerprint_input()).unwrap_err();
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        format!("resim refused: {e:?}")
    );
    e
}

fn refused_field(e: &RunFileError) -> &str {
    match e {
        RunFileError::Tape(TapeError::Incompatible { field, .. }) => field,
        other => panic!("not an incompatibility: {other:?}"),
    }
}

/// CORE 10.3: `resim` regenerates the stored input and output hashes of
/// the tiny golden, from the run directory or from the manifest file.
#[test]
fn resim_regenerates_both_stored_hashes() {
    let dir = tiny_dir("resim-tiny");
    let expected = format!("resim ok: input hash {TINY_INPUT}, output hash {TINY_OUTPUT}");
    for path in [dir.to_path_buf(), dir.join(MANIFEST)] {
        let out = cmd(&["resim"], &path);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(stdout(&out), expected);
    }
    let out = cmd(&["replay"], &dir);
    assert_eq!(
        stdout(&out),
        format!("replay ok: output hash {TINY_OUTPUT}")
    );
}

/// A tier refusal per tier (CORE 11 item 2): `External` never re-simulates;
/// `SamePlatform` needs the same target and a clean equal build;
/// `CrossPlatform` re-simulates anywhere. Unequal agent crates refuse any
/// tier. Replay accepts them all (CORE 11 item 1).
#[test]
fn resim_refuses_what_the_tier_does_not_allow() {
    let dir = tiny_dir("resim-external");
    rewrite(&dir, |m| m.run.tier = Tier::External);
    assert_eq!(refused_field(&resim_refusal(&dir)), "run.tier");
    assert!(cmd(&["replay"], &dir).status.success());

    let dir = tiny_dir("resim-same-other-target");
    rewrite(&dir, |m| {
        m.run.tier = Tier::SamePlatform;
        m.build.target_triple = "riscv64-none".to_owned();
    });
    assert_eq!(refused_field(&resim_refusal(&dir)), "build.target_triple");
    assert!(cmd(&["replay"], &dir).status.success());

    let dir = tiny_dir("resim-same-platform");
    rewrite(&dir, |m| m.run.tier = Tier::SamePlatform);
    if read(&dir).build.dirty {
        // A dirty build never re-simulates a SamePlatform run.
        assert_eq!(refused_field(&resim_refusal(&dir)), "build");
    } else {
        let out = cmd(&["resim"], &dir);
        assert!(out.status.success(), "{out:?}");
    }

    let dir = tiny_dir("resim-agents");
    rewrite(&dir, |m| {
        m.dependencies.agents = SortedVec::new(vec![CrateRef {
            name: "some-agent".to_owned(),
            version: "0.1.0".to_owned(),
            checksum: "00".to_owned(),
        }])
        .unwrap();
    });
    assert_eq!(refused_field(&resim_refusal(&dir)), "dependencies.agents");
    assert!(cmd(&["replay"], &dir).status.success());
}

/// `docs/design/lockstep.md`: a lockstep run replays (CORE 11 item 1) and
/// its re-simulation is refused, whatever tier it claims. The run is a real
/// episode of the R-M2 lockstep variant (config schema 9 with its group).
#[test]
fn a_lockstep_run_replays_and_is_not_resimulated() {
    use std::num::NonZeroU64;
    use xynthex_driver::lockstep::Step;
    use xynthex_scenarios::lockstep::{LockstepRm2, LockstepRm2Run};
    use xynthex_scenarios::rm2::ControlledConfig;
    use xynthex_scenarios::run_files::write_lockstep_run;
    use xynthex_tape::manifest::LockstepEnd;

    let mut base = tiny();
    base.arbitrageur = false;
    base.controlled = Some(ControlledConfig {
        kind: "test-controller".to_owned(),
        crate_name: "xynthex-cli".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration::from_millis(1_000).unwrap(),
        second: false,
        rate_limit: None,
    });
    let scenario = LockstepRm2 {
        base,
        max_commands: NonZeroU64::new(4).unwrap(),
    };
    let mut live = LockstepRm2Run::start(&scenario, 7).unwrap();
    for _ in 0..3 {
        let Step::Decision(d) = live.run_until_decision().unwrap() else {
            panic!("ended early");
        };
        let actions = d
            .agents
            .iter()
            .map(|(a, deliveries)| (*a, vec![(deliveries.len() - 1, Vec::new())]))
            .collect();
        live.submit(&actions).unwrap();
    }
    let results = live.end(LockstepEnd::Truncated).unwrap();
    let dir = support::RunDir::new("resim-lockstep");
    let m = write_lockstep_run(
        &dir,
        &scenario.config(7),
        &live.tape().tape,
        live.sealed_core()
            .unwrap()
            .venue
            .exchange()
            .ledger()
            .journal(),
        Lockstep {
            max_commands: 4,
            role: EvalRole::Baseline,
            training_ref: None,
            agents: SortedVec::new(vec![(2, [7; 32])]).unwrap(),
        },
        results.lockstep.clone(),
        results.run.end,
        fingerprint_input(),
    )
    .unwrap();
    let hash: String = m
        .results
        .unwrap()
        .output_hash
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let out = cmd(&["replay"], &dir);
    assert_eq!(stdout(&out), format!("replay ok: output hash {hash}"));
    assert_eq!(refused_field(&resim_refusal(&dir)), "lockstep");
    rewrite(&dir, |m| m.run.tier = Tier::CrossPlatform);
    assert_eq!(refused_field(&resim_refusal(&dir)), "lockstep");
}

/// registry.md 2.1: a UUID `run_id` that is not the manifest's `RunId` is
/// refused by both commands, after the tape checks. A free text one (a run
/// written before XM5-06) still replays, with a note, and `resim` refuses
/// it.
#[test]
fn a_wrong_run_id_is_refused() {
    let dir = tiny_dir("resim-run-id");
    let expected = read(&dir).run.run_id;
    let wrong = "00000000-0000-5000-8000-000000000000".to_owned();
    rewrite(&dir, |m| m.run.run_id.clone_from(&wrong));
    let want = RunFileError::RunIdMismatch {
        recorded: wrong,
        expected: expected.clone(),
    };
    assert_eq!(
        replay_any(&dir, &fingerprint_input(), false).unwrap_err(),
        want
    );
    let out = cmd(&["replay"], &dir);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        format!("replay refused: {want:?}")
    );
    assert_eq!(resim_refusal(&dir), want);

    // A free text `run_id` (before XM5-06) is refused by a conforming
    // replay and by `resim`; the drift test covers the diagnostic replay.
    rewrite(&dir, |m| m.run.run_id = "rm2-7".to_owned());
    let want = RunFileError::RunIdMismatch {
        recorded: "rm2-7".to_owned(),
        expected,
    };
    assert_eq!(
        replay_any(&dir, &fingerprint_input(), false).unwrap_err(),
        want
    );
    assert_eq!(cmd(&["replay"], &dir).status.code(), Some(1));
    assert_eq!(resim_refusal(&dir), want);
}

/// CORE 10.3: `resim` runs, then compares each hash; a recorded hash that
/// differs by one byte fails with its typed error and exit code 3.
#[test]
fn resim_detects_a_flipped_hash_byte() {
    for input in [true, false] {
        let dir = tiny_dir(&format!("resim-flip-{input}"));
        rewrite(&dir, |m| {
            let r = m.results.as_mut().unwrap();
            let h = if input {
                &mut r.input_hash
            } else {
                &mut r.output_hash
            };
            h[0] ^= 1;
        });
        let want = if input {
            RunFileError::InputHashMismatch
        } else {
            RunFileError::OutputHashMismatch
        };
        assert_eq!(resim(&read(&dir), &fingerprint_input()).unwrap_err(), want);
        let out = cmd(&["resim"], &dir);
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).trim(),
            format!("resim failed: {want:?}")
        );
    }
}

/// CORE 10.3 step 1: `--allow-core-drift` replays a run whose core
/// fingerprint alone differs, marked non-conforming; without it, and for
/// `resim`, the run is refused.
#[test]
fn allow_core_drift_replays_non_conforming() {
    let dir = tiny_dir("resim-drift");
    rewrite(&dir, |m| {
        m.fingerprint_input.rustc = "1.0.0-other".to_owned();
        m.core_fingerprint = m.fingerprint_input.fingerprint().unwrap();
    });
    let out = xynthex(&["replay"], &dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("core_fingerprint.rustc"), "{stderr}");

    let out = xynthex(&["replay", "--allow-core-drift"], &dir);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(
        text.starts_with("replay ok (non-conforming, core drift:"),
        "{text}"
    );
    assert!(
        text.ends_with(&format!("output hash {TINY_OUTPUT}")),
        "{text}"
    );
    // Under drift alone, a free text `run_id` (a run written before
    // XM5-06) replays, with a note.
    rewrite(&dir, |m| m.run.run_id = "rm2-7".to_owned());
    let out = xynthex(&["replay", "--allow-core-drift"], &dir);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("`rm2-7` predates RunId"),
        "{out:?}"
    );
    let report = replay_any(&dir, &fingerprint_input(), true).unwrap();
    assert!(matches!(
        report.conformance,
        Conformance::NonConforming { .. }
    ));

    let out = xynthex(&["resim"], &dir);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

/// registry.md 2.1: an AFAP run directory names its execution on the first
/// line of `diag/driver.jsonl`, a random UUID that no hashed file holds.
#[test]
fn an_afap_run_names_its_execution_in_diag() {
    let ids: Vec<String> = ["resim-exec-a", "resim-exec-b"]
        .iter()
        .map(|name| {
            let dir = tiny_dir(name);
            let text = fs::read_to_string(dir.join("diag").join("driver.jsonl")).unwrap();
            let line: serde_json::Value =
                serde_json::from_str(text.lines().next().unwrap()).unwrap();
            assert_eq!(line["kind"], "execution");
            let id = line["execution_id"].as_str().unwrap().to_owned();
            assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
            for file in ["manifest.xm", "inputs.xt", "outputs.xt", "index.xt"] {
                let bytes = fs::read(dir.join(file)).unwrap();
                assert!(
                    !bytes.windows(id.len()).any(|w| w == id.as_bytes()),
                    "{file} holds the ExecutionId"
                );
            }
            id
        })
        .collect();
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn bad_usage_exits_2() {
    for args in [
        vec!["resim"],
        vec!["replay"],
        vec!["replay", "--bogus", "x"],
        vec!["resim", "a", "b"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_xynthex"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}
