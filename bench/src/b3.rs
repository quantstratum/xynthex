//! B3: tape encoding, framing, CRC, BLAKE3 and buffered write
//! (core-sequencer.md sections 10.1 and 14).
//!
//! Records follow `xenc/1` (fixed-width little-endian integers, `u16` enum
//! tags, `u8`-flagged options, no `f64`). A frame is
//! `[len u32 LE][kind u16 LE][payload][crc32c u32 LE]`; the CRC covers the
//! length, kind and payload. BLAKE3 streams over the concatenated frames of
//! each file.
//!
//! The record shapes are representative, not the final schema: they carry
//! the fields DES-CORE sections 5.2 and 8.3 list for each record kind, so
//! the byte counts are realistic within a few bytes.

use crate::rng::SplitMix64;
use crate::stats::Spread;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// `xenc/1` encoder into a reusable buffer.
#[derive(Debug, Default)]
pub struct Enc {
    buf: Vec<u8>,
}

impl Enc {
    /// Clears the buffer.
    pub fn clear(&mut self) {
        self.buf.clear();
    }
    /// Encoded bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
    /// `u8`.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    /// `u16` LE.
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// `u32` LE.
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// `u64` LE.
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// `i128` LE.
    pub fn i128(&mut self, v: i128) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// Optional `u64`: `u8` flag plus the value.
    pub fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.u64(x);
            }
            None => self.u8(0),
        }
    }
}

/// Appends one frame for `payload` to `out` and returns its length.
pub fn frame(out: &mut Vec<u8>, kind: u16, payload: &[u8]) -> usize {
    let start = out.len();
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(payload);
    let crc = crc32c::crc32c(&out[start..]);
    out.extend_from_slice(&crc.to_le_bytes());
    out.len() - start
}

/// What happens to the encoded frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Encode and frame with CRC only.
    EncodeCrc,
    /// Plus BLAKE3 over inputs and outputs, updated once per input.
    EncodeCrcHash,
    /// Plus BLAKE3 over inputs and outputs, updated per 64 KiB chunk. The
    /// hash value is the same; only the call pattern differs.
    EncodeCrcHashChunked,
    /// Plus `write_all` of inputs and outputs to files. This measures
    /// writes into the OS page cache: there is no `fsync`, so nothing here
    /// measures durability.
    PersistAll,
    /// Inputs written and hashed; outputs hashed only (DES-CORE 10.1). Page
    /// cache writes, no `fsync`.
    PersistInputsHashOutputs,
}

impl Mode {
    /// Every mode, in report order.
    pub const ALL: [Self; 5] = [
        Self::EncodeCrc,
        Self::EncodeCrcHash,
        Self::EncodeCrcHashChunked,
        Self::PersistAll,
        Self::PersistInputsHashOutputs,
    ];

    /// Short label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::EncodeCrc => "encode+crc",
            Self::EncodeCrcHash => "encode+crc+blake3 per input",
            Self::EncodeCrcHashChunked => "encode+crc+blake3 per 64 KiB",
            Self::PersistAll => "write inputs+outputs, page cache, no fsync (64 KiB chunks)",
            Self::PersistInputsHashOutputs => {
                "write inputs, hash outputs, page cache, no fsync (64 KiB chunks)"
            }
        }
    }
}

const CHUNK: usize = 64 * 1024;

/// One tape file: an optional file, a streaming hash, and an optional
/// 64 KiB staging buffer that batches both the hash updates and the writes.
struct Sink {
    file: Option<File>,
    hasher: Option<blake3::Hasher>,
    staging: Option<Vec<u8>>,
    bytes: u64,
}

impl Sink {
    fn new(path: Option<&Path>, hash: bool, chunked: bool) -> std::io::Result<Self> {
        let file = match path {
            Some(p) => Some(File::create(p)?),
            None => None,
        };
        Ok(Self {
            file,
            hasher: hash.then(blake3::Hasher::new),
            staging: chunked.then(|| Vec::with_capacity(CHUNK + 4096)),
            bytes: 0,
        })
    }

