//! The asynchronous seal (`docs/design/seal-async.md` 7, tests 1 to 5 and
//! 8): a run closed by `seal_async::close` and sealed by `verify` is the
//! run the synchronous seal writes; a replay whose hash differs keeps the
//! files with `mismatch.json` and the replay's outputs; a run whose inputs
//! do not decode or whose build is not the running one is unverifiable, a
//! terminal state off the backlog cap; a stopped verifier restarts from
//! scratch, wherever it stopped; the crash window after the commit only
//! removes the marker; one verifier holds a runs directory at a time; and
//! nothing reads a closed run as sealed.

use std::fs;
use std::path::Path;

use xynthex_driver::scheduler::Afap;
use xynthex_scenarios::rfull::{RFullConfig, RFullRun, run_with_mode};
use xynthex_scenarios::run_files::RunFileError;
use xynthex_scenarios::run_files::{fingerprint_input, replay_any, write_rfull_run_paced};
use xynthex_scenarios::seal_async::{
    self, MISMATCH, NextEnded, OUTPUTS_MISMATCH, PENDING, PENDING_XM, Retry, UNVERIFIABLE,
    VERIFYING, Verified, commit, verify, verify_next, verify_next_with, verify_run,
};
use xynthex_tape::Manifest;
use xynthex_tape::run;
use xynthex_types::Decimal;
use xynthex_ws::status::{PastRuns, Verification};

#[path = "support/mod.rs"]
mod support;

fn live() -> (RFullConfig, RFullRun) {
    let cfg = light(RFullConfig::seconds(11, 5));
    let live = run_with_mode(&cfg, &mut Afap, true);
    (cfg, live)
}

fn k() -> Decimal {
    Decimal::ONE
}

/// Closes and commits `live` into `dir`, as `serve` does.
fn close(dir: &Path, cfg: &RFullConfig, live: &RFullRun) {
    let closed = seal_async::close(dir, cfg, live, fingerprint_input(), k()).unwrap();
    commit(dir, &closed.manifest).unwrap();
}

fn check(dir: &Path) -> Result<Verified, RunFileError> {
    verify(dir, &fingerprint_input(), false, false)
}

fn writable(path: &Path) {
    let mut p = fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    fs::set_permissions(path, p).unwrap();
}

