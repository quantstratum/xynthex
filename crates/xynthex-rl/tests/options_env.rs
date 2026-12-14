//! The options quoting agent (XM6-10b): an environment whose controlled
//! agents quote option series through the XM6-10a mapping, with the spaces
//! of market-maker-rs 0.10's `OptionsProfile` (ADR 0011). Two agents on a
//! library row with a scripted policy: quotes and one sided quotes over
//! the first slots, a hedge every fifth decision, one `Cancel` of a quoted
//! series, one `Hold` and one refused row (a hedge on an option slot). The
//! hedge's `New` is tested at the mapping level (`tests/options.rs`): on
//! these rows the net delta never reaches one perpetual lot.
//!
//! - the observation and action spaces are the profile's, its `SpecId` is
//!   pinned;
//! - the agents quote series: option `New`s are sent, accepted and seen
//!   back as known orders in the observation;
//! - every per agent reward given, recomputed from the replayed tape step
//!   by step, is equal, the refusal and its penalty included (DES-MARL 6);
//! - `EquityChange` reads the own collateral view at the marks latency
//!   (ADR 0016 section 4), on the trading equity (XM6-10d);
//! - the rewards and `EquityChange` stay under 50 USDC (the scale of
//!   `OPTIONS_F32_UNIT` and `OptionsScales.equity`), and their sum is the
//!   registry's `account.trading_net` but for the tail after the last view
//!   (XM6-10d);
//! - `max_commands` is 9, declared to the run and recorded in the
//!   manifest, and the most commands one decision asks for is pinned per
//!   library row (XM6-17d2 entry condition, measured against
//!   `gate_max_commands`): 7 on jump crash (window cancels), 2 elsewhere.

use market_maker_rs::rl::{Lane, OptionsAction, OptionsKind, SLOT_FEATURE_COUNT};
use rust_decimal::Decimal;
use std::path::PathBuf;
use tessera_rl_core::EpisodeEnd;
use xynthex_core::ledger::collateral::{AccountState, CollateralView};
use xynthex_core::venue::VenueOutput;
use xynthex_driver::agent::AgentCommand;
use xynthex_rl::Action;
use xynthex_rl::options::{gate_max_commands, options_gate_config, spec_id_text};
use xynthex_rl::options_env::{OptionsEnv, OptionsEnvConfig, equity_lag, observed_trading_equity};
use xynthex_rl::replay::{recompute_trading_for, replay_rfull};
use xynthex_rl::reward::{
    ENDOWMENT_LANE, RewardError, TimedOutput, endowment_traded, trading_equity_at,
};
use xynthex_rl::{Profile, rfull_gate_profile};
use xynthex_scenarios::rfull::{self, RFullConfig};
use xynthex_tape::manifest::Tier;
use xynthex_types::{AccountId, AgentId, SimTime};

const STEPS: u64 = 16;
/// The `SpecId` of the options gate profile of 16 decisions.
const GATE_SPEC_ID: &str = "o1-a1-r0-e1-5282c52255a60221fadd909f66cd97c5";
/// The output hash of the jump crash episode of seed 17 (aarch64 and
/// x86_64 alike: the run is `CrossPlatform` apart from the agents).
const JUMP_CRASH_HASH: &str = "c3e4104b138e12beaca31273058218fa90cd87e97b0e24b6ffcecdfdf8ad4e85";

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-options-env")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

/// The R-FULL gate profile with a penalty of 0.5 per taped rejection.
fn penalised(steps: u64) -> Profile {
    let gate = rfull_gate_profile(steps).expect("gate");
    let mut rl = gate.rl().clone();
    rl.config = rl.config.with_invalid_action(
        market_maker_rs::rl::InvalidActionPolicy::Mask,
        Decimal::new(5, 1),
    );
    Profile::new(rl, gate.venue().to_vec()).expect("profile")
}

