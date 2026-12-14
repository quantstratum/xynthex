//! ADR 0016 section 9 test 1: the spaces are the M4-01 specification of
//! market-maker-rs, checked against its published fixtures
//! (`RL_SPACES_FIXTURES`, `doc/fixtures/rl_spaces.json`).

use market_maker_rs::backtest::kernel::{Observation, Status};
use market_maker_rs::rl::{
    ACTION_HEAD_LAYOUT_VERSION, InstrumentRole, InstrumentSpace, InvalidActionPolicy,
    ObservationScales, PreviousRow, QuoteLives, RL_SPACES_FIXTURES, RewardMark, RlConfig,
    RlProfile, RlSpec, SpecId, TerminalValuation, observation_features,
};
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeMap;
use std::str::FromStr;
use tessera_rl_core::space::{BoxBounds, DType, Space};

fn dec(v: &Value) -> Decimal {
    Decimal::from_str(v.as_str().expect("a decimal string")).expect("a decimal")
}

fn u(v: &Value) -> u64 {
    v.as_u64().expect("an integer")
}

fn instrument(v: &Value) -> InstrumentSpace {
    let role = match v["role"].as_str() {
        Some("quoted") => InstrumentRole::Quoted,
        Some("hedge") => InstrumentRole::Hedge,
        other => panic!("role {other:?}"),
    };
    let offsets = |k: &str| -> Vec<u16> {
        v[k].as_array()
            .expect("offsets")
            .iter()
            .map(|o| u16::try_from(u(o)).expect("u16"))
            .collect()
    };
    let mut space = InstrumentSpace::new(
        role,
        dec(&v["tick_size"]),
        dec(&v["lot_size"]),
        dec(&v["max_price"]),
        dec(&v["max_order_size"]),
        offsets("bid_offsets_ticks"),
        offsets("ask_offsets_ticks"),
        v["sizes_lots"]
            .as_array()
            .expect("sizes")
            .iter()
            .map(u)
            .collect(),
    );
    space.depth = u16::try_from(u(&v["depth"])).expect("depth");
    space.max_orders = u16::try_from(u(&v["max_orders"])).expect("max_orders");
    space
}

