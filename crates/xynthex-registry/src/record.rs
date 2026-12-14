//! The entry record, `entry.xm` (`docs/design/registry.md` 3.2), the entry
//! id (2.2).

use xynthex_tape::frame::{FrameReader, Next, put_frame};
use xynthex_tape::manifest::{EvalRole, Tier};
use xynthex_types::xenc::{Decode, Decoder, Encode, SortedVec, XencError, from_bytes, to_bytes};

/// Entry record format 1 (X-M5, 3.2 `format`): read as form `full`.
pub const REGISTRY_FORMAT: u16 = 1;

/// Entry record format 2 (12.3, XM6-25): format 1 and the field `form`.
/// Every new entry is written in it.
pub const ENTRY_FORMAT_2: u16 = 2;

/// The bytes of `registry/FORMAT`.
pub const FORMAT_BYTES: &[u8] = b"xynthex-registry/1\n";

/// The frame kind of the entry record.
pub const KIND_ENTRY: u16 = 1;

/// The frame kind of the entry record hash.
pub const KIND_ENTRY_HASH: u16 = 2;

/// The domain string of the entry id (2.2).
const ENTRY_DOMAIN: &str = "xynthex-registry/1 run";

type XResult<T> = core::result::Result<T, XencError>;

/// Lower case hex of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// BLAKE3 of `bytes`.
#[must_use]
pub fn blake3(bytes: &[u8]) -> [u8; 32] {
    *::blake3::hash(bytes).as_bytes()
}

/// The entry id of 2.2: BLAKE3 of the domain as an `xenc` string followed
/// by the four hashes.
///
/// # Errors
///
/// Never in practice: encoding a string cannot fail below the frame limit.
pub fn entry_id(
    manifest_hash: &[u8; 32],
    input_hash: &[u8; 32],
    output_hash: &[u8; 32],
    results_hash: &[u8; 32],
) -> XResult<[u8; 32]> {
    let mut out = Vec::new();
    ENTRY_DOMAIN.encode(&mut out)?;
    for h in [manifest_hash, input_hash, output_hash, results_hash] {
        out.extend_from_slice(h);
    }
    Ok(blake3(&out))
}

/// The form of an entry (12.3): which files it stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Form {
    /// The full entry of section 3: the tapes and `results.xr`.
    Full,
    /// A benchmark episode: `inputs.xt`, `index.xt` and `summary.xr`.
    Episode,
    /// A benchmark baseline or tuning run: `summary.xr`, no tape.
    Tapeless,
}

impl Form {
    /// Its stable name, as `--form` takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Episode => "episode",
            Self::Tapeless => "tapeless",
        }
    }

    /// The form named `s`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Full, Self::Episode, Self::Tapeless]
            .into_iter()
            .find(|f| f.name() == s)
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::Episode => 1,
            Self::Tapeless => 2,
        }
    }
}

/// One stored file of an entry: its name, its length and its BLAKE3.
pub type FileRef = (String, u64, [u8; 32]);

/// The entry record (3.2). Nothing in it is wall time or an
/// `ExecutionId`, so two adds of one content write byte equal records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRecord {
    /// Entry record format: [`REGISTRY_FORMAT`] (X-M5, form `full` only)
    /// or [`ENTRY_FORMAT_2`].
    pub format: u16,
    /// The entry id (2.2).
    pub entry_id: [u8; 32],
    /// The hash frame of `manifest.xm`.
    pub manifest_hash: [u8; 32],
    /// The results block's `input_hash`.
    pub input_hash: [u8; 32],
    /// The results block's `output_hash`.
    pub output_hash: [u8; 32],
    /// BLAKE3 of `results.xr`.
    pub results_hash: [u8; 32],
    /// The run group's `run_id`.
    pub run_id: String,
    /// The run group's tier.
    pub tier: Tier,
    /// The lockstep group's role, `None` without a lockstep group (2.3).
    pub role: EvalRole,
    /// The lockstep group's `training_ref`.
    pub training_ref: Option<[u8; 32]>,
    /// The lockstep group's policy hashes, in `AgentId` order.
    pub policy_hash: Vec<[u8; 32]>,
    /// The build group's `git_commit`.
    pub git_commit: String,
    /// Every stored file but `entry.xm`, `manifest.json` and
    /// `executions.txt`, sorted by name.
    pub files: SortedVec<FileRef>,
    /// The form (12.3); not encoded in format 1, which reads as `Full`.
    pub form: Form,
}

