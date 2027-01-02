//! The core checkpoint, `checkpoint.xc` (XM9 M2; `docs/design/checkpoint.md`): every class A field of the
//! venue, encoded at an instant boundary, so a venue restored from it
//! continues exactly as the one that wrote it.
//!
//! # Format
//!
//! A framed file in the tape framing (`xynthex_tape::frame`, CORE 10.1),
//! every body `xenc`:
//!
//! 1. the header ([`KIND_HEADER`]): [`CheckpointHeader`], schema first;
//! 2. one frame per component, in this order: venue scalars, grid state,
//!    sessions, triggers, order table, router slots, one frame per live
//!    book (its resting orders in priority order), ledger, reference,
//!    funding, gate;
//! 3. the trailer ([`KIND_TRAILER`]): BLAKE3 over every byte before it,
//!    which is the checkpoint hash.
//!
//! [`state_digest`] is BLAKE3 over the component frames only (not the
//! header, which names the segment): two venues in the same state have
//! the same digest wherever and whenever they were written.
//!
//! # Schema
//!
//! [`CHECKPOINT_SCHEMA`] is append only. A build decodes every schema it
//! was shipped with and migrates it to its own ([`migrate`]); a schema it
//! does not know is refused. Golden fixtures of every shipped schema are
//! decoded by the tests.
//!
//! Schema 2 (order flags, issues #20 and #21) appends the flags of the live
//! orders that have any to the order table section. A state with no such
//! order is written as schema 1, byte for byte as before, so its file and
//! its `state_digest` stay those of the builds before the flags, and an
//! older build still reads it; a state with one is schema 2, which an
//! older build refuses by its schema instead of dropping the flags.
//!
//! Schema 3 (hedge mode, ADR 0028) is written only for a state with a
//! hedged account: the order table section carries the flags of the flagged
//! orders, if any, as schema 2 does, and the ledger section ends with the
//! hedged accounts and their legs. Any other state keeps schema 1 or 2.

pub(crate) mod codec;
mod types;

use codec::{Ck, R, bytes_of, invalid, value_of};
use xynthex_tape::frame::{FrameReader, Next, put_frame};
use xynthex_types::xenc::{Decoder, XencError};
use xynthex_types::{Seq, SimTime};

pub use crate::router::Resting;

/// The newest checkpoint schema this build writes: schema 4 with an account
/// whose shortfall is timed ([`SCHEMA_BANKRUPT`]), schema 3 with a
/// hedged account ([`SCHEMA_HEDGE`]), schema 2 when a live order has flags
/// ([`SCHEMA_ORDER_FLAGS`]), schema 1 otherwise.
pub const CHECKPOINT_SCHEMA: u16 = 4;

/// The schema whose order table section carries the flags of the live
/// orders that have any (issues #20, #21); written only for such a state.
pub const SCHEMA_ORDER_FLAGS: u16 = 2;

/// The schema whose ledger section ends with the hedged accounts and their
/// legs (ADR 0028); written only for a state with one.
pub const SCHEMA_HEDGE: u16 = 3;

/// The schema whose venue section ends with how long each account with
/// positions has had a shortfall (ADR 0014 section 5.1), and whose other
/// sections are those of schema 3; written only for a state with one.
pub const SCHEMA_BANKRUPT: u16 = 4;

/// The schemas this build reads, oldest first.
pub const READABLE_SCHEMAS: [u16; 4] = [1, 2, 3, 4];

