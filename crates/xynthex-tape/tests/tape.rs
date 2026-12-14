//! The tape contracts of XM2-05: append before apply, chunked hashing,
//! checkpoints, poisoning, the seal, torn tails, corruption and every
//! incompatibility of CORE 10.3.

mod common;

use common::*;
use std::io::Write;
use xynthex_tape::compat::{self, check_resim};
use xynthex_tape::frame::{FrameReader, Next, put_frame};
use xynthex_tape::manifest::{AbortCause, EndReason, Format, HashAlgorithm, Manifest, Tier};
use xynthex_tape::reader::{InputReader, verify};
use xynthex_tape::records::{Checkpoint, KIND_CHECKPOINT};
use xynthex_tape::run::{self, RunWriter};
use xynthex_tape::writer::{CHECKPOINT_EVERY, Sink, TapeWriter};
use xynthex_tape::{Conformance, InputHeader, OutputCheck, OutputMode, TapeError};
use xynthex_types::xenc::{from_bytes, to_bytes};
use xynthex_types::{Seq, SimTime};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn checkpoints(index: &[u8]) -> Vec<Checkpoint> {
    let mut r = FrameReader::new(index, "index.xt");
    let mut out = Vec::new();
    while let Next::Frame(f) = r.next_frame().unwrap() {
        assert_eq!(f.kind, KIND_CHECKPOINT);
        out.push(from_bytes(f.payload).unwrap());
    }
    out
}

#[test]
fn a_sealed_run_reads_back_and_verifies() {
    let mem = write_run(10, |s| u32::try_from(s % 3).unwrap(), 20, true, true);
    let report = verify(mem.streams(), &fingerprint_input(), false).unwrap();
    assert!(report.sealed);
    assert_eq!(report.conformance, Conformance::Conforming);
    assert_eq!(report.output_check, OutputCheck::Verified);
    assert_eq!(report.last_seq, Some(Seq(10)));
    // One checkpoint, written at the seal for the last input.
    assert_eq!(report.checkpoints, 1);
    let mut r = InputReader::new(mem.inputs.as_slice());
    let mut n = 0;
    while let Some(rec) = r.next_input().unwrap() {
        n += 1;
        assert_eq!(rec.header, header(n));
        assert_eq!((rec.kind, rec.body.len()), (3, 20));
    }
    assert_eq!(n, 10);
}

#[test]
fn chunked_hashing_equals_the_hash_of_the_file() {
    // Bodies of 10 KB cross the 64 KiB chunk boundary inside frames.
    let mem = write_run(40, |_| 2, 10_000, true, true);
    let s = mem.summary.unwrap();
    assert!(mem.inputs.len() > 6 * 64 * 1024);
    assert_eq!(s.input_hash, *blake3::hash(&mem.inputs).as_bytes());
    assert_eq!(
        s.output_hash,
        *blake3::hash(mem.outputs.as_ref().unwrap()).as_bytes()
    );
    assert_eq!(s.input_bytes, u64::try_from(mem.inputs.len()).unwrap());
}

#[test]
fn golden_tape() {
    let mem = write_run(3, |_| 1, 4, true, true);
    let s = mem.summary.unwrap();
    assert_eq!(
        hex(&s.input_hash),
        "e0c10a3dd5685d6fcdc54ab5b040887522724baa3168ebd1dbba4709b8cd67ef"
    );
    assert_eq!(
        hex(&s.output_hash),
        "ec32837877f30076a781081d6bcd5a92dc870a65b737dca4ec1f67a7992e50ef"
    );
    // The first input frame, byte by byte: len 24 (kind + 18-byte header +
    // 4-byte body), kind 3, seq 1, t 0, class 2, sub 0, body, crc.
    assert_eq!(
        hex(&mem.inputs[..28]),
        "18000000030001000000000000000000000000000000020001020304"
    );
}

#[test]
fn checkpoints_close_their_seq_after_its_outputs() {
    // Input 65 536 has two outputs; the next one has one.
    let n = CHECKPOINT_EVERY + 3;
    let mem = write_run(
        n,
        |s| {
            if s == CHECKPOINT_EVERY {
                2
            } else {
                u32::from(s % 2 == 0)
            }
        },
        1,
        true,
        true,
    );
    let cps = checkpoints(&mem.index);
    assert_eq!(
        cps.iter().map(|c| c.seq).collect::<Vec<_>>(),
        vec![Seq(CHECKPOINT_EVERY), Seq(n)]
    );
    // The first checkpoint holds the inputs through 65 536 and the outputs
    // through its last output: it ends where the first output of 65 537
    // starts.
    let outputs = mem.outputs.as_ref().unwrap();
    let mut r = FrameReader::new(outputs.as_slice(), "outputs.xt");
    let boundary = loop {
        match r.next_frame().unwrap() {
            Next::Frame(f) => {
                let seq = u64::from_le_bytes(f.payload[..8].try_into().unwrap());
                if seq > CHECKPOINT_EVERY {
                    break f.offset;
                }
            }
            other => panic!("{other:?}"),
        }
    };
    let cp = cps[0];
    assert_eq!(cp.output_offset, Some(boundary));
    let boundary = usize::try_from(boundary).unwrap();
    assert_eq!(
        cp.output_hash,
        *blake3::hash(&outputs[..boundary]).as_bytes()
    );
    let mut ir = InputReader::new(mem.inputs.as_slice());
    while ir.next_input().unwrap().unwrap().header.seq != Seq(CHECKPOINT_EVERY) {}
    assert_eq!((cp.input_bytes, cp.input_hash), (ir.bytes(), ir.hash()));
    let report = verify(mem.streams(), &fingerprint_input(), false).unwrap();
    assert_eq!(report.checkpoints, 2);
}