    fn drain(&mut self, data: &[u8]) -> std::io::Result<()> {
        if let Some(h) = self.hasher.as_mut() {
            h.update(data);
        }
        if let Some(f) = self.file.as_mut() {
            f.write_all(data)?;
        }
        Ok(())
    }

    fn put(&mut self, frames: &[u8]) -> std::io::Result<()> {
        self.bytes += frames.len() as u64;
        match self.staging.take() {
            Some(mut buf) => {
                buf.extend_from_slice(frames);
                if buf.len() >= CHUNK {
                    self.drain(&buf)?;
                    buf.clear();
                }
                self.staging = Some(buf);
                Ok(())
            }
            None => self.drain(frames),
        }
    }

    fn finish(mut self) -> std::io::Result<(u64, Option<blake3::Hash>)> {
        if let Some(buf) = self.staging.take() {
            self.drain(&buf)?;
        }
        if let Some(f) = self.file.as_mut() {
            f.flush()?;
        }
        Ok((self.bytes, self.hasher.map(|h| h.finalize())))
    }
}

// Input kinds (u16 tags, append-only).
const IN_NEW: u16 = 1;
const IN_REPLACE: u16 = 2;
const IN_CANCEL: u16 = 3;
const IN_FUNDAMENTAL: u16 = 4;
// Output kinds.
const OUT_ACCEPT: u16 = 1;
const OUT_FILL: u16 = 2;
const OUT_TRADE: u16 = 3;
const OUT_POSTING: u16 = 4;
const OUT_L2: u16 = 5;

/// Encodes one synthetic input and its outputs. Returns the input bytes and
/// output bytes appended to `inp` and `out`.
fn encode_step(
    rng: &mut SplitMix64,
    seq: u64,
    t: u64,
    enc: &mut Enc,
    inp: &mut Vec<u8>,
    out: &mut Vec<u8>,
) {
    let instrument = rng.below(647) as u32;
    let roll = rng.below(100);
    let (kind, class) = match roll {
        0..=69 => (IN_REPLACE, 3u8),
        70..=84 => (IN_NEW, 3),
        85..=94 => (IN_CANCEL, 3),
        _ => (IN_FUNDAMENTAL, 1),
    };

    // Input record: header then body.
    enc.clear();
    enc.u64(seq);
    enc.u64(t);
    enc.u8(class);
    enc.u8(0);
    match kind {
        IN_NEW => {
            enc.u32(rng.below(60) as u32); // agent
            enc.u32(instrument);
            enc.u8(rng.below(2) as u8); // side
            enc.u64(10_000 + rng.below(100)); // price ticks
            enc.u64(1 + rng.below(20)); // qty lots
            enc.u16(1); // tif tag (Gtc)
            enc.opt_u64(None); // gtd
            enc.u16(1); // order kind tag (Limit)
            enc.u64(seq); // cl_ord_id
        }
        IN_REPLACE => {
            enc.u32(rng.below(60) as u32);
            enc.u32(instrument);
            enc.u64(seq.saturating_sub(1 + rng.below(5_000))); // order id
            enc.u64(10_000 + rng.below(100));
            enc.u64(1 + rng.below(20));
            enc.u64(seq);
        }
        IN_CANCEL => {
            enc.u32(rng.below(60) as u32);
            enc.u32(instrument);
            enc.u64(seq.saturating_sub(1 + rng.below(5_000)));
            enc.u64(seq);
        }
        _ => {
            enc.i128(1_000_000_000 + i128::from(rng.below(1_000_000))); // price, 1e-6
            enc.u64(500_000 + rng.below(1_000)); // vol state, 1e-6
        }
    }
    frame(inp, kind, enc.bytes());

    // Outputs: each record starts with (seq u64, sub u8).
    let mut sub = 0u8;
    let mut begin = |enc: &mut Enc| {
        enc.clear();
        enc.u64(seq);
        enc.u8(sub);
        sub = sub.wrapping_add(1);
    };
    if kind == IN_FUNDAMENTAL {
        return;
    }
    begin(enc);
    enc.u64(seq); // order id
    enc.u8(1); // accepted
    frame(out, OUT_ACCEPT, enc.bytes());
    // One crossing new order in ten produces a fill, a trade and two ledger
    // postings.
    if kind == IN_NEW && rng.below(10) == 0 {
        begin(enc);
        enc.u64(seq);
        enc.u32(0);
        enc.u64(seq.saturating_sub(7));
        enc.u64(seq);
        enc.u64(10_050);
        enc.u64(1);
        enc.u32(1);
        enc.u32(2);
        frame(out, OUT_FILL, enc.bytes());
        begin(enc);
        enc.u64(seq);
        enc.u32(instrument);
        enc.u64(10_050);
        enc.u64(1);
        enc.u8(1);
        frame(out, OUT_TRADE, enc.bytes());
        for account in [1u32, 2] {
            begin(enc);
            enc.u32(account);
            enc.u16(1);
            enc.u16(3);
            enc.i128(-1_005_000);
            frame(out, OUT_POSTING, enc.bytes());
        }
    }
    let deltas = if kind == IN_REPLACE { 2 } else { 1 };
    for _ in 0..deltas {
        begin(enc);
        enc.u32(instrument);
        enc.u8(rng.below(2) as u8);
        enc.u64(10_000 + rng.below(100));
        enc.u64(rng.below(200));
        frame(out, OUT_L2, enc.bytes());
    }
}

