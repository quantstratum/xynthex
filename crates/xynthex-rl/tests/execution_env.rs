//! ADR 0030: the execution environment. A parent order worked inside a
//! window: nothing done costs the whole charge, a sweep ends the episode,
//! no sequence of actions passes the parent, resting orders fill and
//! cancel, every reward recomputes from the replayed tape, and the pool
//! seals the tape of the same rows sent through the environment.

use rust_decimal::Decimal;
use std::num::NonZeroU32;
use std::path::PathBuf;
use tessera_rl_core::{EpisodeEnd, HostEnvironment};
use tessera_rl_engine::{AutoReset, PoolOptions, Reseed};
use tessera_rl_num::identity::Seed;
use xynthex_core::orders::Side;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_rl::execution_env::{
    ExecutionEnv, ExecutionEnvConfig, ExecutionTask, FEATURES, Feature, MAX_WORKING,
};
use xynthex_rl::replay::replay_rfull;
use xynthex_rl::reward::{arrival_price, executed_lots, execution_step_reward};
use xynthex_rl::tessera::{EXECUTION1_ID, ExecutionHost, ExecutionPool, SeedRule};
use xynthex_rl::{Action, EnvError};
use xynthex_scenarios::rfull::{self, MarketProfile, RFullConfig};
use xynthex_tape::manifest::EvalRole;
use xynthex_types::{AccountId, AgentId, InstrumentId};

const AGENT: AgentId = AgentId(41);
const ACCOUNT: AccountId = AccountId(41);
const HOLD: [usize; 3] = [0, 0, 0];
/// The whole parent at market.
const SWEEP: [usize; 3] = [1, 5, 0];
const CANCEL: [usize; 3] = [3, 0, 0];

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-execution")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

/// The task on the live market, the environment's own.
fn live(side: Side, lots: u64, steps: u64) -> ExecutionEnvConfig {
    ExecutionEnvConfig::new(ExecutionTask::perpetual(side, lots, steps))
}

/// The task on R-FULL with one maker a book: what the debug tests run, as
/// the live market takes minutes there.
fn config(side: Side, lots: u64, steps: u64) -> ExecutionEnvConfig {
    ExecutionEnvConfig {
        scenario: RFullConfig::seconds(0, 20).with_market(MarketProfile::LIQUID),
        ..live(side, lots, steps)
    }
}

fn act(heads: [usize; 3]) -> [Action; 1] {
    [Action {
        agent: AGENT,
        heads: heads.to_vec(),
    }]
}

struct Outcome {
    /// The sum of the rewards, in USDC.
    total: Decimal,
    /// The last executed share the agent saw.
    executed: f32,
    end: EpisodeEnd,
    steps: u64,
}

/// Runs an episode of `policy`, which reads the step and the observation.
fn episode(
    env: &mut ExecutionEnv,
    seed: u64,
    mut policy: impl FnMut(u64, &[f32]) -> [usize; 3],
) -> Outcome {
    let mut values = env.reset(seed).expect("reset").agents[0].values.clone();
    let mut total = Decimal::ZERO;
    for j in 0.. {
        assert_eq!(values.len(), FEATURES);
        assert!(
            values.iter().all(|v| (-1.0..=1.0).contains(v)),
            "{values:?}"
        );
        let out = env.step(&act(policy(j, &values))).expect("step");
        let a = &out.agents[0];
        total += a.reward.reward;
        values.clone_from(&a.observation.values);
        if let Some(end) = out.end {
            return Outcome {
                total,
                executed: values[Feature::Executed as usize],
                end,
                steps: j + 1,
            };
        }
    }
    unreachable!("the episode ends");
}

/// Doing nothing costs exactly the charge on the whole parent, at the end.
#[test]
fn an_order_left_alone_pays_the_charge() {
    let mut env = ExecutionEnv::new(config(Side::Buy, 60, 5)).expect("env");
    let o = episode(&mut env, 3, |_, _| HOLD);
    assert_eq!((o.end, o.steps), (EpisodeEnd::Truncated, 5));
    let given = &env.last_episode().expect("episode").given;
    assert!(given[..4].iter().all(|g| g.reward.reward.is_zero()));
    // 60 XYZ near 1,000 USDC at 100 bp: about 600 USDC.
    assert!(
        (Decimal::from(570)..Decimal::from(630)).contains(&-o.total),
        "{}",
        o.total
    );
}

