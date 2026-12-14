//! Shared test helpers for run directories and the `xynthex` command
//! (test hygiene).
//!
//! - [`RunDir`]: a run directory under `CARGO_TARGET_TMPDIR` named by the
//!   test and the process id, so two cargo processes on one target dir
//!   (debug and release, or two concurrent runs) never write the same
//!   directory; it is removed when dropped.
//! - [`fingerprint_guard`]: a spawned `xynthex` that refuses a run with an
//!   `Incompatible` core fingerprint was built from another source state
//!   than this test binary (another build in the same target dir during the
//!   run); the test fails saying so, instead of looking like a replay
//!   defect.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Output;

/// A run directory unique to this process and test, removed on drop.
#[derive(Debug)]
pub struct RunDir(PathBuf);

impl RunDir {
    /// The directory for `name`, emptied.
    #[must_use]
    pub fn new(name: &str) -> Self {
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    /// Its path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl std::ops::Deref for RunDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for RunDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<std::ffi::OsStr> for RunDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.as_os_str()
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fails with an explicit message when a spawned `xynthex` refused the run
/// for an `Incompatible` core fingerprint; returns `out` otherwise.
#[must_use]
pub fn fingerprint_guard(out: Output) -> Output {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !(stderr.contains("Incompatible") && stderr.contains("core_fingerprint")),
        "the spawned `xynthex` was built from another source state than this test \
         binary (rebuilt in the same target dir during the run); rerun without \
         concurrent builds in this target dir: {stderr}"
    );
    out
}
