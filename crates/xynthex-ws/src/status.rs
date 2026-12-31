//! The run's phase, its timing and the driver's status as the WS and REST
//! edge shows them (`docs/design/gateway.md` 13.8.1 to 13.8.3; XM8-BE1):
//! the `runStatus` frame, the run times of the `welcome`, `GET
//! /api/v1/run` and the public `GET /api/v1/status`.
//!
//! Nothing here is a record or reaches a hash: the phase is set by `serve`
//! (the composition root), the wall times are readings of the system
//! clock for display, and the driver's status is its non-taped notice
//! (gateway.md 3.3) as the hub keeps it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use xynthex_gateway::hub::HubStatus;
use xynthex_types::{Decimal, SimTime};

use crate::wire::{Digits, Published, Server};

/// The run's phase, as the public status names it ([`names::PHASES`]),
/// ordered as a run goes through them.
///
/// [`names::PHASES`]: crate::wire::names::PHASES
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    /// The edge is up and the driver is not yet taking inputs.
    Starting = 0,
    /// The driver takes inputs.
    Live = 1,
    /// The run has ended and its files are being written: nothing more is
    /// admitted (connections and subscribes get `RunEnded:sealing`).
    Sealing = 2,
    /// The run is sealed (connections and subscribes get `RunEnded`).
    Ended = 3,
}

impl Phase {
    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Live => "live",
            Self::Sealing => "sealing",
            Self::Ended => "ended",
        }
    }

    const fn of(n: u8) -> Self {
        match n {
            0 => Self::Starting,
            1 => Self::Live,
            2 => Self::Sealing,
            _ => Self::Ended,
        }
    }

    /// The refusal reason of a connection or a subscribe in this phase,
    /// `None` while the run takes inputs (gateway.md 13.8.2).
    #[must_use]
    pub const fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Starting | Self::Live => None,
            Self::Sealing => Some(RUN_ENDED_SEALING),
            Self::Ended => Some(RUN_ENDED),
        }
    }
}

/// The reason of a connection or subscribe refused after the run ended.
pub const RUN_ENDED: &str = "RunEnded";
/// The reason of a connection or subscribe refused while the run seals.
pub const RUN_ENDED_SEALING: &str = "RunEnded:sealing";

/// The phase and the wall times `serve` sets, shared with the edge. The
/// phase only moves forward.
#[derive(Debug, Default)]
pub struct RunState {
    phase: AtomicU8,
    /// Unix nanoseconds when the driver started taking inputs, 0 before.
    start_wall: AtomicU64,
    /// Unix nanoseconds when the driver's run ended, 0 before.
    end_wall: AtomicU64,
    /// The run directories the status reads the past runs from
    /// (`docs/design/seal-async.md` 3), when `serve` sets them.
    past: OnceLock<PastRuns>,
    /// What the status shows of them: read off the request path, every
    /// [`PAST_REFRESH`] and at the transitions `serve` knows of.
    past_view: Mutex<Option<PastView>>,
    /// The run holds in `starting` until a past run is verified (the
    /// backlog cap).
    waiting: AtomicBool,
    /// The packages of the run's arbitrageurs, when the run counts them.
    packages: OnceLock<Arc<Packages>>,
    /// What the operator sees of the run (ADR 0033), when it writes it.
    venue: OnceLock<Arc<crate::venue_state::VenueState>>,
}

/// The multi-leg packages of the run's arbitrageurs so far, written by the
/// run and read by the status. Nothing in the run reads them back.
#[derive(Debug, Default)]
pub struct Packages {
    started: AtomicU64,
    executed: AtomicU64,
}

impl Packages {
    /// Sets the counts of the run so far.
    pub fn set(&self, started: u64, executed: u64) {
        self.started.store(started, Ordering::Relaxed);
        self.executed.store(executed, Ordering::Relaxed);
    }

    /// The packages started, and those of them with a fill on every leg.
    #[must_use]
    pub fn get(&self) -> (u64, u64) {
        // Executed first: read so, it is never above the started ones.
        let executed = self.executed.load(Ordering::Relaxed);
        (self.started.load(Ordering::Relaxed).max(executed), executed)
    }
}