#[test]
fn persisted_and_hashed_outputs_give_the_same_hashes() {
    let n = CHECKPOINT_EVERY + 5;
    let persisted = write_run(n, |s| u32::try_from(s % 4).unwrap(), 3, true, true);
    let hashed = write_run(n, |s| u32::try_from(s % 4).unwrap(), 3, false, true);
    let (p, h) = (persisted.summary.unwrap(), hashed.summary.unwrap());
    assert_eq!(
        (p.input_hash, p.output_hash, p.output_bytes),
        (h.input_hash, h.output_hash, h.output_bytes)
    );
    for (a, b) in checkpoints(&persisted.index)
        .iter()
        .zip(checkpoints(&hashed.index))
    {
        assert_eq!(a.output_offset, Some(a.output_bytes));
        assert_eq!(b.output_offset, None);
        assert_eq!((a.output_hash, a.input_hash), (b.output_hash, b.input_hash));
    }
    let report = verify(hashed.streams(), &fingerprint_input(), false).unwrap();
    assert_eq!(report.output_check, OutputCheck::NotVerifiable);
    assert!(report.outputs.is_none());
}

fn misuse<T>(r: Result<T, TapeError>) -> bool {
    matches!(r, Err(TapeError::Misuse { .. }))
}
fn order<T>(r: Result<T, TapeError>) -> bool {
    matches!(r, Err(TapeError::Order { .. }))
}

#[test]
fn the_writer_enforces_append_before_apply() {
    let mut w = TapeWriter::new(Vec::new(), Some(Vec::new()), Vec::new(), false);
    assert!(misuse(w.append_output(1, b"")));
    assert!(misuse(w.end_input()));
    assert!(order(w.begin_input(header(2), 1, b"")));
    w.begin_input(header(1), 1, b"").unwrap();
    assert!(misuse(w.begin_input(header(2), 1, b"")));
    assert!(misuse(w.seal()));
    w.end_input().unwrap();
    // t decreases; then class decreases at the same t.
    let at = |seq, t, class, sub| InputHeader {
        seq: Seq(seq),
        t: SimTime(t),
        class,
        sub,
    };
    w.begin_input(at(2, 10, 2, 5), 1, b"").unwrap();
    w.end_input().unwrap();
    assert!(order(w.begin_input(at(3, 9, 3, 0), 1, b"")));
    assert!(order(w.begin_input(at(3, 10, 1, 9), 1, b"")));
    assert!(order(w.begin_input(at(3, 10, 2, 4), 1, b"")));
    w.begin_input(at(3, 10, 2, 5), 1, b"").unwrap();
    w.end_input().unwrap();
    w.seal().unwrap();
    assert!(matches!(
        w.begin_input(at(4, 10, 3, 0), 1, b""),
        Err(TapeError::Sealed)
    ));
}

/// A sink that fails once it has taken `limit` bytes.
struct Failing {
    taken: usize,
    limit: usize,
}
impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.taken + buf.len() > self.limit {
            let room = self.limit - self.taken;
            self.taken = self.limit;
            if room == 0 {
                return Err(std::io::Error::other("disk full"));
            }
            return Ok(room);
        }
        self.taken += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Sink for Failing {}

#[test]
fn a_failed_write_poisons_the_writer() {
    for limit in [0, 1, 100, 70_000] {
        let sink = |limit| Failing { taken: 0, limit };
        let mut w = TapeWriter::new(sink(usize::MAX), Some(sink(limit)), sink(usize::MAX), false);
        let body = vec![0u8; 40_000];
        let mut failed = false;
        for s in 1..=10 {
            let r = w
                .begin_input(header(s), 1, b"")
                .and_then(|()| w.append_output(1, &body).map(|_| ()))
                .and_then(|()| w.end_input());
            if r.is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed, "limit {limit}");
        assert!(matches!(
            w.begin_input(header(99), 1, b""),
            Err(TapeError::Poisoned)
        ));
        assert!(matches!(w.seal(), Err(TapeError::Poisoned)));
    }
}

#[test]
fn an_interrupted_run_reads_to_its_last_complete_frame() {
    // Unsealed: only the checkpoint of 65 536 flushed the small inputs.
    let mem = write_run(CHECKPOINT_EVERY + 2, |_| 1, 1, true, false);
    let report = verify(mem.streams(), &fingerprint_input(), false).unwrap();
    assert!(!report.sealed);
    assert_eq!(report.output_check, OutputCheck::Unsealed);
    assert_eq!(report.last_seq, Some(Seq(CHECKPOINT_EVERY)));
    assert_eq!(report.checkpoints, 1);

    // Inputs of 70 KB are flushed as they are appended; the outputs of an
    // input reach the file with the next flush.
    let mem = write_run(5, |_| 1, 70_000, true, false);
    let report = verify(mem.streams(), &fingerprint_input(), false).unwrap();
    assert_eq!(report.last_seq, Some(Seq(5)));
    let mut ir = InputReader::new(mem.inputs.as_slice());
    for _ in 0..4 {
        ir.next_input().unwrap().unwrap();
    }
    let start = usize::try_from(ir.bytes()).unwrap();
    let full = mem.inputs.len();
    for cut in [
        start + 1,
        start + 3,
        start + 4,
        start + 6,
        start + 5_000,
        full - 1,
    ] {
        let mut m = mem.clone();
        m.inputs.truncate(cut);
        let report = verify(m.streams(), &fingerprint_input(), false).unwrap();
        assert_eq!(report.inputs.torn_tail, Some(u64::try_from(start).unwrap()));
        assert_eq!(report.last_seq, Some(Seq(4)));
    }
    // Outputs of an input the inputs do not hold: refused.
    let mut ahead = write_run(5, |_| 1, 70_000, true, false);
    ahead.inputs.truncate(start - 1);
    assert!(matches!(
        verify(ahead.streams(), &fingerprint_input(), false),
        Err(TapeError::Order { .. })
    ));
}