/// The scripted row of decision `j` of the agent in position `k`; with
/// `cancel`, the first agent cancels that slot and the second holds.
fn row(env: &OptionsEnv, j: usize, k: usize, cancel: Option<usize>) -> Vec<usize> {
    let p = env.profile();
    let encode = |a: OptionsAction| p.encode_action(&a).expect("a row").to_vec();
    match (j, k, cancel) {
        // A hedge on an option slot: refused.
        (3, 0, _) => return vec![OptionsKind::Hedge.code(), 0, 0, 0, 0],
        (_, 0, Some(slot)) => {
            return encode(OptionsAction::new(
                OptionsKind::Cancel,
                Lane::Option(slot),
                0,
                0,
                0,
            ));
        }
        (_, 1, Some(_)) => {
            return encode(OptionsAction::new(OptionsKind::Hold, Lane::Hedge, 0, 0, 0));
        }
        _ => {}
    }
    let i = j + k;
    let kind = match i % 5 {
        0 => OptionsKind::Hedge,
        1 | 4 => OptionsKind::Quote,
        2 => OptionsKind::BidOnly,
        _ => OptionsKind::AskOnly,
    };
    let lane = if kind == OptionsKind::Hedge {
        Lane::Hedge
    } else {
        Lane::Option(i % p.option_slots())
    };
    let size = if kind == OptionsKind::Hedge { 1 } else { i % 2 };
    encode(OptionsAction::new(kind, lane, i % 2, (i + 1) % 2, size))
}

/// What one episode measured.
struct Measured {
    asked: u64,
    output_hash: [u8; 32],
    /// Per account, `account.trading_net` less the sum of the trading
    /// equity changes rewarded: what trades after the last view.
    tails: Vec<Decimal>,
}

/// The registry's `account.trading_net` of each account of the sealed
/// episode at `path`. Called after the replay: it rewrites the manifest's
/// build group as a clean build, as `xynthex-bench/tests/e2e.rs` does.
fn trading_net(path: &std::path::Path, name: &str, accounts: &[AccountId]) -> Vec<Decimal> {
    use xynthex_registry::record::Form;
    use xynthex_registry::{Added, Registry, RunningBuild};
    use xynthex_scenarios::run_files::{fingerprint_input, running_build};
    use xynthex_tape::manifest::Manifest;
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    let reg = Registry::new(dir(&format!("{name}-registry")).join("registry"));
    reg.init().expect("init");
    let fingerprint = fingerprint_input();
    let mut build = running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    let file = path.join(xynthex_tape::run::MANIFEST);
    let (mut m, _) = Manifest::from_file(&std::fs::read(&file).expect("read")).expect("decode");
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    std::fs::write(&file, m.to_file().expect("encode").0).expect("write");
    let running = RunningBuild { fingerprint, build };
    let Ok(Added::New { entry_id }) = reg.add_with(path, false, Form::Episode, &running) else {
        panic!("the episode adds as a new entry");
    };
    let summary =
        std::fs::read(reg.entry_dir(&entry_id).join(xynthex_registry::SUMMARY)).expect("summary");
    accounts
        .iter()
        .map(|a| {
            xynthex_registry::training_ops2::summary_score(
                &summary,
                &[a.0],
                "account.trading_net",
                None,
                &[ENDOWMENT_LANE.0],
            )
            .expect("score")
        })
        .collect()
}

