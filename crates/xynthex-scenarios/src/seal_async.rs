//! The asynchronous seal of a paced run (`docs/design/seal-async.md`):
//! [`close`] writes the live run's inputs and its live results in seconds,
//! [`commit`] publishes the close, and [`verify`] later replays the inputs,
//! in another process, into the sealed run directory. A run that does not
//! verify keeps its files with `mismatch.json` (the replay's output hash is
//! not the live run's) or `unverifiable.json` (it cannot be replayed here:
//! another build, inputs that do not decode); both are terminal.
//!
//! A closed run directory holds `inputs.xt`, `pending.xm` (the manifest with
//! the live run's results: the hashes to match), `diag/` and, last,
//! `pending.json` (its view, for the status and the entrypoint, and the
//! close's commit point). Nothing reads it as a sealed run: it has no
//! `manifest.xm`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::json;
use xynthex_tape::compat::{self, Conformance};
use xynthex_tape::manifest::{FingerprintInput, Manifest, Results};
use xynthex_tape::run;
use xynthex_tape::writer::{Sink, TapeWriter};
use xynthex_tape::{InputHeader, TapeError};
use xynthex_ws::status::PastRuns;

use crate::rfull::{RFullConfig, RFullRun};
use crate::run_files::{
    RunFileError, input_bytes, read_unverified_inputs, rfull_config_of, rfull_run_manifest,
};
use xynthex_types::{Decimal, Seq};

/// The closed run's manifest with the live results (authoritative).
pub const PENDING_XM: &str = "pending.xm";
/// Its JSON view, written last: the close's commit point.
pub const PENDING: &str = xynthex_ws::status::PENDING;
/// The file a run whose replay differs keeps.
pub const MISMATCH: &str = xynthex_ws::status::MISMATCH;
/// The file a run that cannot be verified here keeps.
pub const UNVERIFIABLE: &str = xynthex_ws::status::UNVERIFIABLE;
/// A mismatched run's replayed outputs, kept for diagnosis.
pub const OUTPUTS_MISMATCH: &str = "outputs.mismatch";
/// Where the verifier writes the replay before it moves it in.
pub const VERIFYING: &str = ".verify";
/// The verifier's diag line file, under `diag/`.
pub const VERIFY_LOG: &str = "verify.log";
/// The runs directory's lock: one verifier at a time.
pub const LOCK: &str = ".verify.lock";

fn io(op: &'static str) -> impl Fn(std::io::Error) -> RunFileError {
    move |e| RunFileError::Io(format!("{op}: {e}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Writes `bytes` to `dir/name.tmp`, syncs it, renames it over `dir/name`
/// and syncs `dir`.
fn replace(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), RunFileError> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut f = File::create(&tmp).map_err(io("create a temporary file"))?;
    f.write_all(bytes).map_err(io("write a temporary file"))?;
    f.sync_all().map_err(io("sync a temporary file"))?;
    drop(f);
    fs::rename(&tmp, dir.join(name)).map_err(io("rename a file"))?;
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> Result<(), RunFileError> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(io("sync a directory"))
}

/// Syncs a file written without per-chunk syncs, once, before its rename.
fn sync_file(path: &Path) -> Result<(), RunFileError> {
    File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(io("sync a tape file"))
}

thread_local! {
    /// A test's injected full disk: the bytes this thread's tape files may
    /// still take ([`fail_writes_after`]).
    static WRITE_BUDGET: Cell<Option<u64>> = const { Cell::new(None) };
}

/// For tests: this thread's tape file writes fail as on a full disk once
/// `bytes` more are written (`None`: never).
#[doc(hidden)]
pub fn fail_writes_after(bytes: Option<u64>) {
    WRITE_BUDGET.set(bytes);
}

/// A tape stream to a file, or to nothing (an index or inputs no one
/// keeps; the writer still hashes what it is given).
#[derive(Debug)]
enum CloseSink {
    File(File),
    Discard,
}

impl Write for CloseSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::File(f) => {
                if let Some(left) = WRITE_BUDGET.get() {
                    let n = buf.len() as u64;
                    if n > left {
                        WRITE_BUDGET.set(Some(0));
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::StorageFull,
                            "no space left on device (injected)",
                        ));
                    }
                    WRITE_BUDGET.set(Some(left - n));
                }
                f.write(buf)
            }
            Self::Discard => Ok(buf.len()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::File(f) => f.flush(),
            Self::Discard => Ok(()),
        }
    }
}

