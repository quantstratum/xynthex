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
//! - [`at_pinned_version`], [`frames_at_pinned_version`]: bytes that record
//!   this build's crate version, with it written as [`PINNED_VERSION`], so a
//!   golden that pins them holds across releases.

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

/// The crate version the goldens that record one were pinned at:
/// `schema_9_blocks_are_unchanged` (the agents block's descriptors,
/// CORE 10.2) and `rm2_short_metrics_come_from_the_tape` (the header of
/// `results.xr`, DES-REGISTRY 3.3).
pub const PINNED_VERSION: &str = "0.1.0";

/// `bytes` with every xenc string equal to this build's crate version
/// written as [`PINNED_VERSION`], and how many were rewritten. A release
/// moves the workspace version, so the version a descriptor or a results
/// header records moves with it; the layout those goldens pin does not.
/// Every crate inherits the workspace version, so this test's
/// `CARGO_PKG_VERSION` is the one each of them records.
#[must_use]
pub fn at_pinned_version(bytes: &[u8]) -> (Vec<u8>, usize) {
    use xynthex_types::xenc::to_bytes;
    let built = to_bytes(env!("CARGO_PKG_VERSION")).expect("encode");
    let pinned = to_bytes(PINNED_VERSION).expect("encode");
    let mut out = Vec::with_capacity(bytes.len());
    let (mut i, mut n) = (0, 0);
    while i < bytes.len() {
        if bytes[i..].starts_with(&built) {
            out.extend_from_slice(&pinned);
            i += built.len();
            n += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    (out, n)
}

/// A framed file (CORE 10.1) with its frames of `kind` rewritten by
/// [`at_pinned_version`], each reframed with its length and CRC, and how
/// many strings were rewritten.
#[must_use]
pub fn frames_at_pinned_version(bytes: &[u8], kind: u16) -> (Vec<u8>, usize) {
    use xynthex_tape::frame::{FrameReader, Next, put_frame};
    let mut r = FrameReader::new(bytes, "pinned");
    let (mut out, mut n) = (Vec::with_capacity(bytes.len()), 0);
    loop {
        match r.next_frame().expect("frame") {
            Next::Frame(f) if f.kind == kind => {
                let (payload, k) = at_pinned_version(f.payload);
                n += k;
                put_frame(&mut out, f.kind, &payload).expect("frame");
            }
            Next::Frame(f) => put_frame(&mut out, f.kind, f.payload).expect("frame"),
            Next::End => return (out, n),
            Next::TornTail { offset } => panic!("a torn frame at {offset}"),
        }
    }
}