fn bytes(dir: &Path, name: &str) -> Vec<u8> {
    fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

const SEALED_FILES: [&str; 5] = [
    run::MANIFEST,
    run::MANIFEST_JSON,
    run::INPUTS,
    run::OUTPUTS,
    run::INDEX,
];

#[test]
fn the_inputs_written_without_the_core_are_the_replays_byte_for_byte() {
    let (cfg, live) = live();
    let sync = support::RunDir::new("seal-async-1-sync");
    write_rfull_run_paced(&sync, &cfg, &live, fingerprint_input(), k()).unwrap();
    let only = support::RunDir::new("seal-async-1-inputs");
    fs::create_dir(&*only).unwrap();
    let summary = seal_async::write_inputs(&only, live.recorded.as_ref().unwrap()).unwrap();
    assert_eq!(bytes(&only, run::INPUTS), bytes(&sync, run::INPUTS));
    assert_eq!(summary.input_hash, live.tape.input_hash);
    assert_eq!(summary.input_count, live.tape.input_count);
}

#[test]
fn closed_then_verified_is_the_synchronous_seal() {
    let (cfg, live) = live();
    let sync = support::RunDir::new("seal-async-2-sync");
    write_rfull_run_paced(&sync, &cfg, &live, fingerprint_input(), k()).unwrap();
    let dir = support::RunDir::new("seal-async-2-async");
    close(&dir, &cfg, &live);
    assert!(dir.join(PENDING).is_file());
    assert!(!dir.join(run::MANIFEST).exists());
    let Verified::Sealed(m) = check(&dir).unwrap() else {
        panic!("not sealed")
    };
    assert_eq!(
        m.results.as_ref().unwrap().output_hash,
        live.tape.output_hash
    );
    for name in SEALED_FILES {
        assert_eq!(bytes(&dir, name), bytes(&sync, name), "{name}");
    }
    for gone in [PENDING, PENDING_XM, VERIFYING] {
        assert!(!dir.join(gone).exists(), "{gone} left");
    }
    // A sealed run replays as any other.
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
}

/// A run with the market profile of the `serve` presets (XM8-26, the
/// fundamental block at version 12) closes and verifies as any other.
#[test]
fn a_profiled_run_closes_and_verifies() {
    let cfg = light(
        RFullConfig::seconds(11, 5).with_market(xynthex_scenarios::rfull::MarketProfile::LIQUID),
    );
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = support::RunDir::new("seal-async-market");
    close(&dir, &cfg, &live);
    let Verified::Sealed(m) = check(&dir).unwrap() else {
        panic!("not sealed")
    };
    assert_eq!(
        m.fundamental.version,
        xynthex_scenarios::run_files::RFULL_CONFIG_SCHEMA_MARKET
    );
    assert_eq!(
        m.results.as_ref().unwrap().output_hash,
        live.tape.output_hash
    );
}

/// Rewrites `pending.xm` with another live output hash: the replay then
/// differs from the live run, as a nondeterministic core would.
fn forge_live_hash(dir: &Path) {
    let path = dir.join(PENDING_XM);
    let (mut m, _) = Manifest::from_file(&fs::read(&path).unwrap()).unwrap();
    m.results.as_mut().unwrap().output_hash[0] ^= 0xff;
    writable(&path);
    fs::write(&path, m.to_file().unwrap().0).unwrap();
}

#[test]
fn a_mismatch_keeps_every_file_and_writes_no_manifest() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-3");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    forge_live_hash(&dir);
    let out = check(&dir).unwrap();
    assert!(matches!(out, Verified::Mismatch { .. }), "{out:?}");
    assert!(dir.join(MISMATCH).is_file());
    assert!(!dir.join(run::MANIFEST).exists());
    for kept in [run::INPUTS, PENDING_XM, PENDING] {
        assert!(dir.join(kept).is_file(), "{kept} removed");
    }
    assert!(!dir.join(VERIFYING).exists());
    // The replay's outputs are kept, and the reason names both hashes.
    assert!(dir.join(OUTPUTS_MISMATCH).is_file());
    let m: serde_json::Value = serde_json::from_slice(&bytes(&dir, MISMATCH)).unwrap();
    assert_eq!(m["reason"], "outputs");
    assert_eq!(m["liveInputHash"], m["replayInputHash"]);
    assert_ne!(m["liveOutputHash"], m["replayOutputHash"]);
    let log = fs::read_to_string(dir.join("diag").join(seal_async::VERIFY_LOG)).unwrap();
    assert!(log.contains("verify: mismatch run"), "{log}");
    // A second verification leaves it alone; `--force` verifies it again.
    assert_eq!(check(&dir).unwrap(), Verified::Skipped("mismatch"));
    let again = verify(&dir, &fingerprint_input(), false, true).unwrap();
    assert!(matches!(again, Verified::Mismatch { .. }), "{again:?}");
    // What the status shows of it.
    let past = PastRuns {
        runs_dir: runs.to_path_buf(),
        previous: Some(dir.clone()),
    };
    let prev = past.previous().unwrap();
    assert_eq!(prev.verification, Verification::Mismatch);
    assert_eq!(prev.output_hash, None);
    assert_eq!(past.mismatches(), 1);
    assert_eq!(past.pending(), 0);
    assert!(seal_async::pending_runs(&runs).is_empty());
}