impl Sink for CloseSink {
    fn sync(&mut self) -> std::io::Result<()> {
        match self {
            Self::File(f) => f.sync_data(),
            Self::Discard => Ok(()),
        }
    }
}

fn create_new(path: &Path) -> Result<File, RunFileError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io("create a tape file"))
}

/// Writes `recorded` as `dir/inputs.xt`, byte for byte the inputs a replay
/// writes, without running the core. Returns the tape's summary (the
/// inputs' hash and count; its output hash is of no outputs).
///
/// # Errors
///
/// IO and tape errors.
pub fn write_inputs(
    dir: &Path,
    recorded: &[(
        u64,
        xynthex_driver::scheduler::OrderKey,
        xynthex_core::venue::VenueInput,
    )],
) -> Result<xynthex_tape::writer::SealSummary, RunFileError> {
    let path = dir.join(run::INPUTS);
    let inputs = create_new(&path)?;
    // One sync at the end, not one per chunk.
    let mut w = TapeWriter::new(CloseSink::File(inputs), None, CloseSink::Discard, false);
    for (seq, key, input) in recorded {
        let body = input_bytes(input).map_err(RunFileError::Body)?;
        let header = InputHeader {
            seq: Seq(*seq),
            t: key.t,
            class: key.class,
            sub: key.sub,
        };
        w.begin_input(header, u16::from(body[0]) + 1, &body)?;
        w.end_input()?;
    }
    let summary = w.seal()?;
    drop(w);
    sync_file(&path)?;
    Ok(summary)
}

/// What [`close`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed {
    /// The manifest with the live run's results (`outputs_persisted` is
    /// false until the run is verified).
    pub manifest: Manifest,
}

/// Closes the live paced run `live` of `cfg` into the new directory `dir`:
/// `inputs.xt`, then `pending.xm`, each synced, and the parent directory
/// synced after the directory's creation. The close is published by
/// [`commit`], once `diag/` is in.
///
/// # Errors
///
/// As [`rfull_run_manifest`], and IO and tape errors; `dir` is never a
/// closed run before [`commit`].
pub fn close(
    dir: &Path,
    cfg: &RFullConfig,
    live: &RFullRun,
    input: FingerprintInput,
    k: Decimal,
) -> Result<Closed, RunFileError> {
    let recorded = live.recorded.as_ref().ok_or(RunFileError::NotSealedLive)?;
    let (mut manifest, end) = rfull_run_manifest(cfg, live, input, Some(k))?;
    fs::create_dir(dir).map_err(io("create the run directory"))?;
    sync_dir(dir.parent().unwrap_or_else(|| Path::new(".")))?;
    let summary = write_inputs(dir, recorded)?;
    let t = &live.tape;
    if summary.input_hash != t.input_hash || summary.input_count != t.input_count {
        return Err(RunFileError::Tape(TapeError::Misuse {
            reason: "the inputs written are not the live run's",
        }));
    }
    manifest.results = Some(Results {
        last_seq: t.last_seq,
        input_count: t.input_count,
        final_t: t.final_t,
        input_hash: t.input_hash,
        output_hash: t.output_hash,
        input_bytes: t.input_bytes,
        output_bytes: t.output_bytes,
        outputs_persisted: false,
        end,
        lockstep: None,
    });
    let (bytes, _) = manifest.to_file()?;
    replace(dir, PENDING_XM, &bytes)?;
    Ok(Closed { manifest })
}