/// The plain profile of a fixture, through the same constructors the
/// environment's profile uses.
fn profile(p: &Value) -> RlProfile {
    let s = &p["scales"];
    let scales = ObservationScales {
        spread_ticks: dec(&s["spread_ticks"]),
        mid_change_ticks: dec(&s["mid_change_ticks"]),
        row_gap_ms: dec(&s["row_gap_ms"]),
        size_lots: dec(&s["size_lots"]),
        position: dec(&s["position"]),
        entry_gap: dec(&s["entry_gap"]),
    };
    let policy = match p["invalid_action"].as_str() {
        Some("mask") => InvalidActionPolicy::Mask,
        Some("reject") => InvalidActionPolicy::Reject,
        other => panic!("invalid_action {other:?}"),
    };
    let mut config = RlConfig::new(scales, dec(&p["f32_unit"]))
        .with_invalid_action(policy, dec(&p["invalid_action_penalty"]))
        .with_terminal(match p["terminal"].as_str() {
            Some("mark_at_last_mid") => TerminalValuation::MarkAtLastMid,
            Some("close_at_touch") => TerminalValuation::CloseAtTouch,
            other => panic!("terminal {other:?}"),
        });
    if p["hedge_actions"].as_bool() == Some(true) {
        config = config.with_hedge_actions();
    }
    if p["cancel_action"].as_bool() == Some(true) {
        config = config.with_cancel_action();
    }
    if let Some(lives) = p["quote_lives_ns"].as_array() {
        let lives: Vec<u64> = lives.iter().map(u).collect();
        config = config.with_quote_lives(QuoteLives::new(&lives).expect("lives"));
    }
    let mut rl = RlProfile::new(
        p["instruments"]
            .as_array()
            .expect("instruments")
            .iter()
            .map(instrument)
            .collect(),
        config,
        u(&p["order_capacity"]),
        u(&p["max_steps"]),
    )
    .with_reward_mark(match p["reward_mark"].as_str() {
        Some("last_completed_row") => RewardMark::LastCompletedRow,
        Some("external_venue_mark") => RewardMark::ExternalVenueMark,
        other => panic!("reward_mark {other:?}"),
    });
    if let Some(step) = p["step_ns"].as_u64() {
        rl = rl.with_step_ns(step);
    }
    rl
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn fixtures() -> Value {
    serde_json::from_str(RL_SPACES_FIXTURES).expect("the fixtures parse")
}

fn specs(f: &Value) -> BTreeMap<String, RlSpec> {
    f["profiles"]
        .as_array()
        .expect("profiles")
        .iter()
        .map(|p| {
            let name = p["name"].as_str().expect("name").to_owned();
            (name, profile(&p["profile"]).spec().expect("a fixture spec"))
        })
        .collect()
}

#[test]
fn the_fixture_layout_is_the_one_this_crate_reads() {
    let f = fixtures();
    assert_eq!(f["format"], 2);
    assert_eq!(
        f["head_layout_version"],
        u64::from(ACTION_HEAD_LAYOUT_VERSION)
    );
}

#[test]
fn every_profile_gives_its_published_bytes_id_and_heads() {
    let f = fixtures();
    let specs = specs(&f);
    for p in f["profiles"].as_array().expect("profiles") {
        let name = p["name"].as_str().expect("name");
        let spec = &specs[name];
        assert_eq!(hex(&spec.to_bytes()), p["spec_bytes_hex"], "{name}: bytes");
        let id = spec.id();
        let want = &p["spec_id"];
        let expected = SpecId {
            observation: u16::try_from(u(&want["observation"])).expect("u16"),
            action: u16::try_from(u(&want["action"])).expect("u16"),
            reward: u16::try_from(u(&want["reward"])).expect("u16"),
            episode: u16::try_from(u(&want["episode"])).expect("u16"),
            fingerprint: want["fingerprint"]
                .as_str()
                .expect("fingerprint")
                .parse()
                .expect("u128"),
        };
        assert_eq!(id, expected, "{name}: id");
        spec.ensure(expected).expect("ensure");
        let heads: Vec<u64> = spec
            .action_head_sizes()
            .iter()
            .map(|n| u64::try_from(*n).expect("u64"))
            .collect();
        let published: Vec<u64> = p["action_head_sizes"]
            .as_array()
            .expect("heads")
            .iter()
            .map(u)
            .collect();
        assert_eq!(heads, published, "{name}: heads");
    }
}

#[test]
fn every_observation_input_gives_its_published_features() {
    let f = fixtures();
    let specs = specs(&f);
    for o in f["observations"].as_array().expect("observations") {
        let spec = &specs[o["profile"].as_str().expect("profile")];
        let ob = &o["observation"];
        let obs = Observation {
            row: ob["row"].as_u64(),
            ts_ns: u(&ob["ts_ns"]),
            bid: u(&ob["bid"]),
            bid_lots: u(&ob["bid_lots"]),
            ask: u(&ob["ask"]),
            ask_lots: u(&ob["ask_lots"]),
            position: dec(&ob["position"]),
            avg_entry: dec(&ob["avg_entry"]),
            delivered_fills: 0,
            delivered_local_rejects: 0,
            open_orders: u(&ob["open_orders"]),
            awaiting_cancel_outcome: u(&ob["awaiting_cancel_outcome"]),
            step: u(&ob["step"]),
            status: Status::Running,
            rejected: [0; 8],
        };
        let previous = o["previous"]
            .as_object()
            .map(|p| PreviousRow::new(u(&p["mid2"]), u(&p["ts_ns"])));
        let v = observation_features(
            &spec.observation,
            &obs,
            previous,
            dec(&o["tick_size"]),
            spec.episode.max_steps,
        )
        .expect("features");
        let raw: Vec<Option<Decimal>> = v.raw.iter().map(|r| r.map(|d| d.normalize())).collect();
        let want_raw: Vec<Option<Decimal>> = o["expected_raw"]
            .as_array()
            .expect("raw")
            .iter()
            .map(|r| r.as_str().map(|s| dec(&Value::from(s)).normalize()))
            .collect();
        assert_eq!(raw, want_raw, "{}: raw", o["case"]);
        let values: Vec<String> = v.values.iter().map(|x| format!("{x:?}")).collect();
        let want: Vec<String> = o["expected_values"]
            .as_array()
            .expect("values")
            .iter()
            .map(|x| x.as_str().expect("f32").to_owned())
            .collect();
        assert_eq!(values, want, "{}: values", o["case"]);
    }
}

#[test]
fn every_head_row_decodes_as_published() {
    let f = fixtures();
    let specs = specs(&f);
    for a in f["actions"].as_array().expect("actions") {
        let spec = &specs[a["profile"].as_str().expect("profile")];
        let heads: Vec<usize> = a["heads"]
            .as_array()
            .expect("heads")
            .iter()
            .map(|h| usize::try_from(u(h)).expect("usize"))
            .collect();
        let decoded = spec.decode_action(&heads);
        match a["expected"]["error"].as_str() {
            Some("invalid_action") => assert!(decoded.is_err(), "{heads:?} must be refused"),
            Some(other) => panic!("error {other}"),
            None => {
                let action = decoded.expect("decodes");
                let canonical: Vec<usize> = spec.encode_action(&action).expect("encodes").to_vec();
                let want: Vec<usize> = a["expected"]["canonical_heads"]
                    .as_array()
                    .expect("canonical")
                    .iter()
                    .map(|h| usize::try_from(u(h)).expect("usize"))
                    .collect();
                assert_eq!(canonical, want, "{heads:?}");
                assert_eq!(
                    action.instrument,
                    usize::try_from(u(&a["expected"]["decoded"]["instrument"])).expect("usize")
                );
            }
        }
    }
}

#[test]
fn the_gate_profile_states_the_spec_spaces() {
    let profile = xynthex_rl::gate_profile(30).expect("gate profile");
    let spec = profile.spec();
    profile.ensure(spec.id()).expect("its own id");
    let mut other = spec.id();
    other.fingerprint = other.fingerprint.wrapping_add(1);
    assert!(profile.ensure(other).is_err(), "another SpecId is refused");
    let n = spec.shape().features;
    assert_eq!(n, 22, "11 features per instrument, two instruments");
    match profile.observation_space().expect("obs space") {
        Space::Box {
            shape,
            dtype,
            bounds: BoxBounds::Float { low, high },
        } => {
            assert_eq!(shape, vec![u32::try_from(n).expect("u32")]);
            assert_eq!(dtype, DType::F32);
            assert!(low.iter().all(|x| *x == -1.0) && high.iter().all(|x| *x == 1.0));
        }
        other => panic!("{other:?}"),
    }
    let Space::MultiDiscrete { nvec } = profile.action_space().expect("action space") else {
        panic!("multi discrete");
    };
    let sizes: Vec<u32> = spec
        .action_head_sizes()
        .iter()
        .map(|s| u32::try_from(*s).expect("u32"))
        .collect();
    assert_eq!(nvec, sizes);
    profile
        .observation_space()
        .expect("obs")
        .validate()
        .expect("valid");
    profile
        .action_space()
        .expect("act")
        .validate()
        .expect("valid");
    assert_eq!(profile.max_commands(), 3, "2 * max_orders + 1");
}
