//! The core IV (CORE 8.5, ECON 6.6.7 tests 1 to 3; XM3-09).

use expiration_date::ExpirationDate;
use optionstratlib::model::Options;
use optionstratlib::model::types::{OptionStyle, OptionType, Side};
use optionstratlib::pricing::OptionPricing;
use positive::Positive;
use proptest::prelude::*;
use rust_decimal::Decimal;
use xynthex_kernels::b76::undiscounted;
use xynthex_kernels::iv::{IvError, IvParams, Right, Step, StepKind, implied, solve_v};

fn price(right: Right, f: f64, k: f64, sigma: f64, tau: f64) -> f64 {
    let (c, p) = undiscounted(f, k, sigma, tau);
    match right {
        Right::Call => c,
        Right::Put => p,
    }
}

/// FNV-1a 64 over the bits of a path and its result: an in-test fingerprint
/// compared against stored constants in both CI jobs.
fn fingerprint(path: &[Step], result: Result<f64, IvError>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for s in path {
        eat(&s.v.to_bits().to_le_bytes());
        eat(&s.f.to_bits().to_le_bytes());
        eat(&s.slope.to_bits().to_le_bytes());
        eat(&[match s.kind {
            StepKind::Newton => 0,
            StepKind::Bisection => 1,
            StepKind::Root => 2,
        }]);
    }
    match result {
        Ok(v) => eat(&v.to_bits().to_le_bytes()),
        Err(e) => eat(format!("{e:?}").as_bytes()),
    }
    h
}

/// `(name, right, F', K', target, v_max)`: ECON 6.6.7 test 1.
fn corpus() -> Vec<(&'static str, Right, f64, f64, f64, f64)> {
    let atm = price(Right::Call, 100.0, 100.0, 0.8, 0.25);
    let deep = price(Right::Call, 100.0, 180.0, 0.8, 0.25);
    let near = price(Right::Put, 100.0, 60.0, 0.5, 0.25);
    let short = price(Right::Call, 1000.0, 1001.0, 0.8, 1.0 / 31_536_000.0);
    let v_max = 5.0 * 0.5;
    let cap = price(Right::Call, 100.0, 100.0, v_max, 1.0);
    vec![
        ("at the money", Right::Call, 100.0, 100.0, atm, v_max),
        (
            "deep out of the money",
            Right::Call,
            100.0,
            180.0,
            deep,
            v_max,
        ),
        ("a put near intrinsic", Right::Put, 100.0, 60.0, near, v_max),
        (
            "one mark interval",
            Right::Call,
            1000.0,
            1001.0,
            short,
            5.0 * (1.0_f64 / 31_536_000.0).sqrt(),
        ),
        (
            "just below the cap",
            Right::Call,
            100.0,
            100.0,
            cap * (1.0 - 1e-9),
            v_max,
        ),
        ("at the cap", Right::Call, 100.0, 100.0, cap, v_max),
        // A tiny target: the seed is far below, Newton overshoots at first.
        ("tiny time value", Right::Call, 100.0, 300.0, 1e-6, v_max),
        // A seed outside the bracket. For an out of the money target below
        // the cap the seed stays inside (P(v) / v is below
        // sqrt(F' K') / SQRT_2PI there), so the defensive branch is reached
        // with an in the money call: seed about 1.77, cap 0.5.
        (
            "seed outside",
            Right::Call,
            100.0,
            50.0,
            price(Right::Call, 100.0, 50.0, 0.3, 1.0),
            0.5,
        ),
        // The same, with the cap at 0.6: the first point is v_max / 2 = 0.3,
        // the root itself, so `f == 0` returns it before any step.
        (
            "residual zero",
            Right::Call,
            100.0,
            50.0,
            price(Right::Call, 100.0, 50.0, 0.3, 1.0),
            0.6,
        ),
    ]
}

/// The stored fingerprints of the corpus paths, the same on
/// `x86_64-unknown-linux-gnu` and `aarch64-apple-darwin` (ECON 8.3
/// requirement 2: the whole path, not only its result).
const GOLDEN: [(&str, u64, usize, usize); 9] = [
    ("at the money", 0xbd4b_2bfa_6eec_9506, 3, 0),
    ("deep out of the money", 0xbb4e_1242_dc58_8332, 8, 1),
    ("a put near intrinsic", 0x9d2c_bd9e_be30_7f23, 9, 1),
    ("one mark interval", 0xfada_f91c_b7d4_0dbf, 30, 1),
    ("just below the cap", 0x3c18_3612_0cc8_085b, 5, 0),
    ("at the cap", 0x47d3_2473_fa07_3c6a, 0, 0),
    ("tiny time value", 0x0afc_d9b6_3197_d32b, 21, 1),
    ("seed outside", 0x5482_cb1c_fe05_2999, 7, 0),
    ("residual zero", 0x9aad_9542_33ad_ccf1, 1, 0),
];