/// What the status and the backlog cap make of an unverifiable run.
fn unverifiable_reads(runs: &Path, dir: &Path, reason: &str) {
    assert!(dir.join(UNVERIFIABLE).is_file());
    assert!(!dir.join(run::MANIFEST).exists());
    assert!(!dir.join(VERIFYING).exists());
    for kept in [run::INPUTS, PENDING_XM, PENDING] {
        assert!(dir.join(kept).is_file(), "{kept} removed");
    }
    let u: serde_json::Value = serde_json::from_slice(&bytes(dir, UNVERIFIABLE)).unwrap();
    assert_eq!(u["reason"], reason);
    let past = PastRuns {
        runs_dir: runs.to_path_buf(),
        previous: Some(dir.to_path_buf()),
    };
    let prev = past.previous().unwrap();
    assert_eq!(prev.verification, Verification::Unverifiable);
    assert_eq!(prev.reason.as_deref(), Some(reason));
    // Off the backlog cap, and never taken again.
    assert_eq!(past.pending(), 0);
    assert!(seal_async::pending_runs(runs).is_empty());
    // Counted for the status, apart from the mismatches.
    assert_eq!(past.view().unverifiable, 1);
    assert_eq!(past.view().mismatches, 0);
    assert_eq!(check(dir).unwrap(), Verified::Skipped("unverifiable"));
}

#[test]
fn an_altered_input_byte_makes_the_run_unverifiable() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-3b");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    let path = dir.join(run::INPUTS);
    let mut b = bytes(&dir, run::INPUTS);
    let mid = b.len() / 2;
    b[mid] ^= 0x01;
    writable(&path);
    fs::write(&path, b).unwrap();
    let out = check(&dir).unwrap();
    assert!(
        matches!(
            &out,
            Verified::Unverifiable {
                reason: "inputs",
                ..
            }
        ),
        "{out:?}"
    );
    unverifiable_reads(&runs, &dir, "inputs");
}

#[test]
fn another_build_makes_the_run_unverifiable_until_drift_is_allowed() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-3c");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    let mut other = fingerprint_input();
    other.rustc.push_str(" (another)");
    let out = verify(&dir, &other, false, false).unwrap();
    assert!(
        matches!(
            &out,
            Verified::Unverifiable {
                reason: "build",
                ..
            }
        ),
        "{out:?}"
    );
    unverifiable_reads(&runs, &dir, "build");
    // The operator's way out: forced, with the drift allowed, it seals,
    // and the drift is recorded.
    let out = verify(&dir, &other, true, true).unwrap();
    assert!(matches!(out, Verified::Sealed(_)), "{out:?}");
    assert!(!dir.join(UNVERIFIABLE).exists());
    let log = fs::read_to_string(dir.join("diag").join(seal_async::VERIFY_LOG)).unwrap();
    assert!(log.contains("core drift allowed"), "{log}");
}

#[test]
fn a_stopped_verifier_starts_again_from_scratch() {
    let (cfg, live) = live();
    let dir = support::RunDir::new("seal-async-4");
    close(&dir, &cfg, &live);
    // What a verifier killed half way leaves: a partial run in `.verify`.
    let work = dir.join(VERIFYING);
    fs::create_dir(&work).unwrap();
    fs::write(work.join(run::OUTPUTS), b"partial").unwrap();
    fs::write(work.join(run::INDEX), b"partial").unwrap();
    let Verified::Sealed(m) = check(&dir).unwrap() else {
        panic!("not sealed")
    };
    assert_eq!(
        m.results.as_ref().unwrap().output_hash,
        live.tape.output_hash
    );
    assert!(!work.exists());
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
}

#[test]
fn a_verifier_stopped_after_moving_the_tapes_in_seals_on_the_next_try() {
    let (cfg, live) = live();
    let sync = support::RunDir::new("seal-async-4b-sync");
    write_rfull_run_paced(&sync, &cfg, &live, fingerprint_input(), k()).unwrap();
    let dir = support::RunDir::new("seal-async-4b");
    close(&dir, &cfg, &live);
    // Stopped after the tapes' renames, before the manifest: stale tapes
    // in the run directory, no manifest.
    fs::write(dir.join(run::OUTPUTS), b"stale").unwrap();
    fs::write(dir.join(run::INDEX), b"stale").unwrap();
    assert!(matches!(check(&dir).unwrap(), Verified::Sealed(_)));
    for name in SEALED_FILES {
        assert_eq!(bytes(&dir, name), bytes(&sync, name), "{name}");
    }
}

