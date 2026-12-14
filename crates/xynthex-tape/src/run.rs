//! A run directory (CORE 10.1): `manifest.xm` (with the `manifest.json`
//! view beside it), `inputs.xt`, `outputs.xt` (when persisted) and
//! `index.xt`.
//!
//! The manifest is written when the run is created, without results, and
//! replaced at the seal by the manifest with results. Both writes go to a
//! temporary file that is then renamed over `manifest.xm`, so a crash
//! leaves either the old manifest or the new one, never a partial one.
//!
//! The rename of `manifest.xm` is the commit point of the seal and its last
//! fallible step: the JSON view is written before it. An error leaves the
//! run unsealed on disk; once the rename succeeds, the seal never returns an
//! error. With `durable`, the temporary file is synced before the rename
//! and the directory after it; a failure of that last sync is reported in
//! [`Sealed::not_durable`], since the seal is already published.

use crate::error::{Result, TapeError};
use crate::manifest::FingerprintInput;
use crate::manifest::{EndReason, LockstepOutcome, Manifest, Results};
use crate::reader::{self, Report, Streams};
use crate::writer::{OutputMode, TapeWriter};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};

/// `manifest.xm`.
pub const MANIFEST: &str = "manifest.xm";
/// The JSON view of the manifest (not authoritative).
pub const MANIFEST_JSON: &str = "manifest.json";
/// `inputs.xt`.
pub const INPUTS: &str = "inputs.xt";
/// `outputs.xt`.
pub const OUTPUTS: &str = "outputs.xt";
/// `index.xt`.
pub const INDEX: &str = "index.xt";

fn io(op: &'static str) -> impl Fn(std::io::Error) -> TapeError {
    move |e| TapeError::io(op, &e)
}

/// Writes `bytes` to `dir/name.tmp` (synced when `durable`) and renames it
/// over `dir/name`. The rename is the last fallible step.
fn replace(dir: &Path, name: &str, bytes: &[u8], durable: bool) -> Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut f = File::create(&tmp).map_err(io("create a temporary manifest"))?;
    f.write_all(bytes)
        .map_err(io("write a temporary manifest"))?;
    if durable {
        f.sync_all().map_err(io("sync a temporary manifest"))?;
    }
    drop(f);
    fs::rename(&tmp, dir.join(name)).map_err(io("rename the manifest"))
}

fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(io("sync the run directory"))
}

/// Writes the JSON view, then `manifest.xm` (the commit point). Returns
/// the failure of the directory sync after the commit point, if any.
fn write_manifest(dir: &Path, manifest: &Manifest, durable: bool) -> Result<Option<TapeError>> {
    let (bytes, _) = manifest.to_file()?;
    replace(dir, MANIFEST_JSON, manifest.to_json().as_bytes(), durable)?;
    replace(dir, MANIFEST, &bytes, durable)?;
    Ok(if durable { sync_dir(dir).err() } else { None })
}

/// A sealed run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The manifest with results, as published.
    pub manifest: Manifest,
    /// With `durable`, the failure to sync the directory after the
    /// manifest was renamed: the seal is published, but its rename may not
    /// survive a crash.
    pub not_durable: Option<TapeError>,
}

/// A run being written.
#[derive(Debug)]
pub struct RunWriter {
    dir: PathBuf,
    manifest: Manifest,
    tape: TapeWriter<File>,
    durable: bool,
    /// The results once the streams are sealed, until the manifest holding
    /// them is published.
    pending: Option<Results>,
    /// The published seal.
    published: Option<Sealed>,
}

