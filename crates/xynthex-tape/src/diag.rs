//! The `diag/` side file (CORE 10.1; `docs/design/gateway.md` section 10).
//!
//! `diag/` is a directory in the run directory. Nothing in it enters a
//! hash, replay never opens it, and deleting it changes no result
//! **(contract)**. Each file is JSON lines, one object per line with a
//! `kind` field, and has one writer; `config.json` is one object.
//!
//! [`DiagFile`] is that writer for one file. It never fails the caller: a
//! failed create or write disables it, every line from then on is counted
//! as lost, and [`DiagFile::lost`] reports the count (`serve` prints it and
//! puts it in the seal notice, XM4-16). The first line of every file names
//! the execution (`ExecutionId`, CORE 7.1), so a `diag/` belongs to one
//! execution.
//!
//! Lines are buffered and flushed when the caller asks
//! ([`DiagFile::flush`]): the driver flushes at each lag sample, at the
//! seal and at an abort, so a crash loses at most about a second of lines.
//! A write that fails halfway leaves a truncated last line: readers must
//! tolerate one.
//!
//! Only this generic writer is here. The typed lines live with their
//! writers, outside the crates whose source trees the core fingerprint
//! covers (CORE 10.2): the driver's and the gateway's vocabulary are in
//! `xynthex_driver::diag`, so a change to a diag format never changes the
//! fingerprint.

use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

/// The directory name in the run directory.
pub const DIAG: &str = "diag";
/// The driver's file.
pub const DRIVER: &str = "driver.jsonl";
/// The gateway's file.
pub const GATEWAY: &str = "gateway.jsonl";
/// `serve`'s configuration at start.
pub const CONFIG: &str = "config.json";

/// A wall reading in nanoseconds of a monotonic counter. It never enters a
/// record or a hash.
pub type Wall = u64;

/// One `diag/` file: JSON lines, never failing its caller.
pub struct DiagFile {
    out: Option<Box<dyn Write + Send>>,
    /// The writer failed (at create or at a write): lines are lost.
    failed: bool,
    lost: u64,
    written: u64,
    /// Lines written since the last flush: lost too if the flush fails.
    unflushed: u64,
}

impl std::fmt::Debug for DiagFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiagFile")
            .field("enabled", &self.out.is_some())
            .field("written", &self.written)
            .field("lost", &self.lost)
            .finish()
    }
}

impl DiagFile {
    /// Creates `diag_dir/name` (and `diag_dir` if needed) and writes the
    /// execution line. A failure leaves the writer disabled, with the
    /// execution line counted as lost.
    #[must_use]
    pub fn create(diag_dir: &Path, name: &str, execution_id: &str) -> Self {
        let file = fs::create_dir_all(diag_dir)
            .and_then(|()| File::create(diag_dir.join(name)))
            .map(|f| Box::new(BufWriter::new(f)) as Box<dyn Write + Send>);
        Self::start(file.ok(), execution_id)
    }

    /// A writer over `out`, for tests and other sinks.
    #[must_use]
    pub fn from_writer(out: impl Write + Send + 'static, execution_id: &str) -> Self {
        Self::start(Some(Box::new(out)), execution_id)
    }

