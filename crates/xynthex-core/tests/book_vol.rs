//! The pure steps of the `book` vol source (ECON 6.6.7 tests 5 to 7, 10).

use rust_decimal_macros::dec;
use xynthex_core::book_vol::{
    BookVolParams, Fallback, Node, StrikeVol, check_calendar, check_strikes, nodes, sigma_at,
    total_variance,
};
use xynthex_kernels::b76::prices;
use xynthex_types::{Decimal, SimDuration, SimTime};

const S: u64 = 1_000_000_000;

#[test]
fn smoothing_takes_the_first_then_the_ema_with_rounding() {
    let mut v = StrikeVol::default();
    let alpha = dec!(0.0114); // 1 - 2^(-1/60), rounded for the fixture
    v.update(dec!(0.5), SimTime(S), alpha, 8);
    assert_eq!(v.s, Some(dec!(0.5)));
    v.update(dec!(0.6), SimTime(2 * S), alpha, 8);
    // 0.5 + 0.0114 * 0.1 = 0.50114.
    assert_eq!(v.s, Some(dec!(0.50114)));
    v.update(dec!(0.4), SimTime(3 * S), alpha, 8);
    // 0.50114 + 0.0114 * (0.4 - 0.50114) = 0.499987004 -> 0.49998700.
    assert_eq!(v.s, Some(dec!(0.49998700)));
    // Usable up to max_age after the last observation, not one ns more.
    let age = SimDuration(30 * S);
    assert_eq!(v.usable(SimTime(33 * S), age), Some(dec!(0.49998700)));
    assert_eq!(v.usable(SimTime(33 * S + 1), age), None);
    assert_eq!(StrikeVol::default().usable(SimTime(0), age), None);
}

#[test]
fn the_surface_is_linear_in_total_variance_with_flat_wings() {
    let n = [
        Node {
            k: dec!(-0.1),
            w: dec!(0.04),
        },
        Node {
            k: dec!(0.1),
            w: dec!(0.06),
        },
    ];
    assert_eq!(total_variance(&n, dec!(0)), Some(dec!(0.05)));
    assert_eq!(total_variance(&n, dec!(-0.5)), Some(dec!(0.04)));
    assert_eq!(total_variance(&n, dec!(0.5)), Some(dec!(0.06)));
    // sigma = sqrt(w / tau): at the node k = 0 with w = 0.25 * 1, 0.5.
    let flat = [
        Node {
            k: dec!(-1),
            w: dec!(0.25),
        },
        Node {
            k: dec!(1),
            w: dec!(0.25),
        },
    ];
    assert_eq!(
        sigma_at(&flat, dec!(100), dec!(100), Decimal::ONE, 8),
        Some(dec!(0.5))
    );
}

#[test]
fn a_quorum_needs_enough_strikes_on_both_sides() {
    let tau = Decimal::ONE;
    let s = dec!(0.5);
    assert!(nodes(&[(dec!(90), s), (dec!(110), s)], dec!(100), tau, 3).is_none());
    assert!(
        nodes(
            &[(dec!(100), s), (dec!(110), s), (dec!(120), s)],
            dec!(100),
            tau,
            3
        )
        .is_none()
    );
    let n = nodes(
        &[(dec!(90), s), (dec!(100), s), (dec!(110), s)],
        dec!(100),
        tau,
        3,
    )
    .unwrap();
    assert_eq!(n.len(), 3);
    assert!(n.windows(2).all(|w| w[0].k < w[1].k));
}

fn grid(sigmas: &[Decimal]) -> Vec<(Decimal, Decimal)> {
    [80, 90, 100, 110, 120]
        .iter()
        .zip(sigmas)
        .map(|(k, s)| (Decimal::from(*k), *s))
        .collect()
}