/// The file a closed run waits for its verification with.
pub const PENDING: &str = "pending.json";
/// The file a run that failed its verification keeps.
pub const MISMATCH: &str = "mismatch.json";
/// The file a run that could not be verified keeps (its build is not the
/// running one, its inputs do not decode): a terminal state, like a
/// mismatch, never counted against the backlog cap.
pub const UNVERIFIABLE: &str = "unverifiable.json";
/// The sealed manifest's JSON view.
const MANIFEST_JSON: &str = "manifest.json";
/// How often the status re-reads the past runs.
pub const PAST_REFRESH: Duration = Duration::from_secs(2);

/// How far a past run's verification is (`docs/design/seal-async.md` 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    /// Closed, its replay not yet done.
    Verifying,
    /// Sealed: the replay's output hash is the live run's.
    Verified,
    /// The replay's output hash differs: the results are not final.
    Mismatch,
    /// The run could not be verified (`unverifiable.json` says why).
    Unverifiable,
}

impl Verification {
    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Verifying => "verifying",
            Self::Verified => "verified",
            Self::Mismatch => "mismatch",
            Self::Unverifiable => "unverifiable",
        }
    }
}

/// The run before this one, as its directory shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousRun {
    /// Its run id.
    pub run_id: String,
    /// Its verification.
    pub verification: Verification,
    /// Its output hash (hex), once verified.
    pub output_hash: Option<String>,
    /// Why it could not be verified, when unverifiable.
    pub reason: Option<String>,
}

/// What the status shows of the past runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PastView {
    /// The previous run.
    pub previous: Option<PreviousRun>,
    /// The run directories whose verification failed.
    pub mismatches: u64,
    /// The run directories that could not be verified.
    pub unverifiable: u64,
    /// The run directories closed and not yet verified.
    pub pending: usize,
    /// The oldest of them: its run id, the one the verifier takes next.
    pub oldest_pending: Option<String>,
}

/// Where the past runs are: the runs directory and the previous run's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastRuns {
    /// The directory holding every run directory.
    pub runs_dir: PathBuf,
    /// The run directory before this run's, if there is one.
    pub previous: Option<PathBuf>,
}

fn json_file(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A run directory's name, as the entrypoint makes and classes them:
/// `YYYYMMDDTHHMMSSZ`, with `-N` when the name was taken. A copy, a
/// staging directory or `lost+found` is not a run.
fn is_run_name(name: &str) -> bool {
    let (stamp, suffix) = name.split_at_checked(16).unwrap_or((name, "x"));
    let b = stamp.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let stamp_ok = b.len() == 16 && digits(0..8) && b[8] == b'T' && digits(9..15) && b[15] == b'Z';
    let suffix_ok = suffix.is_empty()
        || suffix
            .strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|d| d.is_ascii_digit()));
    stamp_ok && suffix_ok
}

fn str_at(v: &serde_json::Value, path: &[&str]) -> Option<String> {
    path.iter()
        .try_fold(v, |v, k| v.get(*k))
        .and_then(|v| v.as_str().map(str::to_owned))
}

/// A run directory's verification and what it shows, from its files, each
/// read once: `mismatch.json`, then `unverifiable.json`, then
/// `pending.json`, then a sealed `manifest.json`. A verifier commits the
/// manifest before it removes `pending.json`, so a run read in between is
/// verifying or verified, never nothing. `None` for a directory that is
/// none of these (an aborted run).
#[must_use]
pub fn read_run(dir: &Path) -> Option<PreviousRun> {
    let of = |v: &serde_json::Value, verification, reason| {
        Some(PreviousRun {
            run_id: str_at(v, &["runId"])?,
            verification,
            output_hash: None,
            reason,
        })
    };
    if let Some(m) = json_file(&dir.join(MISMATCH)) {
        return of(&m, Verification::Mismatch, None);
    }
    if let Some(u) = json_file(&dir.join(UNVERIFIABLE)) {
        let reason = str_at(&u, &["reason"]);
        return of(&u, Verification::Unverifiable, reason);
    }
    if let Some(p) = json_file(&dir.join(PENDING)) {
        return of(&p, Verification::Verifying, None);
    }
    let m = json_file(&dir.join(MANIFEST_JSON))?;
    if m.get("results").is_none_or(serde_json::Value::is_null) {
        return None;
    }
    Some(PreviousRun {
        run_id: str_at(&m, &["run", "run_id"])?,
        verification: Verification::Verified,
        output_hash: str_at(&m, &["results", "output_hash"]),
        reason: None,
    })
}