fn episode(base: RFullConfig, steps_wanted: u64, name: &str) -> Measured {
    let mut cfg = OptionsEnvConfig::gate(base, steps_wanted, 2).expect("config");
    cfg.run_dir = Some(dir(name));
    cfg.policy_hash = [5; 32];
    // The registry refuses a Training episode without a training block;
    // the output hash does not depend on it.
    cfg.training_ref = Some([9; 32]);
    cfg.hedge = penalised(steps_wanted);
    let penalty = cfg.hedge.penalty();
    assert!(penalty > Decimal::ZERO);
    let mut env = OptionsEnv::new(cfg).expect("env");

    // The spaces are market-maker-rs's (ADR 0011): 20 option slots of 13
    // features, the hedge lane's M4-01 features and 3 agent features; five
    // heads.
    let gate = options_gate_config(steps_wanted).expect("gate");
    assert_eq!(env.profile(), &gate.profile);
    assert_eq!(env.profile().option_slots(), 20);
    assert_eq!(env.max_commands(), 9);
    assert_eq!(env.max_commands(), gate_max_commands(env.profile()));

    let reset = env.reset(17).expect("reset");
    assert_eq!(reset.end, None);
    let t0 = reset.t;
    // Per step and agent: the instant, the raw and the scaled EquityChange.
    let mut changes: Vec<(AgentId, SimTime, Option<Decimal>, f32)> = Vec::new();
    let first = reset.agents;
    assert_eq!(first.len(), 2);
    let len = env.profile().observation_len();
    let slots = env.profile().option_slots();
    for o in &first {
        assert_eq!(o.observation.values.len(), len);
        assert_eq!(o.observation.raw.len(), len);
        assert!(
            o.observation
                .values
                .iter()
                .all(|v| (-1.0..=1.0).contains(v))
        );
    }
    let mut order: Vec<AgentId> = first.iter().map(|o| o.agent).collect();
    // The first agent's last observation: a slot with known orders.
    let mut last = first[0].observation.raw.clone();
    let (mut steps, mut refused, mut dropped) = (0_usize, 0_u64, 0_u64);
    let (mut filled, mut option_news, mut known) = (0_usize, 0_u64, Decimal::ZERO);
    let (mut cancelled, mut held) = (false, false);
    let end = loop {
        // Once, at the first decision after the second at which the first
        // agent knows orders on a slot: cancel it.
        let slot = (!cancelled && steps >= 2 && steps != 3)
            .then(|| {
                (0..slots).find(|s| {
                    [9, 10].iter().any(|f| {
                        last[s * SLOT_FEATURE_COUNT + f].is_some_and(|v| v > Decimal::ZERO)
                    })
                })
            })
            .flatten();
        let actions: Vec<Action> = order
            .iter()
            .enumerate()
            .map(|(k, a)| Action {
                agent: *a,
                heads: row(&env, steps, k, slot),
            })
            .collect();
        // The cancelled series and its known orders before the cancel.
        let before = slot.map(|s| {
            let view = env.view(order[0]).expect("view");
            let i = view_slot(&env, order[0], s);
            (i, i.map_or(0, |i| view.known_on(i, None).len()))
        });
        let out = env.step(&actions).expect("step");
        for a in &out.agents {
            let obs = &a.observation.observation;
            assert_eq!(obs.values.len(), len);
            changes.push((
                a.observation.agent,
                out.t,
                obs.raw[len - 3],
                obs.values[len - 3],
            ));
            refused += u64::from(a.info.refused.is_some());
            dropped += a.info.dropped;
            option_news += a
                .info
                .commands
                .iter()
                .filter(|c| matches!(c, AgentCommand::New { instrument, .. } if *instrument != rfull::PERP))
                .count() as u64;
            filled = filled.max(
                (0..slots)
                    .filter(|s| obs.values[s * SLOT_FEATURE_COUNT] == 1.0)
                    .count(),
            );
            for s in 0..slots {
                for f in [9, 10] {
                    if let Some(v) = obs.raw[s * SLOT_FEATURE_COUNT + f] {
                        known = known.max(v);
                    }
                }
            }
        }
        if let Some((i, n)) = before {
            let i = i.expect("the slot names a series");
            let a = &out.agents[0];
            assert_eq!(a.observation.agent, order[0]);
            assert_eq!(a.info.instrument, Some(i));
            assert!(n > 0, "the cancelled series had known orders");
            assert!(
                a.info
                    .commands
                    .iter()
                    .any(|c| matches!(c, AgentCommand::Cancel { .. })),
                "{:?}",
                a.info
            );
            let after = env.view(order[0]).expect("view").known_on(i, None).len();
            assert!(after < n, "known orders {n} then {after}");
            cancelled = true;
            let h = &out.agents[1];
            assert!(
                h.info
                    .commands
                    .iter()
                    .all(|c| matches!(c, AgentCommand::Cancel { .. })),
                "a hold sends only due cancels: {:?}",
                h.info
            );
            held = true;
        }
        steps += 1;
        order = out.agents.iter().map(|a| a.observation.agent).collect();
        last = out.agents[0].observation.observation.raw.clone();
        if let Some(end) = out.end {
            break end;
        }
    };
    assert_eq!(end, EpisodeEnd::Truncated);
    assert_eq!(steps, usize::try_from(steps_wanted).expect("usize"));
    assert_eq!(refused, 1, "the hedge on an option slot is refused");
    assert_eq!(dropped, 0, "nothing dropped");
    assert!(cancelled && held, "the cancel and the hold ran");
    assert!(filled > 0, "the window names listed series");
    assert!(option_news > 0, "option orders sent");
    assert!(known > Decimal::ZERO, "accepted orders seen back as known");

    let episode = env.last_episode().expect("finished").clone();
    let asked = episode
        .asked
        .iter()
        .map(|(_, _, n)| *n)
        .max()
        .expect("asked");
    assert!(asked <= env.max_commands());
    let (path, manifest) = episode.written.as_ref().expect("written");
    assert_eq!(manifest.run.tier, Tier::External);
    let group = manifest.lockstep.as_ref().expect("lockstep group");
    assert_eq!(group.max_commands, env.max_commands());
    let agents: Vec<(u32, [u8; 32])> = env.accounts().iter().map(|(a, _)| (a.0, [5; 32])).collect();
    assert_eq!(group.agents.as_slice(), agents.as_slice());

    // Per agent rewards recomputed from the replayed tape, step by step.
    let (replayed, outputs) = replay_rfull(path).expect("replays");
    let output_hash = manifest.results.as_ref().expect("results").output_hash;
    assert_eq!(replayed.output_hash, output_hash);
    assert_eq!(replayed.refusals.len(), 1);
    let accounts: Vec<AccountId> = env.accounts().iter().map(|(_, a)| *a).collect();
    assert_eq!(episode.given.len(), 2 * steps);
    for g in &episode.given {
        let (reward, default) = recompute_trading_for(
            &outputs,
            g.agent,
            &accounts,
            g.from,
            g.to,
            penalty,
            &replayed.refusals,
        )
        .expect("recomputes");
        assert_eq!(reward, g.reward, "{g:?}");
        assert_eq!(
            g.reward.reward,
            g.reward.after - g.reward.before - penalty * Decimal::from(g.reward.rejections)
        );
        assert_eq!(default, g.end == Some(EpisodeEnd::Terminated), "{g:?}");
        // The delayed own view is the one at the decision on the gate's
        // grid: whole second views, decisions a quarter second after.
        let account = AccountId(g.agent.0);
        assert_eq!(
            observed_trading_equity(&outputs, account, g.to),
            trading_equity_at(&outputs, account, g.to),
            "{g:?}"
        );
        // The scale of OPTIONS_F32_UNIT: a row that outgrows it fails here.
        assert!(g.reward.reward.abs() < Decimal::from(50), "{g:?}");
    }
    // EquityChange is the observed trading equity less that at b_0, and
    // stays inside its divisor's scale.
    for (agent, t, raw, value) in &changes {
        let account = AccountId(agent.0);
        let at = |t| observed_trading_equity(&outputs, account, t).expect("equity");
        let want = at(*t) - at(t0);
        assert_eq!(*raw, Some(want), "{agent:?} at {t:?}");
        assert!(want.abs() < Decimal::from(50), "{agent:?} at {t:?}: {want}");
        assert!(value.abs() < 1.0, "{agent:?} at {t:?}: {value}");
    }
    // The identity the trading equity rests on (reward::trading_equity_at):
    // at every collateral view the last spot mark is the last index.
    let recorded = xynthex_scenarios::run_files::read_unverified_inputs(path).expect("inputs");
    let (per_input, _) =
        rfull::replay_outputs(&replayed.config, &recorded).expect("replays the outputs");
    let (mut index, mut mark, mut views) = (None, None, 0_u64);
    for o in per_input.iter().flatten() {
        match o {
            VenueOutput::Index(e) => index = Some(e.value),
            VenueOutput::Mark(m) if m.instrument == ENDOWMENT_LANE => mark = Some(m.value),
            VenueOutput::Collateral(_) => {
                views += 1;
                assert!(index.is_some(), "an index before the view");
                assert_eq!(mark, index, "the spot mark is the index at the view");
            }
            _ => {}
        }
    }
    assert!(views > 0);
    // The sum of the rewards' equity changes is account.trading_net but
    // for what trades after the last view and before the stop.
    let scores = trading_net(path, name, &accounts);
    let tails: Vec<Decimal> = accounts
        .iter()
        .zip(&scores)
        .map(|(a, score)| {
            let sum: Decimal = episode
                .given
                .iter()
                .filter(|g| g.agent.0 == a.0)
                .map(|g| g.reward.after - g.reward.before)
                .sum();
            *score - sum
        })
        .collect();
    assert_eq!(
        episode.given.iter().map(|g| g.reward.refusals).sum::<u64>(),
        1
    );
    Measured {
        asked,
        output_hash,
        tails,
    }
}

