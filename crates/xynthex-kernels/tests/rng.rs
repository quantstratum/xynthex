//! Random streams (XM2-04): known answers, golden draws, independence and
//! snapshots (CORE 6, CORE 9 item 7).
//!
//! The golden bit patterns run in both CI jobs (x86_64 Linux and aarch64
//! macOS), so a draw that differs between the targets fails one of them.

use rust_decimal::Decimal;
use xynthex_kernels::rng::{
    Domain, Rate, RngError, SplitMix64, Stream, StreamKey, Xoshiro256PlusPlus, ZeroState,
};

fn rate(value: &str) -> Rate {
    Rate::new(value.parse().expect("decimal")).expect("rate")
}

/// SplitMix64 against the reference `splitmix64.c` (the vectors published
/// in rand_xoshiro 0.7, `splitmix64.rs`).
#[test]
fn splitmix64_known_answers() {
    let mut generator = SplitMix64::new(1_477_776_061_723_855_037);
    let expected: [u64; 10] = [
        1_985_237_415_132_408_290,
        2_979_275_885_539_914_483,
        13_511_426_838_097_143_398,
        8_488_337_342_461_049_707,
        15_141_737_807_933_549_159,
        17_093_170_987_380_407_015,
        16_389_528_042_912_955_399,
        13_177_319_091_862_933_652,
        10_841_969_400_225_389_492,
        17_094_824_097_954_834_098,
    ];
    for value in expected {
        assert_eq!(generator.next_u64(), value);
    }
}

/// xoshiro256++ against the reference `xoshiro256plusplus.c` from state
/// `[1, 2, 3, 4]` (the vectors published in rand_xoshiro 0.7).
#[test]
fn xoshiro256plusplus_known_answers() {
    let mut generator = Xoshiro256PlusPlus::from_state([1, 2, 3, 4]).expect("state");
    let expected: [u64; 10] = [
        41_943_041,
        58_720_359,
        3_588_806_011_781_223,
        3_591_011_842_654_386,
        9_228_616_714_210_784_205,
        9_973_669_472_204_895_162,
        14_011_001_112_246_962_877,
        12_406_186_145_184_390_807,
        15_849_039_046_786_891_736,
        10_450_023_813_501_588_000,
    ];
    for value in expected {
        assert_eq!(generator.next_u64(), value);
    }
    assert_eq!(Xoshiro256PlusPlus::from_state([0; 4]), Err(ZeroState));
}

/// The derivation of CORE 6.1, checked against an independent
/// implementation: the stream seed, the four SplitMix64 outputs that seed
/// the generator, and the first outputs.
#[test]
fn stream_derivation_golden() {
    let key = StreamKey::new(Domain::AGENT, 7, 0);
    assert_eq!(key.stream_seed(42), 0x3e2d_a5c1_1c02_328b);
    let mut stream = Stream::new(42, key);
    assert_eq!(
        stream.state(),
        [
            0x461f_42f1_5303_d12f,
            0x52eb_aa26_2aeb_1198,
            0xe168_fea9_96d1_f660,
            0x60a9_0a3a_174b_076c,
        ]
    );
    assert_eq!(stream.next_u64(), 0xdbd4_6a5d_a0d7_3555);
    assert_eq!(stream.next_u64(), 0x0f3f_3695_365f_660f);
    assert_eq!(stream.next_u64(), 0x6533_4302_e586_1cb0);
    assert_eq!(
        StreamKey::new(Domain::LAT_IN, 3, 1).stream_seed(0x5eed),
        0xb607_24b0_c8e1_1b35
    );
    assert_eq!(
        StreamKey::new(Domain::FUNDAMENTAL, 3, 1).stream_seed(0x5eed),
        0xe962_eefb_bff8_6b1c
    );
    assert_eq!(
        StreamKey::new(Domain::SCENARIO, 3, 1).stream_seed(0x5eed),
        0x2b69_8185_3503_46b9
    );
}