/// A run directory's verification ([`read_run`]).
#[must_use]
pub fn verification_of(dir: &Path) -> Option<Verification> {
    if dir.join(MISMATCH).is_file() {
        Some(Verification::Mismatch)
    } else if dir.join(UNVERIFIABLE).is_file() {
        Some(Verification::Unverifiable)
    } else if dir.join(PENDING).is_file() {
        Some(Verification::Verifying)
    } else {
        read_run(dir).map(|p| p.verification)
    }
}

impl PastRuns {
    /// The previous run, `None` without one or when it was aborted.
    #[must_use]
    pub fn previous(&self) -> Option<PreviousRun> {
        read_run(self.previous.as_deref()?)
    }

    fn runs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.runs_dir).map_or_else(
            |_| Vec::new(),
            |entries| {
                entries
                    .filter_map(Result::ok)
                    .filter(|e| e.file_name().to_str().is_some_and(is_run_name))
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            },
        )
    }

    /// The run directories whose verification failed.
    #[must_use]
    pub fn mismatches(&self) -> u64 {
        self.runs()
            .iter()
            .filter(|p| p.join(MISMATCH).is_file())
            .count() as u64
    }

    /// The run directories that could not be verified (and did not fail).
    #[must_use]
    pub fn unverifiable(&self) -> u64 {
        self.runs()
            .iter()
            .filter(|p| verification_of(p) == Some(Verification::Unverifiable))
            .count() as u64
    }

    /// The run directories closed and not yet verified: those with
    /// `pending.json` (the close's commit point) and neither
    /// `mismatch.json` nor `unverifiable.json`. This is what the backlog
    /// cap counts and what a verifier takes.
    #[must_use]
    pub fn pending_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .runs()
            .into_iter()
            .filter(|p| verification_of(p) == Some(Verification::Verifying))
            .collect();
        out.sort();
        out
    }

    /// How many runs [`Self::pending_dirs`] holds.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending_dirs().len()
    }

    /// Everything the status shows, read now.
    #[must_use]
    pub fn view(&self) -> PastView {
        let pending = self.pending_dirs();
        PastView {
            previous: self.previous(),
            mismatches: self.mismatches(),
            unverifiable: self.unverifiable(),
            pending: pending.len(),
            oldest_pending: pending.first().and_then(|d| read_run(d)).map(|p| p.run_id),
        }
    }
}

/// The system clock in Unix nanoseconds, for display only.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

