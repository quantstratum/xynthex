//! The run registry (`docs/design/registry.md`, DES-REG; XM5-09): the
//! store, `add`, `verify` and `reproduce`.
//!
//! A registry is a directory (`registry/` in the repository) of entries,
//! each a sealed run directory without `diag/`, its results file and an
//! entry record, named by its entry id (2.2). Entries over the size limits
//! of section 5 go whole to a content store outside the repository.
//!
//! XM5-09b adds `add-training` and training records (4.2, 7), `retire`
//! (4.5), the scenario hash and training line checks of the gate list (8),
//! and the results file of `xynthex-metrics` computed from the run
//! directory (3.3; DES-METRICS 9.1) in place of the provisional one.
//!
//! XM6-25 (first part) adds the entry forms of 12.3: entry record format 2
//! with its `form`, `add --form full|episode|tapeless`, `summary.xr`, and
//! `verify` and `reproduce` by form. A format 1 record (X-M5) reads as form
//! `full` and keeps its bytes. The benchmark group, the benchmark record
//! and the gate rules of 12.4 to 12.7 are not here yet, so `add --form
//! tapeless` is refused for want of a benchmark group.
//!
//! The pre-check of `add` runs the registry wide and store wide checks of
//! `verify` (the structure and the indexes), not the checks of every
//! entry: adding N episodes one by one would otherwise cost N² entry
//! checks. The new entry itself is checked whole before its rename.

pub mod bench;
pub mod record;
pub mod training;
pub mod training2;
mod training_ops;
pub mod training_ops2;

pub use training_ops::{RetireError, TrainingError};

use record::{
    ENTRY_FORMAT_2, EntryRecord, FORMAT_BYTES, FileRef, Form, REGISTRY_FORMAT, blake3, entry_id,
    hex,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use xynthex_scenarios::live_actors::CHANGES_FILE;
use xynthex_scenarios::run_files::{
    RunFileError, fingerprint_input, replay_any, resim, run_steps, running_build,
};
use xynthex_tape::TapeError;
use xynthex_tape::compat::Conformance;
use xynthex_tape::diag::DRIVER;
use xynthex_tape::manifest::{
    Build, EndReason, EvalRole, FingerprintInput, LockstepEnd, Manifest, Tier,
};
use xynthex_tape::run::{INDEX, INPUTS, MANIFEST, MANIFEST_JSON, OUTPUTS};
use xynthex_types::xenc::SortedVec;

/// `entry.xm`.
pub const ENTRY: &str = "entry.xm";
/// `results.xr`.
pub const RESULTS: &str = "results.xr";
/// `summary.xr`, the summary of a benchmark entry (12.3).
pub const SUMMARY: &str = "summary.xr";
/// `executions.txt`.
pub const EXECUTIONS: &str = "executions.txt";
/// The `diag/` directory of a run.
pub const DIAG: &str = "diag";

const FORMAT_FILE: &str = "FORMAT";
const INDEX_FILE: &str = "index.txt";
const GATE_FILE: &str = "gate.txt";
const RETIRED_FILE: &str = "retired.txt";
const ENTRIES: &str = "entries";
const STAGING: &str = ".staging";
/// The lock file of a registry (XM6-28): every operation that writes the
/// registry (`add`, `add-training`, `add-benchmark`, `retire`, `repair`)
/// holds an exclusive lock on it, so concurrent writers on one registry
/// run one at a time; `.staging/` and the index's temporary file are then
/// never shared.
const LOCK_FILE: &str = ".lock";
const TRAINING_DIR: &str = "training";
const BLOBS: &str = "blake3";
const TMP: &str = ".tmp";

/// The files of an entry the record lists (3, 3.2, 12.3).
const LAYOUT: [&str; 6] = [INDEX, INPUTS, MANIFEST, OUTPUTS, RESULTS, SUMMARY];

/// The files the record of an entry of `form` lists; `OUTPUTS` only when
/// the run persisted its outputs (12.3).
fn form_files(form: Form, outputs: bool) -> Vec<&'static str> {
    match form {
        Form::Full if outputs => vec![INDEX, INPUTS, MANIFEST, OUTPUTS, RESULTS],
        Form::Full => vec![INDEX, INPUTS, MANIFEST, RESULTS],
        Form::Episode => vec![INDEX, INPUTS, MANIFEST, SUMMARY],
        Form::Tapeless => vec![MANIFEST, SUMMARY],
    }
}

/// The slot accounts of an entry's summary (12.3): the controlled agents'
/// accounts, ascending and unique.
fn summary_accounts(m: &Manifest) -> Result<Vec<xynthex_types::AccountId>, String> {
    if let Some(g) = &m.benchmark {
        let mut out: Vec<_> = g
            .agents
            .iter()
            .map(|(_, a)| xynthex_types::AccountId(*a))
            .collect();
        out.sort();
        out.dedup();
        return Ok(out);
    }
    let mut out: Vec<_> = xynthex_scenarios::run_files::controlled_accounts(m)
        .ok_or_else(|| "no controlled agent account".to_owned())?
        .into_iter()
        .map(|(_, a)| a)
        .collect();
    out.sort();
    out.dedup();
    Ok(out)
}
/// The files of an entry outside the record.
const SIDECARS: [&str; 3] = [ENTRY, EXECUTIONS, MANIFEST_JSON];

const MIB: u64 = 1024 * 1024;

/// The size limits of registry format 1 (section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// One repository file.
    pub file: u64,
    /// One entry, all its files.
    pub entry: u64,
    /// `registry/` in the repository, all files.
    pub total: u64,
}

impl Limits {
    /// The declared limits of format 1.
    pub const FORMAT_1: Self = Self {
        file: 16 * MIB,
        entry: 32 * MIB,
        total: 512 * MIB,
    };
}

/// The build that runs the command: its fingerprint input (CORE 10.2) and
/// its build group.
#[derive(Debug, Clone)]
pub struct RunningBuild {
    /// The fingerprint input.
    pub fingerprint: FingerprintInput,
    /// The build group.
    pub build: Build,
}

impl RunningBuild {
    /// This binary.
    #[must_use]
    pub fn current() -> Self {
        let fingerprint = fingerprint_input();
        let build = running_build(&fingerprint);
        Self { fingerprint, build }
    }
}

/// Why `add` refused a run directory (4.1). Nothing is written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddError {
    /// Step 1: the format, the manifest hash or a frame CRC.
    #[error("format: {0}")]
    Format(String),
    /// Step 2: no results block.
    #[error("unsealed: the manifest has no results block")]
    Unsealed,
    /// Step 2: a stream is not its recorded length.
    #[error("torn stream: {file} is {actual} bytes, the manifest records {recorded}")]
    TornStream {
        /// The file.
        file: &'static str,
        /// Its length on disk.
        actual: u64,
        /// The recorded length.
        recorded: u64,
    },
    /// Step 2: the end reason is `Fatal` or `Aborted`.
    #[error("end reason {0}")]
    BadEnd(String),
    /// Step 2: an administrator changed its actors while it went on (ADR
    /// 0033): its manifest does not say what ran, so nobody can run it again.
    #[error("its actors were changed while it went on ({CHANGES_FILE})")]
    ActorsChanged,
    /// Step 2: a lockstep end `Abandoned` with an evaluation role.
    #[error("an abandoned lockstep run with evaluation role {0:?}")]
    AbandonedEvaluation(EvalRole),
    /// Step 3: no `diag/driver.jsonl`.
    #[error("no diag/driver.jsonl")]
    NoDiag,
    /// Step 3: its first line holds no well formed `ExecutionId`.
    #[error("no ExecutionId in the first line of diag/driver.jsonl")]
    NoExecutionId,
    /// Step 4: `build.dirty` in the manifest.
    #[error("the run was built from a dirty tree")]
    DirtyManifest,
    /// Step 4: the running binary is dirty.
    #[error("the running build is dirty")]
    DirtyRunningBuild,
    /// Step 4: the running binary was built from a packaged `.crate`, not
    /// in the git workspace: its core set and source trees are declared,
    /// not measured (CORE 10.2, build outside git).
    #[error("the running build is not a git workspace build")]
    PackagedRunningBuild,
    /// Step 4: the running build has no known commit: it was built from a `.crate`
    /// without `.cargo_vcs_info.json` (CORE 10.2, build outside git).
    #[error("the running build has no known git commit")]
    UnknownRunningCommit,
    /// Step 4: the running commit is not the run's.
    #[error("the run was built at {recorded}, this binary at {running}")]
    CommitMismatch {
        /// `build.git_commit`.
        recorded: String,
        /// The running binary's.
        running: String,
    },
    /// Step 5: a `run_id` that is not a UUID.
    #[error("text run_id `{0}`")]
    TextRunId(String),
    /// Step 5: a `run_id` that is not the manifest's `RunId`.
    #[error("run_id `{recorded}` is not the RunId `{expected}`")]
    RunIdMismatch {
        /// The recorded id.
        recorded: String,
        /// UUIDv5 of the scenario hash and seed.
        expected: String,
    },
    /// Step 5: a lockstep group with role `None`.
    #[error("a lockstep group with role None")]
    RoleNone,
    /// Step 5: a role other than `None` without `training_ref`.
    #[error("role {0:?} without training_ref")]
    NoTrainingRef(EvalRole),
    /// Step 6: the replay is refused or does not conform.
    #[error("non-conforming replay: {0}")]
    NonConformingReplay(String),
    /// Step 7: the results file cannot be computed from the replay.
    #[error("results: {0}")]
    Results(String),
    /// 12.3: the form does not fit the run (`--form`).
    #[error("form {form}: {why}")]
    Form {
        /// The form asked for.
        form: &'static str,
        /// Why it does not fit.
        why: String,
    },
    /// Step 7: the run directory's results file is not the computed one.
    #[error("results.xr is not the one computed from the replay")]
    ResultsMismatch,
    /// Step 8: a file over the file limit.
    #[error("{name} is {len} bytes, over the file limit of {limit}")]
    FileTooLarge {
        /// The file.
        name: String,
        /// Its length.
        len: u64,
        /// The limit.
        limit: u64,
    },
    /// Step 8: the entry over the entry limit.
    #[error("the entry is {len} bytes, over the entry limit of {limit}")]
    EntryTooLarge {
        /// Its size.
        len: u64,
        /// The limit.
        limit: u64,
    },
    /// Step 8: the registry with the entry over the total limit.
    #[error("the registry would be {len} bytes, over the limit of {limit}")]
    RegistryTooLarge {
        /// The total with the entry.
        len: u64,
        /// The limit.
        limit: u64,
    },
    /// Step 9: another entry shares the 16 digit prefix.
    #[error("the id prefix collides with entry {0}")]
    PrefixCollision(String),
    /// The entry exists in the other place: in the content store for a
    /// repository add, in the repository for a stored add.
    #[error("entry {0} is already in the other place (repository or store)")]
    OtherPlace(String),
    /// An entry with this id exists with other bytes.
    #[error("entry {0} exists with different content")]
    Collision(String),
    /// The staged entry fails `verify`.
    #[error("the staged entry fails verify: {0}")]
    StagedVerify(String),
    /// The registry itself fails `verify` or cannot be read.
    #[error("registry: {0}")]
    Registry(String),
    /// A file system error.
    #[error("io: {0}")]
    Io(String),
}

