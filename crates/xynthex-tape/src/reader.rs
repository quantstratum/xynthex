//! Reading and verifying a tape (CORE 10.1, 10.3 step 1 and the stream
//! checks that need no core).
//!
//! [`InputReader`] yields the inputs in order and checks that seqs start at
//! 1 and are contiguous and that `(t, class, sub)` never decreases.
//! [`verify`] checks a whole run:
//!
//! 1. the manifest (frames, hash, format) and the core fingerprint
//!    ([`crate::compat::check`]);
//! 2. the index: checkpoint frames, increasing seqs, at multiples of
//!    65 536 except the last, never ahead of the streams. The index is not
//!    hashed, so it is never trusted on its own: every checkpoint is
//!    compared with the hashes computed from the streams, and the first
//!    mismatch names its window ([`TapeError::CheckpointMismatch`]);
//! 3. the inputs and, when persisted, the outputs: frame checksums, order,
//!    output indexes contiguous from 0 per input, no output of an input the
//!    input stream does not hold;
//! 4. for a sealed run, the lengths and hashes of the results. A sealed run
//!    that ends inside a frame is corrupt. With outputs hashed only,
//!    `output_hash` cannot be checked without the core and is reported as
//!    [`OutputCheck::NotVerifiable`], never as verified.
//!
//! An unsealed run (interrupted) reads up to its last complete frame and
//! reports the torn tail. A damaged complete frame is always an error.
//!
//! Matching inputs with the schedule derived from config and checking that
//! each key fits its input kind need the core: XM2-18.

use crate::compat::{self, Conformance};
use crate::error::{Result, TapeError};
use crate::frame::{FrameReader, Next};
use crate::manifest::{FingerprintInput, Manifest};
use crate::records::{Checkpoint, InputHeader, KIND_CHECKPOINT, OutputHeader, split};
use crate::writer::CHECKPOINT_EVERY;
use std::io::Read;
use xynthex_types::Seq;
use xynthex_types::xenc::from_bytes;

/// One input of the tape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRecord {
    /// Its header.
    pub header: InputHeader,
    /// Its kind.
    pub kind: u16,
    /// Its body.
    pub body: Vec<u8>,
}

/// The inputs of a tape, in order, with their running hash.
#[derive(Debug)]
pub struct InputReader<R> {
    frames: FrameReader<R>,
    hasher: blake3::Hasher,
    last: Option<InputHeader>,
    torn_tail: Option<u64>,
}

impl<R: Read> InputReader<R> {
    /// A reader at the start of `inputs.xt`.
    pub fn new(source: R) -> Self {
        Self {
            frames: FrameReader::new(source, "inputs.xt"),
            hasher: blake3::Hasher::new(),
            last: None,
            torn_tail: None,
        }
    }

    /// The next input, or `None` at the end (or at a torn tail, see
    /// [`InputReader::torn_tail`]).
    ///
    /// # Errors
    ///
    /// [`TapeError::Corrupt`], [`TapeError::Xenc`] and
    /// [`TapeError::Order`].
    pub fn next_input(&mut self) -> Result<Option<InputRecord>> {
        let frame = match self.frames.next_frame()? {
            Next::Frame(f) => f,
            Next::End => return Ok(None),
            Next::TornTail { offset } => {
                self.torn_tail = Some(offset);
                return Ok(None);
            }
        };
        let (header, body): (InputHeader, &[u8]) =
            split(frame.payload).map_err(TapeError::xenc("inputs.xt"))?;
        let order = |reason| TapeError::Order {
            file: "inputs.xt",
            seq: header.seq,
            reason,
        };
        let expected = match self.last {
            None => 1,
            Some(h) => h
                .seq
                .get()
                .checked_add(1)
                .ok_or_else(|| order("the seq passes u64::MAX"))?,
        };
        if header.seq.get() != expected {
            return Err(order("the seq is not the next one (seqs start at 1)"));
        }
        if let Some(last) = self.last
            && header.key() < last.key()
        {
            return Err(order("(t, class, sub) decreases"));
        }
        self.hasher.update(frame.bytes);
        let record = InputRecord {
            header,
            kind: frame.kind,
            body: body.to_vec(),
        };
        self.last = Some(header);
        Ok(Some(record))
    }

    /// Bytes of complete inputs read.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.frames.offset()
    }

    /// Inputs read.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.frames.frames()
    }

    /// BLAKE3 of the inputs read.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        *self.hasher.finalize().as_bytes()
    }

    /// Where the file ends inside a frame, if it does.
    #[must_use]
    pub fn torn_tail(&self) -> Option<u64> {
        self.torn_tail
    }

    /// The last input read.
    #[must_use]
    pub fn last(&self) -> Option<InputHeader> {
        self.last
    }
}