#[test]
fn a_stray_verification_in_a_sealed_run_is_removed() {
    let (cfg, live) = live();
    let dir = support::RunDir::new("seal-async-4c");
    close(&dir, &cfg, &live);
    check(&dir).unwrap();
    // Stopped after the commit, before `.verify` went.
    fs::create_dir(dir.join(VERIFYING)).unwrap();
    fs::write(dir.join(VERIFYING).join(run::OUTPUTS), b"x").unwrap();
    assert_eq!(check(&dir).unwrap(), Verified::AlreadySealed);
    assert!(!dir.join(VERIFYING).exists());
}

#[test]
fn one_verifier_holds_a_runs_directory_and_takes_the_oldest_first() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-next");
    fs::create_dir(&*runs).unwrap();
    let a = runs.join("20270101T000000Z");
    let b = runs.join("20270101T000100Z");
    close(&a, &cfg, &live);
    close(&b, &cfg, &live);
    // Unverifiable on the way: it does not stop the others.
    let path = a.join(run::INPUTS);
    let mut bad = bytes(&a, run::INPUTS);
    let mid = bad.len() / 2;
    bad[mid] ^= 0x01;
    writable(&path);
    fs::write(&path, bad).unwrap();
    // Another verifier holds the lock: this one ends at once.
    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runs.join(seal_async::LOCK))
        .unwrap();
    held.lock().unwrap();
    assert_eq!(
        verify_next(&runs, &fingerprint_input(), false).unwrap(),
        NextEnded::Busy
    );
    held.unlock().unwrap();
    let NextEnded::Done(done) = verify_next(&runs, &fingerprint_input(), false).unwrap() else {
        panic!("busy")
    };
    let order: Vec<_> = done.iter().map(|(d, _)| d.clone()).collect();
    assert_eq!(order, vec![a.clone(), b.clone()]);
    assert!(matches!(done[0].1, Verified::Unverifiable { .. }));
    assert!(matches!(done[1].1, Verified::Sealed(_)));
    assert!(seal_async::pending_runs(&runs).is_empty());
}

/// The documented override (`xynthex verify --allow-core-drift --force`)
/// while `serve`'s verifier keeps looking at the runs directory: the
/// forced verify takes the lock before it removes `unverifiable.json`, so
/// `serve`'s verifier (this build, no drift allowed) never takes the run
/// back, and the two never share `.verify`.
#[test]
fn the_forced_override_holds_the_lock_against_serves_verifier() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-override");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    // The running build is another one: `serve`'s verifier finds the run
    // unverifiable, as after a deploy.
    let mut other = fingerprint_input();
    other.rustc.push_str(" (another)");
    let NextEnded::Done(done) = verify_next(&runs, &other, false).unwrap() else {
        panic!("busy")
    };
    assert!(
        matches!(
            done[0].1,
            Verified::Unverifiable {
                reason: "build",
                ..
            }
        ),
        "{done:?}"
    );
    // `serve`'s supervisor: a verifier every few milliseconds.
    let stop = Arc::new(AtomicBool::new(false));
    let passes = Arc::new(AtomicU32::new(0));
    let looper = {
        let (runs, other, stop, passes) = (
            runs.to_path_buf(),
            other.clone(),
            stop.clone(),
            passes.clone(),
        );
        std::thread::spawn(move || {
            let mut outcomes = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                if let Ok(NextEnded::Done(d)) = verify_next(&runs, &other, false) {
                    outcomes.extend(d.into_iter().map(|(_, v)| v));
                }
                passes.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            outcomes
        })
    };
    while passes.load(Ordering::SeqCst) < 3 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let out = verify_run(&dir, &other, true, true, |_| {}).unwrap();
    // `serve`'s verifier keeps going a little after the seal.
    let after = passes.load(Ordering::SeqCst);
    while passes.load(Ordering::SeqCst) < after + 3 {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    stop.store(true, Ordering::SeqCst);
    let outcomes = looper.join().unwrap();
    assert!(matches!(out, Verified::Sealed(_)), "{out:?}");
    // It never took the run while the override held it.
    assert!(outcomes.is_empty(), "{outcomes:?}");
    for gone in [
        UNVERIFIABLE,
        MISMATCH,
        OUTPUTS_MISMATCH,
        VERIFYING,
        PENDING,
        PENDING_XM,
    ] {
        assert!(!dir.join(gone).exists(), "{gone} left");
    }
    assert!(replay_any(&dir, &other, true).is_ok());
}