/// What `add` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// A new entry.
    New {
        /// Its id.
        entry_id: String,
    },
    /// An existing entry gained an `ExecutionId` (2.4).
    Execution {
        /// Its id.
        entry_id: String,
    },
    /// The `ExecutionId` was already recorded: nothing written.
    Unchanged {
        /// Its id.
        entry_id: String,
    },
}

/// A failed `verify`: the file and why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path}: {reason}")]
pub struct VerifyError {
    /// The file or directory, relative to the registry or the store.
    pub path: String,
    /// Why.
    pub reason: String,
}

fn fail(path: impl Into<String>, reason: impl Into<String>) -> VerifyError {
    VerifyError {
        path: path.into(),
        reason: reason.into(),
    }
}

/// What `verify` checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verified {
    /// Repository entries checked.
    pub entries: usize,
    /// Stored entries checked; without a store they are not seen.
    pub stored: usize,
}

/// The re-simulation outcome of one entry (4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resim {
    /// Re-simulated to both hashes.
    Reproduced,
    /// `SamePlatform` on another target or build: not allowed, not a
    /// failure.
    NotAllowed(String),
    /// Refused by `xynthex resim` as incompatible (an `External` or
    /// lockstep run): not a failure.
    Refused(String),
}

/// One entry `reproduce` ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reproduced {
    /// The entry.
    pub entry_id: String,
    /// The re-simulation outcome.
    pub resim: Resim,
}

/// What `reproduce` found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReproduceReport {
    /// The entries replayed, results recomputed, and their resim.
    pub reproduced: Vec<Reproduced>,
    /// Entries that failed, with why.
    pub failed: Vec<(String, String)>,
    /// Entries whose re-simulation ran and diverged (`xynthex resim`
    /// exit 3).
    pub diverged: Vec<(String, String)>,
    /// Entries recorded at another commit, not run, with their commit.
    pub other_commit: Vec<(String, String)>,
    /// `--commit` selected no entry.
    pub empty_selection: bool,
}

impl ReproduceReport {
    /// Whether `reproduce` succeeds: nothing failed or diverged, the
    /// selection under `--commit` is not empty and, without `--commit`, no
    /// entry was left out for its commit.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.failed.is_empty()
            && self.diverged.is_empty()
            && self.other_commit.is_empty()
            && !self.empty_selection
    }
}

/// The selection of `reproduce`.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// Entry ids, 64 digits or 16 digit prefixes, each naming exactly one
    /// entry; empty means every entry.
    pub ids: Vec<String>,
    /// Only the gate entries.
    pub gate: bool,
    /// Only the entries recorded at this commit (section 6 step 4).
    pub commit: Option<String>,
}

/// A registry directory and, optionally, a content store.
#[derive(Debug, Clone)]
pub struct Registry {
    root: PathBuf,
    store: Option<PathBuf>,
    limits: Limits,
    fault_before_rename: bool,
    /// The scenario hash of each gate scenario name; `None` is DES-SCEN's
    /// five library scenarios at this commit.
    gate_scenarios: Option<BTreeMap<String, [u8; 32]>>,
    /// The least `|E_s|` of a benchmark row, [`bench::MIN_E_S`].
    min_e_s: usize,
    /// The slots of a benchmark row, [`bench::SLOTS`].
    bench_slots: usize,
    /// Per row name, the controlled (lockstep) scenario hash of its slots
    /// and the in process hash of its benchmark variant (12.5 items 1 and
    /// 4). Absent in production until XM6-22 and XM6-17 provide them, so
    /// `add-benchmark` and `verify --gate` fail closed.
    scenario_bindings: Option<bench::Bindings>,
}

fn io(e: &std::io::Error) -> String {
    e.to_string()
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The names in `dir`, sorted. A symbolic link, a name that is not UTF-8
/// or a `dir` that is itself a link is refused: nothing is followed.
fn names(dir: &Path) -> Result<Vec<String>, String> {
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !meta.file_type().is_dir() {
        return Err(format!("{}: not a directory", dir.display()));
    }
    let mut out = Vec::new();
    for e in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| io(&e))?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| format!("{}: a name that is not UTF-8", dir.display()))?;
        if e.file_type().map_err(|e| io(&e))?.is_symlink() {
            return Err(format!("{}/{name}: a symbolic link", dir.display()));
        }
        out.push(name);
    }
    out.sort();
    Ok(out)
}

/// Sum of the file lengths under `dir`, everything included.
fn tree_size(dir: &Path) -> Result<u64, String> {
    let mut total = 0u64;
    if fs::symlink_metadata(dir).is_err() {
        return Ok(0);
    }
    for name in names(dir)? {
        let p = dir.join(&name);
        let meta = fs::symlink_metadata(&p).map_err(|e| io(&e))?;
        total = total.saturating_add(if meta.is_dir() {
            tree_size(&p)?
        } else {
            meta.len()
        });
    }
    Ok(total)
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_lower_hex_id(s: &str) -> bool {
    is_hex(s, 64)
}

/// A lower case hyphenated UUID.
fn is_uuid(s: &str) -> bool {
    uuid::Uuid::try_parse(s).is_ok_and(|u| u.hyphenated().to_string() == s)
}

/// Fsyncs a directory, so a rename in it is durable.
fn sync_dir(dir: &Path) -> Result<(), String> {
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// Writes `path` durably: the bytes, fsync, then a rename over `path`
/// from `<path>.tmp`, then fsync of the directory.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(TMP);
    let tmp = PathBuf::from(tmp);
    let mut f = File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    sync_dir(path.parent().unwrap_or(Path::new(".")))
}

/// Writes a new file durably (no rename: the directory is renamed later).
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The `ExecutionId` of a run directory (4.1 step 3).
fn execution_id(run_dir: &Path) -> Result<String, AddError> {
    let path = run_dir.join(DIAG).join(DRIVER);
    let text = fs::read_to_string(&path).map_err(|_| AddError::NoDiag)?;
    let first = text.lines().next().ok_or(AddError::NoExecutionId)?;
    let value: serde_json::Value =
        serde_json::from_str(first).map_err(|_| AddError::NoExecutionId)?;
    if value.get("kind").and_then(serde_json::Value::as_str) != Some("execution") {
        return Err(AddError::NoExecutionId);
    }
    let id = value
        .get("execution_id")
        .and_then(serde_json::Value::as_str)
        .ok_or(AddError::NoExecutionId)?;
    if is_uuid(id) {
        Ok(id.to_owned())
    } else {
        Err(AddError::NoExecutionId)
    }
}

/// The role fields of a manifest (2.3).
fn role_of(m: &Manifest) -> (EvalRole, Option<[u8; 32]>, Vec<[u8; 32]>) {
    match &m.lockstep {
        // 12.2: a baseline or tuning run carries them in its benchmark
        // group; the point hash is copied once per slot.
        None if m.benchmark.is_some() => {
            let g = m.benchmark.as_ref().map(|g| {
                (
                    g.role,
                    Some(g.training_ref),
                    vec![g.point_hash; g.agents.len()],
                )
            });
            g.unwrap_or((EvalRole::None, None, Vec::new()))
        }
        None => (EvalRole::None, None, Vec::new()),
        Some(l) => (
            l.role,
            l.training_ref,
            l.agents.as_slice().iter().map(|(_, h)| *h).collect(),
        ),
    }
}

/// The results file of a verified run directory (3.3): its steps from a
/// replay, the metrics of `xynthex-metrics` with the default horizons of
/// DES-METRICS 4 and each lane's `D_max` its reference price interval, and
/// one parity frame per option chain of the run (DES-METRICS 6).
///
/// # Errors
///
/// The replay or the metrics refusing the run, as text.
pub fn results_of(dir: &Path, running: &FingerprintInput) -> Result<Vec<u8>, String> {
    use xynthex_metrics::pnl::{PnlParams, pnl};
    use xynthex_metrics::tape::{Step, journal_by_input, parity_chains};
    let run = run_steps(dir, running).map_err(|e| format!("replay: {e:?}"))?;
    let groups = journal_by_input(run.inputs.iter().map(|i| i.0), &run.journal)
        .map_err(|e| e.to_string())?;
    let steps = || {
        run.inputs
            .iter()
            .zip(&run.outputs)
            .zip(&groups)
            .map(|((i, o), j)| Step {
                seq: i.0,
                t: i.1,
                input: &i.2,
                outputs: o,
                journal: j,
            })
    };
    let params = PnlParams {
        intervals: run.intervals,
        ..PnlParams::default()
    };
    let report = pnl(steps(), &params).map_err(|e| e.to_string())?;
    let chains = parity_chains(steps, &run.chains);
    let file = xynthex_metrics::results::write(&report, &chains).map_err(|e| e.to_string())?;
    Ok(file.bytes)
}

/// The text of `executions.txt` for `ids`.
fn executions_text(ids: &BTreeSet<String>) -> String {
    ids.iter().map(|id| format!("{id}\n")).collect()
}

/// Parses `executions.txt` (3.4): lower case UUIDs, sorted, no duplicate,
/// at least one, each line ended.
fn parse_executions(bytes: &[u8]) -> Result<BTreeSet<String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "not UTF-8".to_owned())?;
    if text.is_empty() || !text.ends_with('\n') {
        return Err("empty or unterminated".to_owned());
    }
    let mut out = BTreeSet::new();
    let mut last: Option<&str> = None;
    for line in text.lines() {
        if !is_uuid(line) {
            return Err(format!("`{line}` is not a lower case UUID"));
        }
        if last.is_some_and(|l| l >= line) {
            return Err("not sorted or duplicated".to_owned());
        }
        last = Some(line);
        out.insert(line.to_owned());
    }
    Ok(out)
}

