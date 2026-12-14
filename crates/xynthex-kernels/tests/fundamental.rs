//! The fundamental kernel (XM2-14, CORE 8.4): the golden path on both CI
//! targets, the martingale property and parameter domains.

use rust_decimal::Decimal;
use xynthex_kernels::fundamental::{FundamentalError, GbmJump, GbmJumpParams};

fn d(value: &str) -> Decimal {
    value.parse().expect("decimal")
}

fn params() -> GbmJumpParams {
    GbmJumpParams {
        s0: d("100"),
        mu: d("0.05"),
        sigma: d("0.8"),
        jump_rate: d("200"),
        jump_mean: d("-0.01"),
        jump_std: d("0.03"),
    }
}

const HOUR_MS: u64 = 3_600_000;

/// The whole state bit for bit, in both CI jobs (N-X6).
#[test]
fn golden_path_bits() {
    let mut process = GbmJump::new(params(), HOUR_MS, 42, 1).unwrap();
    let mut bits = Vec::new();
    let mut published = Vec::new();
    for _ in 0..8 {
        published.push(process.step().unwrap().to_string());
        bits.push(process.value().to_bits());
    }
    assert_eq!(bits, GOLDEN_BITS);
    assert_eq!(published, GOLDEN_PUBLISHED);
}

const GOLDEN_BITS: [u64; 8] = [
    0x4059_93e0_ce06_db38,
    0x4059_849f_1d14_63fa,
    0x4059_9fb2_ab4e_7879,
    0x4059_e80e_8104_9930,
    0x4059_bfd6_6062_0e41,
    0x4059_eaf5_f405_ca2e,
    0x405a_06e0_214b_1295,
    0x4059_eafa_37f1_a151,
];
const GOLDEN_PUBLISHED: [&str; 8] = [
    "102.310595996",
    "102.072211523",
    "102.495280100",
    "103.625885252",
    "102.997459503",
    "103.671261793",
    "104.107429813",
    "103.671522127",
];

