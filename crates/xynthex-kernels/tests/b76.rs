//! The exchange Black-76 (XM2-10, CORE 8.5, ECON 8.3): accuracy against a
//! high-precision reference (80-digit series), golden bits on both CI
//! targets, and parity.

// Reference values keep the digits of the reference.
#![allow(clippy::excessive_precision)]

use rust_decimal::Decimal;
use xynthex_kernels::b76::{B76Error, normal_cdf, prices, undiscounted};

/// `(x, N(x))` from the reference.
const CDF: [(f64, f64); 6] = [
    (0.0, 0.5),
    (1.0, 0.841_344_746_068_542_9),
    (-1.0, 0.158_655_253_931_457_05),
    (2.5, 0.993_790_334_674_223_9),
    (-6.0, 9.865_876_450_376_981e-10),
    (0.1, 0.539_827_837_277_029),
];

/// `(F', K', sigma, tau_eff, c', p')` from the reference.
const PRICES: [(f64, f64, f64, f64, f64, f64); 6] = [
    (
        100.0,
        100.0,
        0.8,
        0.25,
        15.851_941_887_820_605,
        15.851_941_887_820_605,
    ),
    (
        100.0,
        130.0,
        0.8,
        0.25,
        6.939_643_304_217_239,
        36.939_643_304_217_24,
    ),
    (
        100.0,
        70.0,
        0.8,
        0.25,
        33.371_151_885_375_54,
        3.371_151_885_375_538_5,
    ),
    (100.0, 200.0, 0.3, 0.01, 0.0, 100.0),
    (
        1000.0,
        1000.5,
        1.2,
        1e-7,
        0.016_655_467_744_556_127,
        0.516_655_467_744_556_1,
    ),
    (
        100.0,
        50.0,
        0.5,
        2.0,
        54.158_038_195_462_19,
        4.158_038_195_462_193,
    ),
];

fn close(got: f64, want: f64, scale: f64) -> bool {
    (got - want).abs() <= 1e-12 * scale
}

#[test]
fn the_cdf_matches_the_reference() {
    for (x, want) in CDF {
        assert!(
            close(normal_cdf(x), want, want),
            "N({x}) = {}",
            normal_cdf(x)
        );
    }
}

/// Relative to `F'`: a far out-of-the-money price is noise on that scale.
#[test]
fn prices_match_the_reference() {
    for (f, k, sigma, tau, call, put) in PRICES {
        let (c, p) = undiscounted(f, k, sigma, tau);
        assert!(close(c, call, f), "call {f} {k}: {c} vs {call}");
        assert!(close(p, put, f), "put {f} {k}: {p} vs {put}");
    }
}

/// Bit for bit, in both CI jobs (ECON 8.3).
#[test]
fn golden_bits() {
    let mut bits = Vec::new();
    for (x, _) in CDF {
        bits.push(normal_cdf(x).to_bits());
    }
    for (f, k, sigma, tau, _, _) in PRICES {
        let (c, p) = undiscounted(f, k, sigma, tau);
        bits.push(c.to_bits());
        bits.push(p.to_bits());
    }
    assert_eq!(bits, GOLDEN);
}

const GOLDEN: [u64; 18] = [
    0x3fe0000000000000,
    0x3feaec4bd120d37d,
    0x3fc44ed0bb7cb20c,
    0x3fefcd21635036c6,
    0x3e10f30ef0092d58,
    0x3fe1464507526871,
    0x402fb431ba249060,
    0x402fb431ba249064,
    0x401bc231dab612d8,
    0x404278463b56c258,
    0x4040af81e7acc4b0,
    0x400af81e7acc4b1c,
    0x2758671f628ae800,
    0x4059000000000000,
    0x3f910e21850cb000,
    0x3fe088710c286400,
    0x404b143a987883b6,
    0x4010a1d4c3c41daa,
];

#[test]
fn parity_and_monotonicity_hold() {
    let mut last = f64::INFINITY;
    for step in 0..200_u32 {
        let k = 50.0 + f64::from(step);
        let (c, p) = undiscounted(100.0, k, 0.6, 0.5);
        assert!((c - p - (100.0 - k)).abs() < 1e-11, "parity at {k}");
        assert!(c <= last, "a call does not rise with the strike, at {k}");
        last = c;
    }
}

#[test]
fn no_variance_is_the_intrinsic_value() {
    assert_eq!(undiscounted(110.0, 100.0, 0.0, 1.0), (10.0, 0.0));
    assert_eq!(undiscounted(90.0, 100.0, 0.5, 0.0), (0.0, 10.0));
}

#[test]
fn the_boundary_refuses_what_the_kernel_cannot_price() {
    let d = |v: &str| v.parse::<Decimal>().unwrap();
    let call = |f, k, s, t| prices(d(f), d(k), d(s), d(t)).map(|_| ());
    assert_eq!(
        call("0", "1", "1", "1"),
        Err(B76Error::InvalidInput("forward"))
    );
    assert_eq!(
        call("1", "0", "1", "1"),
        Err(B76Error::InvalidInput("strike"))
    );
    assert_eq!(
        call("1", "1", "-1", "1"),
        Err(B76Error::InvalidInput("sigma"))
    );
    assert_eq!(
        call("1", "1", "1", "-1"),
        Err(B76Error::InvalidInput("tau_eff"))
    );
    let (c, p) = prices(d("100"), d("100"), d("0.8"), d("0.25")).unwrap();
    assert!((c - p).abs() < d("0.000000000001"));
}

/// ECON 8.3: results in canonical `Decimal` serialization, compared in both
/// CI jobs: near intrinsic, deep out of the money and `tau_eff` close to 0.
#[test]
fn golden_decimal_prices() {
    let d = |v: &str| v.parse::<Decimal>().unwrap();
    let cases = [
        ("100", "100", "0.8", "0.25"),
        ("100", "50", "0.1", "0.01"),
        ("100", "200", "0.3", "0.01"),
        ("1000", "1000.5", "1.2", "0.0000001"),
        ("100", "100", "0.8", "0"),
    ];
    let got: Vec<String> = cases
        .iter()
        .map(|(f, k, s, t)| {
            let (c, p) = prices(d(f), d(k), d(s), d(t)).unwrap();
            format!("{c} {p}")
        })
        .collect();
    assert_eq!(got, GOLDEN_DECIMAL);
}

const GOLDEN_DECIMAL: [&str; 5] = [
    "15.851941887820601095882011572 15.851941887820608201309369172",
    "50 0",
    "0 100",
    "0.0166554677445418519710074179 0.5166554677444992194068618118",
    "0 0",
];