impl Encode for EntryRecord {
    fn encode(&self, out: &mut Vec<u8>) -> XResult<()> {
        self.format.encode(out)?;
        self.entry_id.encode(out)?;
        self.manifest_hash.encode(out)?;
        self.input_hash.encode(out)?;
        self.output_hash.encode(out)?;
        self.results_hash.encode(out)?;
        self.run_id.encode(out)?;
        self.tier.encode(out)?;
        self.role.encode(out)?;
        self.training_ref.encode(out)?;
        self.policy_hash.encode(out)?;
        self.git_commit.encode(out)?;
        self.files.encode(out)?;
        match self.format {
            REGISTRY_FORMAT if self.form == Form::Full => Ok(()),
            ENTRY_FORMAT_2 => self.form.tag().encode(out),
            _ => Err(XencError::Invalid {
                what: "entry record format and form",
            }),
        }
    }
}

impl Decode for EntryRecord {
    const MIN_SIZE: usize = 0;
    fn decode(d: &mut Decoder<'_>) -> XResult<Self> {
        let format = u16::decode(d)?;
        if format != REGISTRY_FORMAT && format != ENTRY_FORMAT_2 {
            return Err(XencError::Invalid {
                what: "entry record format",
            });
        }
        let mut record = Self {
            format,
            entry_id: <[u8; 32]>::decode(d)?,
            manifest_hash: <[u8; 32]>::decode(d)?,
            input_hash: <[u8; 32]>::decode(d)?,
            output_hash: <[u8; 32]>::decode(d)?,
            results_hash: <[u8; 32]>::decode(d)?,
            run_id: String::decode(d)?,
            tier: Tier::decode(d)?,
            role: EvalRole::decode(d)?,
            training_ref: Option::<[u8; 32]>::decode(d)?,
            policy_hash: Vec::<[u8; 32]>::decode(d)?,
            git_commit: String::decode(d)?,
            files: SortedVec::<FileRef>::decode(d)?,
            form: Form::Full,
        };
        if format == ENTRY_FORMAT_2 {
            record.form = match u8::decode(d)? {
                0 => Form::Full,
                1 => Form::Episode,
                2 => Form::Tapeless,
                t => {
                    return Err(XencError::UnknownTag {
                        what: "entry form",
                        tag: u16::from(t),
                    });
                }
            };
        }
        Ok(record)
    }
}

impl EntryRecord {
    /// `entry.xm`: the record frame, then the BLAKE3 of that frame.
    ///
    /// # Errors
    ///
    /// Encoding errors, as text.
    pub fn to_file(&self) -> Result<Vec<u8>, String> {
        let body = to_bytes(self).map_err(|e| format!("entry.xm: {e}"))?;
        let mut out = Vec::new();
        put_frame(&mut out, KIND_ENTRY, &body).map_err(|e| format!("entry.xm: {e}"))?;
        let hash = blake3(&out);
        put_frame(&mut out, KIND_ENTRY_HASH, &hash).map_err(|e| format!("entry.xm: {e}"))?;
        Ok(out)
    }