#[test]
fn same_inputs_same_path_and_processes_are_independent() {
    let run = |seed, id| {
        let mut p = GbmJump::new(params(), HOUR_MS, seed, id).unwrap();
        (0..50).map(|_| p.step().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(run(7, 1), run(7, 1));
    assert_ne!(run(7, 1), run(7, 2));
    assert_ne!(run(7, 1), run(8, 1));
}

/// With no noise the path is `s0 * exp(mu * t)`.
#[test]
fn no_noise_is_pure_drift() {
    let params = GbmJumpParams {
        sigma: Decimal::ZERO,
        jump_rate: Decimal::ZERO,
        jump_std: Decimal::ZERO,
        jump_mean: Decimal::ZERO,
        ..params()
    };
    let mut p = GbmJump::new(params, 8_760 * HOUR_MS, 1, 1).unwrap();
    p.step().unwrap();
    let expected = 100.0 * libm::exp(0.05);
    assert!((p.value() - expected).abs() < 1e-9, "{}", p.value());
}

/// `E[S_T] = s0 * exp(mu * T)`, jumps included, within 4 standard errors.
#[test]
fn the_compensated_jumps_keep_the_expected_growth() {
    const PATHS: u32 = 20_000;
    let mut sum = 0.0;
    let mut sum2 = 0.0;
    for id in 0..PATHS {
        let mut p = GbmJump::new(params(), 24 * HOUR_MS, 3, id).unwrap();
        for _ in 0..30 {
            p.step().unwrap();
        }
        sum += p.value();
        sum2 += p.value() * p.value();
    }
    let n = f64::from(PATHS);
    let mean = sum / n;
    let se = ((sum2 / n - mean * mean) / n).sqrt();
    let expected = 100.0 * libm::exp(0.05 * 30.0 / 365.0);
    assert!(
        (mean - expected).abs() < 4.0 * se,
        "mean {mean}, expected {expected}, se {se}"
    );
}

#[test]
fn parameters_out_of_domain_are_refused() {
    let bad = |p, step| GbmJump::new(p, step, 1, 1).map(|_| ()).unwrap_err();
    assert_eq!(bad(params(), 0), FundamentalError::InvalidParam("step_ms"));
    for (field, p) in [
        (
            "s0",
            GbmJumpParams {
                s0: Decimal::ZERO,
                ..params()
            },
        ),
        (
            "sigma",
            GbmJumpParams {
                sigma: d("-0.1"),
                ..params()
            },
        ),
        (
            "jump_rate",
            GbmJumpParams {
                jump_rate: d("-1"),
                ..params()
            },
        ),
        (
            "jump_std",
            GbmJumpParams {
                jump_std: d("-1"),
                ..params()
            },
        ),
        (
            "mu",
            GbmJumpParams {
                mu: d("0.0000000001"),
                ..params()
            },
        ),
    ] {
        assert_eq!(bad(p, HOUR_MS), FundamentalError::InvalidParam(field));
    }
}

// Regimes (XM5-10, DES-SCEN 3).

use xynthex_kernels::fundamental::{Pull, Regime, RegimeChain, Regimes};

const STEP_MS: u64 = 100;

fn base(jumps: bool) -> GbmJumpParams {
    GbmJumpParams {
        s0: d("1000"),
        mu: Decimal::ZERO,
        sigma: d("0.8"),
        // A high rate so the 10^5 steps see jumps.
        jump_rate: if jumps { d("5000000") } else { Decimal::ZERO },
        jump_mean: if jumps { d("-0.001") } else { Decimal::ZERO },
        jump_std: if jumps { d("0.01") } else { Decimal::ZERO },
    }
}

fn regime_of(p: GbmJumpParams) -> Regime {
    Regime {
        sigma: p.sigma,
        jump_rate: p.jump_rate,
        jump_mean: p.jump_mean,
        jump_std: p.jump_std,
        pull: None,
    }
}

// An independent reference of the step of `main` before XM5-10, written on
// the public `rng::Stream` with that code's expressions verbatim, so a
// change of order or fusion in the kernel's arithmetic fails here.

use xynthex_kernels::rng::{Domain, Rate, Stream, StreamKey};

const MS_PER_YEAR: f64 = 31_536_000_000.0;

#[derive(Clone, Copy)]
struct RefLaw {
    drift: f64,
    diffusion: f64,
    rate: Option<Rate>,
    m: f64,
    v: f64,
}

/// The constructor's terms, as `main` wrote them.
fn ref_law(mu: f64, sigma: f64, lambda: (f64, &str), m: f64, v: f64, dt: f64) -> RefLaw {
    let rate = (lambda.0 > 0.0).then(|| Rate::new(d(lambda.1)).unwrap());
    let kappa = if lambda.0 > 0.0 {
        libm::expm1(m + 0.5 * v * v)
    } else {
        0.0
    };
    RefLaw {
        drift: (mu - 0.5 * sigma * sigma - lambda.0 * kappa) * dt,
        diffusion: sigma * dt.sqrt(),
        rate,
        m,
        v,
    }
}

/// The log return of one step of `main`, verbatim in structure.
fn ref_log_return(stream: &mut Stream, l: &RefLaw, dt: f64) -> f64 {
    let z = stream.standard_normal();
    let mut log_return = l.drift + l.diffusion * z;
    if let Some(rate) = l.rate {
        let mut elapsed = stream.poisson_gap(rate);
        while elapsed < dt {
            log_return += l.m + l.v * stream.standard_normal();
            elapsed += stream.poisson_gap(rate);
        }
    }
    log_return
}

/// DES-SCEN 3.2 test (a): `new` publishes the reference path of `main` bit
/// for bit, over 8 seeds and 10^5 steps, without jumps, with a jump now and
/// then and with several jumps in every step (so the order of the jump sum
/// matters); `with_regimes` with an empty `Regimes`, and with one regime at
/// step 1 equal to the base, publish the same series.
#[test]
fn new_and_empty_regimes_equal_the_reference_of_main() {
    let dt = STEP_MS as f64 / MS_PER_YEAR;
    for (lambda, m, v) in [
        ((0.0, "0"), 0.0, 0.0),
        ((5_000_000.0, "5000000"), -0.001, 0.01),
        // The largest stream rate: about 3.2 jumps in every 100 ms step.
        ((1_000_000_000.0, "1000000000"), -0.001, 0.01),
    ] {
        let params = GbmJumpParams {
            s0: d("1000"),
            mu: d("0.05"),
            sigma: d("0.8"),
            jump_rate: d(lambda.1),
            jump_mean: if lambda.0 > 0.0 {
                d("-0.001")
            } else {
                Decimal::ZERO
            },
            jump_std: if lambda.0 > 0.0 {
                d("0.01")
            } else {
                Decimal::ZERO
            },
        };
        let law = ref_law(0.05, 0.8, lambda, m, v, dt);
        let identity = Regimes {
            schedule: vec![(1, regime_of(params))],
            ..Regimes::default()
        };
        for seed in 1..=8u64 {
            let mut stream = Stream::new(seed, StreamKey::new(Domain::FUNDAMENTAL, 0, 0));
            let mut value = 1000.0f64;
            let mut a = GbmJump::new(params, STEP_MS, seed, 0).unwrap();
            let mut b =
                GbmJump::with_regimes(params, &Regimes::default(), STEP_MS, seed, 0).unwrap();
            let mut c = GbmJump::with_regimes(params, &identity, STEP_MS, seed, 0).unwrap();
            for n in 0..100_000 {
                value *= libm::exp(ref_log_return(&mut stream, &law, dt));
                let x = a.step().unwrap();
                assert_eq!(
                    a.value().to_bits(),
                    value.to_bits(),
                    "{lambda:?} seed {seed} step {n}"
                );
                assert_eq!(x, b.step().unwrap());
                assert_eq!(x, c.step().unwrap());
                assert_eq!(b.value().to_bits(), value.to_bits());
                assert_eq!(c.value().to_bits(), value.to_bits());
            }
        }
    }
}

/// The regimes against a reference written from DES-SCEN 3.1: scheduled
/// jumps (one at step 1, one of -2), a vol switch, a switch of the jump
/// law, and a pull, with and without background jumps.
#[test]
fn regimes_equal_the_spec_reference() {
    let dt = STEP_MS as f64 / MS_PER_YEAR;
    for jumps in [false, true] {
        let lam = if jumps {
            (5_000_000.0, "5000000")
        } else {
            (0.0, "0")
        };
        let (m, v) = if jumps { (-0.001, 0.01) } else { (0.0, 0.0) };
        let base = ref_law(0.0, 0.8, lam, m, v, dt);
        let high = ref_law(0.0, 8.0, lam, m, v, dt);
        let other = ref_law(0.0, 2.0, (20_000_000.0, "20000000"), 0.002, 0.02, dt);
        let base_r = regime_of(base_params(jumps));
        let high_r = Regime {
            sigma: d("8"),
            ..base_r
        };
        let other_r = Regime {
            sigma: d("2"),
            jump_rate: d("20000000"),
            jump_mean: d("0.002"),
            jump_std: d("0.02"),
            pull: None,
        };
        let pull_r = Regime {
            pull: Some(Pull {
                target: d("1010"),
                strength: d("0.1"),
            }),
            ..base_r
        };
        let regimes = Regimes {
            schedule: vec![(45, high_r), (135, base_r), (300, other_r), (500, pull_r)],
            jumps: vec![
                (1, d("0.125")),
                (105, d("-0.25")),
                (500, d("0.5")),
                (2000, d("-2")),
            ],
            chain: None,
        };
        let mut p = GbmJump::with_regimes(base_params(jumps), &regimes, STEP_MS, 51, 0).unwrap();
        let mut stream = Stream::new(51, StreamKey::new(Domain::FUNDAMENTAL, 0, 0));
        let mut value = 1000.0f64;
        for n in 1..=2000u64 {
            let (l, pull) = match n {
                1..=44 | 135..=299 => (&base, false),
                45..=134 => (&high, false),
                300..=499 => (&other, false),
                _ => (&base, true),
            };
            let mut lr = ref_log_return(&mut stream, l, dt);
            match n {
                1 => lr += 0.125,
                105 => lr += -0.25,
                500 => lr += 0.5,
                2000 => lr += -2.0,
                _ => {}
            }
            if pull {
                lr += 0.1 * (libm::log(1010.0) - libm::log(value));
            }
            value *= libm::exp(lr);
            p.step().unwrap();
            assert_eq!(
                p.value().to_bits(),
                value.to_bits(),
                "jumps {jumps} step {n}"
            );
        }
    }
}

/// A chain against a reference: one draw per step from the stream
/// `(FUNDAMENTAL, process, 1)`, mapped to parts per million as
/// `((x >> 11) * 10^6) >> 53`, before the base draws.
#[test]
fn chain_equals_its_reference() {
    let dt = STEP_MS as f64 / MS_PER_YEAR;
    let laws = [
        ref_law(0.0, 0.8, (5_000_000.0, "5000000"), -0.001, 0.01, dt),
        ref_law(0.0, 8.0, (20_000_000.0, "20000000"), 0.002, 0.02, dt),
    ];
    let cum = [[900_000u32, 1_000_000], [300_000, 1_000_000]];
    let base_r = regime_of(base_params(true));
    let regimes = Regimes {
        chain: Some(RegimeChain {
            regimes: vec![
                base_r,
                Regime {
                    sigma: d("8"),
                    jump_rate: d("20000000"),
                    jump_mean: d("0.002"),
                    jump_std: d("0.02"),
                    pull: None,
                },
            ],
            start: 0,
            transitions: vec![vec![900_000, 100_000], vec![300_000, 700_000]],
        }),
        ..Regimes::default()
    };
    for process in [0u32, 3] {
        let mut p =
            GbmJump::with_regimes(base_params(true), &regimes, STEP_MS, 51, process).unwrap();
        let mut chain = Stream::new(51, StreamKey::new(Domain::FUNDAMENTAL, process, 1));
        let mut stream = Stream::new(51, StreamKey::new(Domain::FUNDAMENTAL, process, 0));
        let mut value = 1000.0f64;
        let mut state = 0usize;
        let mut switches = 0;
        for n in 1..=5000u64 {
            let x = u128::from(chain.next_u64() >> 11);
            let ppm = u32::try_from((x * 1_000_000) >> 53).unwrap();
            let next = cum[state].iter().position(|c| ppm < *c).unwrap();
            switches += usize::from(next != state);
            state = next;
            value *= libm::exp(ref_log_return(&mut stream, &laws[state], dt));
            p.step().unwrap();
            assert_eq!(
                p.value().to_bits(),
                value.to_bits(),
                "process {process} step {n}"
            );
        }
        assert!(switches > 100, "{switches}");
    }
}

fn base_params(jumps: bool) -> GbmJumpParams {
    base(jumps)
}

fn path(regimes: &Regimes, steps: usize) -> Vec<u64> {
    let mut p = GbmJump::with_regimes(base(false), regimes, STEP_MS, 51, 0).unwrap();
    (0..steps)
        .map(|_| {
            p.step().unwrap();
            p.value().to_bits()
        })
        .collect()
}

/// DES-SCEN 3.2 test (c): a scheduled jump, on both CI targets.
#[test]
fn scheduled_jump_known_answer() {
    let regimes = Regimes {
        jumps: vec![(3, d("-0.25"))],
        ..Regimes::default()
    };
    let bits = path(&regimes, 4);
    let plain = path(&Regimes::default(), 4);
    assert_eq!(bits[..2], plain[..2], "no draw and no term before the jump");
    assert_eq!(bits, JUMP_BITS);
}

/// DES-SCEN 3.2 test (c): a regime switch, on both CI targets.
#[test]
fn regime_switch_known_answer() {
    let high = Regime {
        sigma: d("8"),
        ..regime_of(base(false))
    };
    let regimes = Regimes {
        schedule: vec![(3, high), (5, regime_of(base(false)))],
        ..Regimes::default()
    };
    let bits = path(&regimes, 6);
    assert_eq!(bits[..2], path(&Regimes::default(), 2)[..]);
    assert_eq!(bits, SWITCH_BITS);
}

/// DES-SCEN 3.2 test (c): a pull, on both CI targets.
#[test]
fn pull_known_answer() {
    let pulled = Regime {
        jump_rate: Decimal::ZERO,
        pull: Some(Pull {
            target: d("1010"),
            strength: d("0.1"),
        }),
        ..regime_of(base(false))
    };
    let regimes = Regimes {
        schedule: vec![(2, pulled)],
        ..Regimes::default()
    };
    let bits = path(&regimes, 4);
    assert_eq!(bits, PULL_BITS);
    // The pull draws the path to the target.
    let mut p = GbmJump::with_regimes(base(false), &regimes, STEP_MS, 51, 0).unwrap();
    let mut last = Decimal::ZERO;
    for _ in 0..200 {
        last = p.step().unwrap();
    }
    assert!((last - d("1010")).abs() < d("0.5"), "{last}");
}

/// The chain draws from its own stream: the base path of a chain with one
/// absorbing regime equal to the base is the plain path.
#[test]
fn chain_uses_its_own_stream() {
    let regimes = Regimes {
        chain: Some(RegimeChain {
            regimes: vec![
                regime_of(base(false)),
                Regime {
                    sigma: d("8"),
                    ..regime_of(base(false))
                },
            ],
            start: 0,
            transitions: vec![vec![1_000_000, 0], vec![0, 1_000_000]],
        }),
        ..Regimes::default()
    };
    assert_eq!(path(&regimes, 50), path(&Regimes::default(), 50));
    let switching = Regimes {
        chain: Some(RegimeChain {
            transitions: vec![vec![500_000, 500_000], vec![500_000, 500_000]],
            ..regimes.chain.clone().unwrap()
        }),
        ..Regimes::default()
    };
    assert_ne!(path(&switching, 50), path(&Regimes::default(), 50));
    assert_eq!(path(&switching, 50), path(&switching, 50));
}

#[test]
fn regimes_validation() {
    let ok = regime_of(base(false));
    let bad = |r: Regimes| {
        matches!(
            GbmJump::with_regimes(base(false), &r, STEP_MS, 1, 0),
            Err(FundamentalError::InvalidParam(_))
        )
    };
    assert!(bad(Regimes {
        schedule: vec![(0, ok)],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        schedule: vec![(3, ok), (3, ok)],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        jumps: vec![(2, d("0.1")), (1, d("0.1"))],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        jumps: vec![(0, d("0.1"))],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        jumps: vec![(1, d("2.5"))],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        jumps: (1..=65).map(|n| (n, d("0.01"))).collect(),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        schedule: vec![(
            1,
            Regime {
                sigma: d("-1"),
                ..ok
            }
        )],
        ..Regimes::default()
    }));
    let pull = |target: &str, strength: &str| Regime {
        pull: Some(Pull {
            target: d(target),
            strength: d(strength),
        }),
        ..ok
    };
    assert!(bad(Regimes {
        schedule: vec![(1, pull("0", "0.1"))],
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        schedule: vec![(1, pull("1010", "1.1"))],
        ..Regimes::default()
    }));
    assert!(!bad(Regimes {
        schedule: vec![(1, pull("1010", "1"))],
        ..Regimes::default()
    }));
    let chain = RegimeChain {
        regimes: vec![ok],
        start: 0,
        transitions: vec![vec![999_999]],
    };
    assert!(bad(Regimes {
        chain: Some(chain.clone()),
        ..Regimes::default()
    }));
    let chain = RegimeChain {
        transitions: vec![vec![1_000_000]],
        ..chain
    };
    assert!(!bad(Regimes {
        chain: Some(chain.clone()),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        chain: Some(chain),
        schedule: vec![(1, ok)],
        ..Regimes::default()
    }));
}

/// Known answer vector of a switching chain on both CI targets: the chain
/// stream key and the ppm mapping are part of the replay identity.
#[test]
fn chain_known_answer() {
    let regimes = Regimes {
        chain: Some(RegimeChain {
            regimes: vec![
                regime_of(base(false)),
                Regime {
                    sigma: d("8"),
                    ..regime_of(base(false))
                },
            ],
            start: 0,
            transitions: vec![vec![500_000, 500_000], vec![500_000, 500_000]],
        }),
        ..Regimes::default()
    };
    assert_eq!(path(&regimes, 6), CHAIN_BITS);
}

#[test]
fn more_refusals() {
    let ok = regime_of(base(false));
    let bad = |r: Regimes| {
        matches!(
            GbmJump::with_regimes(base(false), &r, STEP_MS, 1, 0),
            Err(FundamentalError::InvalidParam(_))
        )
    };
    let many: Vec<(u64, Regime)> = (1..=65).map(|n| (n, ok)).collect();
    assert!(bad(Regimes {
        schedule: many.clone(),
        ..Regimes::default()
    }));
    assert!(!bad(Regimes {
        schedule: many[..64].to_vec(),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        jumps: vec![(1, d("-2.000000001"))],
        ..Regimes::default()
    }));
    assert!(!bad(Regimes {
        jumps: vec![(1, d("-2"))],
        ..Regimes::default()
    }));
    let chain = |k: usize, start: usize| RegimeChain {
        regimes: vec![ok; k],
        start,
        transitions: (0..k)
            .map(|i| (0..k).map(|j| if i == j { 1_000_000 } else { 0 }).collect())
            .collect(),
    };
    assert!(!bad(Regimes {
        chain: Some(chain(4, 3)),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        chain: Some(chain(5, 0)),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        chain: Some(chain(2, 2)),
        ..Regimes::default()
    }));
    assert!(bad(Regimes {
        chain: Some(chain(0, 0)),
        ..Regimes::default()
    }));
}

const CHAIN_BITS: [u64; 6] = [
    0x408f_4480_6e6c_5bd8,
    0x408f_45f9_561c_ba23,
    0x408f_45d7_9c26_b60a,
    0x408f_4956_1d1b_0a2d,
    0x408f_47f5_00c1_1c55,
    0x408f_486e_2ef4_07d6,
];
const JUMP_BITS: [u64; 4] = [
    0x408f_4073_3b90_0ec4,
    0x408f_4098_eb70_2400,
    0x4088_56c4_d963_fa23,
    0x4088_570a_77a2_00ec,
];
const SWITCH_BITS: [u64; 6] = [
    0x408f_4073_3b90_0ec4,
    0x408f_4098_eb70_2400,
    0x408f_3f47_b853_2577,
    0x408f_42c5_7d95_31e0,
    0x408f_42a2_3972_56d0,
    0x408f_431b_5305_f62c,
];
const PULL_BITS: [u64; 4] = [
    0x408f_4073_3b90_0ec4,
    0x408f_4884_60ed_505a,
    0x408f_4f81_43bf_0e54,
    0x408f_5648_0580_d51c,
];

/// Cross-target pin: Poisson jumps on, a chain that
/// switches the jump law, on process 3, so the process field of the chain
/// key `(FUNDAMENTAL, process, 1)` and of the base key are pinned on both
/// CI targets.
#[test]
fn chain_with_jumps_on_process_3_known_answer() {
    let regimes = Regimes {
        chain: Some(RegimeChain {
            regimes: vec![
                regime_of(base(true)),
                Regime {
                    sigma: d("2"),
                    jump_rate: d("20000000"),
                    jump_mean: d("0.002"),
                    jump_std: d("0.02"),
                    pull: None,
                },
            ],
            start: 0,
            transitions: vec![vec![500_000, 500_000], vec![500_000, 500_000]],
        }),
        ..Regimes::default()
    };
    let mut p = GbmJump::with_regimes(base(true), &regimes, STEP_MS, 51, 3).unwrap();
    let bits: Vec<u64> = (0..8)
        .map(|_| {
            p.step().unwrap();
            p.value().to_bits()
        })
        .collect();
    assert_eq!(bits, CHAIN_P3_BITS);
}

const CHAIN_P3_BITS: [u64; 8] = [
    0x408f_400d_6bfa_9d52,
    0x408e_ddd3_e6a1_0a49,
    0x408e_dcb6_a5dd_fa22,
    0x408e_db64_0f7d_d68a,
    0x408e_db75_d1ad_233e,
    0x408e_db52_f0b6_8ec8,
    0x408e_dbed_97b2_891b,
    0x408e_dba3_9aa6_3ff2,
];

// XM6-12: the seam of the live adapter (ADR 0017 section 1).
#[test]
fn step_with_no_term_is_step_bit_for_bit() {
    for seed in [1_u64, 7, 51] {
        let mut a = GbmJump::new(params(), HOUR_MS, seed, 2).unwrap();
        let mut b = GbmJump::new(params(), HOUR_MS, seed, 2).unwrap();
        for _ in 0..500 {
            assert_eq!(a.step().unwrap(), b.step_with(None).unwrap());
            assert_eq!(a.value().to_bits(), b.value().to_bits());
        }
    }
}

#[test]
fn a_term_is_added_to_the_log_return() {
    let mut a = GbmJump::new(params(), HOUR_MS, 3, 1).unwrap();
    let mut b = GbmJump::new(params(), HOUR_MS, 3, 1).unwrap();
    a.step().unwrap();
    b.step_with(Some(0.01)).unwrap();
    // Same draws, so the values differ by the factor exp(0.01) only.
    let ratio = b.value() / a.value();
    assert!((ratio - libm::exp(0.01)).abs() < 1e-12, "{ratio}");
}

#[test]
fn a_term_that_is_not_finite_is_refused_before_the_step() {
    let mut p = GbmJump::new(params(), HOUR_MS, 3, 1).unwrap();
    let mut q = GbmJump::new(params(), HOUR_MS, 3, 1).unwrap();
    assert_eq!(
        p.step_with(Some(f64::NAN)).unwrap_err(),
        FundamentalError::NonFiniteTerm
    );
    assert_eq!(p.step().unwrap(), q.step().unwrap());
}

/// The `Some(x)` path pinned to its state bits on both CI targets: a fixed
/// term of each sign and a zero term, over a few steps.
#[test]
fn golden_step_with_a_term() {
    let mut p = GbmJump::new(params(), HOUR_MS, 42, 1).unwrap();
    let terms = [Some(0.003), Some(-0.0015), None, Some(0.0), Some(0.25)];
    let bits: Vec<u64> = terms
        .iter()
        .map(|t| {
            p.step_with(*t).unwrap();
            p.value().to_bits()
        })
        .collect();
    assert_eq!(bits, STEP_WITH_BITS, "{bits:#018x?}");
}

const STEP_WITH_BITS: [u64; 5] = [
    0x4059a78d203bb2ed,
    0x40598e6d85c90964,
    0x4059a98b7bba0fac,
    0x4059f2031feda795,
    0x40608e656e67d109,
];

/// `GbmJump::resume` (XM9-M4; continuous market design 5.1): a process
/// with no noise (`sigma = 0`, no jumps) is deterministic, so a resume from
/// a published state continues it up to the output rounding; the scheduled
/// regime and the chain's regime are those in force at the resumed step.
#[test]
fn resume_continues_a_deterministic_process() {
    use xynthex_kernels::fundamental::{Pull, Regime, RegimeChain, Regimes, ResumeState};
    let quiet = GbmJumpParams {
        s0: d("1000"),
        mu: d("0"),
        sigma: d("0"),
        jump_rate: d("0"),
        jump_mean: d("0"),
        jump_std: d("0"),
    };
    let pulled = |target: &str, strength: &str| Regime {
        sigma: d("0"),
        jump_rate: d("0"),
        jump_mean: d("0"),
        jump_std: d("0"),
        pull: Some(Pull {
            target: d(target),
            strength: d(strength),
        }),
    };
    // A pull from step 3 on; resumed at step 10, the schedule is done.
    let regimes = Regimes {
        schedule: vec![(3, pulled("500", "0.01"))],
        ..Regimes::default()
    };
    let mut a = GbmJump::with_regimes(quiet, &regimes, 100, 7, 0).unwrap();
    for _ in 0..10 {
        a.step().unwrap();
    }
    let state = a.state().unwrap();
    assert_eq!(state.steps, 10);
    assert_eq!(state.regime, None);
    // Another seed: the stream does not matter to a quiet process.
    let mut b = GbmJump::resume(quiet, &regimes, 100, 99, 0, state).unwrap();
    for _ in 0..50 {
        let (x, y) = (a.step().unwrap(), b.step().unwrap());
        assert!((x - y).abs() <= d("0.000001"), "{x} {y}");
    }
    // A chain that never leaves its regime: resumed in regime 1, it pulls
    // to regime 1's target, not to the start regime's.
    let chain = Regimes {
        chain: Some(RegimeChain {
            regimes: vec![pulled("500", "0.1"), pulled("2000", "0.1")],
            start: 0,
            transitions: vec![vec![1_000_000, 0], vec![0, 1_000_000]],
        }),
        ..Regimes::default()
    };
    let state = ResumeState {
        value: d("1000"),
        regime: Some(1),
        steps: 4,
    };
    let mut c = GbmJump::resume(quiet, &chain, 100, 1, 0, state).unwrap();
    assert!(c.step().unwrap() > d("1000"));
    assert_eq!(c.state().unwrap().regime, Some(1));
    // A regime outside the chain, or a regime with no chain, is refused.
    for (regimes, regime) in [(&chain, Some(2)), (&Regimes::default(), Some(0))] {
        let state = ResumeState {
            value: d("1000"),
            regime,
            steps: 0,
        };
        assert_eq!(
            GbmJump::resume(quiet, regimes, 100, 1, 0, state).unwrap_err(),
            FundamentalError::InvalidParam("regime")
        );
    }
}