/// The header frame.
pub const KIND_HEADER: u16 = 0x0C01;
/// The venue's scalars and small maps.
pub const KIND_VENUE: u16 = 0x0C10;
/// The grid lifecycle state.
pub const KIND_GRID: u16 = 0x0C11;
/// The session table.
pub const KIND_SESSIONS: u16 = 0x0C12;
/// The trigger table.
pub const KIND_TRIGGERS: u16 = 0x0C13;
/// The order table, its client ids and the order and trade counters.
pub const KIND_ORDERS: u16 = 0x0C14;
/// The router's slots.
pub const KIND_SLOTS: u16 = 0x0C15;
/// One live book: its instrument and resting orders in priority order.
pub const KIND_BOOK: u16 = 0x0C16;
/// The ledger.
pub const KIND_LEDGER: u16 = 0x0C17;
/// The reference engine.
pub const KIND_REFERENCE: u16 = 0x0C18;
/// The funding engine.
pub const KIND_FUNDING: u16 = 0x0C19;
/// The admission gate.
pub const KIND_GATE: u16 = 0x0C1A;
/// The trailer: BLAKE3 of every byte before it.
pub const KIND_TRAILER: u16 = 0x0C7F;
/// A continuation of the section before it (`docs/design/checkpoint.md`
/// 2): a section body longer than [`CHUNK`] is written as its first
/// `CHUNK` bytes under its own kind, then continuation frames of `CHUNK`
/// bytes, the last one shorter and not empty. Any other split is refused,
/// so a state still has exactly one file.
pub const KIND_MORE: u16 = 0x0C7E;
/// The most bytes of a section in one frame (4 MiB, under the tape's 16
/// MiB frame limit).
pub const CHUNK: usize = 4 << 20;

/// Appends `body` under `kind`, chunked as [`KIND_MORE`] says.
fn put_section(out: &mut Vec<u8>, kind: u16, body: &[u8]) -> Result<(), CheckpointError> {
    let framing = |e: xynthex_tape::TapeError| CheckpointError::Framing(e.to_string());
    let mut chunks = body.chunks(CHUNK);
    put_frame(out, kind, chunks.next().unwrap_or_default()).map_err(framing)?;
    for chunk in chunks {
        put_frame(out, KIND_MORE, chunk).map_err(framing)?;
    }
    Ok(())
}

/// The component frames in file order; [`KIND_BOOK`] repeats.
const ORDER: [u16; 11] = [
    KIND_VENUE,
    KIND_GRID,
    KIND_SESSIONS,
    KIND_TRIGGERS,
    KIND_ORDERS,
    KIND_SLOTS,
    KIND_BOOK,
    KIND_LEDGER,
    KIND_REFERENCE,
    KIND_FUNDING,
    KIND_GATE,
];

/// A world's identity (`docs/design/checkpoint.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct WorldId(pub [u8; 16]);

impl Ck for WorldId {
    fn put(&self, out: &mut Vec<u8>) -> R<()> {
        self.0.put(out)
    }
    fn get(d: &mut Decoder<'_>) -> R<Self> {
        Ok(Self(Ck::get(d)?))
    }
}

/// What a checkpoint says about the segment that wrote it. The venue
/// fills `applied`; the host gives the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointHeader {
    /// The schema of the file.
    pub schema: u16,
    /// The world.
    pub world: WorldId,
    /// The segment index, from 0.
    pub segment: u64,
    /// The instant boundary the state is at: every input at or before it
    /// is applied, none after it.
    pub t_end: SimTime,
    /// The last input applied; the next segment starts at `applied + 1`.
    pub applied: Seq,
    /// The previous checkpoint's hash, `None` after genesis.
    pub parent: Option<[u8; 32]>,
    /// The segment's input hash.
    pub input_hash: [u8; 32],
    /// The segment's output hash.
    pub output_hash: [u8; 32],
    /// The core fingerprint of the build that wrote it (CORE 10.2).
    pub fingerprint: [u8; 32],
}

codec::ck_struct!(CheckpointHeader {
    schema,
    world,
    segment,
    t_end,
    applied,
    parent,
    input_hash,
    output_hash,
    fingerprint
});