    /// Reads `entry.xm`: both frames, the hash, then the record.
    ///
    /// # Errors
    ///
    /// Why the file is not a valid entry record.
    pub fn from_file(bytes: &[u8]) -> Result<Self, String> {
        let mut r = FrameReader::new(bytes, "entry.xm");
        let (body, first_len) = match r.next_frame().map_err(|e| e.to_string())? {
            Next::Frame(f) if f.kind == KIND_ENTRY => (f.payload.to_vec(), f.bytes.len()),
            _ => return Err("entry.xm: no entry record frame".to_owned()),
        };
        let stored: [u8; 32] = match r.next_frame().map_err(|e| e.to_string())? {
            Next::Frame(f) if f.kind == KIND_ENTRY_HASH => {
                from_bytes(f.payload).map_err(|e| format!("entry.xm: hash frame: {e}"))?
            }
            _ => return Err("entry.xm: no hash frame".to_owned()),
        };
        if r.next_frame().map_err(|e| e.to_string())? != Next::End {
            return Err("entry.xm: bytes after the hash frame".to_owned());
        }
        if blake3(&bytes[..first_len]) != stored {
            return Err("entry.xm: record hash".to_owned());
        }
        let format = from_bytes::<u16>(body.get(..2).unwrap_or_default())
            .map_err(|e| format!("entry.xm: {e}"))?;
        if format != REGISTRY_FORMAT && format != ENTRY_FORMAT_2 {
            return Err(format!("entry.xm: format {format}"));
        }
        from_bytes(&body).map_err(|e| format!("entry.xm: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real X-M5 `entry.xm` (the `expiry-pinning` gate entry), format 1:
    /// a copy inside the crate, so the test builds from the `.crate`
    /// (XM7-05); `tests/fixture_copy.rs` keeps it equal to the registry's.
    const XM5: &[u8] = include_bytes!("../testdata/xm5-entry.xm");

    /// The record frame's payload of a file.
    fn body(file: &[u8]) -> Vec<u8> {
        let mut r = FrameReader::new(file, "entry.xm");
        match r.next_frame().unwrap() {
            Next::Frame(f) => f.payload.to_vec(),
            _ => panic!("no frame"),
        }
    }

    /// Frames `body` as `entry.xm` with a correct hash frame.
    fn file_of(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_frame(&mut out, KIND_ENTRY, body).unwrap();
        let hash = blake3(&out);
        put_frame(&mut out, KIND_ENTRY_HASH, &hash).unwrap();
        out
    }

    #[test]
    fn an_xm5_record_decodes_as_full_and_reencodes_to_its_bytes() {
        let r = EntryRecord::from_file(XM5).unwrap();
        assert_eq!((r.format, r.form), (REGISTRY_FORMAT, Form::Full));
        assert_eq!(r.to_file().unwrap(), XM5);
        assert_eq!(
            hex(&r.entry_id),
            "b5b87d86118664ddb6fad23c487e9fc2e7c6f1054d0cb36ad5c15307d3040c05"
        );
    }

    #[test]
    fn malformed_records_are_refused() {
        let v1 = body(XM5);
        // Format 1 and one more byte.
        let mut longer = v1.clone();
        longer.push(0);
        assert!(EntryRecord::from_file(&file_of(&longer)).is_err());
        // Format 3.
        let mut f3 = v1.clone();
        f3[..2].copy_from_slice(&3u16.to_le_bytes());
        let e = EntryRecord::from_file(&file_of(&f3)).unwrap_err();
        assert!(e.contains("format 3"), "{e}");
        // Format 2 with an unknown form tag, and with none.
        let mut f2 = v1.clone();
        f2[..2].copy_from_slice(&ENTRY_FORMAT_2.to_le_bytes());
        assert!(EntryRecord::from_file(&file_of(&f2)).is_err());
        let mut bad = f2.clone();
        bad.push(3);
        let e = EntryRecord::from_file(&file_of(&bad)).unwrap_err();
        assert!(e.contains("entry form"), "{e}");
        let mut ok = f2;
        ok.push(1);
        assert_eq!(
            EntryRecord::from_file(&file_of(&ok)).unwrap().form,
            Form::Episode
        );
    }
}