/// Parameters of one B3 run.
#[derive(Debug, Clone)]
pub struct Params {
    /// Inputs per round.
    pub inputs: usize,
    /// Rounds.
    pub rounds: usize,
    /// Seed.
    pub seed: u64,
    /// Directory for persisted tapes (removed after each round).
    pub dir: PathBuf,
}

/// Result of one B3 mode.
#[derive(Debug, Clone)]
pub struct Report {
    /// Mode.
    pub mode: Mode,
    /// ns per input (including its outputs), over rounds.
    pub ns_per_input: Spread,
    /// Input tape bytes per input.
    pub input_bytes: f64,
    /// Output tape bytes per input.
    pub output_bytes: f64,
    /// BLAKE3 of the input tape, when the mode hashes.
    pub input_hash: Option<String>,
    /// BLAKE3 of the output tape, when the mode hashes.
    pub output_hash: Option<String>,
    /// Files written in this mode were read back and their BLAKE3 matched
    /// the streaming hash (independent check of the persisted bytes).
    pub persisted_bytes_checked: bool,
}

fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(path)?)?;
    Ok(h.finalize().to_hex().to_string())
}

fn invalid(msg: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg)
}

/// Checks that every hashing mode produced the same input hash and the same
/// output hash.
///
/// # Errors
///
/// A description of the first disagreement.
pub fn check_hashes(reports: &[Report]) -> Result<(String, String), String> {
    let mut expected: Option<(String, String)> = None;
    for r in reports {
        let (Some(i), Some(o)) = (&r.input_hash, &r.output_hash) else {
            continue;
        };
        match &expected {
            None => expected = Some((i.clone(), o.clone())),
            Some((ei, eo)) if ei == i && eo == o => {}
            Some((ei, eo)) => {
                return Err(format!(
                    "B3 hash mismatch in mode {}: input {i} vs {ei}, output {o} vs {eo}",
                    r.mode.label()
                ));
            }
        }
    }
    expected.ok_or_else(|| "B3: no hashing mode ran".to_string())
}