/// Golden draws of every distribution, as bit patterns.
#[test]
fn distribution_golden_bits() {
    let mut stream = Stream::new(42, StreamKey::new(Domain::AGENT, 7, 0));
    for _ in 0..3 {
        stream.next_u64();
    }
    assert_eq!(stream.unit().to_bits(), 0x3fe1_93f8_87c0_d36d);
    assert_eq!(stream.open_unit().to_bits(), 0x3fe2_9e9c_00bc_1899);
    assert_eq!(
        stream.exponential(rate("2")).to_bits(),
        0x3fd6_135f_7d70_1a97
    );
    assert_eq!(stream.standard_normal().to_bits(), 0x3ff0_dbd8_4b1c_59c4);
    assert_eq!(stream.standard_normal().to_bits(), 0xbfe2_751c_c9f7_25bf);
    assert_eq!(
        stream.poisson_gap(rate("0.25")).to_bits(),
        0x4018_cbb8_3fa8_66e6
    );
}

/// CORE 9 item 7: a stream's draws do not depend on which other streams
/// exist, were created first, or were drawn from, in any order.
#[test]
fn streams_are_independent_of_each_other() {
    let run_seed = 0x0123_4567_89ab_cdef;
    let target = StreamKey::new(Domain::AGENT, 5, 0);
    let reference: Vec<u64> = {
        let mut stream = Stream::new(run_seed, target);
        (0..64).map(|_| stream.next_u64()).collect()
    };
    // A deterministic schedule of other streams and draws, interleaved with
    // the target's draws.
    let mut schedule = SplitMix64::new(99);
    for round in 0..50_u32 {
        let mut others: Vec<Stream> = (0..(schedule.next_u64() % 8) as u32)
            .map(|i| {
                let domain = Domain(1 + (schedule.next_u64() % 7) as u16);
                Stream::new(run_seed, StreamKey::new(domain, round * 10 + i, i))
            })
            .collect();
        let mut stream = Stream::new(run_seed, target);
        let mut drawn = Vec::new();
        while drawn.len() < reference.len() {
            if let Some(other) = others.get_mut((schedule.next_u64() % 9) as usize) {
                other.next_u64();
                other.standard_normal();
            } else {
                drawn.push(stream.next_u64());
            }
        }
        assert_eq!(drawn, reference, "round {round}");
    }
}

/// The fixture keys give distinct streams, and so do two run seeds. This
/// is a check on these keys, not a promise for every key (module docs).
#[test]
fn fixture_keys_give_distinct_streams() {
    let mut firsts = std::collections::BTreeSet::new();
    let mut count = 0;
    for domain in 1..=7_u16 {
        for owner in 0..20_u32 {
            for index in 0..3_u32 {
                let key = StreamKey::new(Domain(domain), owner, index);
                let mut stream = Stream::new(7, key);
                firsts.insert((stream.next_u64(), stream.next_u64()));
                count += 1;
            }
        }
    }
    assert_eq!(firsts.len(), count);
    let key = StreamKey::new(Domain::AGENT, 1, 0);
    assert_ne!(
        Stream::new(1, key).next_u64(),
        Stream::new(2, key).next_u64()
    );
    // owner and index are not interchangeable.
    assert_ne!(
        StreamKey::new(Domain::AGENT, 1, 2).stream_seed(0),
        StreamKey::new(Domain::AGENT, 2, 1).stream_seed(0)
    );
}

/// A snapshot, taken in the middle of interleaved distributions, restores
/// the exact continuation: the generator state is the whole stream state.
#[test]
fn snapshot_restores_interleaved_distributions() {
    let key = StreamKey::new(Domain::LAT_OUT, 3, 0);
    let mut stream = Stream::new(11, key);
    let mixed = |s: &mut Stream| -> [u64; 5] {
        [
            s.standard_normal().to_bits(),
            s.unit().to_bits(),
            s.exponential(rate("3.5")).to_bits(),
            s.open_unit().to_bits(),
            s.next_u64(),
        ]
    };
    for _ in 0..7 {
        mixed(&mut stream);
    }
    let bytes = stream.snapshot();
    assert_eq!(bytes.len(), Stream::SNAPSHOT_LEN);
    assert_eq!(bytes[0], Stream::SNAPSHOT_VERSION);
    let mut restored = Stream::from_snapshot(key, &bytes).expect("snapshot");
    assert_eq!(restored.key(), key);
    for _ in 0..50 {
        assert_eq!(mixed(&mut restored), mixed(&mut stream));
    }
    // restore in place reaches the same state.
    let mut other = Stream::new(12, key);
    other.restore(&stream.snapshot()).expect("restore");
    assert_eq!(other, stream);
}

