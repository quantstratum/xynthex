//! Errors of the tape.

use xynthex_types::{Seq, XencError};

/// Errors of writing, reading and checking a tape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TapeError {
    /// A record does not decode.
    #[error("{file}: {source}")]
    Xenc {
        /// The file.
        file: &'static str,
        /// The decoding error.
        source: XencError,
    },
    /// An IO operation failed.
    #[error("{op}: {kind:?}: {message}")]
    Io {
        /// What was being done.
        op: &'static str,
        /// The IO error kind.
        kind: std::io::ErrorKind,
        /// Its message.
        message: String,
    },
    /// A complete frame or file is damaged: a bad length or checksum, a
    /// manifest hash that does not match, an index that contradicts the
    /// streams, or a sealed tape whose length differs from its results.
    /// Never recoverable.
    #[error("{file} is corrupt at byte {offset}: {reason}")]
    Corrupt {
        /// The file.
        file: &'static str,
        /// The byte offset of the damaged frame or field.
        offset: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// An unsealed tape ends inside a frame: the frames before `offset` are
    /// complete and checked.
    #[error("{file} ends inside a frame at byte {offset} after {complete_frames} complete frames")]
    TornTail {
        /// The file.
        file: &'static str,
        /// Where the incomplete frame starts.
        offset: u64,
        /// The complete frames before it.
        complete_frames: u64,
    },
    /// The recorded run is incompatible with the running build (CORE 10.3).
    #[error("incompatible {field}: recorded {recorded}, running {running}")]
    Incompatible {
        /// The manifest field.
        field: String,
        /// Its recorded value.
        recorded: String,
        /// The running value.
        running: String,
    },
    /// A record breaks the order of the tape (CORE 2.2, 10.3).
    #[error("{file}: out of order at seq {seq}: {reason}")]
    Order {
        /// The file.
        file: &'static str,
        /// The input concerned.
        seq: Seq,
        /// The rule.
        reason: &'static str,
    },
    /// A running hash differs from the index checkpoint at `seq`: the first
    /// divergent window is the seqs after the previous checkpoint up to
    /// `seq`.
    #[error("{file} diverges from the index in the window ending at seq {seq}")]
    CheckpointMismatch {
        /// The stream.
        file: &'static str,
        /// The checkpoint.
        seq: Seq,
    },
    /// The writer is used out of protocol: an input is open, or none is.
    #[error("writer misuse: {reason}")]
    Misuse {
        /// The rule.
        reason: &'static str,
    },
    /// A write failed earlier: the writer accepts nothing more and cannot
    /// seal, since its hashes could run ahead of the bytes on disk.
    #[error("the writer is poisoned by an earlier failure")]
    Poisoned,
    /// The tape is sealed.
    #[error("the tape is sealed")]
    Sealed,
}

impl TapeError {
    pub(crate) fn io(op: &'static str, e: &std::io::Error) -> Self {
        Self::Io {
            op,
            kind: e.kind(),
            message: e.to_string(),
        }
    }

    pub(crate) fn xenc(file: &'static str) -> impl Fn(XencError) -> Self {
        move |source| Self::Xenc { file, source }
    }
}

/// Result of the tape.
pub type Result<T> = core::result::Result<T, TapeError>;