#[test]
fn a_sealed_run_with_a_torn_or_damaged_stream_is_corrupt() {
    let mem = write_run(20, |_| 1, 8, true, true);
    let mut torn = mem.clone();
    torn.inputs.pop();
    assert!(matches!(
        verify(torn.streams(), &fingerprint_input(), false),
        Err(TapeError::Corrupt { .. })
    ));
    let mut torn = mem.clone();
    torn.outputs.as_mut().unwrap().pop();
    assert!(matches!(
        verify(torn.streams(), &fingerprint_input(), false),
        Err(TapeError::Corrupt { .. })
    ));
    // A flipped bit in the middle of the inputs: the frame checksum.
    let mut bad = mem.clone();
    let mid = bad.inputs.len() / 2;
    bad.inputs[mid] ^= 0x10;
    assert!(matches!(
        verify(bad.streams(), &fingerprint_input(), true),
        Err(TapeError::Corrupt { .. })
    ));
    // A whole input frame removed: the seqs are no longer contiguous.
    let mut gap = mem.clone();
    let first = {
        let mut r = FrameReader::new(gap.inputs.as_slice(), "inputs.xt");
        match r.next_frame().unwrap() {
            Next::Frame(f) => f.bytes.len(),
            other => panic!("{other:?}"),
        }
    };
    gap.inputs.drain(..first);
    assert!(matches!(
        verify(gap.streams(), &fingerprint_input(), false),
        Err(TapeError::Order { .. })
    ));
}

#[test]
fn the_index_is_checked_against_the_streams() {
    let mem = write_run(CHECKPOINT_EVERY + 1, |_| 1, 1, true, true);
    // Rewrite the first checkpoint with a wrong hash and a valid checksum.
    let mut cps = checkpoints(&mem.index);
    cps[0].input_hash[0] ^= 1;
    let mut index = Vec::new();
    for cp in &cps {
        put_frame(&mut index, KIND_CHECKPOINT, &to_bytes(cp).unwrap()).unwrap();
    }
    let mut bad = mem.clone();
    bad.index = index;
    assert_eq!(
        verify(bad.streams(), &fingerprint_input(), false),
        Err(TapeError::CheckpointMismatch {
            file: "inputs.xt",
            seq: Seq(CHECKPOINT_EVERY)
        })
    );
    // A checkpoint past the last input.
    let all = checkpoints(&mem.index);
    let cps = [
        all[0],
        Checkpoint {
            seq: Seq(CHECKPOINT_EVERY * 2),
            ..all[1]
        },
    ];
    let mut index = Vec::new();
    for cp in &cps {
        put_frame(&mut index, KIND_CHECKPOINT, &to_bytes(cp).unwrap()).unwrap();
    }
    let mut ahead = mem.clone();
    ahead.index = index;
    assert!(matches!(
        verify(ahead.streams(), &fingerprint_input(), false),
        Err(TapeError::Corrupt { .. })
    ));
}

#[test]
fn outputs_must_be_contiguous_and_follow_their_inputs() {
    let manifest_file = manifest().to_file().unwrap().0;
    let out = |seq: u64, idx: u32| {
        let mut payload = to_bytes(&xynthex_tape::OutputHeader {
            seq: Seq(seq),
            out_index: idx,
        })
        .unwrap();
        payload.push(0);
        let mut f = Vec::new();
        put_frame(&mut f, 9, &payload).unwrap();
        f
    };
    let mut inputs = Vec::new();
    let mut w = TapeWriter::new(Vec::new(), None, Vec::new(), false);
    for s in 1..=3 {
        w.begin_input(header(s), 1, b"").unwrap();
        w.end_input().unwrap();
    }
    w.seal().unwrap();
    inputs.extend(w.into_sinks().0.unwrap());
    for (frames, ok) in [
        (vec![out(1, 0), out(1, 1), out(3, 0)], true),
        (vec![out(1, 1)], false),
        (vec![out(1, 0), out(1, 2)], false),
        (vec![out(2, 0), out(1, 0)], false),
        (vec![out(4, 0)], false),
        (vec![out(0, 0)], false),
    ] {
        let m = common::Mem {
            manifest: manifest_file.clone(),
            inputs: inputs.clone(),
            outputs: Some(frames.concat()),
            index: Vec::new(),
            summary: None,
        };
        let r = verify(m.streams(), &fingerprint_input(), false);
        assert_eq!(r.is_ok(), ok, "{r:?}");
    }
}

