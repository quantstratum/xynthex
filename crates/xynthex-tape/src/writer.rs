//! The tape writer (CORE 10.1 with the bench-1 section 5 proposal).
//!
//! - **Append before apply.** The driver calls [`TapeWriter::begin_input`]
//!   before the core applies an input, then [`TapeWriter::append_output`]
//!   for each output in order, then [`TapeWriter::end_input`]. Seqs start
//!   at 1 and are contiguous; `t` and `(t, class, sub)` never decrease;
//!   output indexes are assigned here, contiguous from 0.
//! - **Staging.** Frames are staged in 64 KiB chunks. A flush writes the
//!   input chunk, then the output chunk; only after a chunk is written are
//!   its bytes added to the running hash, so a hash never covers bytes that
//!   failed to reach the sink. The hash equals a frame by frame hash.
//! - **Checkpoints.** After the last output of every input whose seq is a
//!   multiple of [`CHECKPOINT_EVERY`] (at its `end_input`), both streams are
//!   flushed and a [`Checkpoint`] is written to the index. The seal writes a
//!   last one for the last input.
//! - **Poisoning.** After any failed write the writer refuses everything,
//!   the seal included.
//! - **Durability.** Without `durable`, data reaches the OS and nothing
//!   calls `fsync`: an interrupted run loses at most the staged chunks and
//!   whatever the OS had not written. With `durable`, every flush syncs.

use crate::error::{Result, TapeError};
use crate::frame::put_frame;
use crate::records::{Checkpoint, InputHeader, KIND_CHECKPOINT, OutputHeader};
use std::io::Write;
use xynthex_types::xenc::to_bytes;
use xynthex_types::{Seq, SimTime};

/// Staging chunk size.
pub const CHUNK: usize = 64 * 1024;

/// Seqs between index checkpoints.
pub const CHECKPOINT_EVERY: u64 = 65_536;

/// A byte sink of the writer.
pub trait Sink: Write {
    /// Makes written data durable (`fsync`); a no-op by default.
    ///
    /// # Errors
    ///
    /// IO errors.
    fn sync(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink for std::fs::File {
    fn sync(&mut self) -> std::io::Result<()> {
        self.sync_data()
    }
}

impl Sink for Vec<u8> {}

/// Whether outputs are written or only hashed (CORE 10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputMode {
    /// `outputs.xt` is written.
    Persist,
    /// Outputs are hashed; only `output_hash` and the index keep them.
    HashOnly,
}

/// One stream: its sink (none when hashed only), the staged chunk, the
/// hash and length of what reached the sink.
struct Stream<S> {
    sink: Option<S>,
    staged: Vec<u8>,
    hasher: blake3::Hasher,
    len: u64,
}

impl<S: Sink> Stream<S> {
    fn new(sink: Option<S>) -> Self {
        Self {
            sink,
            staged: Vec::with_capacity(CHUNK),
            hasher: blake3::Hasher::new(),
            len: 0,
        }
    }

    fn flush(&mut self, durable: bool) -> std::io::Result<()> {
        if self.staged.is_empty() {
            return Ok(());
        }
        if let Some(sink) = self.sink.as_mut() {
            sink.write_all(&self.staged)?;
            sink.flush()?;
            if durable {
                sink.sync()?;
            }
        }
        self.hasher.update(&self.staged);
        self.len = self.len.saturating_add(self.staged.len() as u64);
        self.staged.clear();
        Ok(())
    }

    fn hash(&self) -> [u8; 32] {
        *self.hasher.finalize().as_bytes()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    InputOpen,
    Poisoned,
    Sealed,
}

/// What a sealed tape holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SealSummary {
    /// The last input, if any.
    pub last_seq: Option<Seq>,
    /// Inputs written.
    pub input_count: u64,
    /// The last input's instant, if any.
    pub final_t: Option<SimTime>,
    /// BLAKE3 of `inputs.xt`.
    pub input_hash: [u8; 32],
    /// BLAKE3 of the output stream.
    pub output_hash: [u8; 32],
    /// Length of `inputs.xt`.
    pub input_bytes: u64,
    /// Length of the output stream (persisted or not).
    pub output_bytes: u64,
}

/// The writer of the input, output and index streams.
pub struct TapeWriter<S: Sink> {
    inputs: Stream<S>,
    outputs: Stream<S>,
    index: S,
    durable: bool,
    state: State,
    last: Option<InputHeader>,
    next_out: u32,
    input_count: u64,
    checkpointed: Option<Seq>,
}

impl<S: Sink> core::fmt::Debug for TapeWriter<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TapeWriter")
            .field("state", &self.state)
            .field("last", &self.last)
            .field("input_count", &self.input_count)
            .finish_non_exhaustive()
    }
}

impl<S: Sink> TapeWriter<S> {
    /// A writer on empty sinks. `outputs` is `None` for
    /// [`OutputMode::HashOnly`].
    pub fn new(inputs: S, outputs: Option<S>, index: S, durable: bool) -> Self {
        Self {
            inputs: Stream::new(Some(inputs)),
            outputs: Stream::new(outputs),
            index,
            durable,
            state: State::Idle,
            last: None,
            next_out: 0,
            input_count: 0,
            checkpointed: None,
        }
    }

    /// Whether outputs are written.
    #[must_use]
    pub fn output_mode(&self) -> OutputMode {
        if self.outputs.sink.is_some() {
            OutputMode::Persist
        } else {
            OutputMode::HashOnly
        }
    }

    fn ready(&self, want: State) -> Result<()> {
        match self.state {
            State::Poisoned => Err(TapeError::Poisoned),
            State::Sealed => Err(TapeError::Sealed),
            s if s == want => Ok(()),
            State::InputOpen => Err(TapeError::Misuse {
                reason: "an input is open",
            }),
            _ => Err(TapeError::Misuse {
                reason: "no input is open",
            }),
        }
    }