impl RunState {
    /// A run in [`Phase::Starting`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn advance(&self, to: Phase) {
        self.phase.fetch_max(to as u8, Ordering::SeqCst);
    }

    /// The driver takes inputs, from Unix nanoseconds `wall`.
    pub fn set_live(&self, wall: u64) {
        let _ = self
            .start_wall
            .compare_exchange(0, wall, Ordering::SeqCst, Ordering::SeqCst);
        self.advance(Phase::Live);
    }

    /// The driver's run ended at Unix nanoseconds `wall`; the files are
    /// being written.
    pub fn set_sealing(&self, wall: u64) {
        let _ = self
            .end_wall
            .compare_exchange(0, wall, Ordering::SeqCst, Ordering::SeqCst);
        self.advance(Phase::Sealing);
    }

    /// The run is sealed: its files are written. `serve` stops the edges
    /// right after, so this phase is seen for moments only; a run that
    /// aborts unsealed never reaches it.
    pub fn set_ended(&self) {
        self.advance(Phase::Ended);
    }

    /// The phase.
    #[must_use]
    pub fn phase(&self) -> Phase {
        Phase::of(self.phase.load(Ordering::SeqCst))
    }

    /// Sets where the past runs are (once; a second call is ignored),
    /// reads them at once, and re-reads them every [`PAST_REFRESH`] on a
    /// thread of its own while `state` lives: the status never reads a
    /// file on its request path.
    pub fn set_past(state: &Arc<Self>, past: PastRuns) {
        if state.past.set(past).is_err() {
            return;
        }
        state.refresh_past();
        let weak: Weak<Self> = Arc::downgrade(state);
        let spawned = std::thread::Builder::new()
            .name("past-runs".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(PAST_REFRESH);
                    let Some(state) = weak.upgrade() else { return };
                    state.refresh_past();
                }
            });
        if let Err(e) = spawned {
            eprintln!("serve: the past runs are read only at transitions ({e})");
        }
    }

    /// Re-reads the past runs now (a transition: a close, the hold's end).
    pub fn refresh_past(&self) {
        if let Some(past) = self.past.get() {
            let view = past.view();
            *self
                .past_view
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(view);
        }
    }

    /// Where the past runs are, if set.
    #[must_use]
    pub fn past(&self) -> Option<&PastRuns> {
        self.past.get()
    }

    /// What the status shows of the past runs, as last read.
    #[must_use]
    pub fn past_view(&self) -> Option<PastView> {
        self.past_view
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Sets where the run counts its arbitrage packages (once; a second
    /// call is ignored).
    pub fn set_packages(&self, packages: Arc<Packages>) {
        let _ = self.packages.set(packages);
    }

    /// The arbitrage packages started and executed, if the run counts them.
    #[must_use]
    pub fn packages(&self) -> Option<(u64, u64)> {
        self.packages.get().map(|p| p.get())
    }

    /// Sets where the run writes what its operator sees (once; a second call
    /// is ignored).
    pub fn set_venue(&self, venue: Arc<crate::venue_state::VenueState>) {
        let _ = self.venue.set(venue);
    }

    /// What the operator sees of the run, if it writes it.
    #[must_use]
    pub fn venue(&self) -> Option<&crate::venue_state::VenueState> {
        self.venue.get().map(AsRef::as_ref)
    }

    /// The run holds (`true`) or no longer holds for the backlog cap.
    pub fn set_waiting(&self, waiting: bool) {
        self.waiting.store(waiting, Ordering::SeqCst);
    }

    /// The run holds for the backlog cap.
    #[must_use]
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
    }

    /// When the driver started taking inputs, in Unix nanoseconds.
    #[must_use]
    pub fn start_wall(&self) -> Option<u64> {
        Some(self.start_wall.load(Ordering::SeqCst)).filter(|w| *w > 0)
    }

    /// When the driver's run ended, in Unix nanoseconds.
    #[must_use]
    pub fn end_wall(&self) -> Option<u64> {
        Some(self.end_wall.load(Ordering::SeqCst)).filter(|w| *w > 0)
    }
}

/// The run's clock as the edge knows it: the simulated start and planned
/// end, the configured speed, and the shared [`RunState`].
#[derive(Debug, Clone)]
pub struct RunClock {
    /// The run start instant (simulated).
    pub start_t: SimTime,
    /// The planned end instant (simulated): the run ends there unless
    /// stopped first.
    pub end_t: SimTime,
    /// The configured speed factor, until the driver's first status.
    pub k: Published,
    /// The phase and wall times, set by `serve`.
    pub state: Arc<RunState>,
}