/// The series of slot `slot` of `agent`'s view.
fn view_slot(env: &OptionsEnv, agent: AgentId, slot: usize) -> Option<xynthex_types::InstrumentId> {
    let cfg = options_gate_config(STEPS).expect("gate");
    env.view(agent)?
        .slots(&cfg)
        .ok()?
        .get(slot)
        .copied()
        .flatten()
}

fn hex(h: &[u8; 32]) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_options_gate_spec_id_is_pinned() {
    let p = options_gate_config(STEPS).expect("gate").profile;
    assert_eq!(spec_id_text(&p).expect("spec id"), GATE_SPEC_ID);
}

/// `make ci`: the jump crash row, six decisions (the first known orders
/// to cancel are seen at the sixth).
#[test]
fn a_short_options_episode_recomputes_its_rewards() {
    if packaged() {
        eprintln!("skipped from a .crate: registry add refuses a packaged build");
        return;
    }
    let m = episode(RFullConfig::jump_crash(0), 6, "short");
    assert_eq!(m.asked, 2, "the most commands one decision asks for");
}

/// `make gate`: every library row, the profile's 16 decisions.
#[test]
#[ignore = "release gate: make gate"]
fn options_agents_quote_series_on_every_library_row() {
    for (name, cfg, want) in [
        ("jump-crash", RFullConfig::jump_crash(0), 7),
        ("vol-spike", RFullConfig::vol_spike(0), 2),
        ("funding-squeeze", RFullConfig::funding_squeeze(0), 2),
        ("expiry-pinning", RFullConfig::expiry_pinning(0), 2),
        (
            "liquidity-withdrawal",
            RFullConfig::liquidity_withdrawal(0),
            2,
        ),
    ] {
        let m = episode(cfg, STEPS, name);
        eprintln!("{name}: asked {} hash {}", m.asked, hex(&m.output_hash));
        assert_eq!(
            m.asked, want,
            "{name}: the most commands one decision asks for"
        );
        if name == "jump-crash" {
            assert_eq!(hex(&m.output_hash), JUMP_CRASH_HASH, "{name}: output hash");
        }
        // A maker fill of the first account at 17.002 s, after the last
        // view read (17 s) and before the stop (17.25 s), is in the score
        // and in no reward.
        let tail = if name == "jump-crash" {
            vec![Decimal::new(-177_921, 6), Decimal::ZERO]
        } else {
            vec![Decimal::ZERO, Decimal::ZERO]
        };
        assert_eq!(m.tails, tail, "{name}: the tail after the last view");
    }
}

