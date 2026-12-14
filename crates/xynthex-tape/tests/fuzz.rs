//! Decoder robustness (CORE 9 item 12). The toolchain is stable, so the
//! fuzzing is a fixed-seed proptest: structured mutations of valid runs
//! (bit flips, overwritten bytes, truncation, insertion, hostile lengths)
//! and random bytes, through every reader. Each case must end in a typed
//! result: a panic fails the test. The CI runs 5 000 cases; the ignored
//! test runs a million by hand (`cargo test -- --ignored`).

mod common;

use common::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use xynthex_tape::manifest::Manifest;
use xynthex_tape::reader::{InputReader, verify};
use xynthex_tape::records::{Checkpoint, InputHeader, OutputHeader};
use xynthex_types::Decimal;
use xynthex_types::xenc::{SortedVec, from_bytes};

/// One mutation: `(op, position, value)`.
type Op = (u8, u32, u32);

fn mutate(bytes: &mut Vec<u8>, ops: &[Op]) {
    for &(op, pos, value) in ops {
        let len = bytes.len();
        let at = if len == 0 { 0 } else { pos as usize % len };
        match op % 6 {
            0 if len > 0 => bytes[at] ^= 1 << (value % 8),
            1 if len > 0 => bytes[at] = value.to_le_bytes()[0],
            2 => bytes.truncate(at),
            3 => bytes.insert(at.min(len), value.to_le_bytes()[0]),
            // A hostile u32 (a frame length, a sequence length) anywhere.
            4 if len >= 4 => {
                let at = at.min(len - 4);
                let v = match value % 4 {
                    0 => u32::MAX,
                    1 => u32::MAX - value % 1024,
                    2 => 16 * 1024 * 1024 + 1,
                    _ => value,
                };
                bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
            _ => bytes.push(value.to_le_bytes()[0]),
        }
    }
}

fn bases() -> Vec<Mem> {
    vec![
        write_run(12, |s| u32::try_from(s % 3).unwrap(), 6, true, true),
        write_run(12, |s| u32::try_from(s % 3).unwrap(), 6, false, true),
        write_run(4, |_| 2, 70_000, true, false),
        write_run(0, |_| 0, 0, true, true),
    ]
}

/// Every reader over a run; nothing may panic.
fn read_everything(m: &Mem) {
    let _ = verify(m.streams(), &fingerprint_input(), false);
    let _ = verify(m.streams(), &fingerprint_input(), true);
    let _ = Manifest::from_file(&m.manifest);
    let mut r = InputReader::new(m.inputs.as_slice());
    while let Ok(Some(_)) = r.next_input() {}
}

fn runner(cases: u32, seed: u8) -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]),
    )
}

fn mutations(cases: u32) {
    let bases = bases();
    for m in &bases {
        verify(m.streams(), &fingerprint_input(), false).unwrap();
    }
    let op = (any::<u8>(), any::<u32>(), any::<u32>());
    let strategy = (
        0..bases.len(),
        0usize..4,
        proptest::collection::vec(op, 1..6),
    );
    runner(cases, 5)
        .run(&strategy, |(base, stream, ops)| {
            let mut m = bases[base].clone();
            match stream {
                0 => mutate(&mut m.manifest, &ops),
                1 => mutate(&mut m.inputs, &ops),
                2 => match m.outputs.as_mut() {
                    Some(o) => mutate(o, &ops),
                    None => mutate(&mut m.index, &ops),
                },
                _ => mutate(&mut m.index, &ops),
            }
            read_everything(&m);
            Ok(())
        })
        .unwrap();
}

fn random_bytes(cases: u32) {
    let strategy = proptest::collection::vec(any::<u8>(), 0..512);
    runner(cases, 9)
        .run(&strategy, |bytes| {
            let _ = Manifest::from_file(&bytes);
            let _ = from_bytes::<Manifest>(&bytes);
            let _ = from_bytes::<Checkpoint>(&bytes);
            let _ = from_bytes::<InputHeader>(&bytes);
            let _ = from_bytes::<OutputHeader>(&bytes);
            let _ = from_bytes::<Vec<Option<Decimal>>>(&bytes);
            let _ = from_bytes::<SortedVec<(String, u64)>>(&bytes);
            let _ = from_bytes::<Vec<Vec<Vec<u8>>>>(&bytes);
            let mut r = InputReader::new(bytes.as_slice());
            while let Ok(Some(_)) = r.next_input() {}
            let m = Mem {
                manifest: bytes.clone(),
                inputs: bytes.clone(),
                outputs: Some(bytes.clone()),
                index: bytes.clone(),
                summary: None,
            };
            read_everything(&m);
            Ok(())
        })
        .unwrap();
}

#[test]
fn fuzz_mutated_runs() {
    mutations(3_000);
}

#[test]
fn fuzz_random_bytes() {
    random_bytes(2_000);
}

#[test]
#[ignore = "a million cases; run by hand"]
fn fuzz_long() {
    mutations(700_000);
    random_bytes(300_000);
}