/// The byte sources of a run.
#[derive(Debug)]
pub struct Streams<R> {
    /// `manifest.xm`.
    pub manifest: Vec<u8>,
    /// `inputs.xt`.
    pub inputs: R,
    /// `outputs.xt`, when it exists.
    pub outputs: Option<R>,
    /// `index.xt`.
    pub index: R,
}

/// What could be checked of the output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputCheck {
    /// Persisted and equal to the sealed `output_hash`.
    Verified,
    /// Hashed only: `output_hash` can be checked only by replaying the
    /// core.
    NotVerifiable,
    /// The run is not sealed: there is no `output_hash` to compare with.
    Unsealed,
}

/// One stream as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamReport {
    /// Complete frames.
    pub frames: u64,
    /// Bytes of complete frames.
    pub bytes: u64,
    /// BLAKE3 of those bytes.
    pub hash: [u8; 32],
    /// Where the file ends inside a frame (unsealed runs only).
    pub torn_tail: Option<u64>,
}

/// The result of [`verify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The manifest read.
    pub manifest: Manifest,
    /// The manifest hash.
    pub manifest_hash: [u8; 32],
    /// Whether the run can certify.
    pub conformance: Conformance,
    /// Whether the run is sealed.
    pub sealed: bool,
    /// The input stream.
    pub inputs: StreamReport,
    /// The output stream, when persisted.
    pub outputs: Option<StreamReport>,
    /// What could be checked of the outputs.
    pub output_check: OutputCheck,
    /// Checkpoints compared with the streams.
    pub checkpoints: u64,
    /// The last input.
    pub last_seq: Option<Seq>,
}

fn read_index<R: Read>(index: R, sealed: bool) -> Result<Vec<Checkpoint>> {
    const FILE: &str = "index.xt";
    let mut r = FrameReader::new(index, FILE);
    let mut out: Vec<Checkpoint> = Vec::new();
    loop {
        let at = r.offset();
        let corrupt = |reason| TapeError::Corrupt {
            file: FILE,
            offset: at,
            reason,
        };
        let cp: Checkpoint = match r.next_frame()? {
            Next::Frame(f) if f.kind == KIND_CHECKPOINT => {
                from_bytes(f.payload).map_err(TapeError::xenc(FILE))?
            }
            Next::Frame(_) => return Err(corrupt("not a checkpoint frame")),
            Next::End => break,
            Next::TornTail { .. } if sealed => {
                return Err(corrupt("a sealed index ends inside a frame"));
            }
            Next::TornTail { .. } => break,
        };
        if let Some(prev) = out.last() {
            if cp.seq <= prev.seq
                || cp.input_bytes < prev.input_bytes
                || cp.output_bytes < prev.output_bytes
            {
                return Err(corrupt("checkpoints do not increase"));
            }
            if prev.seq.get() % CHECKPOINT_EVERY != 0 {
                return Err(corrupt("a checkpoint off the 65 536 grid is not the last"));
            }
        }
        out.push(cp);
    }
    Ok(out)
}