/// Runs one B3 mode.
///
/// # Errors
///
/// I/O errors from the persisted modes.
pub fn run(p: &Params, mode: Mode) -> std::io::Result<Report> {
    let mut per_input = Vec::with_capacity(p.rounds);
    let mut input_bytes = 0.0;
    let mut output_bytes = 0.0;
    let mut input_hash: Option<String> = None;
    let mut output_hash: Option<String> = None;
    let mut persisted_bytes_checked = false;
    std::fs::create_dir_all(&p.dir)?;
    // Unmeasured warm-up: caches, branch predictors and CPU frequency.
    {
        let mut rng = SplitMix64::new(p.seed);
        let mut enc = Enc::default();
        let (mut inp, mut out) = (Vec::new(), Vec::new());
        let mut h = blake3::Hasher::new();
        for seq in 0..(p.inputs / 10) as u64 {
            inp.clear();
            out.clear();
            encode_step(&mut rng, seq, seq, &mut enc, &mut inp, &mut out);
            h.update(&inp);
        }
        std::hint::black_box(h.finalize());
    }
    for round in 0..p.rounds {
        let in_path = p.dir.join(format!("inputs-{round}.xt"));
        let out_path = p.dir.join(format!("outputs-{round}.xt"));
        let hash = mode != Mode::EncodeCrc;
        let (in_file, out_file) = match mode {
            Mode::EncodeCrc | Mode::EncodeCrcHash | Mode::EncodeCrcHashChunked => (None, None),
            Mode::PersistAll => (Some(in_path.as_path()), Some(out_path.as_path())),
            Mode::PersistInputsHashOutputs => (Some(in_path.as_path()), None),
        };
        let chunked = !matches!(mode, Mode::EncodeCrc | Mode::EncodeCrcHash);
        let mut in_sink = Sink::new(in_file, hash, chunked)?;
        let mut out_sink = Sink::new(out_file, hash, chunked)?;
        let mut rng = SplitMix64::new(p.seed);
        let mut enc = Enc::default();
        let mut inp = Vec::with_capacity(256);
        let mut out = Vec::with_capacity(1024);
        let start = Instant::now();
        for seq in 0..p.inputs as u64 {
            inp.clear();
            out.clear();
            encode_step(&mut rng, seq, seq * 1_000_000, &mut enc, &mut inp, &mut out);
            in_sink.put(&inp)?;
            out_sink.put(&out)?;
        }
        let (ib, ih) = in_sink.finish()?;
        let (ob, oh) = out_sink.finish()?;
        let elapsed = start.elapsed().as_nanos() as f64;
        per_input.push(elapsed / p.inputs as f64);
        input_bytes = ib as f64 / p.inputs as f64;
        output_bytes = ob as f64 / p.inputs as f64;
        let ih = ih.map(|h| h.to_hex().to_string());
        let oh = oh.map(|h| h.to_hex().to_string());
        // Same seed, so every round must give the same hashes.
        if round > 0 && (ih != input_hash || oh != output_hash) {
            return Err(invalid(format!(
                "B3 {}: hash changed between rounds",
                mode.label()
            )));
        }
        // Outside the timed region: read the written files back and check
        // their bytes against the streaming hash.
        for (path, streamed) in [(in_file, &ih), (out_file, &oh)] {
            if let (Some(path), Some(streamed)) = (path, streamed) {
                let read_back = hash_file(path)?;
                if &read_back != streamed {
                    return Err(invalid(format!(
                        "B3 {}: file {} hashes to {read_back}, stream to {streamed}",
                        mode.label(),
                        path.display()
                    )));
                }
                persisted_bytes_checked = true;
            }
        }
        input_hash = ih;
        output_hash = oh;
        for path in [&in_path, &out_path] {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
        }
    }
    Ok(Report {
        mode,
        ns_per_input: Spread::of(&per_input),
        input_bytes,
        output_bytes,
        input_hash,
        output_hash,
        persisted_bytes_checked,
    })
}

#[cfg(test)]
mod tests {
    use super::{Enc, Mode, Params, check_hashes, frame, run};
    use crate::DEFAULT_SEED;

