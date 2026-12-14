//! DES-MARL 9 item 9: the options spaces and the net delta of
//! market-maker-rs 0.10 (XM6-26), checked against its embedded fixtures
//! (`RL_OPTIONS_FIXTURES`) with the `libm` this build resolves, on every
//! target `make ci` runs: the delta bits, the rounded deltas, the net
//! delta cases with their hedge caps, and each profile's bytes and
//! `SpecId`.

use market_maker_rs::rl::{
    LinearPosition, ObservationScales, OptionPosition, OptionsProfile, OptionsScales,
    RL_OPTIONS_FIXTURES, black_scholes_delta, black_scholes_delta_unrounded, hedge_cap_lots,
    net_delta,
};
use market_maker_rs::types::action::OptionStyle;
use rust_decimal::Decimal;
use serde_json::Value;
use std::str::FromStr;

fn dec(v: &Value) -> Decimal {
    Decimal::from_str(v.as_str().expect("a decimal string")).expect("a decimal")
}

fn style(v: &Value) -> OptionStyle {
    match v.as_str() {
        Some("call") => OptionStyle::Call,
        Some("put") => OptionStyle::Put,
        other => panic!("style {other:?}"),
    }
}

fn bits(v: &Value) -> Option<u64> {
    v.as_str()
        .map(|s| u64::from_str_radix(s, 16).expect("hex bits"))
}

fn fixtures() -> Value {
    serde_json::from_str(RL_OPTIONS_FIXTURES).expect("fixtures")
}

/// The profiles of the fixtures, with the scales of market-maker-rs's
/// `tests/rl_options.rs` (they enter the bytes).
fn profile(name: &str) -> OptionsProfile {
    let d = Decimal::from;
    let scales = OptionsScales::new(
        d(1000),
        d(86_400_000),
        d(20),
        d(50),
        d(500),
        d(20),
        d(10_000),
        d(10),
    );
    let hedge = ObservationScales {
        spread_ticks: d(10),
        mid_change_ticks: d(10),
        row_gap_ms: d(1000),
        size_lots: d(10),
        position: d(10),
        entry_gap: d(100),
    };
    match name {
        "proposed" => OptionsProfile::new(
            2,
            5,
            Decimal::new(6, 1),
            scales,
            hedge,
            vec![1, 2, 4, 8],
            vec![1, 2, 4, 8],
            vec![1, 2, 5],
            2,
            17,
            1_000_000_000,
        ),
        "small" => OptionsProfile::new(
            1,
            2,
            Decimal::new(8, 1),
            scales,
            hedge,
            vec![1, 3],
            vec![2],
            vec![1],
            1,
            100,
            500_000_000,
        ),
        other => panic!("profile {other}"),
    }
}

#[test]
fn the_deltas_are_bit_equal_to_the_fixtures() {
    let f = fixtures();
    let rows = f["deltas"].as_array().expect("deltas");
    assert!(!rows.is_empty());
    for r in rows {
        let (s, k, tau, sigma, st) = (dec(&r[0]), dec(&r[1]), dec(&r[2]), dec(&r[3]), style(&r[4]));
        let delta = black_scholes_delta(s, k, tau, sigma, st).expect("delta");
        assert_eq!(delta, dec(&r[5]), "{r}");
        let raw = black_scholes_delta_unrounded(s, k, tau, sigma, st).expect("raw");
        let got = raw.map(|(d1, d)| (d1.to_bits(), d.to_bits()));
        let want = bits(&r[6]).zip(bits(&r[7]));
        assert_eq!(got, want, "{r}");
    }
}

#[test]
fn the_net_delta_cases_and_hedge_caps_are_the_fixtures() {
    let f = fixtures();
    let cases = f["net_delta"].as_array().expect("net_delta");
    assert!(!cases.is_empty());
    for c in cases {
        let p = profile(c["profile"].as_str().expect("profile"));
        let linear: Vec<LinearPosition> = c["linear"]
            .as_array()
            .expect("linear")
            .iter()
            .map(|l| LinearPosition::new(dec(&l[0]), dec(&l[1])))
            .collect();
        let options: Vec<OptionPosition> = c["options"]
            .as_array()
            .expect("options")
            .iter()
            .map(|o| {
                OptionPosition::new(
                    dec(&o[0]),
                    dec(&o[1]),
                    dec(&o[2]),
                    style(&o[3]),
                    o[4].as_u64().expect("expiry"),
                )
            })
            .collect();
        let got = net_delta(
            p.sigma_delta,
            dec(&c["index_mark"]),
            c["decision_ns"].as_u64().expect("decision"),
            c["day_ns"].as_u64().expect("day"),
            &linear,
            &options,
        )
        .expect("net delta");
        assert_eq!(got, dec(&c["net_delta"]), "{c}");
        let cap = hedge_cap_lots(got, dec(&c["hedge_lot_size"])).expect("cap");
        assert_eq!(Some(cap), c["hedge_cap_lots"].as_u64(), "{c}");
    }
}

#[test]
fn the_profiles_have_the_fixture_bytes_and_spec_ids() {
    let f = fixtures();
    let profiles = f["profiles"].as_array().expect("profiles");
    assert_eq!(profiles.len(), 2);
    for v in profiles {
        let p = profile(v["name"].as_str().expect("name"));
        let hex: String = p
            .to_bytes()
            .expect("bytes")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            v["spec_bytes"].as_str().expect("bytes"),
            "{}",
            v["name"]
        );
        let id = p.id().expect("spec id");
        let want = &v["spec_id"];
        assert_eq!(
            u64::from(id.observation),
            want["observation"].as_u64().expect("o")
        );
        assert_eq!(u64::from(id.action), want["action"].as_u64().expect("a"));
        assert_eq!(u64::from(id.reward), want["reward"].as_u64().expect("r"));
        assert_eq!(u64::from(id.episode), want["episode"].as_u64().expect("e"));
        assert_eq!(
            id.fingerprint.to_string(),
            want["fingerprint"].as_str().expect("fingerprint")
        );
        assert_eq!(
            p.observation_len(),
            usize::try_from(v["observation_len"].as_u64().expect("len")).expect("usize")
        );
        let sizes: Vec<u64> = p
            .action_head_sizes()
            .iter()
            .map(|n| u64::try_from(*n).expect("u64"))
            .collect();
        let want: Vec<u64> = v["action_head_sizes"]
            .as_array()
            .expect("sizes")
            .iter()
            .map(|n| n.as_u64().expect("size"))
            .collect();
        assert_eq!(sizes, want);
    }
}