/// Verifies a run (see the module documentation).
///
/// # Errors
///
/// [`TapeError::Corrupt`], [`TapeError::Incompatible`],
/// [`TapeError::Order`], [`TapeError::CheckpointMismatch`],
/// [`TapeError::Xenc`] and IO errors.
pub fn verify<R: Read>(
    streams: Streams<R>,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<Report> {
    let (manifest, manifest_hash) = Manifest::from_file(&streams.manifest)?;
    let conformance = compat::check(&manifest, running, allow_core_drift)?;
    let results = manifest.results.clone();
    let sealed = results.is_some();
    let persisted = streams.outputs.is_some();
    if let Some(r) = &results
        && r.outputs_persisted != persisted
    {
        return Err(TapeError::Corrupt {
            file: "outputs.xt",
            offset: 0,
            reason: "presence differs from the sealed results",
        });
    }
    let checkpoints = read_index(streams.index, sealed)?;
    if checkpoints
        .iter()
        .any(|c| c.output_offset.is_some() != persisted)
    {
        return Err(TapeError::Corrupt {
            file: "index.xt",
            offset: 0,
            reason: "an output offset does not match the output mode",
        });
    }

    // Inputs.
    let mut inputs = InputReader::new(streams.inputs);
    let mut next_cp = 0;
    while let Some(rec) = inputs.next_input()? {
        if let Some(cp) = checkpoints.get(next_cp)
            && cp.seq == rec.header.seq
        {
            if cp.input_bytes != inputs.bytes() || cp.input_hash != inputs.hash() {
                return Err(TapeError::CheckpointMismatch {
                    file: "inputs.xt",
                    seq: cp.seq,
                });
            }
            next_cp += 1;
        }
    }
    if next_cp != checkpoints.len() {
        return Err(TapeError::Corrupt {
            file: "index.xt",
            offset: 0,
            reason: "a checkpoint is ahead of or off the inputs",
        });
    }
    let last_seq = inputs.last().map(|h| h.seq);
    // The index covers the grid exactly: a checkpoint at every multiple of
    // 65 536 up to the last input, then one at the last input (the seal's).
    // Unsealed, the index may also stop just before either of the last two
    // writes: without the seal's checkpoint (interrupted before the seal,
    // or a seal that failed before its commit point wrote it), and, when
    // the last input is on the grid, without its checkpoint (interrupted
    // between its flush and the index write).
    let last = last_seq.map_or(0, Seq::get);
    let mut full: Vec<u64> = (1..=last / CHECKPOINT_EVERY)
        .map(|k| k * CHECKPOINT_EVERY)
        .collect();
    if !last.is_multiple_of(CHECKPOINT_EVERY) {
        full.push(last);
    }
    let present: Vec<u64> = checkpoints.iter().map(|c| c.seq.get()).collect();
    let covers = if sealed {
        present == full
    } else {
        // Grid only, or grid and the seal's checkpoint, or one short of
        // the grid when the last input is on it.
        let grid = &full[..full.len() - usize::from(!last.is_multiple_of(CHECKPOINT_EVERY))];
        present == full
            || present == grid
            || (last > 0
                && last.is_multiple_of(CHECKPOINT_EVERY)
                && present == grid[..grid.len() - 1])
    };
    if !covers {
        return Err(TapeError::Corrupt {
            file: "index.xt",
            offset: 0,
            reason: "the index does not cover the 65 536 grid exactly",
        });
    }
    if sealed && inputs.torn_tail().is_some() {
        return Err(TapeError::Corrupt {
            file: "inputs.xt",
            offset: inputs.bytes(),
            reason: "a sealed tape ends inside a frame",
        });
    }
    let input_report = StreamReport {
        frames: inputs.count(),
        bytes: inputs.bytes(),
        hash: inputs.hash(),
        torn_tail: inputs.torn_tail(),
    };

    // Outputs.
    let output_report = match streams.outputs {
        None => None,
        Some(source) => Some(verify_outputs(source, &checkpoints, last_seq, sealed)?),
    };

    // Results.
    let output_check = match (&results, output_report) {
        (None, _) => OutputCheck::Unsealed,
        (Some(_), None) => OutputCheck::NotVerifiable,
        (Some(r), Some(o)) => {
            if o.bytes != r.output_bytes || o.hash != r.output_hash {
                return Err(TapeError::Corrupt {
                    file: "outputs.xt",
                    offset: o.bytes,
                    reason: "length or hash differs from the sealed results",
                });
            }
            OutputCheck::Verified
        }
    };
    if let Some(r) = &results {
        let i = &input_report;
        if i.bytes != r.input_bytes
            || i.hash != r.input_hash
            || i.frames != r.input_count
            || last_seq != r.last_seq
            || inputs.last().map(|h| h.t) != r.final_t
        {
            return Err(TapeError::Corrupt {
                file: "inputs.xt",
                offset: i.bytes,
                reason: "length, hash or last input differs from the sealed results",
            });
        }
        if last_seq.is_some() && checkpoints.last().map(|c| c.seq) != last_seq {
            return Err(TapeError::Corrupt {
                file: "index.xt",
                offset: 0,
                reason: "a sealed index does not end at the last input",
            });
        }
    }
    Ok(Report {
        manifest,
        manifest_hash,
        conformance,
        sealed,
        inputs: input_report,
        outputs: output_report,
        output_check,
        checkpoints: u64::try_from(checkpoints.len()).unwrap_or(u64::MAX),
        last_seq,
    })
}

fn verify_outputs<R: Read>(
    source: R,
    checkpoints: &[Checkpoint],
    last_input: Option<Seq>,
    sealed: bool,
) -> Result<StreamReport> {
    const FILE: &str = "outputs.xt";
    let mut r = FrameReader::new(source, FILE);
    let mut hasher = blake3::Hasher::new();
    let mut prev: Option<OutputHeader> = None;
    let mut next_cp = 0;
    let mut torn_tail = None;
    // Compares every checkpoint up to `upto` with the state before the
    // next output.
    let settle = |upto: Option<Seq>,
                  next_cp: &mut usize,
                  bytes: u64,
                  hasher: &blake3::Hasher|
     -> Result<()> {
        while let Some(cp) = checkpoints.get(*next_cp) {
            if upto.is_some_and(|s| cp.seq >= s) {
                break;
            }
            if cp.output_offset != Some(bytes)
                || cp.output_bytes != bytes
                || cp.output_hash != *hasher.finalize().as_bytes()
            {
                return Err(TapeError::CheckpointMismatch {
                    file: FILE,
                    seq: cp.seq,
                });
            }
            *next_cp += 1;
        }
        Ok(())
    };
    loop {
        let frame = match r.next_frame()? {
            Next::Frame(f) => f,
            Next::End => break,
            Next::TornTail { offset } => {
                if sealed {
                    return Err(TapeError::Corrupt {
                        file: FILE,
                        offset,
                        reason: "a sealed tape ends inside a frame",
                    });
                }
                torn_tail = Some(offset);
                break;
            }
        };
        let (h, _): (OutputHeader, &[u8]) = split(frame.payload).map_err(TapeError::xenc(FILE))?;
        let order = |reason| TapeError::Order {
            file: FILE,
            seq: h.seq,
            reason,
        };
        if last_input.is_none_or(|l| h.seq > l) || h.seq.get() == 0 {
            return Err(order(
                "an output of an input the input stream does not hold",
            ));
        }
        let contiguous = match prev {
            Some(p) if p.seq == h.seq => p.out_index.checked_add(1) == Some(h.out_index),
            Some(p) => h.seq > p.seq && h.out_index == 0,
            None => h.out_index == 0,
        };
        if !contiguous {
            return Err(order(
                "output indexes are not contiguous from 0 in seq order",
            ));
        }
        let offset = frame.offset;
        let bytes = frame.bytes.to_vec();
        // Checkpoints of earlier inputs hold everything before this frame.
        settle(Some(h.seq), &mut next_cp, offset, &hasher)?;
        hasher.update(&bytes);
        prev = Some(h);
    }
    let end = r.offset();
    settle(None, &mut next_cp, end, &hasher)?;
    Ok(StreamReport {
        frames: r.frames(),
        bytes: end,
        hash: *hasher.finalize().as_bytes(),
        torn_tail,
    })
}

/// One output frame of `outputs.xt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputRecord {
    /// Its header.
    pub header: OutputHeader,
    /// The frame kind.
    pub kind: u16,
    /// The body after the header.
    pub body: Vec<u8>,
}