    #[test]
    fn frame_layout_and_crc() {
        let mut out = Vec::new();
        let n = frame(&mut out, 7, &[1, 2, 3]);
        assert_eq!(n, 4 + 2 + 3 + 4);
        assert_eq!(&out[..4], &3u32.to_le_bytes());
        assert_eq!(&out[4..6], &7u16.to_le_bytes());
        assert_eq!(&out[6..9], &[1, 2, 3]);
        let crc = crc32c::crc32c(&out[..9]);
        assert_eq!(&out[9..], &crc.to_le_bytes());
    }

    #[test]
    fn xenc_integers_are_little_endian() {
        let mut e = Enc::default();
        e.u16(0x0102);
        e.u64(1);
        e.opt_u64(None);
        e.opt_u64(Some(2));
        assert_eq!(
            e.bytes(),
            &[2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn crc32c_reference_vector() {
        // RFC 3720 B.4: 32 bytes of zeros.
        assert_eq!(crc32c::crc32c(&[0u8; 32]), 0x8A91_36AA);
    }

    #[test]
    fn every_hashing_mode_agrees_and_persisted_bytes_match() {
        let dir = std::env::temp_dir().join(format!("xynthex-b3-test-{}", std::process::id()));
        let p = Params {
            inputs: 2_000,
            rounds: 2,
            seed: 3,
            dir: dir.clone(),
        };
        let reports: Vec<_> = Mode::ALL.iter().map(|m| run(&p, *m)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        let reports: Vec<_> = reports.into_iter().filter_map(Result::ok).collect();
        assert_eq!(reports.len(), Mode::ALL.len());
        assert!(check_hashes(&reports).is_ok());
        for r in &reports {
            let persisted = matches!(r.mode, Mode::PersistAll | Mode::PersistInputsHashOutputs);
            assert_eq!(r.persisted_bytes_checked, persisted, "{:?}", r.mode);
            assert_eq!(r.output_hash.is_some(), r.mode != Mode::EncodeCrc);
        }
    }

    #[test]
    fn check_hashes_rejects_a_mismatch() {
        let dir = std::env::temp_dir().join(format!("xynthex-b3-mm-{}", std::process::id()));
        let p = Params {
            inputs: 500,
            rounds: 1,
            seed: 3,
            dir: dir.clone(),
        };
        let a = run(&p, Mode::EncodeCrcHash);
        let b = run(&Params { seed: 4, ..p }, Mode::EncodeCrcHashChunked);
        let _ = std::fs::remove_dir_all(&dir);
        let reports: Vec<_> = [a, b].into_iter().filter_map(Result::ok).collect();
        assert_eq!(reports.len(), 2);
        assert!(check_hashes(&reports).is_err());
    }

    /// Portability vector: the `--quick` B3 load (default seed, 200,000
    /// inputs) must hash to these values on every target. A different value
    /// on x86_64 means the load generator or `xenc` is not portable.
    #[test]
    fn quick_load_hashes_are_pinned() {
        let dir = std::env::temp_dir().join(format!("xynthex-b3-pin-{}", std::process::id()));
        let p = Params {
            inputs: 200_000,
            rounds: 1,
            seed: DEFAULT_SEED,
            dir: dir.clone(),
        };
        let r = run(&p, Mode::EncodeCrcHashChunked);
        let _ = std::fs::remove_dir_all(&dir);
        let r = r.ok();
        assert_eq!(
            r.as_ref().and_then(|r| r.input_hash.as_deref()),
            Some(PINNED_QUICK_INPUT)
        );
        assert_eq!(
            r.as_ref().and_then(|r| r.output_hash.as_deref()),
            Some(PINNED_QUICK_OUTPUT)
        );
    }

    const PINNED_QUICK_INPUT: &str =
        "fc82fbd2267ecb3aece44f6c906ebddcb8fed3dd072d8b2574dce05899b98d34";
    const PINNED_QUICK_OUTPUT: &str =
        "9a5a2624a4d700630f917c97c03fc1344bb4f8a7b56d701ac31547120b6081b2";
}
