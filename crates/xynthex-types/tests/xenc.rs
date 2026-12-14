//! `xenc` round trips and canonical form (CORE 10.1).

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use xynthex_types::xenc::{SortedVec, from_bytes, to_bytes};
use xynthex_types::{Decimal, ExecId, Seq, SimTime};

fn runner(seed: u8) -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases: 1_000,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]),
    )
}

#[test]
fn decimals_round_trip_canonically() {
    let bound = (1i128 << 96) - 1;
    runner(1)
        .run(&(-bound..=bound, 0u32..=28), |(m, scale)| {
            let d = Decimal::from_i128_with_scale(m, scale);
            let bytes = to_bytes(&d).unwrap();
            prop_assert_eq!(bytes.len(), 17);
            let back: Decimal = from_bytes(&bytes).unwrap();
            // Same value and same scale, and the same bytes again.
            prop_assert_eq!(back, d);
            prop_assert_eq!(back.scale(), d.scale());
            prop_assert_eq!(to_bytes(&back).unwrap(), bytes);
            Ok(())
        })
        .unwrap();
}

type Composite = (SortedVec<(u64, String)>, Vec<Option<i64>>, ExecId, SimTime);

#[test]
fn composite_values_round_trip() {
    let item = (any::<u64>(), ".{0,12}", proptest::option::of(any::<i64>()));
    runner(2)
        .run(&proptest::collection::vec(item, 0..20), |items| {
            let mut keyed: Vec<(u64, String)> =
                items.iter().map(|(k, s, _)| (*k, s.clone())).collect();
            keyed.sort();
            keyed.dedup_by(|a, b| a.0 == b.0);
            let sorted = SortedVec::new(keyed).unwrap();
            let value = (
                sorted,
                items.iter().map(|(_, _, o)| *o).collect::<Vec<_>>(),
                ExecId {
                    seq: Seq(items.len() as u64),
                    index: 3,
                },
                SimTime(7),
            );
            let bytes = to_bytes(&value).unwrap();
            let back: Composite = from_bytes(&bytes).unwrap();
            prop_assert_eq!(back, value);
            Ok(())
        })
        .unwrap();
}