/// Publishes a close: writes `pending.json` (the commit point) and makes
/// the closed files read-only.
///
/// # Errors
///
/// IO errors; the run is then not closed.
pub fn commit(dir: &Path, manifest: &Manifest) -> Result<(), RunFileError> {
    let r = manifest.results.as_ref().ok_or(RunFileError::Unsealed)?;
    let view = json!({
        "runId": manifest.run.run_id,
        "outputHash": hex(&r.output_hash),
        "inputHash": hex(&r.input_hash),
        "inputCount": r.input_count,
        "authoritative": PENDING_XM,
    });
    replace(dir, PENDING, view.to_string().as_bytes())?;
    for name in [run::INPUTS, PENDING_XM, PENDING] {
        read_only(&dir.join(name));
    }
    Ok(())
}

fn read_only(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut p = meta.permissions();
        p.set_readonly(true);
        let _ = fs::set_permissions(path, p);
    }
}

/// How a verification ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verified {
    /// The replay's hashes are the live run's: the run is sealed.
    Sealed(Box<Manifest>),
    /// The run was already sealed (a verifier stopped after the commit);
    /// only the pending files were left, and are now removed.
    AlreadySealed,
    /// The replay's output or input hash differs: `mismatch.json` is
    /// written and the replay's outputs kept as `outputs.mismatch`.
    Mismatch {
        /// The live run's output hash.
        live: [u8; 32],
        /// The replay's.
        replay: [u8; 32],
    },
    /// The run cannot be verified here: `unverifiable.json` says why.
    Unverifiable {
        /// `build` (another core), `inputs` (they do not decode),
        /// `config` (the manifest's configuration) or `replay`.
        reason: &'static str,
        /// The error.
        error: String,
    },
    /// A run that ended in a mismatch or unverifiable: left alone
    /// without `force`.
    Skipped(&'static str),
}

/// A failure that ends a verification for good (the run is unverifiable),
/// as opposed to an IO error of the verifier's own writes, which a later
/// attempt may not meet.
struct Terminal {
    reason: &'static str,
    error: String,
}

fn terminal<E: std::fmt::Debug>(reason: &'static str) -> impl Fn(E) -> Terminal {
    move |e| Terminal {
        reason,
        error: format!("{e:?}"),
    }
}

/// Verifies the closed run in `dir`: replays its inputs (hashed, not
/// written again) with its outputs and index into `dir/.verify` (removed
/// first if a stopped verifier left it). When both hashes are the live
/// run's, it moves `outputs.xt` and `index.xt` in and syncs the directory,
/// then publishes the sealed manifest (`manifest.xm` the commit point),
/// then removes `.verify` and the pending files.
///
/// A run that ended in a mismatch or unverifiable is skipped unless
/// `force` (which removes those files first). The running build must be
/// the run's (the fingerprint), unless `allow_core_drift`; otherwise the
/// run is unverifiable, as one whose inputs or configuration do not
/// decode.
///
/// The caller holds the runs directory's lock ([`verify_run`] takes it,
/// [`verify_next`] holds it): two verifications of one run must never
/// share `.verify`. On any error `.verify` is removed before returning, so
/// a failed replay (a full disk) leaves no partial files behind.
///
/// # Errors
///
/// [`RunFileError::Unsealed`] for a directory that is not closed, and IO
/// errors of the verifier's own writes (a later attempt may succeed).
pub fn verify(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
    force: bool,
) -> Result<Verified, RunFileError> {
    let out = verify_unguarded(dir, running, allow_core_drift, force);
    if out.is_err() {
        // Best effort: the error itself is what the caller hears of.
        let _ = remove_work(dir);
    }
    out
}