impl PartialEq for RunClock {
    fn eq(&self, other: &Self) -> bool {
        self.start_t == other.start_t
            && self.end_t == other.end_t
            && self.k == other.k
            && Arc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for RunClock {}

/// What the edge shows of the run at one reading: the `runStatus` frame,
/// and the fields `/api/v1/run` and `/api/v1/status` add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunView {
    /// The speed factor.
    pub k: Option<Published>,
    /// The driver's current lag, wall nanoseconds.
    pub lag_ns: u64,
    /// Events dispatched late since the start.
    pub late_count: u64,
    /// The hub has read the seal.
    pub sealed: bool,
    /// The phase.
    pub phase: Phase,
    /// The simulated time the run has reached (the last committed input).
    pub t: Option<u64>,
    /// The run start instant (simulated).
    pub start_t: Option<u64>,
    /// The planned end instant (simulated).
    pub end_t: Option<u64>,
    /// When the driver started taking inputs (Unix nanoseconds).
    pub start_wall: Option<u64>,
    /// When the run ended, or, while it runs, the estimate `now + (end_t -
    /// t) / k` (Unix nanoseconds). That is the driver's schedule plus the
    /// current lag: `t` was due at `now - lag` on the anchor's wall map,
    /// so the end is due at `now - lag + (end_t - t) / k` and comes `lag`
    /// later. It is not a check of the lag: `end_wall - now` equals
    /// `(end_t - t) / k` by construction.
    pub end_wall: Option<u64>,
    /// The run before this one and its verification.
    pub previous: Option<PreviousRun>,
    /// The run directories whose verification failed, when known.
    pub verify_mismatch: Option<u64>,
    /// The run directories that could not be verified, when known.
    pub verify_unverifiable: Option<u64>,
    /// What the run waits for before it starts (`"verification"`).
    pub waiting_for: Option<&'static str>,
    /// While it waits: the run id of the run whose verification it waits
    /// for.
    pub waiting_on: Option<String>,
}

impl RunView {
    /// The view from the hub's status (`None` if the hub did not answer),
    /// the clock and whether the hub has been seen sealed, at Unix
    /// nanoseconds `now`.
    #[must_use]
    pub fn of(hub: Option<&HubStatus>, clock: Option<&RunClock>, sealed: bool, now: u64) -> Self {
        let driver = hub.and_then(|h| h.driver);
        let past = clock.and_then(|c| c.state.past_view());
        let waiting =
            clock.is_some_and(|c| c.state.waiting() && c.state.phase() == Phase::Starting);
        let waiting_on = past
            .as_ref()
            .filter(|_| waiting)
            .and_then(|p| p.oldest_pending.clone());
        let sealed = sealed || hub.is_some_and(|h| h.sealed.is_some());
        let mut phase = clock.map_or(Phase::Live, |c| c.state.phase());
        if sealed && phase < Phase::Sealing {
            phase = Phase::Sealing;
        }
        let k = driver
            .map(|d| Published::from(d.k.value()))
            .or_else(|| clock.map(|c| c.k.clone()));
        let start_t = clock.map(|c| c.start_t.0);
        let end_t = clock.map(|c| c.end_t.0);
        let t = hub.and_then(|h| h.t).map(|t| t.0).or(start_t);
        let start_wall = clock.and_then(|c| c.state.start_wall());
        let end_wall = match phase {
            Phase::Starting => None,
            Phase::Sealing | Phase::Ended => clock.and_then(|c| c.state.end_wall()),
            Phase::Live => {
                let k = driver
                    .map(|d| d.k.value())
                    .or_else(|| clock.and_then(|c| c.k.as_str().parse::<Decimal>().ok()));
                match (end_t, t, k) {
                    (Some(end), Some(t), Some(k)) if !k.is_zero() => {
                        let left = Decimal::from(end.saturating_sub(t));
                        (left / k)
                            .trunc()
                            .to_string()
                            .parse::<u64>()
                            .ok()
                            .map(|w| now.saturating_add(w))
                    }
                    _ => None,
                }
            }
        };
        Self {
            k,
            lag_ns: driver.map_or(0, |d| d.lag.current),
            late_count: driver.map_or(0, |d| d.lag.late),
            sealed,
            phase,
            t,
            start_t,
            end_t,
            start_wall,
            end_wall,
            verify_mismatch: past.as_ref().map(|p| p.mismatches),
            verify_unverifiable: past.as_ref().map(|p| p.unverifiable),
            previous: past.and_then(|p| p.previous),
            waiting_for: waiting.then_some("verification"),
            waiting_on,
        }
    }

    /// The `runStatus` frame, once `k` is known.
    #[must_use]
    pub fn frame(&self) -> Option<Server> {
        Some(Server::RunStatus {
            k: self.k.clone()?,
            lag_ns: Digits(self.lag_ns),
            late_count: Digits(self.late_count),
            sealed: self.sealed,
            phase: Some(self.phase.name().to_owned()),
            t: self.t.map(Digits),
            start_t: self.start_t.map(Digits),
            end_t: self.end_t.map(Digits),
            start_wall: self.start_wall.map(Digits),
            end_wall: self.end_wall.map(Digits),
            previous: self.previous.as_ref().map(|p| crate::wire::PreviousRun {
                run_id: p.run_id.clone(),
                verification: p.verification.name().to_owned(),
                output_hash: p.output_hash.clone(),
                reason: p.reason.clone(),
            }),
            verify_mismatch: self.verify_mismatch,
            verify_unverifiable: self.verify_unverifiable,
        })
    }

