//! Record headers of the three streams (CORE 10.1).
//!
//! - An input frame's payload is an [`InputHeader`] followed by the body;
//!   the frame kind is the input kind.
//! - An output frame's payload is an [`OutputHeader`] followed by the body;
//!   the frame kind is the output event kind.
//! - `index.xt` holds [`Checkpoint`] frames of kind [`KIND_CHECKPOINT`].
//!
//! Bodies are opaque here: their owners (core, driver) encode them with
//! `xenc`.

use xynthex_types::xenc::{Decode, Decoder, Encode, XencError};
use xynthex_types::{Seq, SimTime};

/// The frame kind of an index checkpoint.
pub const KIND_CHECKPOINT: u16 = 1;

/// The order key of an input: `(seq, t, class, sub)` (CORE 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputHeader {
    /// Input sequence, from 1, contiguous.
    pub seq: Seq,
    /// Simulated instant.
    pub t: SimTime,
    /// Same-instant class.
    pub class: u8,
    /// Sub-step within class 2, 0 in the other classes.
    pub sub: u8,
}

impl InputHeader {
    /// `(t, class, sub)`, which never decreases from one input to the next.
    #[must_use]
    pub fn key(&self) -> (SimTime, u8, u8) {
        (self.t, self.class, self.sub)
    }
}

impl Encode for InputHeader {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        self.seq.encode(out)?;
        self.t.encode(out)?;
        self.class.encode(out)?;
        self.sub.encode(out)
    }
}

impl Decode for InputHeader {
    const MIN_SIZE: usize = 18;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        Ok(Self {
            seq: Seq::decode(d)?,
            t: SimTime::decode(d)?,
            class: u8::decode(d)?,
            sub: u8::decode(d)?,
        })
    }
}

/// An output's place: the input that produced it and its index among that
/// input's outputs, contiguous from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputHeader {
    /// The input.
    pub seq: Seq,
    /// The output index within the input.
    pub out_index: u32,
}

impl Encode for OutputHeader {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        self.seq.encode(out)?;
        self.out_index.encode(out)
    }
}

impl Decode for OutputHeader {
    const MIN_SIZE: usize = 12;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        Ok(Self {
            seq: Seq::decode(d)?,
            out_index: u32::decode(d)?,
        })
    }
}

/// The state of both streams after the last output of input `seq`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Checkpoint {
    /// The input; a multiple of 65 536, or the last input at the seal.
    pub seq: Seq,
    /// Bytes of `inputs.xt` up to and including that input.
    pub input_bytes: u64,
    /// BLAKE3 of those bytes.
    pub input_hash: [u8; 32],
    /// Bytes of the output stream up to that input's last output; `None`
    /// when outputs are hashed and not persisted.
    pub output_offset: Option<u64>,
    /// Bytes of the output stream hashed so far (persisted or not).
    pub output_bytes: u64,
    /// BLAKE3 of those bytes.
    pub output_hash: [u8; 32],
}

impl Encode for Checkpoint {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), XencError> {
        self.seq.encode(out)?;
        self.input_bytes.encode(out)?;
        self.input_hash.encode(out)?;
        self.output_offset.encode(out)?;
        self.output_bytes.encode(out)?;
        self.output_hash.encode(out)
    }
}

impl Decode for Checkpoint {
    const MIN_SIZE: usize = 8 + 8 + 32 + 1 + 8 + 32;
    fn decode(d: &mut Decoder<'_>) -> Result<Self, XencError> {
        Ok(Self {
            seq: Seq::decode(d)?,
            input_bytes: u64::decode(d)?,
            input_hash: <[u8; 32]>::decode(d)?,
            output_offset: Option::decode(d)?,
            output_bytes: u64::decode(d)?,
            output_hash: <[u8; 32]>::decode(d)?,
        })
    }
}

/// Splits a payload into its decoded header and the body.
pub(crate) fn split<H: Decode>(payload: &[u8]) -> Result<(H, &[u8]), XencError> {
    let mut d = Decoder::new(payload);
    let header = H::decode(&mut d)?;
    let used = payload.len() - d.remaining();
    Ok((header, &payload[used..]))
}