fn verify_unguarded(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
    force: bool,
) -> Result<Verified, RunFileError> {
    if dir.join(run::MANIFEST).exists()
        && fs::read(dir.join(run::MANIFEST))
            .ok()
            .and_then(|b| Manifest::from_file(&b).ok())
            .is_some_and(|(m, _)| m.results.is_some())
    {
        // The crash window: sealed, the marker or the work left.
        remove_work(dir)?;
        remove_pending(dir)?;
        return Ok(Verified::AlreadySealed);
    }
    for (file, what) in [(MISMATCH, "mismatch"), (UNVERIFIABLE, "unverifiable")] {
        if dir.join(file).exists() {
            if !force {
                return Ok(Verified::Skipped(what));
            }
            for f in [file, OUTPUTS_MISMATCH] {
                match fs::remove_file(dir.join(f)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(RunFileError::Io(format!("remove {f}: {e}"))),
                }
            }
        }
    }
    let bytes = match fs::read(dir.join(PENDING_XM)) {
        Ok(b) => b,
        // Closed (its commit point is there) but its manifest is gone or
        // unreadable: no attempt can verify it.
        Err(e) if dir.join(PENDING).is_file() => {
            return mark_unverifiable(dir, "inputs", format!("{PENDING_XM}: {e}"), running);
        }
        Err(_) => return Err(RunFileError::Unsealed),
    };
    match replay(dir, &bytes, running, allow_core_drift)? {
        Ok(v) => Ok(v),
        Err(t) => mark_unverifiable(dir, t.reason, t.error, running),
    }
}