/// The stable name of a role in `index.txt` (3.4).
#[must_use]
pub fn role_name(r: EvalRole) -> &'static str {
    match r {
        EvalRole::Training => "training",
        EvalRole::Baseline => "baseline",
        EvalRole::Control => "control",
        EvalRole::Trained => "trained",
        EvalRole::NoiseFloor => "noise-floor",
        EvalRole::None => "none",
        EvalRole::Tuning => "tuning",
    }
}

/// The stable name of a tier in `index.txt` (3.4).
#[must_use]
pub fn tier_name(t: Tier) -> &'static str {
    match t {
        Tier::CrossPlatform => "cross-platform",
        Tier::SamePlatform => "same-platform",
        Tier::External => "external",
    }
}

/// One index line (3.4).
fn index_line(record: &EntryRecord, id: &str, execution: &str) -> String {
    format!(
        "{} {id} {execution} {} {} {}\n",
        record.run_id,
        role_name(record.role),
        tier_name(record.tier),
        record.git_commit
    )
}

/// One `retired.txt` hash line over `before`.
fn retired_hash_line(before: &[u8]) -> String {
    format!("{}\n", hex(&blake3(before)))
}

/// The entry ids under `base/entries`, each checked to be a 64 digit id
/// naming a directory; empty when there is no `entries/`.
fn entry_ids(base: &Path) -> Result<Vec<String>, VerifyError> {
    let dir = base.join(ENTRIES);
    if fs::symlink_metadata(&dir).is_err() {
        return Ok(Vec::new());
    }
    let ids = names(&dir).map_err(|e| fail(ENTRIES, e))?;
    for id in &ids {
        if !is_lower_hex_id(id) {
            return Err(fail(format!("{ENTRIES}/{id}"), "not an entry id"));
        }
    }
    Ok(ids)
}

/// `index.txt` regenerated from the entries under `base` (3.4).
fn index_text(base: &Path) -> Result<String, VerifyError> {
    let mut lines = Vec::new();
    for id in entry_ids(base)? {
        let dir = base.join(ENTRIES).join(&id);
        let p = |n: &str| format!("{ENTRIES}/{id}/{n}");
        let record =
            EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(|e| fail(p(ENTRY), e))?)
                .map_err(|e| fail(p(ENTRY), e))?;
        let execs =
            parse_executions(&read(&dir.join(EXECUTIONS)).map_err(|e| fail(p(EXECUTIONS), e))?)
                .map_err(|e| fail(p(EXECUTIONS), e))?;
        for e in execs {
            lines.push((
                record.run_id.clone(),
                id.clone(),
                e.clone(),
                index_line(&record, &id, &e),
            ));
        }
    }
    lines.sort();
    Ok(lines.into_iter().map(|l| l.3).collect())
}