#[test]
fn every_incompatibility_is_refused() {
    let running = fingerprint_input();
    let refuse = |m: &Manifest, drift| {
        let (bytes, _) = m.to_file().unwrap();
        Manifest::from_file(&bytes).and_then(|(m, _)| compat::check(&m, &running, drift))
    };
    let field = |r: Result<Conformance, TapeError>| match r {
        Err(TapeError::Incompatible { field, .. }) => field,
        other => panic!("{other:?}"),
    };
    // Format: never relaxed.
    for drift in [false, true] {
        let mut m = manifest();
        m.format.tape_format = 2;
        assert_eq!(field(refuse(&m, drift)), "format.tape_format");
        let mut m = manifest();
        m.format.xenc = 2;
        assert_eq!(field(refuse(&m, drift)), "format.xenc");
    }
    // An unknown hash algorithm tag (only BLAKE3 exists): patch the tag.
    let mut payload = to_bytes(&manifest()).unwrap();
    payload[4..6].copy_from_slice(&9u16.to_le_bytes());
    let file = manifest_file_with_payload(&payload);
    assert!(matches!(
        Manifest::from_file(&file),
        Err(TapeError::Incompatible { field, .. }) if field == "format.hash"
    ));
    // The core fingerprint: refused, or non-conforming with drift allowed.
    let mut other = running.clone();
    other.source_trees = xynthex_types::xenc::SortedVec::new(vec![
        ("xynthex-core".to_owned(), "9999".to_owned()),
        ("xynthex-kernels".to_owned(), "2222".to_owned()),
        ("xynthex-tape".to_owned(), "3333".to_owned()),
        ("xynthex-types".to_owned(), "4444".to_owned()),
    ])
    .unwrap();
    let mut m = manifest();
    m.core_fingerprint = other.fingerprint().unwrap();
    m.fingerprint_input = other;
    assert_eq!(
        refuse(&m, false),
        Err(TapeError::Incompatible {
            field: "core_fingerprint.source_trees.xynthex-core".to_owned(),
            recorded: "9999".to_owned(),
            running: "1111".to_owned(),
        })
    );
    assert!(matches!(
        refuse(&m, true),
        Ok(Conformance::NonConforming { .. })
    ));
    type Edit = fn(&mut xynthex_tape::manifest::FingerprintInput);
    let edits: [(Edit, &str); 3] = [
        (|f| f.rustc = "1.98.0".to_owned(), "core_fingerprint.rustc"),
        (
            |f| f.opt_level = "2".to_owned(),
            "core_fingerprint.opt_level",
        ),
        (|f| f.config_schema = 2, "core_fingerprint.config_schema"),
    ];
    for (edit, name) in edits {
        let mut fi = fingerprint_input();
        edit(&mut fi);
        let mut m = manifest();
        m.core_fingerprint = fi.fingerprint().unwrap();
        m.fingerprint_input = fi;
        assert_eq!(field(refuse(&m, false)), name);
    }
    // A recorded fingerprint that is not the hash of its inputs: corrupt.
    let mut m = manifest();
    m.core_fingerprint[0] ^= 1;
    assert!(matches!(refuse(&m, true), Err(TapeError::Corrupt { .. })));
    // A wrong manifest hash or checksum: corrupt, drift or not.
    let (good, _) = manifest().to_file().unwrap();
    let mut bad_hash = good.clone();
    let n = bad_hash.len();
    // The hash frame: [len 4][kind 2][32 bytes][crc 4]; flip a hash byte
    // and fix its checksum.
    bad_hash[n - 10] ^= 1;
    let crc = crc32c::crc32c(&bad_hash[n - 42..n - 4]);
    bad_hash[n - 4..].copy_from_slice(&crc.to_le_bytes());
    assert!(matches!(
        Manifest::from_file(&bad_hash),
        Err(TapeError::Corrupt {
            reason: "manifest hash",
            ..
        })
    ));
    let mut bad_crc = good;
    bad_crc[10] ^= 1;
    assert!(matches!(
        Manifest::from_file(&bad_crc),
        Err(TapeError::Corrupt { .. })
    ));
}

#[test]
fn resimulation_follows_the_tier() {
    let agents = manifest().dependencies.agents;
    let mut m = manifest();
    assert!(check_resim(&m, &build(), &agents).is_ok());
    let mut other_triple = build();
    other_triple.target_triple = "x86_64-unknown-linux-gnu".to_owned();
    assert!(check_resim(&m, &other_triple, &agents).is_ok());
    m.run.tier = Tier::SamePlatform;
    assert!(check_resim(&m, &build(), &agents).is_ok());
    assert!(matches!(
        check_resim(&m, &other_triple, &agents),
        Err(TapeError::Incompatible { field, .. }) if field == "build.target_triple"
    ));
    m.run.tier = Tier::External;
    assert!(check_resim(&m, &build(), &agents).is_err());
    let m = manifest();
    let none = xynthex_types::xenc::SortedVec::new(vec![]).unwrap();
    assert!(matches!(
        check_resim(&m, &build(), &none),
        Err(TapeError::Incompatible { field, .. }) if field == "dependencies.agents"
    ));
}

#[test]
fn golden_manifest_and_json_view() {
    let (bytes, hash) = manifest().to_file().unwrap();
    let (back, stored) = Manifest::from_file(&bytes).unwrap();
    assert_eq!((back, stored), (manifest(), hash));
    assert_eq!(
        hex(&hash),
        "17d3cc5790aefc2c9f934198e6f94e4461444294edfa3a42a9238bad7216b595"
    );
    assert_eq!(
        hex(&fingerprint_input().fingerprint().unwrap()),
        "bc0e5907642476d92553d1df42890a47136cd0b647f5937a31bef2de6c8c5ac2"
    );
    assert_eq!(manifest().format, Format::CURRENT);
    assert_eq!(Format::CURRENT.hash, HashAlgorithm::Blake3);
    let json = manifest().to_json();
    assert!(json.contains("\"authoritative\": \"manifest.xm\""));
    assert!(json.contains("\"run_id\": \"00000000-0000-0000-0000-000000000001\""));
}