#[test]
fn the_solver_path_is_golden() {
    for ((name, right, f, k, target, v_max), (gname, hash, steps, bisections)) in
        corpus().into_iter().zip(GOLDEN)
    {
        assert_eq!(name, gname);
        let mut path = Vec::new();
        let r = solve_v(
            right,
            f,
            k,
            target,
            v_max,
            IvParams::default(),
            Some(&mut path),
        );
        let bis = path
            .iter()
            .filter(|s| s.kind == StepKind::Bisection)
            .count();
        println!(
            "{name}: {:#018x} {} {bis} {r:?}",
            fingerprint(&path, r),
            path.len()
        );
        assert_eq!(
            (fingerprint(&path, r), path.len(), bis),
            (hash, steps, bisections),
            "{name}: {r:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]
    /// ECON 6.6.7 test 2: pricing and inverting returns `sigma` within
    /// `1e-9` relative, or the target is one the ECON 6.6.1 bounds exclude.
    #[test]
    fn round_trip(sigma in 0.01_f64..4.9, moneyness in -1.0_f64..1.0, tau in 1e-6_f64..1.0) {
        let f = 1000.0;
        let k = f * libm::exp(moneyness);
        let right = if k < f { Right::Put } else { Right::Call };
        let target = price(right, f, k, sigma, tau);
        let intrinsic = match right {
            Right::Call => (f - k).max(0.0),
            Right::Put => (k - f).max(0.0),
        };
        let root = tau.sqrt();
        let v = solve_v(right, f, k, target, 5.0 * root, IvParams::default(), None);
        // Outside the ECON 6.6.1 bounds (time value below 1e-5 F') the core
        // never calls the solver; the solver still ends in a value or a
        // typed error, never a panic.
        if target - intrinsic < 1e-5 * f {
            prop_assert!(v.is_ok() || matches!(v, Err(IvError::AboveCap | IvError::NoConvergence | IvError::InvalidInput(_))));
            return Ok(());
        }
        let v = v.map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
        let back = v / root;
        prop_assert!(((back - sigma) / sigma).abs() <= 1e-9, "{sigma} -> {back}");
    }
}

fn d(value: f64) -> Decimal {
    Decimal::from_f64_retain(value).unwrap().round_dp(12)
}

fn pos(value: Decimal) -> Positive {
    Positive::new_decimal(value).expect("positive")
}

/// ECON 6.6.7 test 3: OptionStratLib's solver through the ECON 6.9 path
/// (Black-Scholes, both rates zero, `Days(tau_eff * 365)`) agrees with the
/// core IV to `1e-6` relative, the oracle's own convergence.
#[test]
fn the_core_iv_agrees_with_optionstratlib() {
    let cases = [
        (Right::Call, 100.0, 100.0, 0.8, 0.25),
        (Right::Call, 100.0, 130.0, 0.6, 0.5),
        (Right::Put, 100.0, 70.0, 0.9, 0.25),
        (Right::Put, 2500.25, 2400.0, 0.65, 0.5),
        (Right::Call, 95.5, 100.25, 1.5, 1.0),
    ];
    for (right, f, k, sigma, tau) in cases {
        let target = d(price(right, f, k, sigma, tau));
        let ours = implied(
            right,
            d(f),
            d(k),
            d(tau),
            target,
            Decimal::from(5),
            IvParams::default(),
        )
        .unwrap();
        let style = match right {
            Right::Call => OptionStyle::Call,
            Right::Put => OptionStyle::Put,
        };
        let option = Options::new(
            OptionType::European,
            Side::Long,
            "XYZ".to_owned(),
            pos(d(k)),
            ExpirationDate::Days(pos(d(tau) * Decimal::from(365))),
            pos(Decimal::new(5, 1)),
            Positive::ONE,
            pos(d(f)),
            Decimal::ZERO,
            style,
            Positive::ZERO,
            None,
        );
        let theirs = option
            .calculate_implied_volatility(target)
            .unwrap()
            .to_dec();
        let relative = ((ours - theirs) / theirs).abs();
        assert!(
            relative <= Decimal::new(1, 6),
            "{right:?} F={f} K={k}: {ours} vs {theirs}"
        );
        assert!(((ours - d(sigma)) / d(sigma)).abs() <= Decimal::new(1, 9));
    }
}

#[test]
fn bad_inputs_are_typed() {
    let p = IvParams::default();
    assert_eq!(
        solve_v(Right::Call, 0.0, 100.0, 1.0, 1.0, p, None),
        Err(IvError::InvalidInput("forward, strike or cap"))
    );
    assert_eq!(
        solve_v(Right::Call, 100.0, 100.0, 0.0, 1.0, p, None),
        Err(IvError::InvalidInput("target"))
    );
    assert_eq!(
        implied(
            Right::Call,
            Decimal::ONE_HUNDRED,
            Decimal::ONE_HUNDRED,
            Decimal::ZERO,
            Decimal::ONE,
            Decimal::from(5),
            p
        ),
        Err(IvError::InvalidInput("tau_eff"))
    );
}