#[test]
fn the_static_arbitrage_checks() {
    let tol = dec!(0.000000001);
    let flat = grid(&[dec!(0.5); 5]);
    check_strikes(dec!(100), &flat, Decimal::ONE, tol).unwrap();
    // A volatility spike at 100 makes the 100 call too dear: the slope from
    // 90 to 100 turns positive (monotonicity, reported as Slope).
    let spike = grid(&[dec!(0.5), dec!(0.5), dec!(3), dec!(0.5), dec!(0.5)]);
    assert_eq!(
        check_strikes(dec!(100), &spike, Decimal::ONE, tol),
        Err(Fallback::Slope(1))
    );
    // A deep dip at 100 drops the call by more than the strike step: the
    // slope bound fails first, as the check order requires.
    let deep = grid(&[dec!(0.5), dec!(0.5), dec!(0.2), dec!(0.5), dec!(0.5)]);
    assert_eq!(
        check_strikes(dec!(100), &deep, Decimal::ONE, tol),
        Err(Fallback::Slope(1))
    );
    // A shallow dip keeps every slope in [-1, 0] and breaks convexity.
    let dip = grid(&[dec!(0.5), dec!(0.5), dec!(0.45), dec!(0.5), dec!(0.5)]);
    assert!(matches!(
        check_strikes(dec!(100), &dip, Decimal::ONE, tol),
        Err(Fallback::Butterfly(_))
    ));
    // The checks read the core b76: the 80 to 90 slope of the flat surface
    // is the call difference over 10.
    let (c80, _) = prices(dec!(100), dec!(80), dec!(0.5), Decimal::ONE).unwrap();
    let (c90, _) = prices(dec!(100), dec!(90), dec!(0.5), Decimal::ONE).unwrap();
    assert!((c90 - c80) / dec!(10) > dec!(-1));
}

#[test]
fn the_calendar_check() {
    let near = [
        Node {
            k: dec!(-0.1),
            w: dec!(0.02),
        },
        Node {
            k: dec!(0.1),
            w: dec!(0.03),
        },
    ];
    let far = [
        Node {
            k: dec!(-0.1),
            w: dec!(0.04),
        },
        Node {
            k: dec!(0.1),
            w: dec!(0.05),
        },
    ];
    check_calendar(&near, &far, Decimal::ZERO).unwrap();
    assert_eq!(
        check_calendar(&far, &near, Decimal::ZERO),
        Err(Fallback::Calendar(0))
    );
    // Disjoint ranges compare nothing.
    let away = [
        Node {
            k: dec!(0.5),
            w: dec!(0.001),
        },
        Node {
            k: dec!(0.6),
            w: dec!(0.001),
        },
    ];
    check_calendar(&far, &away, Decimal::ZERO).unwrap();
}

#[test]
fn every_parameter_rule_has_a_rejection() {
    let ok = BookVolParams::default();
    let i = SimDuration(S);
    ok.validate(i).unwrap();
    let cases: [(BookVolParams, &str); 9] = [
        (
            BookVolParams {
                min_qty: xynthex_types::Lots(0),
                ..ok
            },
            "book_vol.min_qty",
        ),
        (
            BookVolParams {
                max_spread_rel: Decimal::ZERO,
                ..ok
            },
            "book_vol.max_spread_rel",
        ),
        (
            BookVolParams {
                min_time_value: Decimal::ZERO,
                ..ok
            },
            "book_vol.min_time_value",
        ),
        (
            BookVolParams {
                half_life: SimDuration(0),
                ..ok
            },
            "book_vol.half_life",
        ),
        (
            BookVolParams {
                max_age: SimDuration(S - 1),
                ..ok
            },
            "book_vol.max_age",
        ),
        (
            BookVolParams {
                min_strikes: 1,
                ..ok
            },
            "book_vol.min_strikes",
        ),
        (
            BookVolParams {
                arb_tol: dec!(-1),
                ..ok
            },
            "book_vol.arb_tol",
        ),
        (
            BookVolParams {
                sigma_max: Decimal::ZERO,
                ..ok
            },
            "book_vol.sigma_max",
        ),
        (BookVolParams { n_max: 0, ..ok }, "book_vol.solver"),
    ];
    for (p, field) in cases {
        assert_eq!(p.validate(i), Err(field));
    }
}