/// A fresh directory under the system temp dir for one test.
fn scratch(name: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("xynthex-tape-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    base
}

#[test]
fn a_run_directory_seals_atomically() {
    let base = scratch("seal");
    let dir = base.join("run");
    let mut run = RunWriter::create(&dir, manifest(), OutputMode::Persist, true).unwrap();
    for s in 1..=5 {
        let t = run.tape();
        t.begin_input(header(s), 1, b"in").unwrap();
        t.append_output(2, b"out").unwrap();
        t.end_input().unwrap();
    }
    // Before the seal the manifest has no results.
    let before = run::verify_dir(&dir, &fingerprint_input(), false).unwrap();
    assert!(!before.sealed);
    let sealed = run
        .seal(xynthex_tape::manifest::EndReason::Completed)
        .unwrap();
    assert_eq!(sealed.not_durable, None);
    let sealed = sealed.manifest;
    assert!(sealed.results.is_some());
    let report = run::verify_dir(&dir, &fingerprint_input(), false).unwrap();
    assert!(report.sealed);
    assert_eq!(report.output_check, OutputCheck::Verified);
    assert_eq!(report.manifest, sealed);
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    assert!(names.contains(&"manifest.json".to_owned()));
    // An existing directory is refused, and so is a manifest with results.
    assert!(RunWriter::create(&dir, manifest(), OutputMode::HashOnly, false).is_err());
    assert!(RunWriter::create(&base.join("other"), sealed, OutputMode::HashOnly, false).is_err());
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_hash_only_run_directory_has_no_output_file() {
    let base = scratch("hashonly");
    let dir = base.join("run");
    let mut run = RunWriter::create(&dir, manifest(), OutputMode::HashOnly, false).unwrap();
    let t = run.tape();
    t.begin_input(header(1), 1, b"in").unwrap();
    t.append_output(2, b"out").unwrap();
    t.end_input().unwrap();
    run.seal(xynthex_tape::manifest::EndReason::Stopped)
        .unwrap();
    assert!(!dir.join("outputs.xt").exists());
    let report = run::verify_dir(&dir, &fingerprint_input(), false).unwrap();
    assert_eq!(report.output_check, OutputCheck::NotVerifiable);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A sink that logs which stream each write goes to.
struct Logged {
    name: &'static str,
    log: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
}
impl Write for Logged {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.log.borrow_mut().push(self.name);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Sink for Logged {}

#[test]
fn flushes_write_inputs_then_outputs_then_the_index() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = |name| Logged {
        name,
        log: log.clone(),
    };
    let mut w = TapeWriter::new(sink("inputs"), Some(sink("outputs")), sink("index"), false);
    // Large outputs fill their chunk first; small inputs then checkpoint.
    let big = vec![0u8; 30_000];
    for s in 1..=CHECKPOINT_EVERY {
        w.begin_input(header(s), 1, b"").unwrap();
        if s <= 6 {
            w.append_output(1, &big).unwrap();
        }
        w.end_input().unwrap();
    }
    w.seal().unwrap();
    let log = log.borrow();
    assert!(log.contains(&"index"));
    // Every output write follows an input write of the same flush, and the
    // index is written only after both streams.
    for (i, name) in log.iter().enumerate() {
        match *name {
            "outputs" => assert!(log[..i].contains(&"inputs")),
            "index" => assert!(matches!(log[i - 1], "outputs" | "inputs")),
            _ => {}
        }
    }
    let first_out = log.iter().position(|n| *n == "outputs").unwrap();
    assert_eq!(log[first_out - 1], "inputs");
}

#[test]
fn a_failed_seal_publishes_nothing() {
    // The JSON view cannot be written (a directory is in the way of its
    // temporary file): the seal fails before its commit point, and the run
    // stays unsealed on disk.
    let base = scratch("failed-seal");
    let dir = base.join("run");
    let mut run = RunWriter::create(&dir, manifest(), OutputMode::Persist, false).unwrap();
    let t = run.tape();
    t.begin_input(header(1), 1, b"in").unwrap();
    t.end_input().unwrap();
    std::fs::create_dir(dir.join("manifest.json.tmp")).unwrap();
    assert!(
        run.seal(xynthex_tape::manifest::EndReason::Completed)
            .is_err()
    );
    let report = run::verify_dir(&dir, &fingerprint_input(), false).unwrap();
    assert!(!report.sealed);
    assert_eq!(report.output_check, OutputCheck::Unsealed);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn the_index_must_cover_the_grid_exactly() {
    // Sealed: every multiple of 65 536 and the last input.
    let mem = write_run(CHECKPOINT_EVERY + 1, |_| 0, 1, true, true);
    let all = checkpoints(&mem.index);
    assert_eq!(all.len(), 2);
    let index_of = |cps: &[Checkpoint]| {
        let mut index = Vec::new();
        for cp in cps {
            put_frame(&mut index, KIND_CHECKPOINT, &to_bytes(cp).unwrap()).unwrap();
        }
        index
    };
    for kept in [vec![all[1]], vec![all[0]], vec![]] {
        let mut m = mem.clone();
        m.index = index_of(&kept);
        assert!(
            matches!(
                verify(m.streams(), &fingerprint_input(), false),
                Err(TapeError::Corrupt {
                    file: "index.xt",
                    ..
                })
            ),
            "{kept:?}"
        );
    }
    // Unsealed and interrupted between the flush of input 65 536 and its
    // checkpoint: the only checkpoint that may be missing.
    let mem = write_run(CHECKPOINT_EVERY, |_| 0, 1, true, false);
    assert_eq!(checkpoints(&mem.index).len(), 1);
    let mut m = mem.clone();
    m.index.clear();
    let report = verify(m.streams(), &fingerprint_input(), false).unwrap();
    assert_eq!(report.last_seq, Some(Seq(CHECKPOINT_EVERY)));
    // Unsealed past the grid: the checkpoint of 65 536 is mandatory.
    let mut past = write_run(CHECKPOINT_EVERY + 2_300, |_| 0, 1, true, false);
    assert!(past.inputs.len() > usize::try_from(checkpoints(&past.index)[0].input_bytes).unwrap());
    past.index.clear();
    assert!(matches!(
        verify(past.streams(), &fingerprint_input(), false),
        Err(TapeError::Corrupt {
            file: "index.xt",
            ..
        })
    ));
}

#[test]
fn a_seal_can_be_retried_and_publishes_once() {
    let base = scratch("retry");
    let dir = base.join("run");
    let mut run = RunWriter::create(&dir, manifest(), OutputMode::Persist, true).unwrap();
    let t = run.tape();
    t.begin_input(header(1), 1, b"in").unwrap();
    t.end_input().unwrap();
    // The rename onto manifest.xm fails: a non-empty directory is there.
    std::fs::remove_file(dir.join("manifest.xm")).unwrap();
    std::fs::create_dir(dir.join("manifest.xm")).unwrap();
    std::fs::write(dir.join("manifest.xm").join("x"), b"x").unwrap();
    let aborted = EndReason::Aborted {
        cause: AbortCause::Class4Limit {
            t: SimTime(5),
            limit: 1_000,
        },
    };
    assert!(run.seal(aborted.clone()).is_err());
    // The streams are sealed: no more inputs.
    assert!(matches!(
        run.tape().begin_input(header(2), 1, b""),
        Err(TapeError::Sealed)
    ));
    std::fs::remove_dir_all(dir.join("manifest.xm")).unwrap();
    // The retry only publishes the manifest, with the first end reason.
    let sealed = run.seal(EndReason::Completed).unwrap();
    assert_eq!(sealed.manifest.results.as_ref().unwrap().end, aborted);
    assert_eq!(run.seal(EndReason::Stopped).unwrap(), sealed);
    let report = run::verify_dir(&dir, &fingerprint_input(), false).unwrap();
    assert!(report.sealed);
    assert_eq!(report.checkpoints, 1);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn golden_end_reasons() {
    let enc = |e: &EndReason| hex(&to_bytes(e).unwrap());
    assert_eq!(enc(&EndReason::Completed), "0000");
    assert_eq!(enc(&EndReason::Stopped), "0100");
    assert_eq!(
        enc(&EndReason::Fatal { seq: Seq(7) }),
        "02000700000000000000"
    );
    let reasons = [
        (
            EndReason::Aborted {
                cause: AbortCause::Schedule { error: vec![9, 8] },
            },
            "0300000002000000".to_owned() + "0908",
        ),
        (
            EndReason::Aborted {
                cause: AbortCause::Class4Limit {
                    t: SimTime(5),
                    limit: 1_000,
                },
            },
            "030001000500000000000000e803000000000000".to_owned(),
        ),
        (
            EndReason::Aborted {
                cause: AbortCause::SeqExhausted,
            },
            "03000200".to_owned(),
        ),
        (
            EndReason::Aborted {
                cause: AbortCause::HubGone,
            },
            "03000300".to_owned(),
        ),
    ];
    for (reason, golden) in reasons {
        assert_eq!(enc(&reason), golden);
        assert_eq!(
            from_bytes::<EndReason>(&to_bytes(&reason).unwrap()).unwrap(),
            reason
        );
    }
    assert!(from_bytes::<EndReason>(&[4, 0]).is_err());
    assert!(from_bytes::<EndReason>(&[3, 0, 4, 0]).is_err());
}

/// XM5-08: the lockstep group and results round trip as a trailing
/// extension; a manifest without them keeps its bytes (the golden above);
/// a non canonical extension is refused at decode.
#[test]
fn the_lockstep_extension_round_trips() {
    use xynthex_tape::manifest::{
        EndReason, EvalRole, Lockstep, LockstepEnd, LockstepOutcome, Results,
    };
    use xynthex_types::xenc::SortedVec;
    let plain = manifest().to_file().unwrap().0;
    assert!(!manifest().to_json().contains("lockstep"));
    let group = |agents: Vec<(u32, [u8; 32])>, max_commands| Lockstep {
        max_commands,
        role: EvalRole::Control,
        training_ref: Some([3; 32]),
        agents: SortedVec::new(agents).unwrap(),
    };
    let mut m = manifest();
    m.lockstep = Some(group(vec![(2, [7; 32]), (5, [8; 32])], 3));
    let (bytes, hash) = m.to_file().unwrap();
    assert_ne!(bytes, plain);
    assert_eq!(Manifest::from_file(&bytes).unwrap(), (m.clone(), hash));
    assert!(m.to_json().contains("\"policy_hash\""));
    let results = |decisions: Vec<(u32, u64)>| Results {
        last_seq: None,
        input_count: 0,
        final_t: None,
        input_hash: [1; 32],
        output_hash: [2; 32],
        input_bytes: 0,
        output_bytes: 0,
        outputs_persisted: false,
        end: EndReason::Stopped,
        lockstep: Some(LockstepOutcome {
            end: Some(LockstepEnd::Truncated),
            decisions: SortedVec::new(decisions).unwrap(),
        }),
    };
    m.results = Some(results(vec![(2, 4), (5, 4)]));
    let (bytes, hash) = m.to_file().unwrap();
    assert_eq!(Manifest::from_file(&bytes).unwrap(), (m.clone(), hash));

    // Refused: no controlled agent, max_commands 0, a repeated id, results
    // without the group, decision counts not keyed by the controlled ids.
    let mut bad = Vec::new();
    for g in [
        group(vec![], 3),
        group(vec![(2, [7; 32])], 0),
        group(vec![(2, [7; 32]), (2, [8; 32])], 3),
    ] {
        let mut b = manifest();
        b.lockstep = Some(g);
        bad.push(b);
    }
    let mut b = manifest();
    b.results = Some(results(vec![(2, 1)]));
    bad.push(b);
    let mut b = m.clone();
    b.results = Some(results(vec![(2, 4)]));
    bad.push(b);
    for b in bad {
        assert!(b.to_file().is_err(), "{:?}", b.lockstep);
    }

    // The decode side: the plain record crafted by hand with a bad
    // extension appended, so the encoder's own check is not involved.
    use xynthex_types::xenc::{Encode, from_bytes, to_bytes};
    let crafted = |base: &Manifest, g: Option<Lockstep>, o: Option<LockstepOutcome>| {
        let mut bytes = to_bytes(base).unwrap();
        g.encode(&mut bytes).unwrap();
        o.encode(&mut bytes).unwrap();
        bytes
    };
    let mut with_results = manifest();
    with_results.results = Some(results(vec![(2, 4)]));
    with_results.results.as_mut().unwrap().lockstep = None;
    let outcome = |decisions: Vec<(u32, u64)>| LockstepOutcome {
        end: None,
        decisions: SortedVec::new(decisions).unwrap(),
    };
    let cases = [
        crafted(&manifest(), Some(group(vec![], 3)), None),
        crafted(&manifest(), Some(group(vec![(2, [7; 32])], 0)), None),
        crafted(
            &manifest(),
            Some(group(vec![(2, [7; 32]), (2, [8; 32])], 3)),
            None,
        ),
        crafted(&with_results, None, Some(outcome(vec![(2, 4)]))),
        crafted(
            &with_results,
            Some(group(vec![(2, [7; 32]), (5, [8; 32])], 3)),
            Some(outcome(vec![(2, 4)])),
        ),
    ];
    for bytes in cases {
        assert!(from_bytes::<Manifest>(&bytes).is_err());
    }
    // The crafting is sound: a valid extension decodes.
    let good = crafted(
        &with_results,
        Some(group(vec![(2, [7; 32])], 3)),
        Some(outcome(vec![(2, 4)])),
    );
    assert!(from_bytes::<Manifest>(&good).is_ok());
}

/// XM5-15a (ADR 0016 section 15): the refusals block round trips after the
/// lockstep extension, with and without the library extension; a manifest
/// without refusals keeps its bytes; a non canonical block is refused.
#[test]
fn the_refusals_block_round_trips() {
    use xynthex_tape::identity::{REFUSALS_VERSION, SCHEMA_REFUSALS};
    use xynthex_tape::manifest::{Block, EvalRole, Library, Lockstep};
    use xynthex_types::SimTime;
    use xynthex_types::xenc::{Encode, SortedVec, from_bytes, to_bytes};
    let mut m = manifest();
    m.lockstep = Some(Lockstep {
        max_commands: 3,
        role: EvalRole::Training,
        training_ref: None,
        agents: SortedVec::new(vec![(2, [7; 32]), (3, [8; 32])]).unwrap(),
    });
    let plain = m.to_file().unwrap().0;
    let list = |v: Vec<(u32, u64)>| {
        SortedVec::new(v.into_iter().map(|(a, t)| (a, SimTime(t))).collect()).unwrap()
    };
    let mut r = m.clone();
    r.refusals = Some(list(vec![(2, 1), (2, 5), (3, 1)]));
    let (bytes, hash) = r.to_file().unwrap();
    assert_ne!(bytes, plain);
    assert_eq!(Manifest::from_file(&bytes).unwrap(), (r.clone(), hash));
    assert!(r.to_json().contains("\"refusals\""));
    assert!(!m.to_json().contains("\"refusals\""));
    // With the library extension before it.
    let block = |schema, version| Block {
        schema,
        version,
        bytes: vec![1, 2],
    };
    let mut l = r.clone();
    l.library = Some(Library {
        scenario: block(xynthex_tape::identity::SCHEMA_SCENARIO, 1),
        occurrence: block(xynthex_tape::identity::SCHEMA_OCCURRENCE, 1),
    });
    let (bytes, hash) = l.to_file().unwrap();
    assert_eq!(Manifest::from_file(&bytes).unwrap(), (l, hash));

    // Refused at encode: empty, an agent not controlled, no group.
    let mut bad = Vec::new();
    let mut b = m.clone();
    b.refusals = Some(list(vec![]));
    bad.push(b);
    let mut b = m.clone();
    b.refusals = Some(list(vec![(4, 1)]));
    bad.push(b);
    let mut b = manifest();
    b.refusals = Some(list(vec![(2, 1)]));
    bad.push(b);
    for b in bad {
        assert!(b.to_file().is_err(), "{:?}", b.refusals);
    }
    // Refused at decode: another schema id or version after the lockstep
    // extension.
    for (schema, version) in [(SCHEMA_REFUSALS, REFUSALS_VERSION + 1), (10, 1)] {
        let mut bytes = to_bytes(&m).unwrap();
        Block {
            schema,
            version,
            bytes: to_bytes(&list(vec![(2, 1)])).unwrap(),
        }
        .encode(&mut bytes)
        .unwrap();
        assert!(from_bytes::<Manifest>(&bytes).is_err());
    }

    // Refused at decode: the block crafted by hand after the lockstep
    // extension, so the encoder's own checks are not involved.
    use xynthex_tape::manifest::{EndReason, LockstepEnd, LockstepOutcome, Results};
    let raw = |pairs: Vec<(u32, u64)>| -> Vec<u8> {
        let v: Vec<(u32, SimTime)> = pairs.into_iter().map(|(a, t)| (a, SimTime(t))).collect();
        to_bytes(&v).unwrap()
    };
    let crafted = |base: &Manifest, body: Vec<u8>| -> Vec<u8> {
        let mut bytes = to_bytes(base).unwrap();
        Block {
            schema: SCHEMA_REFUSALS,
            version: REFUSALS_VERSION,
            bytes: body,
        }
        .encode(&mut bytes)
        .unwrap();
        bytes
    };
    let mut sealed = m.clone();
    sealed.results = Some(Results {
        last_seq: None,
        input_count: 0,
        final_t: None,
        input_hash: [1; 32],
        output_hash: [2; 32],
        input_bytes: 0,
        output_bytes: 0,
        outputs_persisted: false,
        end: EndReason::Stopped,
        lockstep: Some(LockstepOutcome {
            end: Some(LockstepEnd::Truncated),
            decisions: SortedVec::new(vec![(2, 2), (3, 2)]).unwrap(),
        }),
    });
    let no_group = manifest();
    for (base, body, what) in [
        (&m, raw(vec![(3, 1), (2, 1)]), "unsorted"),
        (&m, raw(vec![(2, 1), (2, 1)]), "duplicate"),
        (&m, raw(vec![(4, 1)]), "an agent not controlled"),
        (&m, raw(vec![]), "empty"),
        (&no_group, raw(vec![(2, 1)]), "no lockstep group"),
        (
            &sealed,
            raw(vec![(2, 1), (2, 2), (2, 3)]),
            "more than its decisions",
        ),
    ] {
        let bytes = crafted(base, body);
        assert!(from_bytes::<Manifest>(&bytes).is_err(), "{what}");
    }
    // The crafting is sound: a valid block decodes, at most the decisions.
    assert!(from_bytes::<Manifest>(&crafted(&sealed, raw(vec![(2, 1), (2, 2), (3, 1)]))).is_ok());
    let mut over = sealed.clone();
    over.refusals = Some(list(vec![(3, 1), (3, 2), (3, 3)]));
    assert!(over.to_file().is_err(), "more refusals than decisions");
}

/// XM8-15a: the trigger block is the last trailing block. It round trips
/// alone and after the library extension, the refusals block and a
/// benchmark group; it enters the scenario hash; a trigger block that is
/// not last and a cap of 0 are refused.
#[test]
fn the_trigger_block_is_last_and_reads_back() {
    use xynthex_tape::identity::{SCHEMA_OCCURRENCE, SCHEMA_SCENARIO, scenario_hash};
    use xynthex_tape::manifest::{
        BenchmarkGroup, Block, EvalRole, Library, Lockstep, triggers_block,
    };
    use xynthex_types::SimTime;
    use xynthex_types::xenc::{Encode, SortedVec, from_bytes, to_bytes};
    let round_trips = |m: &Manifest| {
        let bytes = to_bytes(m).unwrap();
        assert_eq!(&from_bytes::<Manifest>(&bytes).unwrap(), m);
        bytes
    };
    let mut m = manifest();
    // Distinct configuration schema ids, as a real manifest's, so the
    // scenario hash is defined.
    m.agents.schema = 2;
    m.fundamental.schema = 3;
    let plain = to_bytes(&m).unwrap();
    let mut t = m.clone();
    t.trigger_cap = Some(3);
    let alone = round_trips(&t);
    assert!(alone.starts_with(&plain));
    // The empty lockstep extension, then the block.
    assert_eq!(alone[plain.len()..plain.len() + 2], [0, 0]);
    assert_ne!(scenario_hash(&t).unwrap(), scenario_hash(&m).unwrap());
    let block = |schema| Block {
        schema,
        version: 1,
        bytes: vec![1, 2],
    };
    let library = Library {
        scenario: block(SCHEMA_SCENARIO),
        occurrence: block(SCHEMA_OCCURRENCE),
    };
    // After the library extension.
    let mut l = t.clone();
    l.library = Some(library.clone());
    round_trips(&l);
    // After the refusals block, with and without the library extension.
    let mut r = t.clone();
    r.lockstep = Some(Lockstep {
        max_commands: 3,
        role: EvalRole::Training,
        training_ref: None,
        agents: SortedVec::new(vec![(2, [7; 32])]).unwrap(),
    });
    r.refusals = Some(SortedVec::new(vec![(2, SimTime(1))]).unwrap());
    round_trips(&r);
    r.library = Some(library.clone());
    round_trips(&r);
    // After a benchmark group.
    let mut b = t.clone();
    b.benchmark = Some(BenchmarkGroup {
        role: EvalRole::Tuning,
        training_ref: [1; 32],
        baseline: "mm-grid".to_owned(),
        point: 3,
        point_hash: [2; 32],
        fixed: SortedVec::new(Vec::new()).unwrap(),
        agents: vec![(41, 41)],
        spec_id: "o1-a1-r0-e1-0".to_owned(),
    });
    round_trips(&b);
    // A trigger block before the library extension is refused.
    let mut early = plain.clone();
    early.extend([0, 0]);
    triggers_block(3).encode(&mut early).unwrap();
    library.encode(&mut early).unwrap();
    assert!(from_bytes::<Manifest>(&early).is_err());
    // A cap of 0, written or read.
    let mut zero = m.clone();
    zero.trigger_cap = Some(0);
    assert!(to_bytes(&zero).is_err());
    let mut read = plain.clone();
    read.extend([0, 0]);
    Block {
        schema: xynthex_tape::identity::SCHEMA_TRIGGERS,
        version: 1,
        bytes: to_bytes(&0_u32).unwrap(),
    }
    .encode(&mut read)
    .unwrap();
    assert!(from_bytes::<Manifest>(&read).is_err());
}