impl RunWriter {
    /// Creates `dir` (its parent must exist, `dir` must not) and writes the
    /// manifest without results. With `durable`, the parent is synced after
    /// the directory is created, and the directory after its files are.
    ///
    /// # Errors
    ///
    /// [`TapeError::Misuse`] if the manifest already has results, and IO
    /// errors (an existing directory included).
    pub fn create(dir: &Path, manifest: Manifest, mode: OutputMode, durable: bool) -> Result<Self> {
        if manifest.results.is_some() {
            return Err(TapeError::Misuse {
                reason: "a new run's manifest has no results",
            });
        }
        fs::create_dir(dir).map_err(io("create the run directory"))?;
        if durable {
            sync_dir(dir.parent().unwrap_or_else(|| Path::new(".")))?;
        }
        if let Some(e) = write_manifest(dir, &manifest, durable)? {
            return Err(e);
        }
        let open = |name: &str| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(name))
                .map_err(io("create a tape file"))
        };
        let inputs = open(INPUTS)?;
        let outputs = match mode {
            OutputMode::Persist => Some(open(OUTPUTS)?),
            OutputMode::HashOnly => None,
        };
        let index = open(INDEX)?;
        if durable {
            sync_dir(dir)?;
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            manifest,
            tape: TapeWriter::new(inputs, outputs, index, durable),
            durable,
            pending: None,
            published: None,
        })
    }

    /// The tape writer.
    pub fn tape(&mut self) -> &mut TapeWriter<File> {
        &mut self.tape
    }

    /// Seals the streams, then publishes the manifest holding the results.
    ///
    /// Retrying is safe and only repeats what failed: once the streams are
    /// sealed they are never written again, and a retry only publishes the
    /// manifest (with the end reason of the first call). After the manifest
    /// is published, a call returns the same [`Sealed`].
    ///
    /// # Errors
    ///
    /// As [`TapeWriter::seal`] (a poisoned writer cannot seal), and IO
    /// errors of the JSON view and of the manifest up to its rename; on
    /// error the run is unsealed on disk.
    pub fn seal(&mut self, end: EndReason) -> Result<Sealed> {
        self.seal_with(end, None)
    }

    /// As [`Self::seal`], with the lockstep results of a run with
    /// controlled agents (`docs/design/lockstep.md` 8).
    ///
    /// # Errors
    ///
    /// As [`Self::seal`].
    pub fn seal_with(
        &mut self,
        end: EndReason,
        lockstep: Option<LockstepOutcome>,
    ) -> Result<Sealed> {
        if let Some(sealed) = &self.published {
            return Ok(sealed.clone());
        }
        if self.pending.is_none() {
            let persisted = self.tape.output_mode() == OutputMode::Persist;
            let s = self.tape.seal()?;
            self.pending = Some(Results {
                last_seq: s.last_seq,
                input_count: s.input_count,
                final_t: s.final_t,
                input_hash: s.input_hash,
                output_hash: s.output_hash,
                input_bytes: s.input_bytes,
                output_bytes: s.output_bytes,
                outputs_persisted: persisted,
                end,
                lockstep,
            });
        }
        let mut manifest = self.manifest.clone();
        manifest.results.clone_from(&self.pending);
        let not_durable = write_manifest(&self.dir, &manifest, self.durable)?;
        let sealed = Sealed {
            manifest,
            not_durable,
        };
        self.published = Some(sealed.clone());
        Ok(sealed)
    }
}

/// Verifies the run in `dir` ([`reader::verify`]).
///
/// # Errors
///
/// As [`reader::verify`], and IO errors.
pub fn verify_dir(
    dir: &Path,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<Report> {
    let manifest = fs::read(dir.join(MANIFEST)).map_err(io("read the manifest"))?;
    let open = |name: &str| {
        File::open(dir.join(name))
            .map(BufReader::new)
            .map_err(io("open a tape file"))
    };
    let outputs = if dir.join(OUTPUTS).exists() {
        Some(open(OUTPUTS)?)
    } else {
        None
    };
    reader::verify(
        Streams {
            manifest,
            inputs: open(INPUTS)?,
            outputs,
            index: open(INDEX)?,
        },
        running,
        allow_core_drift,
    )
}