    /// Runs a fallible step; a failure poisons the writer.
    fn guard<T>(&mut self, step: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let out = step(self);
        if out.is_err() {
            self.state = State::Poisoned;
        }
        out
    }

    /// Appends an input, before the core applies it.
    ///
    /// # Errors
    ///
    /// [`TapeError::Misuse`] if an input is open, [`TapeError::Order`] if
    /// the seq is not the next one or the key decreases, and IO errors
    /// (which poison the writer).
    pub fn begin_input(&mut self, header: InputHeader, kind: u16, body: &[u8]) -> Result<()> {
        self.ready(State::Idle)?;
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
        let mut payload = to_bytes(&header).map_err(TapeError::xenc("inputs.xt"))?;
        payload.extend_from_slice(body);
        put_frame(&mut self.inputs.staged, kind, &payload)?;
        self.last = Some(header);
        self.next_out = 0;
        self.state = State::InputOpen;
        if self.inputs.staged.len() >= CHUNK {
            self.guard(Self::flush)?;
        }
        Ok(())
    }

    /// Appends the next output of the open input; returns its index.
    ///
    /// # Errors
    ///
    /// [`TapeError::Misuse`] if no input is open, and IO errors.
    pub fn append_output(&mut self, kind: u16, body: &[u8]) -> Result<u32> {
        self.ready(State::InputOpen)?;
        let seq = self.last.map_or(Seq(0), |h| h.seq);
        let out_index = self.next_out;
        // Checked before anything is staged, so an error leaves no frame.
        let next = out_index.checked_add(1).ok_or(TapeError::Misuse {
            reason: "more than u32::MAX outputs for one input",
        })?;
        let mut payload =
            to_bytes(&OutputHeader { seq, out_index }).map_err(TapeError::xenc("outputs.xt"))?;
        payload.extend_from_slice(body);
        put_frame(&mut self.outputs.staged, kind, &payload)?;
        self.next_out = next;
        if self.outputs.staged.len() >= CHUNK {
            self.guard(Self::flush)?;
        }
        Ok(out_index)
    }

    /// Closes the open input after its last output; writes a checkpoint
    /// after every [`CHECKPOINT_EVERY`] seqs.
    ///
    /// # Errors
    ///
    /// [`TapeError::Misuse`] if no input is open, and IO errors.
    pub fn end_input(&mut self) -> Result<()> {
        self.ready(State::InputOpen)?;
        self.state = State::Idle;
        self.input_count = self.input_count.saturating_add(1);
        if let Some(last) = self.last
            && last.seq.get() % CHECKPOINT_EVERY == 0
        {
            self.guard(|w| w.checkpoint(last.seq))?;
        }
        Ok(())
    }

    /// Flushes the input chunk, then the output chunk.
    fn flush(&mut self) -> Result<()> {
        self.inputs
            .flush(self.durable)
            .map_err(|e| TapeError::io("write inputs.xt", &e))?;
        self.outputs
            .flush(self.durable)
            .map_err(|e| TapeError::io("write outputs.xt", &e))
    }

    fn checkpoint(&mut self, seq: Seq) -> Result<()> {
        self.flush()?;
        let cp = Checkpoint {
            seq,
            input_bytes: self.inputs.len,
            input_hash: self.inputs.hash(),
            output_offset: self.outputs.sink.is_some().then_some(self.outputs.len),
            output_bytes: self.outputs.len,
            output_hash: self.outputs.hash(),
        };
        let mut frame = Vec::new();
        put_frame(
            &mut frame,
            KIND_CHECKPOINT,
            &to_bytes(&cp).map_err(TapeError::xenc("index.xt"))?,
        )?;
        let durable = self.durable;
        let io = |e: std::io::Error| TapeError::io("write index.xt", &e);
        self.index.write_all(&frame).map_err(io)?;
        self.index.flush().map_err(io)?;
        if durable {
            self.index.sync().map_err(io)?;
        }
        self.checkpointed = Some(seq);
        Ok(())
    }

    /// Flushes everything, writes the last checkpoint and seals the
    /// streams.
    ///
    /// # Errors
    ///
    /// [`TapeError::Misuse`] if an input is open, [`TapeError::Poisoned`]
    /// after an earlier failure, and IO errors.
    pub fn seal(&mut self) -> Result<SealSummary> {
        self.ready(State::Idle)?;
        self.guard(|w| {
            w.flush()?;
            if let Some(last) = w.last
                && w.checkpointed != Some(last.seq)
            {
                w.checkpoint(last.seq)?;
            }
            Ok(())
        })?;
        self.state = State::Sealed;
        Ok(SealSummary {
            last_seq: self.last.map(|h| h.seq),
            input_count: self.input_count,
            final_t: self.last.map(|h| h.t),
            input_hash: self.inputs.hash(),
            output_hash: self.outputs.hash(),
            input_bytes: self.inputs.len,
            output_bytes: self.outputs.len,
        })
    }

    /// The sinks, after sealing (for tests and in-memory runs).
    #[must_use]
    pub fn into_sinks(self) -> (Option<S>, Option<S>, S) {
        (self.inputs.sink, self.outputs.sink, self.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seq_never_wraps() {
        let mut w = TapeWriter::new(Vec::new(), None, Vec::new(), false);
        let max = InputHeader {
            seq: Seq(u64::MAX),
            t: SimTime(0),
            class: 0,
            sub: 0,
        };
        w.last = Some(max);
        assert!(matches!(
            w.begin_input(max, 1, b""),
            Err(TapeError::Order {
                reason: "the seq passes u64::MAX",
                ..
            })
        ));
    }
}