impl Registry {
    /// The registry at `root`, with no content store.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            store: None,
            limits: Limits::FORMAT_1,
            fault_before_rename: false,
            gate_scenarios: None,
            min_e_s: bench::MIN_E_S,
            bench_slots: bench::SLOTS,
            scenario_bindings: None,
        }
    }

    /// With a content store (section 5).
    #[must_use]
    pub fn with_store(mut self, store: impl Into<PathBuf>) -> Self {
        self.store = Some(store.into());
        self
    }

    /// With other limits than [`Limits::FORMAT_1`]: for tests of the size
    /// refusals only.
    #[doc(hidden)]
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Flips a byte of the staged `inputs.xt` before the staged entry is
    /// verified: for the test of the staged `verify` (10.1) only.
    #[doc(hidden)]
    #[must_use]
    pub fn with_fault_before_rename(mut self) -> Self {
        self.fault_before_rename = true;
        self
    }

    /// With another least `|E_s|` than [`bench::MIN_E_S`]: for the
    /// benchmark tests only, whose fixture holds fewer evaluations.
    #[doc(hidden)]
    #[must_use]
    pub fn with_min_e_s(mut self, n: usize) -> Self {
        self.min_e_s = n;
        self
    }

    /// With another slot count per benchmark row than [`bench::SLOTS`]:
    /// for the benchmark tests only.
    #[doc(hidden)]
    #[must_use]
    pub fn with_bench_slots(mut self, n: usize) -> Self {
        self.bench_slots = n;
        self
    }

    /// With the scenario bindings of the benchmark rows (12.5 items 1 and
    /// 4): per name, the controlled hash and the in process hash
    /// (`xynthex_bench::bindings`, wired by `xynthex-cli`; XM6-17c2).
    #[must_use]
    pub fn with_scenario_bindings(mut self, b: bench::Bindings) -> Self {
        self.scenario_bindings = Some(b);
        self
    }

    /// The registry directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory of a repository entry.
    #[must_use]
    pub fn entry_dir(&self, id: &str) -> PathBuf {
        self.root.join(ENTRIES).join(id)
    }

    /// The directory of a stored entry, with a store.
    #[must_use]
    pub fn stored_dir(&self, id: &str) -> Option<PathBuf> {
        self.store.as_ref().map(|s| s.join(ENTRIES).join(id))
    }

    /// Creates an empty registry: `FORMAT`, an empty index and gate list,
    /// and a `retired.txt` holding only its hash line. Refuses a directory
    /// that already has a `FORMAT`.
    ///
    /// # Errors
    ///
    /// IO errors, or an existing registry.
    pub fn init(&self) -> Result<(), String> {
        if self.root.join(FORMAT_FILE).exists() {
            return Err(format!("{} is already a registry", self.root.display()));
        }
        fs::create_dir_all(self.root.join(ENTRIES)).map_err(|e| io(&e))?;
        write_atomic(&self.root.join(FORMAT_FILE), FORMAT_BYTES)?;
        write_atomic(&self.root.join(INDEX_FILE), b"")?;
        write_atomic(&self.root.join(GATE_FILE), b"")?;
        // As `write_lock` opens it: a writer that already holds it keeps
        // its lock, which a rename over the file would not.
        lock_file(&self.root)?;
        write_atomic(
            &self.root.join(RETIRED_FILE),
            retired_hash_line(b"").as_bytes(),
        )
    }

    /// The registry's write lock (XM6-28): an exclusive lock on `.lock` at
    /// the root and, with a store, then on `<store>/.lock`, released when
    /// the returned guard drops. The order is fixed (registry first), so
    /// two writers never wait on each other's second lock. Without a root
    /// there is nothing to lock; a store not yet made is created, so two
    /// registries sharing it serialize their first adds too.
    pub(crate) fn write_lock(&self) -> Result<WriteLock, String> {
        if fs::symlink_metadata(&self.root).is_err() {
            return Ok(WriteLock(Vec::new()));
        }
        let mut files = Vec::with_capacity(2);
        let root = lock_file(&self.root)?;
        root.lock().map_err(|e| io(&e))?;
        files.push(root);
        if let Some(store) = &self.store {
            fs::create_dir_all(store).map_err(|e| io(&e))?;
            let file = lock_file(store)?;
            file.lock().map_err(|e| io(&e))?;
            files.push(file);
        }
        Ok(WriteLock(files))
    }

    /// Recovers from an interrupted `add`: removes `.staging/` and the
    /// temporary files, rewrites `index.txt` (and the store's) from the
    /// entries, and runs `verify`. An entry renamed into place before the
    /// crash is kept only if it verifies.
    ///
    /// # Errors
    ///
    /// The `verify` failure after the repair.
    pub fn repair(&self) -> Result<Verified, VerifyError> {
        let _lock = self.write_lock().map_err(|e| fail(LOCK_FILE, e))?;
        // A retire cut after its tombstones: finish it (4.5).
        self.finish_retired()?;
        for base in std::iter::once(&self.root).chain(self.store.as_ref()) {
            if fs::symlink_metadata(base).is_err() {
                continue;
            }
            let _ = fs::remove_dir_all(base.join(STAGING));
            let _ = fs::remove_file(base.join(format!("{INDEX_FILE}{TMP}")));
            for id in entry_ids(base)? {
                let _ = fs::remove_file(
                    base.join(ENTRIES)
                        .join(&id)
                        .join(format!("{EXECUTIONS}{TMP}")),
                );
            }
            let text = index_text(base)?;
            write_atomic(&base.join(INDEX_FILE), text.as_bytes())
                .map_err(|e| fail(INDEX_FILE, e))?;
        }
        if let Some(store) = &self.store
            && fs::symlink_metadata(store).is_ok()
        {
            prune_blobs(store)?;
        }
        self.verify(&[], false)
    }

    /// The ids of the repository entries, sorted.
    fn repo_ids(&self) -> Result<Vec<String>, VerifyError> {
        entry_ids(&self.root)
    }

    /// The ids of the stored entries, sorted; empty without a store.
    fn stored_ids(&self) -> Result<Vec<String>, VerifyError> {
        match &self.store {
            Some(s) => entry_ids(s),
            None => Ok(Vec::new()),
        }
    }

    /// Resolves ids given on the command line: each is 64 digits or a 16
    /// digit prefix (2.2) and names exactly one entry, repository or
    /// stored.
    fn resolve(&self, wanted: &[String]) -> Result<Vec<String>, VerifyError> {
        let mut all = self.repo_ids()?;
        all.extend(self.stored_ids()?);
        let mut out = Vec::new();
        for w in wanted {
            if !(is_hex(w, 16) || is_hex(w, 64)) {
                return Err(fail(w, "not a 16 or 64 digit entry id"));
            }
            let found: Vec<&String> = all.iter().filter(|id| id.starts_with(w.as_str())).collect();
            match found.as_slice() {
                [one] => out.push((*one).clone()),
                [] => return Err(fail(w, "no such entry")),
                _ => return Err(fail(w, "names more than one entry")),
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    // ----------------------------------------------------------------- add

    /// `add <run-dir>` (4.1) with this binary as the running build.
    ///
    /// # Errors
    ///
    /// The first check that fails, as an [`AddError`]; nothing is written.
    pub fn add(&self, run_dir: &Path, stored: bool) -> Result<Added, AddError> {
        self.add_form(run_dir, stored, Form::Full)
    }

    /// `add <run-dir> --form <form>` (12.3) with this binary.
    ///
    /// # Errors
    ///
    /// As [`Registry::add`], and [`AddError::Form`].
    pub fn add_form(&self, run_dir: &Path, stored: bool, form: Form) -> Result<Added, AddError> {
        self.add_with(run_dir, stored, form, &RunningBuild::current())
    }

    /// `add` with an explicit running build: tests stub a clean one.
    ///
    /// # Errors
    ///
    /// As [`Registry::add`].
    #[doc(hidden)]
    pub fn add_as(
        &self,
        run_dir: &Path,
        stored: bool,
        running: &RunningBuild,
    ) -> Result<Added, AddError> {
        self.add_with(run_dir, stored, Form::Full, running)
    }

    /// `add --form` with an explicit running build.
    ///
    /// # Errors
    ///
    /// As [`Registry::add_form`].
    #[doc(hidden)]
    pub fn add_with(
        &self,
        run_dir: &Path,
        stored: bool,
        form: Form,
        running: &RunningBuild,
    ) -> Result<Added, AddError> {
        if stored && self.store.is_none() {
            return Err(AddError::Registry("--store needs a store path".to_owned()));
        }
        let _lock = self.write_lock().map_err(AddError::Io)?;
        // A crash between the write of a temporary index and its rename
        // leaves `index.txt.tmp`: it holds nothing the entries do not.
        for base in std::iter::once(&self.root).chain(self.store.as_ref()) {
            let _ = fs::remove_file(base.join(format!("{INDEX_FILE}{TMP}")));
        }
        self.verify_structure()
            .map_err(|e| AddError::Registry(format!("{e} (try `xynthex registry repair`)")))?;
        // 1. Format and the manifest hash.
        let manifest_bytes = read(&run_dir.join(MANIFEST)).map_err(AddError::Format)?;
        let (manifest, manifest_hash) =
            Manifest::from_file(&manifest_bytes).map_err(|e| AddError::Format(e.to_string()))?;
        // 2. Sealed.
        let results = manifest.results.as_ref().ok_or(AddError::Unsealed)?;
        let len = |name: &'static str| fs::metadata(run_dir.join(name)).map_or(0, |m| m.len());
        let actual = len(INPUTS);
        if actual != results.input_bytes {
            return Err(AddError::TornStream {
                file: INPUTS,
                actual,
                recorded: results.input_bytes,
            });
        }
        if results.outputs_persisted {
            let actual = len(OUTPUTS);
            if actual != results.output_bytes {
                return Err(AddError::TornStream {
                    file: OUTPUTS,
                    actual,
                    recorded: results.output_bytes,
                });
            }
        }
        match &results.end {
            EndReason::Completed | EndReason::Stopped => {}
            end => return Err(AddError::BadEnd(format!("{end:?}"))),
        }
        // One that cannot be looked for counts as there.
        if run_dir.join(CHANGES_FILE).try_exists().unwrap_or(true) {
            return Err(AddError::ActorsChanged);
        }
        let (role, training_ref, policy_hash) = role_of(&manifest);
        let abandoned = results
            .lockstep
            .as_ref()
            .is_some_and(|l| l.end == Some(LockstepEnd::Abandoned));
        if abandoned && role != EvalRole::Training {
            return Err(AddError::AbandonedEvaluation(role));
        }
        // 3. Execution.
        let execution = execution_id(run_dir)?;
        // 4. Clean build.
        if manifest.build.dirty {
            return Err(AddError::DirtyManifest);
        }
        if running.build.dirty {
            return Err(AddError::DirtyRunningBuild);
        }
        if running
            .fingerprint
            .source_trees
            .as_slice()
            .iter()
            .any(|(_, tree)| tree.starts_with("crate-"))
        {
            return Err(AddError::PackagedRunningBuild);
        }
        if running.build.git_commit == "unknown" {
            return Err(AddError::UnknownRunningCommit);
        }
        if running.build.git_commit != manifest.build.git_commit {
            return Err(AddError::CommitMismatch {
                recorded: manifest.build.git_commit.clone(),
                running: running.build.git_commit.clone(),
            });
        }
        // 5. Identity.
        if uuid::Uuid::try_parse(&manifest.run.run_id).is_err() {
            return Err(AddError::TextRunId(manifest.run.run_id.clone()));
        }
        let expected = xynthex_tape::identity::run_id_of(&manifest)
            .map_err(|e| AddError::Format(e.to_string()))?;
        if manifest.run.run_id != expected {
            return Err(AddError::RunIdMismatch {
                recorded: manifest.run.run_id.clone(),
                expected,
            });
        }
        if manifest.lockstep.is_some() && role == EvalRole::None {
            return Err(AddError::RoleNone);
        }
        if role != EvalRole::None && training_ref.is_none() {
            return Err(AddError::NoTrainingRef(role));
        }
        // 12.2 and 12.3: the form fits the run.
        let form_err = |why: &str| AddError::Form {
            form: form.name(),
            why: why.to_owned(),
        };
        if manifest.lockstep.is_some() && role == EvalRole::Tuning {
            return Err(form_err("role Tuning from a lockstep group"));
        }
        match form {
            _ if form != Form::Tapeless && manifest.benchmark.is_some() => {
                return Err(form_err("a benchmark group needs the tapeless form"));
            }
            Form::Full => {}
            Form::Episode if manifest.lockstep.is_none() || role == EvalRole::None => {
                return Err(form_err(
                    "needs a lockstep group with a role other than None",
                ));
            }
            Form::Episode if role == EvalRole::Baseline => {
                return Err(form_err("role Baseline from a lockstep group"));
            }
            Form::Episode if results.outputs_persisted => {
                return Err(form_err(
                    "the run persists its outputs; an episode hashes them only",
                ));
            }
            Form::Episode => {}
            Form::Tapeless if manifest.benchmark.is_none() => {
                return Err(form_err("needs a benchmark group"));
            }
            Form::Tapeless if manifest.run.tier != Tier::CrossPlatform => {
                return Err(form_err("needs tier CrossPlatform"));
            }
            Form::Tapeless => {}
        }
        // 6. Conforming replay. The replay reads every frame: a bad CRC or
        // a damaged frame is the format refusal of step 1, made here
        // (registry.md 4.1), anything else a non-conforming replay.
        let report = replay_any(run_dir, &running.fingerprint, false).map_err(|e| match e {
            RunFileError::Tape(t @ (TapeError::Corrupt { .. } | TapeError::TornTail { .. })) => {
                AddError::Format(t.to_string())
            }
            e => AddError::NonConformingReplay(format!("{e:?}")),
        })?;
        if report.conformance != Conformance::Conforming || report.legacy_run_id.is_some() {
            return Err(AddError::NonConformingReplay(format!(
                "{:?}",
                report.conformance
            )));
        }
        // 7. Results.
        let results_bytes = results_of(run_dir, &running.fingerprint).map_err(AddError::Results)?;
        if fs::symlink_metadata(run_dir.join(RESULTS)).is_ok()
            && read(&run_dir.join(RESULTS)).map_err(AddError::Io)? != results_bytes
        {
            return Err(AddError::ResultsMismatch);
        }
        let results_hash = blake3(&results_bytes);
        let id = entry_id(
            &manifest_hash,
            &results.input_hash,
            &results.output_hash,
            &results_hash,
        )
        .map_err(|e| AddError::Io(e.to_string()))?;
        let id_hex = hex(&id);
        // The entry's files and record: those of the form only (12.3).
        let mut contents: BTreeMap<&'static str, Vec<u8>> = BTreeMap::new();
        for name in form_files(form, results.outputs_persisted) {
            let bytes = match name {
                RESULTS => results_bytes.clone(),
                SUMMARY => {
                    let accounts = summary_accounts(&manifest).map_err(AddError::Results)?;
                    xynthex_metrics::results::summary(&results_bytes, &accounts)
                        .map_err(|e| AddError::Results(e.to_string()))?
                }
                _ => read(&run_dir.join(name)).map_err(AddError::Io)?,
            };
            contents.insert(name, bytes);
        }
        let files: Vec<FileRef> = contents
            .iter()
            .map(|(n, b)| ((*n).to_owned(), b.len() as u64, blake3(b)))
            .collect();
        let mut record = EntryRecord {
            format: ENTRY_FORMAT_2,
            entry_id: id,
            manifest_hash,
            input_hash: results.input_hash,
            output_hash: results.output_hash,
            results_hash,
            run_id: manifest.run.run_id.clone(),
            tier: manifest.run.tier,
            role,
            training_ref,
            policy_hash,
            git_commit: manifest.build.git_commit.clone(),
            files: SortedVec::new(files).map_err(|e| AddError::Io(e.to_string()))?,
            form,
        };
        // An X-M5 entry keeps its format 1 record (12.3): a second
        // execution of it compares against that record.
        let existing = [Some(self.entry_dir(&id_hex)), self.stored_dir(&id_hex)]
            .into_iter()
            .flatten()
            .find_map(|d| read(&d.join(ENTRY)).ok())
            .and_then(|b| EntryRecord::from_file(&b).ok());
        if existing.is_some_and(|e| e.format == REGISTRY_FORMAT) && form == Form::Full {
            record.format = REGISTRY_FORMAT;
        }
        let entry_bytes = record.to_file().map_err(AddError::Io)?;
        contents.insert(MANIFEST_JSON, manifest.to_json().into_bytes());
        let executions_bytes = format!("{execution}\n").into_bytes();
        // An existing entry: in the other place it is refused; here it is
        // compared, then the execution recorded (2.4).
        let in_repo = fs::symlink_metadata(self.entry_dir(&id_hex)).is_ok();
        let in_store = self
            .stored_dir(&id_hex)
            .is_some_and(|d| fs::symlink_metadata(d).is_ok());
        if (in_repo && stored) || (in_store && !stored) {
            return Err(AddError::OtherPlace(id_hex));
        }
        let base = if stored {
            self.store.clone().unwrap_or_default()
        } else {
            self.root.clone()
        };
        if in_repo || in_store {
            let dir = base.join(ENTRIES).join(&id_hex);
            for (name, bytes) in contents.iter().chain([(&ENTRY, &entry_bytes)]) {
                if read(&dir.join(name)).ok().as_ref() != Some(bytes) {
                    return Err(AddError::Collision(id_hex));
                }
            }
            let exec_path = dir.join(EXECUTIONS);
            let mut ids = parse_executions(&read(&exec_path).map_err(AddError::Io)?)
                .map_err(|e| AddError::Registry(format!("{EXECUTIONS}: {e}")))?;
            if !ids.insert(execution) {
                return Ok(Added::Unchanged { entry_id: id_hex });
            }
            write_atomic(&exec_path, executions_text(&ids).as_bytes()).map_err(AddError::Io)?;
            self.write_index(&base).map_err(AddError::Io)?;
            return Ok(Added::Execution { entry_id: id_hex });
        }
        // 8. Size: every file of the entry, `executions.txt` and the new
        // index line included.
        if !stored {
            let mut total = 0u64;
            let all = contents.iter().map(|(n, b)| (*n, b.len() as u64)).chain([
                (ENTRY, entry_bytes.len() as u64),
                (EXECUTIONS, executions_bytes.len() as u64),
            ]);
            for (name, len) in all {
                if len > self.limits.file {
                    return Err(AddError::FileTooLarge {
                        name: name.to_owned(),
                        len,
                        limit: self.limits.file,
                    });
                }
                total = total.saturating_add(len);
            }
            if total > self.limits.entry {
                return Err(AddError::EntryTooLarge {
                    len: total,
                    limit: self.limits.entry,
                });
            }
            let line = index_line(&record, &id_hex, &execution).len() as u64;
            let repo = tree_size(&self.root)
                .map_err(AddError::Io)?
                .saturating_add(total)
                .saturating_add(line);
            if repo > self.limits.total {
                return Err(AddError::RegistryTooLarge {
                    len: repo,
                    limit: self.limits.total,
                });
            }
        }
        // 9. Prefix, against every entry of both places.
        let prefix = &id_hex[..16];
        let mut others = self
            .repo_ids()
            .map_err(|e| AddError::Registry(e.to_string()))?;
        others.extend(
            self.stored_ids()
                .map_err(|e| AddError::Registry(e.to_string()))?,
        );
        if let Some(other) = prefix_collision(prefix, &others) {
            return Err(AddError::PrefixCollision(other));
        }
        // Stage, verify the staged entry, then rename into place.
        let staging_root = base.join(STAGING);
        let staging = staging_root.join(&id_hex);
        let _ = fs::remove_dir_all(&staging_root);
        let cleanup = || {
            let _ = fs::remove_dir_all(&staging_root);
        };
        let write = || -> Result<(), String> {
            fs::create_dir_all(&staging).map_err(|e| io(&e))?;
            for (name, bytes) in &contents {
                write_synced(&staging.join(name), bytes)?;
            }
            write_synced(&staging.join(EXECUTIONS), &executions_bytes)?;
            write_synced(&staging.join(ENTRY), &entry_bytes)?;
            sync_dir(&staging)
        };
        if let Err(e) = write() {
            cleanup();
            return Err(AddError::Io(e));
        }
        if self.fault_before_rename {
            let p = staging.join(INPUTS);
            if let Ok(mut b) = fs::read(&p) {
                if let Some(x) = b.first_mut() {
                    *x ^= 1;
                }
                let _ = fs::write(&p, b);
            }
        }
        let limits = (!stored).then_some(self.limits);
        if let Err(e) = check_entry(&staging, &id_hex, limits) {
            cleanup();
            return Err(AddError::StagedVerify(e.to_string()));
        }
        if stored {
            for (name, bytes) in contents.iter().chain([(&ENTRY, &entry_bytes)]) {
                if *name == MANIFEST_JSON {
                    continue;
                }
                if let Err(e) = put_blob(&base, bytes) {
                    cleanup();
                    return Err(AddError::Io(e));
                }
            }
        }
        let target = base.join(ENTRIES).join(&id_hex);
        let moved = fs::create_dir_all(base.join(ENTRIES))
            .and_then(|()| fs::rename(&staging, &target))
            .map_err(|e| io(&e))
            .and_then(|()| sync_dir(&base.join(ENTRIES)));
        cleanup();
        moved.map_err(AddError::Io)?;
        self.write_index(&base).map_err(AddError::Io)?;
        Ok(Added::New { entry_id: id_hex })
    }

    /// Rewrites `index.txt` under `base` from its entries.
    fn write_index(&self, base: &Path) -> Result<(), String> {
        let text = index_text(base).map_err(|e| e.to_string())?;
        write_atomic(&base.join(INDEX_FILE), text.as_bytes())
    }

    /// Rewrites `index.txt` from the entries; for tests that forge an
    /// entry.
    ///
    /// # Errors
    ///
    /// As `verify` of an entry record, or IO.
    #[doc(hidden)]
    pub fn rewrite_index(&self) -> Result<(), String> {
        self.write_index(&self.root)
    }

    // -------------------------------------------------------------- verify

    /// The registry wide checks of 4.3.
    fn verify_registry_wide(&self) -> Result<(), VerifyError> {
        for name in names(&self.root).map_err(|e| fail(".", e))? {
            if ![
                FORMAT_FILE,
                INDEX_FILE,
                GATE_FILE,
                RETIRED_FILE,
                ENTRIES,
                TRAINING_DIR,
                bench::BENCHMARK_DIR,
                LOCK_FILE,
            ]
            .contains(&name.as_str())
            {
                return Err(fail(&name, "not a file of registry format 1"));
            }
        }
        // The lock file holds nothing (XM6-28).
        if let Ok(meta) = fs::symlink_metadata(self.root.join(LOCK_FILE))
            && (!meta.file_type().is_file() || meta.len() != 0)
        {
            return Err(fail(LOCK_FILE, "not an empty file"));
        }
        if read(&self.root.join(FORMAT_FILE)).map_err(|e| fail(FORMAT_FILE, e))? != FORMAT_BYTES {
            return Err(fail(FORMAT_FILE, "not `xynthex-registry/1`"));
        }
        let index = read(&self.root.join(INDEX_FILE)).map_err(|e| fail(INDEX_FILE, e))?;
        if index != index_text(&self.root)?.into_bytes() {
            return Err(fail(INDEX_FILE, "differs from the index of the entries"));
        }
        let gate = self.gate_lines()?;
        let retired = self.retired_lines()?;
        self.training_ids()?;
        for id in self.benchmark_ids()? {
            self.read_benchmark(&id)?;
        }
        for (id, _) in &retired {
            let has_dir = fs::symlink_metadata(self.entry_dir(id)).is_ok()
                || fs::symlink_metadata(self.training_dir(id)).is_ok()
                || fs::symlink_metadata(self.benchmark_dir(id)).is_ok()
                || self
                    .stored_dir(id)
                    .is_some_and(|d| fs::symlink_metadata(d).is_ok());
            if has_dir {
                return Err(fail(RETIRED_FILE, format!("{id} is retired and present")));
            }
            if gate.iter().any(|w| w.last() == Some(id)) {
                return Err(fail(
                    RETIRED_FILE,
                    format!("{id} is retired and in the gate"),
                ));
            }
        }
        let total = tree_size(&self.root).map_err(|e| fail(".", e))?;
        if total > self.limits.total {
            return Err(fail(
                ".",
                format!("{total} bytes, over {}", self.limits.total),
            ));
        }
        Ok(())
    }

    /// The store wide checks (3.4, 5): only `entries/`, `blake3/` and
    /// `index.txt`; the index equal to the regenerated one; every blob
    /// named by its BLAKE3 under its two digit directory, and the blobs
    /// exactly the files of the stored entries.
    fn verify_store_wide(&self, store: &Path) -> Result<(), VerifyError> {
        if fs::symlink_metadata(store).is_err() {
            return Ok(());
        }
        for name in names(store).map_err(|e| fail("store", e))? {
            if ![ENTRIES, BLOBS, INDEX_FILE, LOCK_FILE].contains(&name.as_str()) {
                return Err(fail(
                    format!("store/{name}"),
                    "not a file of the content store",
                ));
            }
        }
        // The store's lock file holds nothing either (XM6-28).
        if let Ok(meta) = fs::symlink_metadata(store.join(LOCK_FILE))
            && (!meta.file_type().is_file() || meta.len() != 0)
        {
            return Err(fail("store/.lock", "not an empty file"));
        }
        // A store no add has written yet has no index: it reads as empty.
        let index = if fs::symlink_metadata(store.join(INDEX_FILE)).is_err() {
            Vec::new()
        } else {
            read(&store.join(INDEX_FILE)).map_err(|e| fail("store/index.txt", e))?
        };
        if index != index_text(store)?.into_bytes() {
            return Err(fail(
                "store/index.txt",
                "differs from the index of the entries",
            ));
        }
        let wanted = referenced_blobs(store)?;
        let mut found = BTreeSet::new();
        let blobs = store.join(BLOBS);
        if fs::symlink_metadata(&blobs).is_ok() {
            for two in names(&blobs).map_err(|e| fail(BLOBS, e))? {
                if !is_hex(&two, 2) {
                    return Err(fail(format!("{BLOBS}/{two}"), "not a blob directory"));
                }
                for h in names(&blobs.join(&two)).map_err(|e| fail(BLOBS, e))? {
                    let p = format!("{BLOBS}/{two}/{h}");
                    if !is_lower_hex_id(&h) || !h.starts_with(&two) {
                        return Err(fail(p, "not a blob name"));
                    }
                    let bytes = read(&blobs.join(&two).join(&h)).map_err(|e| fail(&p, e))?;
                    if hex(&blake3(&bytes)) != h {
                        return Err(fail(p, "content is not its BLAKE3"));
                    }
                    found.insert(h);
                }
            }
        }
        if found != wanted {
            return Err(fail(
                BLOBS,
                "the blobs are not the files of the stored entries",
            ));
        }
        Ok(())
    }

    /// Parses `gate.txt` (section 8): sorted, unique lines
    /// `scenario <name> <entry_id>` or `training <training_id>`.
    fn gate_lines(&self) -> Result<Vec<Vec<String>>, VerifyError> {
        let bytes = read(&self.root.join(GATE_FILE)).map_err(|e| fail(GATE_FILE, e))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| fail(GATE_FILE, "not UTF-8"))?;
        if !text.is_empty() && !text.ends_with('\n') {
            return Err(fail(GATE_FILE, "unterminated"));
        }
        let mut out: Vec<Vec<String>> = Vec::new();
        let mut last: Option<&str> = None;
        for line in text.lines() {
            if last.is_some_and(|l| l >= line) {
                return Err(fail(GATE_FILE, "not sorted or duplicated"));
            }
            last = Some(line);
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            let ok = match words.as_slice() {
                [k, name, id] if k == "scenario" => {
                    !name.is_empty()
                        && name.bytes().all(|b| b.is_ascii_graphic())
                        && is_lower_hex_id(id)
                }
                [k, id] if k == "training" || k == "benchmark" => is_lower_hex_id(id),
                _ => false,
            };
            if !ok {
                return Err(fail(GATE_FILE, format!("bad line `{line}`")));
            }
            out.push(words);
        }
        Ok(out)
    }

    /// `verify [<entry_id>...] [--store] [--gate]` (4.3). The registry
    /// wide checks always run; with `ids` (each naming exactly one entry)
    /// only those entries are checked.
    ///
    /// # Errors
    ///
    /// The first check that fails.
    pub fn verify(&self, ids: &[String], gate: bool) -> Result<Verified, VerifyError> {
        self.verify_structure()?;
        if gate {
            self.verify_gate()?;
        }
        let selected: Option<BTreeSet<String>> = if ids.is_empty() {
            None
        } else {
            Some(self.resolve(ids)?.into_iter().collect())
        };
        let wanted = |id: &String| selected.as_ref().is_none_or(|s| s.contains(id));
        let mut report = Verified::default();
        for id in self.repo_ids()?.iter().filter(|id| wanted(id)) {
            check_entry(&self.entry_dir(id), id, Some(self.limits))?;
            report.entries += 1;
        }
        if let Some(store) = &self.store {
            for id in self.stored_ids()?.iter().filter(|id| wanted(id)) {
                check_entry(&store.join(ENTRIES).join(id), id, None)?;
                report.stored += 1;
            }
        }
        if selected.is_none() {
            for id in self.training_ids()? {
                self.check_training(&self.training_dir(&id), &id, false)?;
            }
        }
        Ok(report)
    }

    /// `verify --gate [--require-pass]` (4.3, 12.5): `verify`, the gate
    /// checks, and the item 2 verdicts. A negative row does not fail it;
    /// with `require_pass`, any row that does not pass, or no benchmark
    /// line, fails it.
    ///
    /// # Errors
    ///
    /// The first check that fails.
    pub fn verify_gate_verdicts(
        &self,
        ids: &[String],
        require_pass: bool,
    ) -> Result<(Verified, bench::GateReport), VerifyError> {
        let v = self.verify(ids, false)?;
        let (_, report) = self.verify_gate_report()?;
        if require_pass && !report.item2_passes() {
            let failing: Vec<&str> = report
                .rows
                .iter()
                .filter(|r| !r.1)
                .map(|r| r.0.as_str())
                .collect();
            return Err(fail(
                GATE_FILE,
                if report.rows.is_empty() {
                    "--require-pass: no benchmark line".to_owned()
                } else {
                    format!("--require-pass: item 2 rows that do not pass: {failing:?}")
                },
            ));
        }
        Ok((v, report))
    }

    /// The structure and the indexes (4.3): the registry wide checks, the
    /// store wide checks, and no id in both places. The pre-check of `add`.
    fn verify_structure(&self) -> Result<(), VerifyError> {
        self.verify_registry_wide()?;
        if let Some(store) = &self.store {
            self.verify_store_wide(store)?;
        }
        let stored_ids: BTreeSet<String> = self.stored_ids()?.into_iter().collect();
        if let Some(both) = self
            .repo_ids()?
            .into_iter()
            .find(|id| stored_ids.contains(id))
        {
            return Err(fail(both, "in both the repository and the content store"));
        }
        Ok(())
    }

    /// `verify --gate`, then the gate entries (section 8): the scenario
    /// entries of `gate.txt` and the evaluation episodes of its training
    /// record, sorted. The list the job of XM5-17 reproduces (section 6).
    ///
    /// # Errors
    ///
    /// The first check of `verify --gate` that fails.
    pub fn gate_ids(&self) -> Result<Vec<String>, VerifyError> {
        self.verify(&[], true)?;
        self.verify_gate()
    }

    // ----------------------------------------------------------- reproduce

    /// `reproduce` (4.4) with this binary.
    ///
    /// # Errors
    ///
    /// A dirty running build, a bad selection, or `verify` fails first.
    pub fn reproduce(&self, sel: &Selection) -> Result<ReproduceReport, VerifyError> {
        self.reproduce_as(sel, &RunningBuild::current())
    }

    /// `reproduce` with an explicit running build.
    ///
    /// # Errors
    ///
    /// As [`Registry::reproduce`].
    #[doc(hidden)]
    pub fn reproduce_as(
        &self,
        sel: &Selection,
        running: &RunningBuild,
    ) -> Result<ReproduceReport, VerifyError> {
        if running.build.dirty {
            return Err(fail("build", "the running build is dirty (section 6)"));
        }
        let gate_ids: Option<Vec<String>> = if !sel.gate {
            None
        } else if sel.commit.is_some() {
            Some(self.gate_entry_ids()?)
        } else {
            Some(self.verify_gate()?)
        };
        let mut ids: Vec<String> = if sel.ids.is_empty() {
            match &gate_ids {
                Some(g) => g.clone(),
                None => {
                    let mut v = self.repo_ids()?;
                    v.extend(self.stored_ids()?);
                    v
                }
            }
        } else {
            let resolved = self.resolve(&sel.ids)?;
            if let Some(g) = &gate_ids
                && let Some(out) = resolved.iter().find(|id| !g.contains(id))
            {
                return Err(fail(out, "not a gate entry"));
            }
            resolved
        };
        ids.sort();
        ids.dedup();
        let mut report = ReproduceReport::default();
        let mut selected = Vec::new();
        for id in ids {
            let repo = self.entry_dir(&id);
            let (dir, limits) = if fs::symlink_metadata(&repo).is_ok() {
                (repo, Some(self.limits))
            } else {
                (self.stored_dir(&id).unwrap_or(repo), None)
            };
            let record = EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(|e| fail(&id, e))?)
                .map_err(|e| fail(&id, e))?;
            match &sel.commit {
                Some(c) if record.git_commit != *c => {}
                Some(_) => selected.push((id, dir, limits, record)),
                None if record.git_commit != running.build.git_commit => {
                    report.other_commit.push((id, record.git_commit));
                }
                None => selected.push((id, dir, limits, record)),
            }
        }
        if sel.commit.is_some() {
            report.empty_selection = selected.is_empty();
            for (id, dir, limits, _) in &selected {
                check_entry(dir, id, *limits)?;
            }
        } else {
            self.verify(&[], sel.gate)?;
            // The scores of every training record (4.4); `--gate` already
            // recomputed the gate's.
            for id in self.training_ids()? {
                self.check_training(&self.training_dir(&id), &id, true)?;
            }
        }
        for (id, dir, _, record) in selected {
            match reproduce_entry(&dir, &record, running) {
                Ok(resim) => report.reproduced.push(Reproduced {
                    entry_id: id,
                    resim,
                }),
                Err(Failure::Diverged(e)) => report.diverged.push((id, e)),
                Err(Failure::Failed(e)) => report.failed.push((id, e)),
            }
        }
        Ok(report)
    }
}