/// The run's id, as its `pending.json` gives it (empty without one).
fn pending_run_id(dir: &Path) -> String {
    fs::read(dir.join(PENDING))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["runId"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Ends the run's verification for good: `unverifiable.json` with the
/// reason, the error and the running build, and a diag line.
fn mark_unverifiable(
    dir: &Path,
    reason: &'static str,
    error: String,
    running: &FingerprintInput,
) -> Result<Verified, RunFileError> {
    let run_id = pending_run_id(dir);
    let view = json!({
        "runId": run_id,
        "reason": reason,
        "error": error,
        "runningFingerprint": running.fingerprint().map(|f| hex(&f)).ok(),
    });
    // Best effort: a `.verify` that cannot be removed (the `io` case) must
    // not keep the run from ending.
    let _ = remove_work(dir);
    replace(dir, UNVERIFIABLE, view.to_string().as_bytes())?;
    diag_line(
        dir,
        &format!("verify: unverifiable run {run_id} ({reason}): {error}"),
    );
    Ok(Verified::Unverifiable { reason, error })
}

/// Removes the terminal files a forced verification replaced (none are
/// left under the lock; a stale one must not outlive the seal).
fn remove_terminal(dir: &Path) -> Result<(), RunFileError> {
    for f in [MISMATCH, UNVERIFIABLE, OUTPUTS_MISMATCH] {
        match fs::remove_file(dir.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RunFileError::Io(format!("remove {f}: {e}"))),
        }
    }
    Ok(())
}

/// The replay and its outcome: `Ok(Err(_))` a terminal failure, `Err(_)`
/// one of the verifier's own IO.
fn replay(
    dir: &Path,
    pending: &[u8],
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<Result<Verified, Terminal>, RunFileError> {
    let closed = match Manifest::from_file(pending) {
        Ok((m, _)) => m,
        Err(e) => return Ok(Err(terminal("inputs")(e))),
    };
    let conformance = match compat::check(&closed, running, allow_core_drift) {
        Ok(c) => c,
        Err(e) => return Ok(Err(terminal("build")(e))),
    };
    let Some(live) = closed.results.clone() else {
        return Ok(Err(Terminal {
            reason: "inputs",
            error: "pending.xm has no results".into(),
        }));
    };
    let mut manifest = closed;
    manifest.results = None;
    let cfg = match rfull_config_of(&manifest) {
        Ok(c) => c,
        Err(e) => return Ok(Err(terminal("config")(e))),
    };
    let recorded = match read_unverified_inputs(dir) {
        Ok(r) => r,
        Err(e) => return Ok(Err(terminal("inputs")(e))),
    };
    let work = dir.join(VERIFYING);
    remove_work(dir)?;
    fs::create_dir(&work).map_err(io("create .verify"))?;
    let outputs = create_new(&work.join(run::OUTPUTS))?;
    let index = create_new(&work.join(run::INDEX))?;
    // The inputs are hashed, not written: they are the closed run's own.
    let mut w = TapeWriter::new(
        CloseSink::Discard,
        Some(CloseSink::File(outputs)),
        CloseSink::File(index),
        false,
    );
    // The writer's IO errors are the verifier's own (a full disk): a
    // later attempt may pass. Any other tape error ends it for good.
    match crate::rfull::replay_into(&cfg, &recorded, &mut w) {
        Ok(_) => {}
        Err(e @ TapeError::Io { .. }) => return Err(RunFileError::Tape(e)),
        Err(e) => return Ok(Err(terminal("replay")(e))),
    }
    let summary = match w.seal() {
        Ok(s) => s,
        Err(e @ TapeError::Io { .. }) => return Err(RunFileError::Tape(e)),
        Err(e) => return Ok(Err(terminal("replay")(e))),
    };
    drop(w);
    let run_id = manifest.run.run_id.clone();
    if summary.output_hash != live.output_hash || summary.input_hash != live.input_hash {
        // Kept for diagnosis: the replay's outputs, beside the inputs.
        fs::rename(work.join(run::OUTPUTS), dir.join(OUTPUTS_MISMATCH))
            .map_err(io("keep the replay's outputs"))?;
        let view = json!({
            "runId": run_id,
            "reason": if summary.input_hash == live.input_hash { "outputs" } else { "inputs" },
            "liveOutputHash": hex(&live.output_hash),
            "replayOutputHash": hex(&summary.output_hash),
            "liveInputHash": hex(&live.input_hash),
            "replayInputHash": hex(&summary.input_hash),
            "replayOutputs": OUTPUTS_MISMATCH,
        });
        remove_work(dir)?;
        replace(dir, MISMATCH, view.to_string().as_bytes())?;
        diag_line(
            dir,
            &format!(
                "verify: mismatch run {run_id} live {} replay {}",
                hex(&live.output_hash),
                hex(&summary.output_hash)
            ),
        );
        return Ok(Ok(Verified::Mismatch {
            live: live.output_hash,
            replay: summary.output_hash,
        }));
    }
    for name in [run::OUTPUTS, run::INDEX] {
        sync_file(&work.join(name))?;
    }
    for name in [run::OUTPUTS, run::INDEX] {
        fs::rename(work.join(name), dir.join(name)).map_err(io("move a verified file in"))?;
    }
    // The tapes' renames are durable before the manifest names them.
    sync_dir(dir)?;
    sync_dir(&work)?;
    manifest.results = Some(Results {
        last_seq: summary.last_seq,
        input_count: summary.input_count,
        final_t: summary.final_t,
        input_hash: summary.input_hash,
        output_hash: summary.output_hash,
        input_bytes: summary.input_bytes,
        output_bytes: summary.output_bytes,
        outputs_persisted: true,
        end: live.end,
        lockstep: None,
    });
    let (bytes, _) = manifest.to_file()?;
    remove_terminal(dir)?;
    // The JSON view first, then `manifest.xm`: the commit point; each
    // rename is followed by a sync of the directory.
    replace(dir, run::MANIFEST_JSON, manifest.to_json().as_bytes())?;
    replace(dir, run::MANIFEST, &bytes)?;
    // `.verify` before the pending files: a verifier stopped in between
    // finds a sealed run, and the next one cleans up.
    remove_work(dir)?;
    remove_pending(dir)?;
    let drift = match conformance {
        Conformance::Conforming => String::new(),
        Conformance::NonConforming { drift } => {
            format!(" (core drift allowed: {drift})")
        }
    };
    diag_line(
        dir,
        &format!(
            "verify: sealed run {run_id} output hash {}{drift}",
            hex(&summary.output_hash)
        ),
    );
    Ok(Ok(Verified::Sealed(Box::new(manifest))))
}

fn remove_work(dir: &Path) -> Result<(), RunFileError> {
    match fs::remove_dir_all(dir.join(VERIFYING)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(RunFileError::Io(format!("remove .verify: {e}"))),
    }
}

fn remove_pending(dir: &Path) -> Result<(), RunFileError> {
    // `pending.json` last: while it is there the run reads as verifying.
    for name in [PENDING_XM, PENDING] {
        match fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(RunFileError::Io(format!("remove {name}: {e}"))),
        }
    }
    sync_dir(dir)
}

/// Appends `line` to `dir/diag/verify.log` (best effort) and stderr.
fn diag_line(dir: &Path, line: &str) {
    eprintln!("{line}");
    let diag: PathBuf = dir.join(xynthex_tape::diag::DIAG);
    let _ = fs::create_dir_all(&diag);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(diag.join(VERIFY_LOG))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// The closed runs in `runs` a verifier takes, oldest first
/// ([`PastRuns::pending_dirs`]).
#[must_use]
pub fn pending_runs(runs: &Path) -> Vec<PathBuf> {
    PastRuns {
        runs_dir: runs.to_path_buf(),
        previous: None,
    }
    .pending_dirs()
}

/// The runs directory a run directory is in.
fn runs_of(dir: &Path) -> &Path {
    match dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

fn lock_file(runs: &Path) -> Result<File, RunFileError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runs.join(LOCK))
        .map_err(io("open the verifier's lock"))
}

/// Verifies one run under its runs directory's lock (`xynthex verify`):
/// while another verifier holds it (`serve`'s), it waits, after calling
/// `on_wait` once; `serve` starts no verifier while this one holds it.
/// The lock is taken before `force` removes anything.
///
/// # Errors
///
/// As [`verify`], and IO errors of the lock file.
pub fn verify_run(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
    force: bool,
    on_wait: impl FnOnce(&Path),
) -> Result<Verified, RunFileError> {
    let runs = runs_of(dir);
    let lock = lock_file(runs)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            on_wait(runs);
            lock.lock()
                .map_err(|e| RunFileError::Io(format!("lock the runs directory: {e}")))?;
        }
        Err(fs::TryLockError::Error(e)) => {
            return Err(RunFileError::Io(format!("lock the runs directory: {e}")));
        }
    }
    let out = verify(dir, running, allow_core_drift, force);
    drop(lock);
    out
}