/// Reads `outputs.xt` frame by frame. It checks each frame, not the order or
/// the hashes: run [`verify`] first.
pub struct OutputReader<R> {
    frames: FrameReader<R>,
}

impl<R: Read> OutputReader<R> {
    /// A reader at the start of `outputs.xt`.
    pub fn new(source: R) -> Self {
        Self {
            frames: FrameReader::new(source, "outputs.xt"),
        }
    }

    /// The next output, or `None` at the end or at a torn tail.
    ///
    /// # Errors
    ///
    /// [`TapeError::Corrupt`] and [`TapeError::Xenc`].
    pub fn next_output(&mut self) -> Result<Option<OutputRecord>> {
        let frame = match self.frames.next_frame()? {
            Next::Frame(f) => f,
            Next::End | Next::TornTail { .. } => return Ok(None),
        };
        let (header, body): (OutputHeader, &[u8]) =
            split(frame.payload).map_err(TapeError::xenc("outputs.xt"))?;
        Ok(Some(OutputRecord {
            header,
            kind: frame.kind,
            body: body.to_vec(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::put_frame;
    use xynthex_types::SimTime;
    use xynthex_types::xenc::to_bytes;

    #[test]
    fn the_seq_never_wraps() {
        let max = InputHeader {
            seq: Seq(u64::MAX),
            t: SimTime(0),
            class: 0,
            sub: 0,
        };
        let mut file = Vec::new();
        put_frame(&mut file, 1, &to_bytes(&max).unwrap()).unwrap();
        let mut r = InputReader::new(file.as_slice());
        r.last = Some(max);
        assert!(matches!(
            r.next_input(),
            Err(TapeError::Order {
                reason: "the seq passes u64::MAX",
                ..
            })
        ));
    }
}