/// Bad snapshots are rejected, and a failed restore changes nothing.
#[test]
fn bad_snapshots_are_rejected_without_change() {
    let key = StreamKey::new(Domain::SCENARIO, 0, 0);
    let mut stream = Stream::new(5, key);
    let good = stream.snapshot();
    let mut wrong_version = good;
    wrong_version[0] = 2;
    let mut zero = [0_u8; Stream::SNAPSHOT_LEN];
    zero[0] = Stream::SNAPSHOT_VERSION;
    let cases: [(&[u8], RngError); 4] = [
        (
            &good[..32],
            RngError::SnapshotLength {
                expected: 33,
                found: 32,
            },
        ),
        (
            &[0; 34],
            RngError::SnapshotLength {
                expected: 33,
                found: 34,
            },
        ),
        (&wrong_version, RngError::SnapshotVersion(2)),
        (&zero, RngError::ZeroState),
    ];
    let before = stream.clone();
    for (bytes, error) in cases {
        assert_eq!(Stream::from_snapshot(key, bytes), Err(error));
        assert_eq!(stream.restore(bytes), Err(error));
        assert_eq!(stream, before);
    }
}

/// Rates enter as Decimal in (0, 1e9] with at most 9 decimals.
#[test]
fn rates_are_validated() {
    for bad in ["0", "-1", "1000000000.000000001", "0.0000000001", "1e10"] {
        let value: Decimal = bad
            .parse()
            .unwrap_or_else(|_| Decimal::from_scientific(bad).expect("decimal"));
        assert_eq!(Rate::new(value), Err(RngError::InvalidRate), "{bad}");
    }
    assert_eq!(rate("0.000000001").value(), 1e-9);
    assert_eq!(rate("1000000000").value(), 1e9);
    // Trailing zeros do not count as decimals.
    assert_eq!(rate("2.50000000000").value(), 2.5);
    assert_eq!(rate("0.1").value(), 0.1);
}

/// Every draw is finite at the extreme rates, over many draws.
#[test]
fn draws_are_finite_at_extreme_rates() {
    let mut stream = Stream::new(77, StreamKey::new(Domain::AGENT, 9, 9));
    let (slow, fast) = (rate("0.000000001"), rate("1000000000"));
    for _ in 0..50_000 {
        for value in [
            stream.exponential(slow),
            stream.exponential(fast),
            stream.poisson_gap(slow),
            stream.standard_normal(),
        ] {
            assert!(value.is_finite());
        }
        assert!(stream.exponential(slow) <= 3.7e10);
        assert!(stream.standard_normal().abs() < 8.6);
    }
}

/// Coarse moments over 200 000 draws: the distributions are what they say.
#[test]
fn moments_are_plausible() {
    let mut stream = Stream::new(2026, StreamKey::new(Domain::SCENARIO, 0, 0));
    let n = 200_000_u32;
    let count = f64::from(n);
    let (mut unit_sum, mut open_min, mut open_max) = (0.0, 1.0_f64, 0.0_f64);
    let (mut exp_sum, mut normal_sum, mut normal_sq) = (0.0, 0.0, 0.0);
    for _ in 0..n {
        let u = stream.unit();
        assert!((0.0..1.0).contains(&u));
        unit_sum += u;
        let o = stream.open_unit();
        assert!(o > 0.0 && o < 1.0);
        open_min = open_min.min(o);
        open_max = open_max.max(o);
        let e = stream.exponential(rate("4"));
        assert!(e.is_finite() && e > 0.0);
        exp_sum += e;
        let z = stream.standard_normal();
        assert!(z.is_finite());
        normal_sum += z;
        normal_sq += z * z;
    }
    assert!((unit_sum / count - 0.5).abs() < 0.005);
    assert!(open_min < 0.001 && open_max > 0.999);
    assert!((exp_sum / count - 0.25).abs() < 0.005);
    let mean = normal_sum / count;
    assert!(mean.abs() < 0.01);
    assert!((normal_sq / count - mean * mean - 1.0).abs() < 0.02);
}