/// How [`verify_next`] retries a run whose verification fails on an IO
/// error of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    /// Failed attempts on one run before it is made unverifiable (`io`).
    pub attempts: u32,
    /// The first wait; it doubles after each failure.
    pub first: Duration,
    /// The longest wait.
    pub max: Duration,
}

impl Default for Retry {
    /// 5 attempts, waiting 2, 4, 8 and 16 s in between (30 s in all).
    fn default() -> Self {
        Self {
            attempts: 5,
            first: Duration::from_secs(2),
            max: Duration::from_secs(60),
        }
    }
}

/// How [`verify_next`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NextEnded {
    /// Another verifier holds the lock.
    Busy,
    /// No closed run is left; the outcomes, oldest first.
    Done(Vec<(PathBuf, Verified)>),
}

/// The verifier of a runs directory: takes its lock (or ends at once,
/// [`NextEnded::Busy`]), then verifies the oldest closed run until none
/// is left. An IO error of its own is retried ([`Retry::default`]); after
/// the last attempt the run is made unverifiable (`io`) and the verifier
/// goes on with the next, so one run cannot hold the queue. Terminal
/// outcomes are written and never retried.
///
/// # Errors
///
/// IO errors of the lock file.
pub fn verify_next(
    runs: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<NextEnded, RunFileError> {
    verify_next_with(runs, running, allow_core_drift, Retry::default())
}

/// [`verify_next`] with its retries given (tests).
///
/// # Errors
///
/// IO errors of the lock file.
#[doc(hidden)]
pub fn verify_next_with(
    runs: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
    retry: Retry,
) -> Result<NextEnded, RunFileError> {
    let lock = lock_file(runs)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(NextEnded::Busy),
        Err(fs::TryLockError::Error(e)) => {
            return Err(RunFileError::Io(format!("lock the runs directory: {e}")));
        }
    }
    let mut done = Vec::new();
    let mut backoff = retry.first;
    let mut failures: HashMap<PathBuf, u32> = HashMap::new();
    // Runs that failed every attempt and could not even be marked: left
    // to the next verifier, after the others.
    let mut given_up: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = pending_runs(runs)
        .into_iter()
        .find(|d| !given_up.contains(d))
    {
        match verify(&dir, running, allow_core_drift, false) {
            Ok(v) => {
                backoff = retry.first;
                done.push((dir, v));
            }
            Err(e) => {
                let n = failures.entry(dir.clone()).or_default();
                *n += 1;
                if *n >= retry.attempts {
                    eprintln!(
                        "verify: {} failed {n} times ({e:?}); made unverifiable (io)",
                        dir.display()
                    );
                    backoff = retry.first;
                    match mark_unverifiable(&dir, "io", format!("{e:?}"), running) {
                        Ok(v) => done.push((dir, v)),
                        Err(e) => {
                            eprintln!(
                                "verify: {} could not be marked ({e:?}); skipped",
                                dir.display()
                            );
                            given_up.insert(dir);
                        }
                    }
                    continue;
                }
                eprintln!(
                    "verify: {} failed ({e:?}); retrying in {} ms",
                    dir.display(),
                    backoff.as_millis()
                );
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(retry.max);
            }
        }
    }
    drop(lock);
    Ok(NextEnded::Done(done))
}