/// A replay that fails on a full disk leaves no partial `.verify` behind
/// (it would keep the disk full for the live run's close), and the run is
/// still pending: the next attempt seals it.
#[test]
fn a_full_disk_leaves_no_partial_replay_behind() {
    let (cfg, live) = live();
    let dir = support::RunDir::new("seal-async-full");
    close(&dir, &cfg, &live);
    seal_async::fail_writes_after(Some(4096));
    let out = check(&dir);
    seal_async::fail_writes_after(None);
    assert!(
        matches!(
            &out,
            Err(RunFileError::Tape(xynthex_tape::TapeError::Io { .. }))
        ),
        "{out:?}"
    );
    assert!(!dir.join(VERIFYING).exists(), "a partial replay was left");
    assert!(dir.join(PENDING).is_file());
    assert!(matches!(check(&dir).unwrap(), Verified::Sealed(_)));
}

/// A run whose verification fails on IO every time (here a `.verify` the
/// verifier cannot remove, as a root-run override leaves) is made
/// unverifiable (`io`) after the last attempt, and the next run is
/// verified: one run cannot hold the queue.
#[cfg(unix)]
#[test]
fn a_run_failing_on_io_every_time_does_not_hold_the_queue() {
    use std::os::unix::fs::PermissionsExt;
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-io");
    fs::create_dir(&*runs).unwrap();
    let a = runs.join("20270101T000000Z");
    let b = runs.join("20270101T000100Z");
    close(&a, &cfg, &live);
    close(&b, &cfg, &live);
    let stuck = a.join(VERIFYING).join("stuck");
    fs::create_dir_all(&stuck).unwrap();
    fs::write(stuck.join(run::OUTPUTS), b"partial").unwrap();
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
    // Root removes it anyway: nothing to check then.
    if fs::remove_file(stuck.join(run::OUTPUTS)).is_ok() {
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        return;
    }
    let retry = Retry {
        attempts: 3,
        first: std::time::Duration::from_millis(1),
        max: std::time::Duration::from_millis(1),
    };
    let done = verify_next_with(&runs, &fingerprint_input(), false, retry);
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
    let NextEnded::Done(done) = done.unwrap() else {
        panic!("busy")
    };
    assert_eq!(done.len(), 2, "{done:?}");
    assert_eq!(done[0].0, a);
    assert!(
        matches!(done[0].1, Verified::Unverifiable { reason: "io", .. }),
        "{done:?}"
    );
    assert_eq!(done[1].0, b);
    assert!(matches!(done[1].1, Verified::Sealed(_)));
    let u: serde_json::Value = serde_json::from_slice(&bytes(&a, UNVERIFIABLE)).unwrap();
    assert_eq!(u["reason"], "io");
}

/// A closed run (with `pending.json`) whose `pending.xm` is gone cannot be
/// verified by any attempt: unverifiable (`inputs`) at once, not retried.
#[test]
fn a_closed_run_without_its_manifest_is_unverifiable() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-nopending");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    fs::remove_file(dir.join(PENDING_XM)).unwrap();
    let out = check(&dir).unwrap();
    assert!(
        matches!(
            out,
            Verified::Unverifiable {
                reason: "inputs",
                ..
            }
        ),
        "{out:?}"
    );
    // A directory that was never closed is still no run to verify.
    let empty = runs.join("20270101T000100Z");
    fs::create_dir(&empty).unwrap();
    assert!(matches!(check(&empty), Err(RunFileError::Unsealed)));
}