/// The whole parent at market executes and ends the episode, for less than
/// the charge, on either side.
#[test]
#[ignore = "release only: minutes in debug"]
fn a_sweep_executes_the_parent_and_ends_the_episode() {
    for side in [Side::Buy, Side::Sell] {
        let mut env = ExecutionEnv::new(config(side, 60, 10)).expect("env");
        let o = episode(&mut env, 3, |_, _| SWEEP);
        assert_eq!(o.end, EpisodeEnd::Terminated, "{side:?}");
        assert!((o.executed - 1.0).abs() < f32::EPSILON);
        assert!(o.total < Decimal::ZERO, "it crosses the spread and pays");
        assert!(o.total > Decimal::from(-600), "{}", o.total);
    }
}

/// Whatever the actions, the parent is never passed, every reward and flag
/// recomputes from the replayed tape, and the working orders stay within
/// their bound.
fn random_actions(mut cfg: ExecutionEnvConfig, name: &str) {
    cfg.run_dir = Some(dir(name));
    let mut env = ExecutionEnv::new(cfg).expect("env");
    // Children of at most 5 % of the parent, so the episode goes on.
    let sizes = [4, 3, 3];
    let mut rng = Stream::new(11, StreamKey::new(Domain(0x0200), 0, 0));
    let mut sent = [0_u32; 4];
    env.reset(8).expect("reset");
    loop {
        let heads = sizes.map(|n: usize| {
            usize::try_from(rng.next_u64() % u64::try_from(n).expect("n")).expect("head")
        });
        let out = env.step(&act(heads)).expect("step");
        let info = &out.agents[0].info;
        if !info.commands.is_empty() {
            sent[heads[0]] += 1;
        }
        let view = env.agent_view(AGENT).expect("view");
        assert!(view.executed() + view.working() <= 60);
        assert!(u64::try_from(view.orders()).expect("orders") <= MAX_WORKING);
        if out.end.is_some() {
            break;
        }
    }
    assert!(sent[1] > 0 && sent[2] > 0, "both kinds were sent: {sent:?}");
    let terms = env.mapping().terms().clone();
    let e = env.last_episode().expect("episode");
    let (path, _) = e.written.as_ref().expect("written");
    let (replayed, outputs) = replay_rfull(path).expect("replays");
    for g in &e.given {
        let again = execution_step_reward(
            &outputs,
            ACCOUNT,
            AGENT,
            &terms,
            g.from,
            g.to,
            Decimal::ZERO,
            &replayed.refusals,
        )
        .expect("recomputes");
        assert_eq!(again, g.reward);
    }
    let last = e.given.last().expect("a step").to;
    assert!(executed_lots(&outputs, ACCOUNT, &terms, last) <= 60);
    assert!(arrival_price(&outputs, &terms).expect("arrival") > Decimal::ZERO);
}

#[test]
#[ignore = "release only: minutes in debug"]
fn random_actions_never_pass_the_parent_and_recompute() {
    random_actions(config(Side::Sell, 60, 14), "random");
}

/// The same on the live market, whose takers and transient impact are
/// recorded beside the controlled agent.
#[test]
#[ignore = "release only: the live market"]
fn random_actions_on_the_live_market_recompute() {
    random_actions(live(Side::Sell, 60, 30), "random-live");
}

/// A limit order rests, is seen as working, and a cancel frees its lots.
#[test]
fn a_resting_order_is_working_until_its_cancel() {
    let mut env = ExecutionEnv::new(config(Side::Buy, 60, 10)).expect("env");
    env.reset(5).expect("reset");
    // The whole parent, 20 ticks behind the best bid.
    let out = env.step(&act([2, 5, 2])).expect("limit");
    let seen = |o: &xynthex_rl::execution_env::ExecutionStepResult, f: Feature| {
        o.agents[0].observation.values[f as usize]
    };
    assert!(seen(&out, Feature::Working) > 0.5);
    // Nothing is left to work: a market child is not sent.
    let out = env.step(&act(SWEEP)).expect("market");
    assert!(out.agents[0].info.skipped);
    let out = env.step(&act(CANCEL)).expect("cancel");
    assert_eq!(out.agents[0].info.commands.len(), 1);
    assert!(seen(&out, Feature::Working).abs() < f32::EPSILON);
    // The freed lots can be sent again.
    let out = env.step(&act(SWEEP)).expect("market");
    assert!(!out.agents[0].info.skipped);
    assert_eq!(out.end, Some(EpisodeEnd::Terminated));
}