/// The host's part of a header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentMeta {
    /// The world.
    pub world: WorldId,
    /// The segment index.
    pub segment: u64,
    /// The instant boundary.
    pub t_end: SimTime,
    /// The previous checkpoint's hash.
    pub parent: Option<[u8; 32]>,
    /// The segment's input hash.
    pub input_hash: [u8; 32],
    /// The segment's output hash.
    pub output_hash: [u8; 32],
    /// The writer's core fingerprint.
    pub fingerprint: [u8; 32],
}

impl Default for SegmentMeta {
    fn default() -> Self {
        Self {
            world: WorldId::default(),
            segment: 0,
            t_end: SimTime(0),
            parent: None,
            input_hash: [0; 32],
            output_hash: [0; 32],
            fingerprint: [0; 32],
        }
    }
}

/// Why a checkpoint could not be written or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CheckpointError {
    /// The venue is inside an instant: 2.9 has not consumed the accounts
    /// 2.8 found due, or an admission is in flight. A checkpoint is taken
    /// only at an instant boundary.
    #[error("the venue is inside an instant: {0}")]
    MidInstant(&'static str),
    /// A value did not encode or decode.
    #[error("checkpoint encoding: {0}")]
    Xenc(#[from] XencError),
    /// A book could not list its resting orders.
    #[error("book {instrument}: {reason}")]
    Book {
        /// The instrument.
        instrument: u32,
        /// Why.
        reason: String,
    },
    /// The file is not a sequence of complete, checked frames.
    #[error("checkpoint framing: {0}")]
    Framing(String),
    /// A frame is missing, repeated or out of order.
    #[error("checkpoint layout: {0}")]
    Layout(&'static str),
    /// The trailer does not match the bytes before it.
    #[error("the checkpoint hash does not match its trailer")]
    Hash,
    /// A schema this build does not read.
    #[error("checkpoint schema {0} is not readable by this build")]
    Schema(u16),
}

/// Why a venue could not be restored from a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RestoreError {
    /// The venue to restore into is not freshly built from its
    /// configuration.
    #[error("the venue to restore into is not fresh: {0}")]
    NotFresh(&'static str),
    /// A section did not decode, or disagrees with the configuration.
    #[error("checkpoint section {kind:#06x}: {source}")]
    Section {
        /// The frame kind.
        kind: u16,
        /// The decoding error.
        source: XencError,
    },
    /// A book could not be rebuilt.
    #[error("book {instrument}: {reason}")]
    Book {
        /// The instrument.
        instrument: u32,
        /// Why.
        reason: String,
    },
    /// A restored invariant does not hold.
    #[error("restored state is inconsistent: {0}")]
    Invariant(String),
}

/// A checkpoint: the header and the component sections, each the body of
/// one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// The header.
    pub header: CheckpointHeader,
    sections: Vec<(u16, Vec<u8>)>,
}

/// The component sections of a file: `(kind, body)` in file order.
pub type Sections = Vec<(u16, Vec<u8>)>;

/// Migrates a file of a readable `schema` to [`CHECKPOINT_SCHEMA`]: the
/// header, decoded by its own schema's layout, and the sections. The
/// identity for schemas 1 to 4, which share the header: a state is written
/// in the lowest schema that holds it, and the restore reads the order
/// table and the ledger by the header's schema.
/// A later schema adds its step here, decoding an older header with that
/// schema's struct and giving new fields their defined defaults.
///
/// # Errors
///
/// [`CheckpointError::Schema`] for a schema this build does not read;
/// [`CheckpointError::Xenc`] for a header that does not decode.
pub fn migrate(
    schema: u16,
    header: &[u8],
    sections: Sections,
) -> Result<(CheckpointHeader, Sections), CheckpointError> {
    match schema {
        1 | SCHEMA_ORDER_FLAGS | SCHEMA_HEDGE | SCHEMA_BANKRUPT => {
            let header: CheckpointHeader = value_of(header)?;
            if header.schema != schema {
                return Err(CheckpointError::Layout("a header of another schema"));
            }
            Ok((header, sections))
        }
        other => Err(CheckpointError::Schema(other)),
    }
}

impl Checkpoint {
    /// A checkpoint of `header` over `sections` (the venue builds them).
    pub(crate) fn new(header: CheckpointHeader, sections: Vec<(u16, Vec<u8>)>) -> Self {
        Self { header, sections }
    }

    /// A checkpoint of `header` over raw `sections`, for tools and tests
    /// that build or edit files. Nothing is checked here: reading the file
    /// back checks the layout, and a restore checks every section.
    #[must_use]
    pub fn from_sections(header: CheckpointHeader, sections: Sections) -> Self {
        Self { header, sections }
    }

    /// The component sections, in file order.
    #[must_use]
    pub fn sections(&self) -> &[(u16, Vec<u8>)] {
        &self.sections
    }

    /// The component frames: what [`state_digest`] hashes.
    ///
    /// # Errors
    ///
    /// [`CheckpointError::Framing`] for a section over the frame limit.
    pub fn state_bytes(&self) -> Result<Vec<u8>, CheckpointError> {
        let mut out = Vec::new();
        for (kind, body) in &self.sections {
            put_section(&mut out, *kind, body)?;
        }
        Ok(out)
    }

    /// BLAKE3 of [`Self::state_bytes`].
    ///
    /// # Errors
    ///
    /// As [`Self::state_bytes`].
    pub fn state_digest(&self) -> Result<[u8; 32], CheckpointError> {
        Ok(*blake3::hash(&self.state_bytes()?).as_bytes())
    }

    /// The file `checkpoint.xc` and its hash (the trailer).
    ///
    /// # Errors
    ///
    /// Encoding or framing errors.
    pub fn to_file(&self) -> Result<(Vec<u8>, [u8; 32]), CheckpointError> {
        let mut out = Vec::new();
        let framing = |e: xynthex_tape::TapeError| CheckpointError::Framing(e.to_string());
        put_frame(&mut out, KIND_HEADER, &bytes_of(&self.header)?).map_err(framing)?;
        out.extend_from_slice(&self.state_bytes()?);
        let hash = *blake3::hash(&out).as_bytes();
        put_frame(&mut out, KIND_TRAILER, &hash).map_err(framing)?;
        Ok((out, hash))
    }

    /// Reads `checkpoint.xc`: every frame checked, the trailer hash
    /// checked, the schema read and migrated, the layout checked. The
    /// sections are decoded only by [`crate::venue::Venue::restore`].
    ///
    /// # Errors
    ///
    /// [`CheckpointError`].
    pub fn from_file(bytes: &[u8]) -> Result<(Self, [u8; 32]), CheckpointError> {
        let mut reader = FrameReader::new(bytes, "checkpoint.xc");
        let mut frames: Vec<(u16, Vec<u8>, usize)> = Vec::new();
        let mut end = 0_usize;
        loop {
            match reader
                .next_frame()
                .map_err(|e| CheckpointError::Framing(e.to_string()))?
            {
                Next::Frame(f) => {
                    end = end.saturating_add(f.bytes.len());
                    frames.push((f.kind, f.payload.to_vec(), end));
                }
                Next::End => break,
                Next::TornTail { offset } => {
                    return Err(CheckpointError::Framing(format!("torn tail at {offset}")));
                }
            }
        }
        let Some((KIND_TRAILER, trailer, _)) = frames.pop() else {
            return Err(CheckpointError::Layout("no trailer"));
        };
        let covered = frames.last().map_or(0, |(_, _, end)| *end);
        let hash = *blake3::hash(&bytes[..covered]).as_bytes();
        if trailer.as_slice() != hash.as_slice() {
            return Err(CheckpointError::Hash);
        }
        let mut frames = frames.into_iter();
        let Some((KIND_HEADER, header, _)) = frames.next() else {
            return Err(CheckpointError::Layout("no header"));
        };
        // Join each section's continuation frames: every chunk but the
        // last is exactly CHUNK bytes, the last is not empty.
        let mut joined: Vec<(u16, Vec<u8>)> = Vec::new();
        let mut last_chunk = 0_usize;
        for (kind, body, _) in frames {
            if kind == KIND_MORE {
                let Some((_, section)) = joined.last_mut() else {
                    return Err(CheckpointError::Layout("a continuation without a section"));
                };
                if last_chunk != CHUNK || body.is_empty() || body.len() > CHUNK {
                    return Err(CheckpointError::Layout(
                        "a section split off the chunk size",
                    ));
                }
                last_chunk = body.len();
                section.extend_from_slice(&body);
            } else {
                if body.len() > CHUNK {
                    return Err(CheckpointError::Layout(
                        "a section frame over the chunk size",
                    ));
                }
                last_chunk = body.len();
                joined.push((kind, body));
            }
        }
        // The schema leads the header in every schema.
        let schema = value_of::<u16>(header.get(..2).unwrap_or_default())
            .map_err(|_| CheckpointError::Layout("no schema"))?;
        if !READABLE_SCHEMAS.contains(&schema) {
            return Err(CheckpointError::Schema(schema));
        }
        let (header, sections) = migrate(schema, &header, joined)?;
        check_layout(&sections)?;
        Ok((Self { header, sections }, hash))
    }
}

/// Checks that the sections follow [`ORDER`], each once but the books.
fn check_layout(sections: &[(u16, Vec<u8>)]) -> Result<(), CheckpointError> {
    let mut at = 0_usize;
    let mut seen = [false; ORDER.len()];
    for (kind, _) in sections {
        let Some(pos) = ORDER.iter().position(|k| k == kind) else {
            return Err(CheckpointError::Layout("an unknown section"));
        };
        if pos < at || (pos == at && seen[pos] && *kind != KIND_BOOK) {
            return Err(CheckpointError::Layout(
                "a section out of order or repeated",
            ));
        }
        at = pos;
        seen[pos] = true;
    }
    if ORDER.iter().zip(seen).any(|(k, s)| !s && *k != KIND_BOOK) {
        return Err(CheckpointError::Layout("a section is missing"));
    }
    Ok(())
}

/// `state_digest` (`docs/design/checkpoint.md` 2): BLAKE3 of the venue's
/// component frames.
///
/// # Errors
///
/// As [`crate::venue::Venue::checkpoint`].
pub fn state_digest(venue: &crate::venue::Venue) -> Result<[u8; 32], CheckpointError> {
    venue.checkpoint(SegmentMeta::default())?.state_digest()
}

/// Decodes one whole section.
pub(crate) fn section<T>(
    kind: u16,
    body: &[u8],
    f: impl FnOnce(&mut Decoder<'_>) -> R<T>,
) -> Result<T, RestoreError> {
    let mut d = Decoder::new(body);
    let v = f(&mut d).map_err(|source| RestoreError::Section { kind, source })?;
    d.finish()
        .map_err(|source| RestoreError::Section { kind, source })?;
    Ok(v)
}

/// A refusal of a section's content.
pub(crate) fn refuse(kind: u16, what: &'static str) -> RestoreError {
    RestoreError::Section {
        kind,
        source: invalid(what),
    }
}

/// The resting orders of one book, as [`KIND_BOOK`] carries them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BookSection {
    pub(crate) instrument: xynthex_types::InstrumentId,
    pub(crate) orders: Vec<Resting>,
}

codec::ck_struct!(Resting {
    id,
    side,
    price,
    visible,
    hidden
});
codec::ck_struct!(BookSection { instrument, orders });

#[cfg(test)]
mod tests {
    use super::*;

    fn file(sections: Vec<(u16, Vec<u8>)>) -> Vec<u8> {
        let header = CheckpointHeader {
            schema: CHECKPOINT_SCHEMA,
            world: WorldId([7; 16]),
            segment: 3,
            t_end: SimTime(5),
            applied: Seq(9),
            parent: Some([1; 32]),
            input_hash: [2; 32],
            output_hash: [3; 32],
            fingerprint: [4; 32],
        };
        Checkpoint::new(header, sections).to_file().unwrap().0
    }

    fn all() -> Vec<(u16, Vec<u8>)> {
        ORDER
            .iter()
            .filter(|k| **k != KIND_BOOK)
            .map(|k| (*k, vec![1, 2]))
            .collect()
    }

    #[test]
    fn a_file_round_trips_and_its_hash_is_its_trailer() {
        let bytes = file(all());
        let (c, hash) = Checkpoint::from_file(&bytes).unwrap();
        assert_eq!(c.header.segment, 3);
        assert_eq!(c.sections(), all().as_slice());
        assert_eq!(&bytes[bytes.len() - 36..bytes.len() - 4], &hash);
    }

    #[test]
    fn a_damaged_or_reordered_file_is_refused() {
        let mut bytes = file(all());
        let last = bytes.len() - 5;
        bytes[last] ^= 1;
        assert!(Checkpoint::from_file(&bytes).is_err());
        let mut swapped = all();
        swapped.swap(0, 1);
        assert_eq!(
            Checkpoint::from_file(&file(swapped)),
            Err(CheckpointError::Layout(
                "a section out of order or repeated"
            ))
        );
        let mut missing = all();
        missing.pop();
        assert_eq!(
            Checkpoint::from_file(&file(missing)),
            Err(CheckpointError::Layout("a section is missing"))
        );
    }

    /// A section over [`CHUNK`] is split canonically and joined back; any
    /// other split of the same bytes is refused.
    #[test]
    fn a_large_section_is_chunked_canonically() {
        let mut sections = all();
        let big: Vec<u8> = (0..CHUNK * 2 + 5)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        sections[7].1.clone_from(&big);
        let bytes = file(sections.clone());
        let (c, _) = Checkpoint::from_file(&bytes).unwrap();
        assert_eq!(c.sections(), sections.as_slice());
        // The same body split at another point.
        let mut other = Vec::new();
        for (kind, body) in &sections {
            if body.len() > CHUNK {
                put_frame(&mut other, *kind, &body[..10]).unwrap();
                put_frame(&mut other, KIND_MORE, &body[10..]).unwrap();
            } else {
                put_frame(&mut other, *kind, body).unwrap();
            }
        }
        let header = bytes_of(&c.header).unwrap();
        let mut f = Vec::new();
        put_frame(&mut f, KIND_HEADER, &header).unwrap();
        f.extend_from_slice(&other);
        let hash = *blake3::hash(&f).as_bytes();
        put_frame(&mut f, KIND_TRAILER, &hash).unwrap();
        assert!(matches!(
            Checkpoint::from_file(&f),
            Err(CheckpointError::Layout(_))
        ));
    }

    #[test]
    fn an_unknown_schema_is_refused_and_schema_1_migrates_to_itself() {
        let mut c = Checkpoint::new(
            CheckpointHeader {
                schema: 5,
                world: WorldId::default(),
                segment: 0,
                t_end: SimTime(0),
                applied: Seq(0),
                parent: None,
                input_hash: [0; 32],
                output_hash: [0; 32],
                fingerprint: [0; 32],
            },
            all(),
        );
        let bytes = c.to_file().unwrap().0;
        assert_eq!(
            Checkpoint::from_file(&bytes),
            Err(CheckpointError::Schema(5))
        );
        c.header.schema = 1;
        let header = bytes_of(&c.header).unwrap();
        assert_eq!(migrate(1, &header, all()).unwrap(), (c.header, all()));
        assert_eq!(migrate(0, &header, all()), Err(CheckpointError::Schema(0)));
    }
}