    /// A writer that writes nothing and loses nothing: no `diag/`.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            out: None,
            failed: false,
            lost: 0,
            written: 0,
            unflushed: 0,
        }
    }

    fn start(out: Option<Box<dyn Write + Send>>, execution_id: &str) -> Self {
        let mut file = Self {
            failed: out.is_none(),
            out,
            lost: 0,
            written: 0,
            unflushed: 0,
        };
        file.line(&json!({"kind": "execution", "execution_id": execution_id}));
        file
    }

    /// Writes one line, an object with a `kind` field. After a failure
    /// the writer is disabled and the line is counted as lost.
    pub fn line(&mut self, value: &Value) {
        self.text(&value.to_string());
    }

    /// Writes one line already in JSON text: a single object with a
    /// `kind` field and no newline. The driver's lines come formatted.
    pub fn text(&mut self, text: &str) {
        let Some(out) = self.out.as_mut() else {
            if self.failed {
                self.lost = self.lost.saturating_add(1);
            }
            return;
        };
        let mut line = String::with_capacity(text.len() + 1);
        line.push_str(text);
        line.push('\n');
        if out.write_all(line.as_bytes()).is_ok() {
            self.written = self.written.saturating_add(1);
            self.unflushed = self.unflushed.saturating_add(1);
        } else {
            // The lines written before were accepted by the writer.
            self.unflushed = 0;
            self.fail(1);
        }
    }

    /// Flushes the buffered lines. A failed flush disables the writer and
    /// counts the lines since the previous flush as lost.
    pub fn flush(&mut self) {
        let Some(out) = self.out.as_mut() else {
            return;
        };
        if out.flush().is_ok() {
            self.unflushed = 0;
        } else {
            self.fail(0);
        }
    }

    fn fail(&mut self, this_line: u64) {
        self.out = None;
        self.failed = true;
        self.written = self.written.saturating_sub(self.unflushed);
        self.lost = self
            .lost
            .saturating_add(self.unflushed)
            .saturating_add(this_line);
        self.unflushed = 0;
    }

    /// Lines written.
    #[must_use]
    pub const fn written(&self) -> u64 {
        self.written
    }

    /// Lines lost after a failure (0 while the writer works).
    #[must_use]
    pub const fn lost(&self) -> u64 {
        self.lost
    }

    /// True while the writer works.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.out.is_some()
    }
}

impl Drop for DiagFile {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Fails every write after `ok` writes.
    struct Failing {
        ok: usize,
    }
    impl Write for Failing {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.ok == 0 {
                return Err(std::io::Error::other("disk full"));
            }
            self.ok -= 1;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Accepts writes, fails every flush.
    struct FailingFlush;
    impl Write for FailingFlush {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("disk gone"))
        }
    }

    fn lines(s: &Shared) -> Vec<Value> {
        String::from_utf8(s.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn the_first_line_names_the_execution() {
        let out = Shared::default();
        let mut f = DiagFile::from_writer(out.clone(), "e-1");
        f.line(&json!({"kind": "x"}));
        let l = lines(&out);
        assert_eq!(l[0], json!({"kind": "execution", "execution_id": "e-1"}));
        assert_eq!((f.written(), f.lost()), (2, 0));
    }

    #[test]
    fn a_failed_write_disables_the_writer_and_counts_lost_lines() {
        let mut f = DiagFile::from_writer(Failing { ok: 2 }, "e");
        for _ in 0..5 {
            f.line(&json!({"kind": "x"}));
        }
        assert!(!f.is_enabled());
        assert_eq!(f.written(), 2);
        assert_eq!(f.lost(), 4);
        // A failed flush loses the lines buffered since the last one.
        let mut h = DiagFile::from_writer(FailingFlush, "e");
        h.line(&json!({"kind": "x"}));
        assert_eq!((h.written(), h.lost()), (2, 0));
        h.flush();
        assert_eq!((h.written(), h.lost(), h.is_enabled()), (0, 2, false));
        // A directory that cannot be made: disabled from the start.
        let dir = std::env::temp_dir().join("xynthex-diag-file-not-dir");
        let _ = fs::remove_dir_all(&dir);
        fs::write(&dir, b"a file").unwrap();
        let mut g = DiagFile::create(&dir.join("sub"), DRIVER, "e");
        g.line(&json!({"kind": "x"}));
        assert_eq!((g.is_enabled(), g.lost()), (false, 2));
        let _ = fs::remove_file(&dir);
        let mut none = DiagFile::none();
        none.line(&json!({"kind": "x"}));
        assert_eq!(none.lost(), 0);
    }
}