/// The BLAKE3 of every file of the stored entries a blob must hold.
fn referenced_blobs(store: &Path) -> Result<BTreeSet<String>, VerifyError> {
    let mut wanted = BTreeSet::new();
    for id in entry_ids(store)? {
        let dir = store.join(ENTRIES).join(&id);
        for name in names(&dir).map_err(|e| fail(&id, e))? {
            if name == MANIFEST_JSON || name == EXECUTIONS {
                continue;
            }
            wanted.insert(hex(&blake3(
                &read(&dir.join(&name)).map_err(|e| fail(&id, e))?,
            )));
        }
    }
    Ok(wanted)
}

/// The locks a writer holds (XM6-28), in the order taken; dropping the
/// files releases them.
pub(crate) struct WriteLock(#[allow(dead_code)] Vec<fs::File>);

/// Opens (creating, never truncating) the empty `.lock` of `base`.
fn lock_file(base: &Path) -> Result<fs::File, String> {
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(base.join(LOCK_FILE))
        .map_err(|e| io(&e))
}

/// Removes from `blake3/` the temporary files and the blobs no stored
/// entry references, left by an `add --store` cut before its rename.
fn prune_blobs(store: &Path) -> Result<(), VerifyError> {
    let blobs = store.join(BLOBS);
    if fs::symlink_metadata(&blobs).is_err() {
        return Ok(());
    }
    let wanted = referenced_blobs(store)?;
    for two in names(&blobs).map_err(|e| fail(BLOBS, e))? {
        let dir = blobs.join(&two);
        for h in names(&dir).map_err(|e| fail(BLOBS, e))? {
            if h.ends_with(TMP) || !wanted.contains(&h) {
                fs::remove_file(dir.join(&h))
                    .map_err(|e| fail(format!("{BLOBS}/{two}/{h}"), io(&e)))?;
            }
        }
        let _ = fs::remove_dir(&dir);
    }
    Ok(())
}

/// The entry among `others` whose id starts with the 16 digit `prefix`
/// (2.2; 4.1 step 9).
fn prefix_collision(prefix: &str, others: &[String]) -> Option<String> {
    others.iter().find(|o| o.starts_with(prefix)).cloned()
}

/// Writes one blob of the content store, `blake3/<2 hex>/<hash>`,
/// atomically; an existing blob is checked, never trusted.
fn put_blob(store: &Path, bytes: &[u8]) -> Result<(), String> {
    let h = hex(&blake3(bytes));
    let dir = store.join(BLOBS).join(&h[..2]);
    fs::create_dir_all(&dir).map_err(|e| io(&e))?;
    let path = dir.join(&h);
    if fs::symlink_metadata(&path).is_ok() {
        return if read(&path).is_ok_and(|b| blake3(&b) == blake3(bytes)) {
            Ok(())
        } else {
            Err(format!("blob {h} exists with other content"))
        };
    }
    write_atomic(&path, bytes)
}

enum Failure {
    Diverged(String),
    Failed(String),
}

/// Replays one entry, recomputes its results and re-simulates it when its
/// tier allows (4.4).
fn reproduce_entry(
    dir: &Path,
    record: &EntryRecord,
    running: &RunningBuild,
) -> Result<Resim, Failure> {
    let failed = |s: String| Failure::Failed(s);
    if record.form == Form::Tapeless {
        return reproduce_tapeless(dir, record, running);
    }
    let report = replay_any(dir, &running.fingerprint, false)
        .map_err(|e| failed(format!("replay: {e:?}")))?;
    if report.conformance != Conformance::Conforming {
        return Err(failed(format!("replay: {:?}", report.conformance)));
    }
    if report.output_hash != record.output_hash {
        return Err(failed("replay: output hash".to_owned()));
    }
    let (manifest, _) = Manifest::from_file(&read(&dir.join(MANIFEST)).map_err(failed)?)
        .map_err(|e| failed(e.to_string()))?;
    manifest
        .results
        .as_ref()
        .ok_or_else(|| failed("unsealed".to_owned()))?;
    let recomputed = results_of(dir, &running.fingerprint).map_err(failed)?;
    if blake3(&recomputed) != record.results_hash {
        return Err(failed(
            "results: the recomputed results file differs".to_owned(),
        ));
    }
    if record.form != Form::Full {
        let accounts = summary_accounts(&manifest).map_err(failed)?;
        let summary = xynthex_metrics::results::summary(&recomputed, &accounts)
            .map_err(|e| failed(e.to_string()))?;
        if read(&dir.join(SUMMARY)).map_err(failed)? != summary {
            return Err(failed(
                "summary: the rederived summary file differs".to_owned(),
            ));
        }
    }
    let b = &manifest.build;
    let r = &running.build;
    if manifest.run.tier == Tier::SamePlatform
        && (b.target_triple != r.target_triple
            || b.git_commit != r.git_commit
            || b.rustc != r.rustc
            || b.profile != r.profile
            || b.opt_level != r.opt_level)
    {
        return Ok(Resim::NotAllowed(format!(
            "SamePlatform entry of {} {}",
            b.target_triple, b.profile
        )));
    }
    let external = manifest.run.tier == Tier::External || manifest.lockstep.is_some();
    match resim(&manifest, &running.fingerprint) {
        Ok(_) => Ok(Resim::Reproduced),
        Err(e @ (RunFileError::InputHashMismatch | RunFileError::OutputHashMismatch)) => {
            Err(Failure::Diverged(format!("{e:?}")))
        }
        Err(e @ RunFileError::Tape(TapeError::Incompatible { .. })) if external => {
            Ok(Resim::Refused(format!("{e:?}")))
        }
        Err(e) => Err(failed(format!("resim refused: {e:?}"))),
    }
}

/// A tapeless entry (12.3): re simulated from its manifest into a scratch
/// run directory, to `input_hash` and `output_hash`, then its results
/// recomputed against `results_hash` and its summary rederived byte for
/// byte.
fn reproduce_tapeless(
    dir: &Path,
    record: &EntryRecord,
    running: &RunningBuild,
) -> Result<Resim, Failure> {
    let failed = |s: String| Failure::Failed(s);
    let bytes = read(&dir.join(MANIFEST)).map_err(failed)?;
    let (manifest, _) = Manifest::from_file(&bytes).map_err(|e| failed(e.to_string()))?;
    // Unique per call: two reproductions of one entry in one process (the
    // registry tests run in parallel) must not remove each other's scratch.
    static CALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = CALL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!(
        "xynthex-resim-{}-{call}-{}",
        std::process::id(),
        hex(&record.entry_id)
    ));
    let _ = fs::remove_dir_all(&scratch);
    let out = (|| {
        match xynthex_scenarios::run_files::resim_into(
            &manifest,
            &bytes,
            &running.fingerprint,
            &scratch,
        ) {
            Ok(_) => {}
            Err(e @ (RunFileError::InputHashMismatch | RunFileError::OutputHashMismatch)) => {
                return Err(Failure::Diverged(format!("{e:?}")));
            }
            Err(e) => return Err(failed(format!("resim refused: {e:?}"))),
        }
        let recomputed = results_of(&scratch, &running.fingerprint).map_err(failed)?;
        if blake3(&recomputed) != record.results_hash {
            return Err(failed(
                "results: the recomputed results file differs".to_owned(),
            ));
        }
        let accounts = summary_accounts(&manifest).map_err(failed)?;
        let summary = xynthex_metrics::results::summary(&recomputed, &accounts)
            .map_err(|e| failed(e.to_string()))?;
        if read(&dir.join(SUMMARY)).map_err(failed)? != summary {
            return Err(failed(
                "summary: the rederived summary file differs".to_owned(),
            ));
        }
        Ok(Resim::Reproduced)
    })();
    let _ = fs::remove_dir_all(&scratch);
    out
}