#[test]
fn a_bad_task_is_refused() {
    let bad = |change: fn(&mut ExecutionEnvConfig)| {
        let mut cfg = config(Side::Buy, 100, 5);
        change(&mut cfg);
        ExecutionEnv::new(cfg).err()
    };
    assert_eq!(bad(|_| {}), None);
    for change in [
        (|c| c.task.lots = 0) as fn(&mut ExecutionEnvConfig),
        |c| c.task.lots = 2_000_000,
        |c| c.task.max_steps = 0,
        |c| c.task.max_steps = 60,
        |c| c.task.step_ns = 1_500_000_000,
        |c| c.task.sizes = vec![0],
        |c| c.task.sizes = Vec::new(),
        |c| c.task.offsets = Vec::new(),
        |c| c.task.instrument = InstrumentId(0),
        |c| c.task.instrument = InstrumentId(rfull::PERP.0 + 1),
        |c| c.task.unexecuted_bps = 10_001,
    ] {
        assert!(matches!(bad(change), Some(EnvError::Invalid(_))));
    }
}

/// The pool gives the rows of the environment: the same observations and
/// rewards from the same seed.
#[test]
fn the_pool_runs_the_same_episode() {
    assert_eq!(<ExecutionHost as HostEnvironment>::ENV_ID, EXECUTION1_ID);
    let mut cfg = config(Side::Buy, 60, 6);
    cfg.role = EvalRole::None;
    let mut env = ExecutionEnv::new(cfg.clone()).expect("env");
    let mut options = PoolOptions::new(NonZeroU32::MIN, Seed::new(9));
    options.auto_reset = AutoReset::Disabled;
    let mut pool = ExecutionPool::new(cfg, SeedRule::HostDirect, options).expect("pool");
    let first = env.reset(9).expect("reset").agents[0].values.clone();
    let floats = |bytes: &[u8]| -> Vec<f32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_ne_bytes(*c))
            .collect()
    };
    let seeds = [Seed::new(9)];
    let out = pool.reset_all(Reseed::List(&seeds)).expect("reset");
    assert_eq!(floats(out.observation(0).expect("leaf")), first);
    for heads in [[1, 3, 0], [2, 3, 0], HOLD, CANCEL, [1, 4, 0], HOLD] {
        let step = env.step(&act(heads)).expect("step");
        let row = heads.map(|h| i32::try_from(h).expect("head"));
        let out = pool.step(&row).expect("pool step");
        assert_eq!(
            floats(out.observation(0).expect("leaf")),
            step.agents[0].observation.values
        );
        assert_eq!(out.rewards(), [step.agents[0].reward_f32]);
        let info = pool.step_info(0)[0].clone().expect("info");
        assert!(info.execution.is_some() && info.options.is_none());
    }
}

/// What the environment is for: on a large order, working it over the
/// window costs less than sending it at once. Prints the cost of three
/// policies in basis points of the parent.
#[test]
#[ignore = "release only: several long episodes"]
fn working_a_large_order_costs_less_than_a_sweep() {
    let (lots, steps) = (2_000, 300);
    let mut env = ExecutionEnv::new(live(Side::Buy, lots, steps)).expect("env");
    let unit = Decimal::from(200);
    let (mut sweep, mut even, mut passive) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for seed in 0..3 {
        let a = episode(&mut env, seed, |_, _| SWEEP);
        let b = episode(&mut env, seed, |_, v| {
            // 1 % of the parent whenever it is behind the even schedule.
            if v[Feature::Schedule as usize] <= 0.0 {
                [1, 0, 0]
            } else {
                HOLD
            }
        });
        let c = episode(&mut env, seed, |j, v| {
            // Rests at the best bid, and takes what is late.
            match j % 3 {
                _ if v[Feature::Schedule as usize] < -0.1 => [1, 2, 0],
                0 => CANCEL,
                1 => [2, 2, 0],
                _ => HOLD,
            }
        });
        for (name, o) in [("sweep", &a), ("even", &b), ("passive", &c)] {
            println!(
                "seed {seed} {name}: {} bp, executed {}, {} steps",
                (o.total / unit).round_dp(2),
                o.executed,
                o.steps
            );
        }
        sweep += a.total;
        even += b.total;
        passive += c.total;
    }
    println!("total USDC: sweep {sweep}, even {even}, passive {passive}");
    assert!(even > sweep, "even {even}, sweep {sweep}");
}
