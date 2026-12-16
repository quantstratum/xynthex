//! Fixtures shared by the tape tests.

#![allow(dead_code)]

use xynthex_tape::InputHeader;
use xynthex_tape::frame::put_frame;
use xynthex_tape::manifest::{
    Block, Build, ClockMode, CrateRef, Dependencies, EndReason, FingerprintInput, Format,
    KIND_MANIFEST, KIND_MANIFEST_HASH, Manifest, Results, Run, StopCondition, Tier,
};
use xynthex_tape::reader::Streams;
use xynthex_tape::writer::{SealSummary, TapeWriter};
use xynthex_types::xenc::SortedVec;
use xynthex_types::{Decimal, Seq, SimTime};

pub fn crate_ref(name: &str, version: &str) -> CrateRef {
    CrateRef {
        name: name.to_owned(),
        version: version.to_owned(),
        checksum: format!("{name}-{version}-sum"),
    }
}

pub fn fingerprint_input() -> FingerprintInput {
    FingerprintInput {
        tape_format: 1,
        xenc: 1,
        source_trees: SortedVec::new(vec![
            ("xynthex-core".to_owned(), "1111".to_owned()),
            ("xynthex-kernels".to_owned(), "2222".to_owned()),
            ("xynthex-tape".to_owned(), "3333".to_owned()),
            ("xynthex-types".to_owned(), "4444".to_owned()),
        ])
        .unwrap(),
        core_set: SortedVec::new(vec![
            crate_ref("blake3", "1.8.7"),
            crate_ref("libm", "0.2.15"),
        ])
        .unwrap(),
        rustc: "1.99.1".to_owned(),
        profile: "release".to_owned(),
        opt_level: "3".to_owned(),
        features: SortedVec::new(vec![]).unwrap(),
        config_schema: 1,
    }
}

pub fn build() -> Build {
    Build {
        version: "0.1.0".to_owned(),
        git_commit: "abc123".to_owned(),
        dirty: false,
        rustc: "1.99.1".to_owned(),
        target_triple: "aarch64-apple-darwin".to_owned(),
        profile: "release".to_owned(),
        opt_level: "3".to_owned(),
        features: SortedVec::new(vec![]).unwrap(),
        cargo_lock: [7; 32],
    }
}

pub fn manifest() -> Manifest {
    let fi = fingerprint_input();
    Manifest {
        format: Format::CURRENT,
        run: Run {
            run_id: "00000000-0000-0000-0000-000000000001".to_owned(),
            seed: 42,
            start: SimTime::from_millis(1_798_761_600_000).unwrap(),
            stop: StopCondition::AfterInputs(1_000),
            clock_mode: ClockMode::Afap,
            speed_factor: Decimal::ONE,
            tier: Tier::CrossPlatform,
            external_participants: false,
        },
        build: build(),
        dependencies: Dependencies {
            core_set: fi.core_set.clone(),
            agents: SortedVec::new(vec![crate_ref("xynthex-agents", "0.1.0")]).unwrap(),
        },
        core_fingerprint: fi.fingerprint().unwrap(),
        fingerprint_input: fi,
        initial_config: Block {
            schema: 1,
            version: 1,
            bytes: vec![1, 2, 3],
        },
        agents: Block::default(),
        fundamental: Block::default(),
        lockstep: None,
        library: None,
        refusals: None,
        benchmark: None,
        trigger_cap: None,
        carry: None,
        results: None,
    }
}

pub fn header(seq: u64) -> InputHeader {
    InputHeader {
        seq: Seq(seq),
        t: SimTime(seq / 3 * 1_000_000),
        class: u8::try_from(seq % 3).unwrap() + 1,
        sub: 0,
    }
}

/// An in-memory run.
#[derive(Debug, Clone)]
pub struct Mem {
    pub manifest: Vec<u8>,
    pub inputs: Vec<u8>,
    pub outputs: Option<Vec<u8>>,
    pub index: Vec<u8>,
    pub summary: Option<SealSummary>,
}

impl Mem {
    pub fn streams(&self) -> Streams<&[u8]> {
        Streams {
            manifest: self.manifest.clone(),
            inputs: self.inputs.as_slice(),
            outputs: self.outputs.as_deref(),
            index: self.index.as_slice(),
        }
    }
}

/// Writes `n` inputs; input `s` has `outputs(s)` outputs; bodies of
/// `body` bytes.
pub fn write_run(
    n: u64,
    outputs: impl Fn(u64) -> u32,
    body: usize,
    persist: bool,
    seal: bool,
) -> Mem {
    let mut w = TapeWriter::new(Vec::new(), persist.then(Vec::new), Vec::new(), false);
    for s in 1..=n {
        let b: Vec<u8> = (0..body)
            .map(|i| u8::try_from((usize::try_from(s).expect("fits in usize") + i) % 251).unwrap())
            .collect();
        w.begin_input(header(s), 3, &b).unwrap();
        for k in 0..outputs(s) {
            assert_eq!(w.append_output(9, &b[..b.len().min(5)]).unwrap(), k);
        }
        w.end_input().unwrap();
    }
    let mut m = manifest();
    let summary = if seal {
        let s = w.seal().unwrap();
        m.results = Some(Results {
            last_seq: s.last_seq,
            input_count: s.input_count,
            final_t: s.final_t,
            input_hash: s.input_hash,
            output_hash: s.output_hash,
            input_bytes: s.input_bytes,
            output_bytes: s.output_bytes,
            outputs_persisted: persist,
            end: EndReason::Completed,
            lockstep: None,
        });
        Some(s)
    } else {
        None
    };
    // Unsealed, the sinks hold only what was flushed (at full chunks and
    // checkpoints), as after an interruption.
    let (inputs, outputs, index) = w.into_sinks();
    Mem {
        manifest: m.to_file().unwrap().0,
        inputs: inputs.unwrap(),
        outputs,
        index,
        summary,
    }
}

/// `manifest.xm` bytes for a manifest whose first frame payload is
/// `payload`, with a correct hash frame.
pub fn manifest_file_with_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_frame(&mut out, KIND_MANIFEST, payload).unwrap();
    let hash = *blake3::hash(&out).as_bytes();
    put_frame(&mut out, KIND_MANIFEST_HASH, &hash).unwrap();
    out
}