/// The checks of 4.3 on one entry directory named `id`; with `limits`,
/// the file and entry limits of a repository entry (section 5).
fn check_entry(dir: &Path, id: &str, limits: Option<Limits>) -> Result<(), VerifyError> {
    let p = |name: &str| format!("{id}/{name}");
    if !is_lower_hex_id(id) {
        return Err(fail(id, "not an entry id"));
    }
    // Names first: nothing outside the layout is read.
    let present: BTreeSet<String> = names(dir).map_err(|e| fail(id, e))?.into_iter().collect();
    for name in &present {
        if !LAYOUT.contains(&name.as_str()) && !SIDECARS.contains(&name.as_str()) {
            return Err(fail(p(name), "not a file of an entry"));
        }
    }
    if let Some(l) = limits {
        let mut total = 0u64;
        for name in &present {
            let len = fs::symlink_metadata(dir.join(name))
                .map_err(|e| fail(p(name), io(&e)))?
                .len();
            if len > l.file {
                return Err(fail(p(name), format!("{len} bytes, over {}", l.file)));
            }
            total = total.saturating_add(len);
        }
        if total > l.entry {
            return Err(fail(id, format!("{total} bytes, over {}", l.entry)));
        }
    }
    let record = EntryRecord::from_file(&read(&dir.join(ENTRY)).map_err(|e| fail(p(ENTRY), e))?)
        .map_err(|e| fail(p(ENTRY), e))?;
    if hex(&record.entry_id) != id {
        return Err(fail(id, "the directory is not named by its entry id"));
    }
    let recomputed = entry_id(
        &record.manifest_hash,
        &record.input_hash,
        &record.output_hash,
        &record.results_hash,
    )
    .map_err(|e| fail(p(ENTRY), e.to_string()))?;
    if recomputed != record.entry_id {
        return Err(fail(p(ENTRY), "the entry id does not recompute"));
    }
    let mut expected: BTreeSet<String> = SIDECARS.iter().map(|s| (*s).to_owned()).collect();
    let allowed = form_files(record.form, true);
    for (name, len, hash) in record.files.as_slice() {
        if !allowed.contains(&name.as_str()) {
            return Err(fail(p(ENTRY), format!("lists `{name}`")));
        }
        expected.insert(name.clone());
        let bytes = read(&dir.join(name)).map_err(|e| fail(p(name), e))?;
        if bytes.len() as u64 != *len || blake3(&bytes) != *hash {
            return Err(fail(p(name), "length or BLAKE3 differs from the record"));
        }
    }
    if present != expected {
        return Err(fail(
            id,
            format!("files {present:?}, the record lists {expected:?}"),
        ));
    }
    for required in form_files(record.form, false) {
        if !present.contains(required) {
            return Err(fail(p(required), "missing"));
        }
    }
    let (manifest, manifest_hash) =
        Manifest::from_file(&read(&dir.join(MANIFEST)).map_err(|e| fail(p(MANIFEST), e))?)
            .map_err(|e| fail(p(MANIFEST), e.to_string()))?;
    if manifest_hash != record.manifest_hash {
        return Err(fail(p(MANIFEST), "manifest hash differs from the record"));
    }
    let results = manifest
        .results
        .as_ref()
        .ok_or_else(|| fail(p(MANIFEST), "no results block"))?;
    if results.input_hash != record.input_hash || results.output_hash != record.output_hash {
        return Err(fail(p(ENTRY), "tape hashes differ from the manifest's"));
    }
    if record.form == Form::Full && present.contains(OUTPUTS) != results.outputs_persisted {
        return Err(fail(
            p(OUTPUTS),
            "present exactly when the outputs were persisted",
        ));
    }
    let file_hash = |name: &str| {
        read(&dir.join(name))
            .map(|b| blake3(&b))
            .map_err(|e| fail(p(name), e))
    };
    if record.form != Form::Tapeless && file_hash(INPUTS)? != record.input_hash {
        return Err(fail(p(INPUTS), "BLAKE3 is not input_hash"));
    }
    if record.form == Form::Full
        && results.outputs_persisted
        && file_hash(OUTPUTS)? != record.output_hash
    {
        return Err(fail(p(OUTPUTS), "BLAKE3 is not output_hash"));
    }
    if record.form == Form::Full && file_hash(RESULTS)? != record.results_hash {
        return Err(fail(p(RESULTS), "BLAKE3 is not results_hash"));
    }
    let (role, training_ref, policy_hash) = role_of(&manifest);
    match record.form {
        Form::Full => {}
        Form::Episode if manifest.lockstep.is_none() || role == EvalRole::None => {
            return Err(fail(
                p(ENTRY),
                "an episode entry without an evaluation role",
            ));
        }
        Form::Episode if role == EvalRole::Baseline => {
            return Err(fail(p(ENTRY), "an episode entry of role Baseline"));
        }
        Form::Episode if results.outputs_persisted => {
            return Err(fail(
                p(MANIFEST),
                "an episode entry whose run persisted its outputs",
            ));
        }
        Form::Episode => {}
        Form::Tapeless if manifest.run.tier != Tier::CrossPlatform => {
            return Err(fail(p(ENTRY), "a tapeless entry that is not CrossPlatform"));
        }
        Form::Tapeless if manifest.benchmark.is_none() => {
            return Err(fail(p(ENTRY), "a tapeless entry without a benchmark group"));
        }
        Form::Tapeless => {}
    }
    if manifest.benchmark.is_some() && record.form != Form::Tapeless {
        return Err(fail(
            p(ENTRY),
            "a benchmark group in a form other than tapeless",
        ));
    }
    if record.form != Form::Full {
        // 12.3: the summary decodes and holds frames of slot accounts only
        // (an account with no activity has no frame; `reproduce` compares
        // the summary byte for byte with the one rederived).
        let bytes = read(&dir.join(SUMMARY)).map_err(|e| fail(p(SUMMARY), e))?;
        let slots = summary_accounts(&manifest).map_err(|e| fail(p(MANIFEST), e))?;
        let summaries = xynthex_metrics::results::read_summary(&bytes)
            .map_err(|e| fail(p(SUMMARY), e.to_string()))?;
        if summaries.iter().any(|a| !slots.contains(&a.account)) {
            return Err(fail(
                p(SUMMARY),
                "a frame of an account that is not a slot account",
            ));
        }
    }
    if manifest.run.run_id != record.run_id
        || manifest.run.tier != record.tier
        || role != record.role
        || training_ref != record.training_ref
        || policy_hash != record.policy_hash
        || manifest.build.git_commit != record.git_commit
    {
        return Err(fail(p(ENTRY), "copied fields differ from the manifest"));
    }
    if read(&dir.join(MANIFEST_JSON)).map_err(|e| fail(p(MANIFEST_JSON), e))?
        != manifest.to_json().into_bytes()
    {
        return Err(fail(p(MANIFEST_JSON), "not the JSON of manifest.xm"));
    }
    parse_executions(&read(&dir.join(EXECUTIONS)).map_err(|e| fail(p(EXECUTIONS), e))?)
        .map_err(|e| fail(p(EXECUTIONS), e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10.1: a 16 digit prefix collision, on a forged list of two ids
    /// (two real ids with one prefix cannot be produced).
    #[test]
    fn a_prefix_collision_is_found() {
        let a = format!("{}{}", "ab".repeat(8), "0".repeat(48));
        let b = format!("{}{}", "ab".repeat(8), "1".repeat(48));
        let c = format!("{}{}", "cd".repeat(8), "1".repeat(48));
        assert_eq!(prefix_collision(&a[..16], &[c.clone(), b.clone()]), Some(b));
        assert_eq!(prefix_collision(&a[..16], &[c]), None);
    }

    #[test]
    fn index_names_are_stable() {
        assert_eq!(role_name(EvalRole::NoiseFloor), "noise-floor");
        assert_eq!(tier_name(Tier::CrossPlatform), "cross-platform");
    }
}