#[test]
fn the_own_collateral_view_is_seen_at_the_marks_latency() {
    let account = AccountId(41);
    let view = |equity: i128| CollateralView {
        account,
        cash_usdc: 0,
        xyz: 0,
        equity,
        collateral: 0,
        im: 0,
        mm: 0,
        state: AccountState::Healthy,
        debt: 0,
    };
    let b = 5_250_000_000_u64;
    let lag = equity_lag();
    assert_eq!(lag, 1_000_001);
    let mark = VenueOutput::Mark(xynthex_core::reference::MarkEvent {
        instrument: ENDOWMENT_LANE,
        t: SimTime(1),
        value: Decimal::ONE,
        branch: xynthex_core::reference::MarkBranch::Index,
        forward: None,
    });
    let outputs: Vec<TimedOutput> = vec![
        (0, SimTime(1), mark),
        (
            1,
            SimTime(b - 2_000_000_000),
            VenueOutput::Collateral(view(1_000_000)),
        ),
        (
            2,
            SimTime(b - lag + 1),
            VenueOutput::Collateral(view(2_000_000)),
        ),
        (3, SimTime(b), VenueOutput::Collateral(view(3_000_000))),
    ];
    // Neither the view at b nor the one inside the latency is read.
    assert_eq!(
        observed_trading_equity(&outputs, account, SimTime(b)),
        Ok(Decimal::ONE)
    );
    // One nanosecond later the second is delivered.
    assert_eq!(
        observed_trading_equity(&outputs, account, SimTime(b + 1)),
        Ok(Decimal::TWO)
    );
    assert_eq!(
        observed_trading_equity(&outputs, AccountId(42), SimTime(b)),
        Err(RewardError::NoEquity(SimTime(b - lag)))
    );
}

