//! The ECON 6.8 oracle: OptionStratLib's `black_76`, undiscounted as ECON 6.9
//! maps it, on a fixed corpus and to the declared relative tolerance.

use expiration_date::ExpirationDate;
use optionstratlib::model::Options;
use optionstratlib::model::types::{OptionStyle, OptionType, Side};
use optionstratlib::pricing::black_76;
use positive::Positive;
use rust_decimal::Decimal;
use xynthex_kernels::b76::prices;

/// The declared tolerance of ECON 6.8, above its default of `1e-12`.
/// OptionStratLib 0.24 is off by up to `3.4e-10` on this corpus, while the
/// kernel matches the 80-digit series reference of `tests/b76.rs` far inside
/// `1e-12`: the gap is the oracle's.
const TOLERANCE: &str = "0.000000001";

/// `(F', K', sigma, tau_eff)`.
const CORPUS: [(&str, &str, &str, &str); 8] = [
    ("100", "100", "0.8", "0.25"),
    ("100", "130", "0.8", "0.25"),
    ("100", "70", "0.8", "0.25"),
    ("1000", "1000.5", "1.2", "0.0001"),
    ("100", "50", "0.5", "2"),
    ("100", "110", "0.3", "0.08"),
    ("2500.25", "2400", "0.65", "0.5"),
    ("95.5", "100.25", "1.5", "1"),
];

fn d(value: &str) -> Decimal {
    value.parse().expect("decimal")
}

fn pos(value: Decimal) -> Positive {
    Positive::new_decimal(value).expect("positive")
}

fn oracle(f: Decimal, k: Decimal, sigma: Decimal, tau: Decimal, style: OptionStyle) -> Decimal {
    let option = Options::new(
        OptionType::European,
        Side::Long,
        "XYZ".to_owned(),
        pos(k),
        ExpirationDate::Days(pos(tau * d("365"))),
        pos(sigma),
        Positive::ONE,
        pos(f),
        Decimal::ZERO,
        style,
        Positive::ZERO,
        None,
    );
    black_76(&option).expect("oracle price")
}

#[test]
fn the_kernel_agrees_with_optionstratlib() {
    for (f, k, sigma, tau) in CORPUS {
        let (f, k, sigma, tau) = (d(f), d(k), d(sigma), d(tau));
        let (call, put) = prices(f, k, sigma, tau).unwrap();
        for (ours, style) in [(call, OptionStyle::Call), (put, OptionStyle::Put)] {
            let theirs = oracle(f, k, sigma, tau, style);
            let relative = ((ours - theirs) / theirs).abs();
            assert!(
                relative <= d(TOLERANCE),
                "{style:?} F={f} K={k}: {ours} vs {theirs}, relative {relative}"
            );
        }
    }
}
