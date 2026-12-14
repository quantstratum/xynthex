//! The driver's `diag/driver.jsonl` (`docs/design/gateway.md` section 10):
//! one writer for the pacing component's lines (anchor, lag, overflow) and
//! the ingress side's (admission, dispatch, undispatched, unadmitted),
//! with their content as the slices that emit them define it, plus the
//! `hub_wait` line (XM4-09 calls it) and the `abort` line (`serve`,
//! XM4-16).
//!
//! [`DriverDiag`] is clonable: the paced mode and the ingress each hold a
//! clone, and both write to the one file in the order they run. Nothing
//! written here enters a record or a hash, and a failed write never stops
//! or changes the run: the file disables itself and counts the lost lines
//! ([`DriverDiag::lost`]). Lines are flushed at each lag sample, at the
//! seal and at an abort (gateway.md 10).

use crate::scheduler::ingress::{IngressDiag, IngressLine, ingress_text};
use crate::scheduler::paced::{PacedDiag, PacedLine, WallNanos, paced_text};
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use xynthex_tape::diag::{DRIVER, DiagFile};

/// Why `serve` aborted a run unsealed (the `abort` line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    /// The tape failed; the run is not sealed (CORE 2.3).
    Tape,
    /// The stop did not complete within the stop grace.
    StopGrace,
    /// The process was told to end before the stop was dispatched.
    Signal,
    /// A listener could not be started.
    Listener,
    /// The driver thread could not start, or panicked.
    DriverPanicked,
    /// The run files could not be written.
    RunFiles,
}

impl AbortReason {
    const fn name(self) -> &'static str {
        match self {
            Self::Tape => "tape",
            Self::StopGrace => "stop_grace",
            Self::Signal => "signal",
            Self::Listener => "listener",
            Self::DriverPanicked => "driver_panicked",
            Self::RunFiles => "run_files",
        }
    }
}

/// The writer of `diag/driver.jsonl`.
#[derive(Debug, Clone)]
pub struct DriverDiag {
    file: Arc<Mutex<DiagFile>>,
}

impl DriverDiag {
    /// Creates `diag_dir/driver.jsonl`, its first line naming the
    /// execution. If it cannot be created the writer is disabled and the
    /// run goes on.
    #[must_use]
    pub fn create(diag_dir: &Path, execution_id: &str) -> Self {
        Self::over(DiagFile::create(diag_dir, DRIVER, execution_id))
    }

    /// A writer over `file`.
    #[must_use]
    pub fn over(file: DiagFile) -> Self {
        Self {
            file: Arc::new(Mutex::new(file)),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut DiagFile) -> R) -> R {
        f(&mut self.file.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// As [`Self::with`], but gives up when the lock is held (a write is
    /// blocked on a hung disk): `serve`'s abort path must never wait on
    /// `diag/`.
    fn try_with<R>(&self, f: impl FnOnce(&mut DiagFile) -> R) -> Option<R> {
        match self.file.try_lock() {
            Ok(mut file) => Some(f(&mut file)),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(f(&mut p.into_inner())),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Wall time the driver spent waiting on the full hub queue (XM4-09).
    pub fn hub_wait(&self, wall: WallNanos, waited: WallNanos) {
        self.with(|f| f.line(&json!({"kind": "hub_wait", "wall": wall, "waited": waited})));
    }

    /// The M2 admission aggregates' counters at the seal (ADR 0018
    /// section 4): checks answered from them, and checks that took the full
    /// path, apart from those deferred after a mark or index write.
    /// Diagnostic only.
    pub fn admission(&self, answered: u64, fallbacks: u64, deferred: u64) {
        self.with(|f| {
            f.line(&json!({"kind": "admission_aggregates", "answered": answered, "fallbacks": fallbacks, "deferred": deferred}));
        });
    }

    /// `serve` aborted the run unsealed (XM4-16). Written and flushed only
    /// if the writer is free: an abort never waits on a hung `diag/` disk.
    /// Returns whether the line was written.
    pub fn abort(&self, wall: WallNanos, reason: AbortReason) -> bool {
        self.try_with(|f| {
            f.line(&json!({"kind": "abort", "wall": wall, "reason": reason.name()}));
            f.flush();
        })
        .is_some()
    }

    /// Lines written, if the writer is free.
    #[must_use]
    pub fn written(&self) -> Option<u64> {
        self.try_with(|f| f.written())
    }

    /// Lines lost after a write failure, if the writer is free.
    #[must_use]
    pub fn lost(&self) -> Option<u64> {
        self.try_with(|f| f.lost())
    }
}

/// Flushes at the lag line (at most once per wall second and at the seal)
/// and at the seal's ingress lines; other lines are buffered.
impl PacedDiag for DriverDiag {
    fn line(&mut self, line: PacedLine) {
        let flush = matches!(line, PacedLine::Lag(_));
        let text = paced_text(line);
        self.with(|f| {
            f.text(&text);
            if flush {
                f.flush();
            }
        });
    }
}

impl IngressDiag for DriverDiag {
    fn line(&mut self, line: IngressLine) {
        let flush = matches!(
            line,
            IngressLine::Undispatched { .. } | IngressLine::Unadmitted { .. }
        );
        let text = ingress_text(line);
        self.with(|f| {
            f.text(&text);
            if flush {
                f.flush();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::paced::LagSample;
    use std::io::Write;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::{Duration, Instant};

    /// A writer whose writes block until the test lets them go: a hung
    /// `diag/` disk.
    struct Hung(Receiver<()>);
    impl Write for Hung {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Review F3: with the driver blocked in a `diag/` write, the abort
    /// line, `lost` and `written` return at once instead of waiting.
    #[test]
    fn an_abort_never_waits_on_a_hung_diag_disk() {
        let (release, hung) = channel();
        // The execution line goes through first.
        release.send(()).unwrap();
        let diag = DriverDiag::over(DiagFile::from_writer(Hung(hung), "e"));
        let mut driver = diag.clone();
        let blocked = std::thread::spawn(move || {
            PacedDiag::line(
                &mut driver,
                PacedLine::Lag(LagSample {
                    wall: 1,
                    current: 0,
                    max: 0,
                    late: 0,
                }),
            );
        });
        // Wait until the driver holds the lock.
        let deadline = Instant::now() + Duration::from_secs(10);
        while diag.written().is_some() {
            assert!(Instant::now() < deadline, "the driver never blocked");
            std::thread::sleep(Duration::from_millis(1));
        }
        let start = Instant::now();
        assert!(!diag.abort(2, AbortReason::StopGrace));
        assert_eq!(diag.lost(), None);
        assert!(start.elapsed() < Duration::from_secs(1));
        release.send(()).unwrap();
        blocked.join().unwrap();
        // Free again: the abort line is written (its write released too).
        release.send(()).unwrap();
        assert!(diag.abort(3, AbortReason::StopGrace));
    }
}