/// `serve`'s keeper of one verifier: started when closed runs wait and no
/// verifier holds the runs directory's lock, started again when it ended
/// (died) with runs still waiting.
#[derive(Debug)]
pub struct Supervisor {
    cmd: Vec<String>,
    past: PastRuns,
    child: Option<Child>,
    last: Option<Instant>,
}

/// How often the supervisor looks.
const SUPERVISE_EVERY: Duration = Duration::from_secs(2);

impl Supervisor {
    /// A supervisor of `cmd` (the program and its arguments; the runs
    /// directory is appended).
    #[must_use]
    pub fn new(cmd: Vec<String>, past: PastRuns) -> Self {
        Self {
            cmd,
            past,
            child: None,
            last: None,
        }
    }

    /// Looks, at most every 2 s: reaps an ended verifier, and starts one
    /// if runs wait and none holds the lock.
    pub fn tick(&mut self) {
        if self.last.is_some_and(|t| t.elapsed() < SUPERVISE_EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return,
                Ok(Some(status)) => {
                    if !status.success() {
                        eprintln!(
                            "serve: the verifier ended ({status}); started again if runs wait"
                        );
                    }
                    self.child = None;
                }
                Err(_) => return,
            }
        }
        if self.past.pending() == 0 || self.locked() {
            return;
        }
        let Some((program, args)) = self.cmd.split_first() else {
            return;
        };
        match Command::new(program)
            .args(args)
            .arg(&self.past.runs_dir)
            .stdin(std::process::Stdio::null())
            .spawn()
        {
            Ok(child) => {
                // The kernel kills it before `serve` under memory pressure
                // (best effort; Linux only).
                let _ = fs::write(format!("/proc/{}/oom_score_adj", child.id()), "500");
                self.child = Some(child);
            }
            Err(e) => eprintln!("serve: the verifier could not start: {e}"),
        }
    }

    /// Whether another verifier holds the lock now.
    fn locked(&self) -> bool {
        let Ok(f) = lock_file(&self.past.runs_dir) else {
            return false;
        };
        let held = matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock));
        drop(f);
        held
    }
}