/// The trading equity (XM6-10d): the endowment's revaluation at the spot
/// lane's mark cancels, a derivative's change does not, and a fill on the
/// endowment's lane is refused.
#[test]
fn the_trading_equity_leaves_out_the_endowment() {
    use xynthex_core::reference::{MarkBranch, MarkEvent};
    let account = AccountId(41);
    // 100 XYZ (10^5 base quanta of 0.001) and 1000 USDC of cash.
    let view = |xyz: i128, equity: i128| {
        VenueOutput::Collateral(CollateralView {
            account,
            cash_usdc: 0,
            xyz,
            equity,
            collateral: 0,
            im: 0,
            mm: 0,
            state: AccountState::Healthy,
            debt: 0,
        })
    };
    let mark = |t: u64, value: Decimal| {
        VenueOutput::Mark(MarkEvent {
            instrument: ENDOWMENT_LANE,
            t: SimTime(t),
            value,
            branch: MarkBranch::Index,
            forward: None,
        })
    };
    let q = 100_000;
    let usdc = |v: i64| i128::from(v) * 1_000_000;
    let outputs: Vec<TimedOutput> = vec![
        (1, SimTime(1), mark(1, Decimal::from(100))),
        (1, SimTime(1), view(q, usdc(1_000 + 10_000))),
        // The index moves 100 to 90: the endowment loses 1000.
        (2, SimTime(2), mark(2, Decimal::from(90))),
        (2, SimTime(2), view(q, usdc(1_000 + 9_000))),
        // A derivative gains 7 at the same mark.
        (3, SimTime(3), mark(3, Decimal::from(90))),
        (3, SimTime(3), view(q, usdc(1_007 + 9_000))),
        // A fill on the spot lane changes the XYZ.
        (4, SimTime(4), mark(4, Decimal::from(90))),
        (4, SimTime(4), view(q + 1, usdc(1_007 + 9_000))),
    ];
    let at = |t| trading_equity_at(&outputs, account, SimTime(t));
    assert_eq!(at(1), Ok(Decimal::from(1_000)));
    assert_eq!(at(2), Ok(Decimal::from(1_000)));
    assert_eq!(at(3), Ok(Decimal::from(1_007)));
    // The fill on the lane is valued (the view less q_0 at the mark, as
    // before it) and flagged: the environment terminates there (XM6-10d).
    assert_eq!(at(4), Ok(Decimal::from(1_007)));
    assert!(!endowment_traded(&outputs, account, SimTime(3)));
    assert!(endowment_traded(&outputs, account, SimTime(4)));
    let accounts = [account];
    let flag = |t| {
        xynthex_rl::replay::recompute_trading_for(
            &outputs,
            AgentId(account.0),
            &accounts,
            SimTime(t - 1),
            SimTime(t),
            Decimal::ZERO,
            &[],
        )
        .expect("recomputes")
        .1
    };
    assert!(!flag(3));
    assert!(flag(4), "the step that sees the sale terminates");
    assert_eq!(at(0), Err(RewardError::NoEquity(SimTime(0))));
    assert_eq!(
        trading_equity_at(&outputs[1..2], account, SimTime(1)),
        Err(RewardError::NoMark(SimTime(1)))
    );
    // One base quantum (0.001 XYZ) at the ties of round_flow: 0.1000005
    // holds 0.100000 and 0.1000015 holds 0.100002 (half to even); a mark
    // after the view at the same instant is not read.
    let ties: Vec<TimedOutput> = vec![
        (1, SimTime(1), mark(1, Decimal::new(1_000_005, 4))),
        (1, SimTime(1), view(1, 1_000_000)),
        (1, SimTime(1), mark(1, Decimal::from(7))),
        (2, SimTime(2), mark(2, Decimal::new(1_000_015, 4))),
        (2, SimTime(2), view(1, 1_000_000)),
        (2, SimTime(2), mark(2, Decimal::from(7))),
    ];
    let at = |t| trading_equity_at(&ties, account, SimTime(t));
    assert_eq!(at(1), Ok(Decimal::new(900_000, 6)));
    assert_eq!(at(2), Ok(Decimal::new(899_998, 6)));
}