    /// Whether `other` differs from this view in more than the wall
    /// estimate of the end and the lag: the change a client is told of at
    /// once.
    #[must_use]
    pub fn changed_from(&self, other: &Self) -> bool {
        self.k != other.k
            || self.sealed != other.sealed
            || self.phase != other.phase
            || self.previous != other.previous
            || self.verify_mismatch != other.verify_mismatch
            || self.verify_unverifiable != other.verify_unverifiable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xynthex_driver::scheduler::{DriverStatus, LagSample, Speed};

    fn clock() -> RunClock {
        RunClock {
            start_t: SimTime(1_000),
            end_t: SimTime(1_000 + 20 * 60 * 1_000_000_000),
            k: Published::new("1").unwrap(),
            state: Arc::new(RunState::new()),
        }
    }

    fn hub(t: u64, k: Decimal, lag: u64, late: u64) -> HubStatus {
        HubStatus {
            seq: 9,
            sealed: None,
            driver: Some(DriverStatus {
                lag: LagSample {
                    wall: 0,
                    current: lag,
                    max: lag,
                    late,
                },
                k: Speed::new(k).unwrap(),
            }),
            t: Some(SimTime(t)),
        }
    }

    #[test]
    fn the_phase_only_moves_forward() {
        let s = RunState::new();
        assert_eq!(s.phase(), Phase::Starting);
        assert_eq!(s.start_wall(), None);
        s.set_live(5);
        s.set_live(7);
        assert_eq!((s.phase(), s.start_wall()), (Phase::Live, Some(5)));
        s.set_ended();
        s.set_sealing(9);
        assert_eq!(s.phase(), Phase::Ended);
        assert_eq!(Phase::Sealing.refusal(), Some("RunEnded:sealing"));
        assert_eq!(Phase::Ended.refusal(), Some("RunEnded"));
        assert_eq!(Phase::Live.refusal(), None);
    }

    #[test]
    fn the_view_carries_k_lag_late_and_the_times() {
        let c = clock();
        c.state.set_live(50);
        // Ten minutes in at k = 2: ten simulated minutes left, five wall.
        let t = 1_000 + 10 * 60 * 1_000_000_000;
        let v = RunView::of(
            Some(&hub(t, Decimal::from(2), 300, 4)),
            Some(&c),
            false,
            100,
        );
        assert_eq!(v.k.as_ref().map(Published::as_str), Some("2"));
        assert_eq!((v.lag_ns, v.late_count, v.sealed), (300, 4, false));
        assert_eq!(v.phase, Phase::Live);
        assert_eq!(
            (v.t, v.start_t, v.start_wall),
            (Some(t), Some(1_000), Some(50))
        );
        assert_eq!(v.end_wall, Some(100 + 5 * 60 * 1_000_000_000));
        let json = v.frame().unwrap().to_json();
        let back: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(back["type"], "runStatus");
        assert_eq!(back["k"], "2");
        assert_eq!(back["lagNs"], "300");
        assert_eq!(back["lateCount"], "4");
        assert_eq!(back["sealed"], false);
        assert_eq!(back["phase"], "live");
        assert_eq!(
            back["endT"],
            (1_000_u64 + 20 * 60 * 1_000_000_000).to_string()
        );
    }

    #[test]
    fn before_the_first_status_k_is_the_configured_one_and_a_seal_shows() {
        let c = clock();
        let v = RunView::of(None, Some(&c), false, 0);
        assert_eq!(v.k.as_ref().map(Published::as_str), Some("1"));
        assert_eq!(
            (v.phase, v.end_wall, v.t),
            (Phase::Starting, None, Some(1_000))
        );
        let mut h = hub(2_000, Decimal::ONE, 0, 0);
        h.sealed = Some(xynthex_driver::scheduler::RunResults {
            end: xynthex_driver::scheduler::RunEnd::Completed { last_seq: 9 },
            last_seq: 9,
            final_t: Some(SimTime(2_000)),
        });
        c.state.set_live(1);
        let v = RunView::of(Some(&h), Some(&c), false, 0);
        assert!(v.sealed);
        assert_eq!(v.phase, Phase::Sealing);
        assert!(v.changed_from(&RunView::of(None, Some(&c), false, 0)));
        // No clock and no status: nothing to send yet.
        assert_eq!(RunView::of(None, None, false, 0).frame(), None);
    }
}