/// Only the entrypoint's run names are runs: a copy, `lost+found` or a
/// staging directory is neither verified nor counted.
#[test]
fn only_the_entrypoints_run_names_are_runs() {
    let runs = support::RunDir::new("seal-async-names");
    fs::create_dir(&*runs).unwrap();
    for name in [
        "20270101T000000Z",
        "20270101T000000Z-1",
        "20270101T000000Z-copy",
        "20270101T000000Z.diag-staging",
        "lost+found",
        "2027-01-01",
        "20270101T0000000Z",
    ] {
        let d = runs.join(name);
        fs::create_dir(&d).unwrap();
        fs::write(d.join(PENDING), br#"{"runId":"r"}"#).unwrap();
    }
    let names: Vec<_> = seal_async::pending_runs(&runs)
        .iter()
        .map(|d| d.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["20270101T000000Z", "20270101T000000Z-1"]);
}

#[test]
fn the_crash_window_after_the_commit_only_removes_the_marker() {
    let (cfg, live) = live();
    let dir = support::RunDir::new("seal-async-5");
    close(&dir, &cfg, &live);
    let pending_xm = bytes(&dir, PENDING_XM);
    let pending = bytes(&dir, PENDING);
    check(&dir).unwrap();
    let sealed: Vec<_> = SEALED_FILES.iter().map(|n| bytes(&dir, n)).collect();
    // Stopped after the manifest's rename, before the marker went.
    fs::write(dir.join(PENDING_XM), pending_xm).unwrap();
    fs::write(dir.join(PENDING), pending).unwrap();
    assert_eq!(check(&dir).unwrap(), Verified::AlreadySealed);
    assert!(!dir.join(PENDING).exists() && !dir.join(PENDING_XM).exists());
    let after: Vec<_> = SEALED_FILES.iter().map(|n| bytes(&dir, n)).collect();
    assert_eq!(sealed, after);
}

#[test]
fn nothing_reads_a_closed_run_as_sealed() {
    let (cfg, live) = live();
    let runs = support::RunDir::new("seal-async-8");
    fs::create_dir(&*runs).unwrap();
    let dir = runs.join("20270101T000000Z");
    close(&dir, &cfg, &live);
    // Refused for want of `manifest.xm`, with every other file there.
    assert!(dir.join(run::INPUTS).is_file() && dir.join(PENDING_XM).is_file());
    for drift in [false, true] {
        match replay_any(&dir, &fingerprint_input(), drift) {
            Err(RunFileError::Io(e)) => assert!(e.contains("No such file"), "{e}"),
            other => panic!("not refused for its manifest: {other:?}"),
        }
    }
    let past = PastRuns {
        runs_dir: runs.to_path_buf(),
        previous: Some(dir.clone()),
    };
    let prev = past.previous().unwrap();
    assert_eq!(prev.verification, Verification::Verifying);
    assert_eq!(past.pending(), 1);
    assert_eq!(seal_async::pending_runs(&runs), vec![dir.clone()]);
    // Verified, the status reads it so, with its hash.
    check(&dir).unwrap();
    let prev = past.previous().unwrap();
    assert_eq!(prev.verification, Verification::Verified);
    assert_eq!(prev.run_id, live_run_id(&dir));
    assert!(prev.output_hash.is_some());
    assert_eq!(past.pending(), 0);
}

fn live_run_id(dir: &Path) -> String {
    let (m, _) = Manifest::from_file(&bytes(dir, run::MANIFEST)).unwrap();
    m.run.run_id.to_string()
}

/// A light venue (as the `serve` tests use): a debug build replays it fast.
fn light(base: RFullConfig) -> RFullConfig {
    let mut s = base;
    s.options_mms = 1;
    s.extra_feeds = 0;
    s.latency_agents = 0;
    s.noise_traders = 1;
    s.arbitrageur = false;
    s.strikes.count = 2;
    s
}