#[test]
fn the_options_environment_refuses_what_its_spaces_do_not_hold() {
    assert!(
        OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS, 3)
            .and_then(OptionsEnv::new)
            .is_err()
    );
    // 17 decisions do not fit before the stop of a library row.
    assert!(
        OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS + 1, 1)
            .and_then(OptionsEnv::new)
            .is_err()
    );
    // A hedge lane outside the hedge profile is refused at `new`.
    let mut cfg = OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS, 1).expect("config");
    cfg.mapping.hedge = xynthex_types::InstrumentId(9_999);
    assert!(matches!(
        OptionsEnv::new(cfg),
        Err(xynthex_rl::EnvError::Invalid(
            "the hedge lane is not in the hedge profile"
        ))
    ));
    let mut env = OptionsEnv::new(
        OptionsEnvConfig::gate(RFullConfig::jump_crash(0), STEPS, 1).expect("config"),
    )
    .expect("env");
    let first = env.reset(3).expect("reset").agents;
    let agent = first[0].agent;
    // A head past its size is outside the space: refused, nothing taped.
    let sizes = env.profile().action_head_sizes();
    let bad = vec![sizes[0], 0, 0, 0, 0];
    let act = |agent, heads| Action { agent, heads };
    assert!(env.step(&[act(agent, bad)]).is_err());
    // A wrong agent is refused.
    assert!(env.step(&[act(AgentId(1), vec![0; 5])]).is_err());
    assert!(env.step(&[act(agent, vec![0; 5])]).is_ok());
}

/// XM7-05: built from an unpacked `.crate` (core trees `crate-<version>`,
/// CORE 10.2 "Build outside git"). The episodes this test adds record the
/// real fingerprint, so `registry add` refuses them by design
/// (`PackagedRunningBuild`, checked by
/// `xynthex-registry/tests/packaged_build.rs`): the test runs in the git
/// workspace only and says so from a `.crate`.
fn packaged() -> bool {
    xynthex_scenarios::run_files::fingerprint_input()
        .source_trees
        .as_slice()
        .iter()
        .any(|(_, tree)| tree.starts_with("crate-"))
}
