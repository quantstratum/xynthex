//! The environment over R-FULL and the library scenarios (XM6-23 part 2b):
//! `Env` is no longer bound to R-M2. Two controlled agents on their own
//! accounts; the episode ends by `Default` or truncation at `max_steps`,
//! never on a settlement; the rewards recomputed from the replayed tape
//! equal those given, across a settlement inside the episode.

use rust_decimal::Decimal;
use std::path::PathBuf;
use tessera_rl_core::EpisodeEnd;
use xynthex_kernels::rng::{Domain, Stream, StreamKey};
use xynthex_rl::host::Scenario;
use xynthex_rl::replay::{recompute_for, replay_rfull};
use xynthex_rl::{Action, Env, EnvConfig, rfull_gate_profile};
use xynthex_scenarios::lockstep_rfull::Lifecycle;
use xynthex_scenarios::rfull::{CONTROLLED_FIRST, RFullConfig};
use xynthex_tape::manifest::{ClockMode, EvalRole, Tier};
use xynthex_types::{AccountId, AgentId};

const SEC: u64 = 1_000_000_000;
/// The value of a controlled account's endowment at `t_0`, in USDC: its
/// cash and base valued as the ledger books them at the start.
const ENDOWMENT_T0: Decimal = Decimal::from_parts(110_000_000, 0, 0, false, 0);
/// The commit the stubbed clean build claims.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn clean() -> xynthex_registry::RunningBuild {
    let fingerprint = xynthex_scenarios::run_files::fingerprint_input();
    let mut build = xynthex_scenarios::run_files::running_build(&fingerprint);
    build.git_commit = COMMIT.to_owned();
    build.dirty = false;
    xynthex_registry::RunningBuild { fingerprint, build }
}

fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("xynthex-rl-rfull")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("test dir");
    d
}

fn config(base: RFullConfig, max_steps: u64, run_dir: PathBuf) -> EnvConfig {
    EnvConfig {
        scenario: Scenario::RFull(base),
        profile: rfull_gate_profile(max_steps).expect("profile"),
        run_dir: Some(run_dir),
        role: EvalRole::Training,
        training_ref: None,
        policy_hash: [7; 32],
        second_agent: true,
        rate_limit: None,
        direct_view: false,
    }
}

/// A random row the space decodes, from a CORE 6 stream (as `env.rs`).
fn random_heads(env: &Env, rng: &mut Stream) -> Vec<usize> {
    let spec = env.profile().spec();
    let mut pick = |n: usize| -> usize {
        let n = u64::try_from(n.max(1)).expect("u64");
        usize::try_from(rng.next_u64() % n).expect("usize")
    };
    let instruments = env.profile().instruments();
    let i = pick(instruments.len());
    let kinds: Vec<usize> = spec
        .offered_kinds(i)
        .expect("kinds")
        .iter()
        .enumerate()
        .filter(|(_, on)| **on)
        .map(|(k, _)| k)
        .collect();
    let kind = kinds[pick(kinds.len())];
    let space = &instruments[i];
    let heads = vec![
        kind,
        i,
        pick(space.bid_offsets_ticks.len()),
        pick(space.ask_offsets_ticks.len()),
        pick(space.sizes_lots.len()),
        pick(space.sizes_lots.len()),
        0,
    ];
    spec.decode_action(&heads).expect("a row inside the space");
    heads
}

/// Runs one episode of the random policy, checks its end, writes it, and
/// recomputes every reward and flag given from the replayed tape.
fn run_and_recompute(env: &mut Env, seed: u64, max_steps: u64) {
    let mut rng = Stream::new(seed, StreamKey::new(Domain(0x0200), 0, 0));
    let reset = env.reset(seed).expect("reset");
    assert_eq!(reset.end, None);
    assert_eq!(reset.agents.len(), 2, "both controlled agents decide");
    let mut order: Vec<AgentId> = reset.agents.iter().map(|a| a.agent).collect();
    let mut steps = 0;
    let end = loop {
        let actions: Vec<Action> = order
            .iter()
            .map(|agent| Action {
                agent: *agent,
                heads: random_heads(env, &mut rng),
            })
            .collect();
        let out = env.step(&actions).expect("step");
        steps += 1;
        order = out.agents.iter().map(|a| a.observation.agent).collect();
        if let Some(end) = out.end {
            break end;
        }
    };
    // Only `Default` or truncation end an episode, never a settlement.
    assert!(
        end == EpisodeEnd::Truncated && steps == max_steps || end == EpisodeEnd::Terminated,
        "{end:?} after {steps} steps"
    );
    let episode = env.last_episode().expect("finished").clone();
    let (path, manifest) = episode.written.as_ref().expect("written");
    assert_eq!(manifest.run.tier, Tier::External);
    assert_eq!(manifest.run.clock_mode, ClockMode::Lockstep);
    let (replayed, outputs) = replay_rfull(path).expect("replays");
    assert_eq!(
        Some(replayed.output_hash),
        manifest.results.as_ref().map(|r| r.output_hash)
    );
    let accounts = [AccountId(CONTROLLED_FIRST), AccountId(CONTROLLED_FIRST + 1)];
    let penalty = env.profile().penalty();
    assert!(!episode.given.is_empty());
    for g in &episode.given {
        let (reward, default) = recompute_for(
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
        assert_eq!(default, g.end == Some(EpisodeEnd::Terminated), "{g:?}");
    }
}

/// `make ci`: a short R-FULL run (B4 for 6 s), four steps.
#[test]
fn an_rfull_episode_recomputes_its_rewards() {
    let d = dir("short");
    let mut env = Env::new(config(RFullConfig::seconds(7, 6), 4, d)).expect("env");
    assert_eq!(
        env.controlled(),
        vec![AgentId(CONTROLLED_FIRST), AgentId(CONTROLLED_FIRST + 1)]
    );
    run_and_recompute(&mut env, 7, 4);
}

/// The environment refuses a run whose last decision is not before the
/// scenario stop (the boundary `b_(max_steps) == stop` included), a rate
/// limit on R-FULL, and an invalid R-FULL configuration, before building
/// its venue.
#[test]
fn the_rfull_environment_checks_its_scenario() {
    use xynthex_rl::EnvError;
    let d = dir("refused");
    let stop = |e: Result<Env, EnvError>| {
        assert!(
            matches!(
                e,
                Err(EnvError::Invalid(
                    "b_(max_steps) is not before the scenario stop"
                ))
            ),
            "{:?}",
            e.err()
        );
    };
    // A 6 s run, one decision a second: b_(max_steps) = (max_steps + 1) s.
    stop(Env::new(config(RFullConfig::seconds(7, 6), 16, d.clone())));
    stop(Env::new(config(RFullConfig::seconds(7, 6), 5, d.clone())));
    assert!(Env::new(config(RFullConfig::seconds(7, 6), 4, d.clone())).is_ok());
    let mut cfg = config(RFullConfig::seconds(7, 6), 4, d.clone());
    cfg.rate_limit = Some(xynthex_core::risk::RateLimit {
        window: xynthex_types::SimDuration(SEC),
        max_orders: 1,
    });
    let e = Env::new(cfg);
    assert!(
        matches!(e, Err(EnvError::Invalid("a rate limit on R-FULL"))),
        "{:?}",
        e.err()
    );
    let mut base = RFullConfig::seconds(7, 6);
    base.funding = xynthex_types::SimDuration(0);
    let e = Env::new(config(base, 4, d));
    assert!(matches!(e, Err(EnvError::Scenario(_))), "{:?}", e.err());
}

/// The heads of the first row of the space whose action `want` accepts,
/// on profile instrument `i`.
fn heads_for(
    env: &Env,
    i: usize,
    want: impl Fn(&market_maker_rs::rl::RlAction) -> bool,
) -> Vec<usize> {
    let spec = env.profile().spec();
    let space = &env.profile().instruments()[i];
    let kinds = spec.offered_kinds(i).expect("kinds").len();
    for kind in 0..kinds {
        for bid in 0..space.bid_offsets_ticks.len().max(1) {
            for ask in 0..space.ask_offsets_ticks.len().max(1) {
                for bs in (0..space.sizes_lots.len().max(1)).rev() {
                    let heads = vec![kind, i, bid, ask, bs, bs, 0];
                    if let Ok(d) = spec.decode_action(&heads)
                        && want(&d.action)
                    {
                        return heads;
                    }
                }
            }
        }
    }
    panic!("no row of the space gives the action");
}

/// Release gate (`make gate`): expiry pinning, across the expiry of the
/// near future, over four days so that it expires inside the episode. A
/// scripted policy quotes the near future at the mid, the first agent a bid
/// and the second an ask, each until it holds a position, then holds; the settlement
/// row reaches each agent that holds the future at its expiry, its view of
/// the future goes flat, the episode does not end there, and the rewards
/// across it recompute from the tape.
#[test]
#[ignore = "release gate: make gate"]
fn a_settlement_reaches_the_view_and_the_reward() {
    use market_maker_rs::backtest::kernel::QuoteSide;
    use market_maker_rs::rl::RlAction;
    const STEPS: u64 = 34;
    let d = dir("expiry-pinning");
    // The near future expires at day 3 of 9 s days, past the scenario's
    // two day run: four days take its expiry inside the episode.
    let mut base = RFullConfig::expiry_pinning(54);
    base.measured = xynthex_types::SimDuration(4 * xynthex_scenarios::rfull::RM3_DAY.0);
    let mut cfg = config(base, STEPS, d);
    // A training episode the registry adds names its training run.
    cfg.training_ref = Some([9; 32]);
    let mut env = Env::new(cfg).expect("env");
    let bid = heads_for(&env, 0, |a| {
        matches!(
            a,
            RlAction::OneSided {
                side: QuoteSide::Bid,
                offset: 0,
                ..
            }
        )
    });
    let ask = heads_for(&env, 0, |a| {
        matches!(
            a,
            RlAction::OneSided {
                side: QuoteSide::Ask,
                offset: 0,
                ..
            }
        )
    });
    let hold = heads_for(&env, 0, |a| matches!(a, RlAction::Hold));
    let seed = 54;
    let reset = env.reset(seed).expect("reset");
    let mut order: Vec<AgentId> = reset.agents.iter().map(|a| a.agent).collect();
    let mut steps = 0;
    let mut settled_at: Vec<(AgentId, u64)> = Vec::new();
    // Each agent's lots of the near future as its view held them at its
    // previous decision.
    let mut previous: std::collections::BTreeMap<AgentId, i128> = std::collections::BTreeMap::new();
    let end = loop {
        let actions: Vec<Action> = order
            .iter()
            .map(|agent| {
                let view = env.account_view(*agent).expect("view");
                // The first agent buys the future, the second sells it, each
                // until it holds a position; then both hold.
                let open = if *agent == AgentId(CONTROLLED_FIRST) {
                    &bid
                } else {
                    &ask
                };
                Action {
                    agent: *agent,
                    heads: if view.lots(0) == Some(0) && view.lifecycle().is_empty() {
                        open.clone()
                    } else {
                        hold.clone()
                    },
                }
            })
            .collect();
        let out = env.step(&actions).expect("step");
        steps += 1;
        for a in &out.agents {
            let view = env.account_view(a.observation.agent).expect("view");
            if view
                .lifecycle()
                .iter()
                .any(|e| matches!(e, Lifecycle::Settlement { .. }))
                && !settled_at.iter().any(|(g, _)| *g == a.observation.agent)
            {
                settled_at.push((a.observation.agent, steps));
                // Flat on the settled future from its delivery.
                let near = env.profile().venue()[0];
                assert_eq!(view.lots(0), Some(0), "flat on the settled future");
                let q = view
                    .lifecycle()
                    .iter()
                    .find_map(|e| match e {
                        Lifecycle::Settlement {
                            instrument, row, ..
                        } if *instrument == near => Some(row.q),
                        _ => None,
                    })
                    .expect("the settlement row of the near future");
                assert_ne!(q, 0, "the agent held the future at its expiry");
                assert_eq!(
                    Some(&i128::from(q)),
                    previous.get(&a.observation.agent),
                    "the row settles the lots the view held"
                );
            }
            previous.insert(a.observation.agent, view.lots(0).expect("lots"));
        }
        order = out.agents.iter().map(|a| a.observation.agent).collect();
        if let Some(end) = out.end {
            break end;
        }
    };
    println!("settlements reached the agents at steps {settled_at:?}");
    assert_eq!(end, EpisodeEnd::Truncated, "never ends on a settlement");
    assert_eq!(steps, STEPS);
    assert_eq!(
        settled_at.len(),
        2,
        "each agent holds the future at its expiry and sees its settlement row"
    );
    assert!(
        settled_at.iter().all(|(_, s)| *s < STEPS),
        "the episode goes on after the settlement"
    );
    // The rewards across the settlement recompute from the tape.
    let episode = env.last_episode().expect("finished").clone();
    let (path, _) = episode.written.as_ref().expect("written");
    let (replayed, outputs) = replay_rfull(path).expect("replays");
    let accounts = [AccountId(CONTROLLED_FIRST), AccountId(CONTROLLED_FIRST + 1)];
    for g in &episode.given {
        let (reward, _) = recompute_for(
            &outputs,
            g.agent,
            &accounts,
            g.from,
            g.to,
            env.profile().penalty(),
            &replayed.refusals,
        )
        .expect("recomputes");
        assert_eq!(reward, g.reward, "{g:?}");
    }
    // The benchmark scores from the tape (XM6-23): the episode adds to a
    // registry with `--form episode`, and each controlled account's
    // `summary.xr` ledger net equals the change of its collateral equity
    // over the run, settlement included.
    let file = path.join(xynthex_tape::run::MANIFEST);
    let (mut m, _) =
        xynthex_tape::manifest::Manifest::from_file(&std::fs::read(&file).expect("read"))
            .expect("decode");
    m.build.git_commit = COMMIT.to_owned();
    m.build.dirty = false;
    std::fs::write(&file, m.to_file().expect("encode").0).expect("write");
    let reg = xynthex_registry::Registry::new(dir("expiry-pinning-registry").join("reg"));
    reg.init().expect("init");
    let id = match reg
        .add_with(
            path,
            false,
            xynthex_registry::record::Form::Episode,
            &clean(),
        )
        .expect("add")
    {
        xynthex_registry::Added::New { entry_id } => entry_id,
        other => panic!("{other:?}"),
    };
    let summary = xynthex_metrics::results::read_summary(
        &std::fs::read(reg.entry_dir(&id).join(xynthex_registry::SUMMARY)).expect("summary"),
    )
    .expect("decode summary");
    for account in accounts {
        let views: Vec<i128> = outputs
            .iter()
            .filter_map(|(_, _, o)| match o {
                xynthex_core::venue::VenueOutput::Collateral(v) if v.account == account => {
                    Some(v.equity)
                }
                _ => None,
            })
            .collect();
        let first = Decimal::from_i128_with_scale(views.first().copied().expect("a view"), 6);
        let last = Decimal::from_i128_with_scale(views.last().copied().expect("a view"), 6);
        let net = summary
            .iter()
            .find(|s| s.account == account)
            .map(|s| s.ledger_net)
            .expect("the account is in the summary");
        println!("account {account:?}: first view {first}, last view {last}, ledger net {net}");
        // The ledger net counts from the endowment at `t_0`: its value
        // there, cash plus base at the listing, is ENDOWMENT_T0.
        assert_eq!(
            last - ENDOWMENT_T0,
            net,
            "account {account:?}: the summary scores the collateral change from t_0"
        );
        // The rewards start at the first published collateral view, at
        // `b_0`: the revaluation of the endowment between `t_0` and that
        // view is outside the reward sum by design. With no rejection the
        // rewards sum to the last view minus the first.
        let given: Vec<_> = episode
            .given
            .iter()
            .filter(|g| g.agent.0 == account.0)
            .collect();
        assert!(
            given.iter().all(|g| g.reward.rejections == 0),
            "no rejection"
        );
        let sum: Decimal = given.iter().map(|g| g.reward.reward).sum();
        assert_eq!(
            sum,
            last - first,
            "account {account:?}: the rewards sum to the view change"
        );
    }
}

/// The view applies the fill of a
/// liquidation order it never sent (a `ReduceOnly` pass that ends
/// `Recovered` or `Open` leaves the position it reduced), a settlement row
/// makes it flat, and a fill on the settled instrument after its row is
/// ignored.
#[test]
fn the_view_applies_liquidation_fills_and_ignores_fills_after_a_settlement() {
    use xynthex_core::ledger::SettlementRow;
    use xynthex_core::orders::Side;
    use xynthex_core::outputs::{CoreOutput, Fill, Liquidity};
    use xynthex_rl::account::AccountView;
    use xynthex_rl::host::ViewReport;
    use xynthex_types::{ExecId, Lots, OrderId, Seq, SimTime, Ticks, TradeId};
    let profile = rfull_gate_profile(4).expect("profile");
    let near = profile.venue()[0];
    let agent = AgentId(CONTROLLED_FIRST);
    let account = AccountId(CONTROLLED_FIRST);
    let mut view = AccountView::new(agent, &profile);
    let fill = |order: u64, side, qty: u64, index| {
        ViewReport::Order(CoreOutput::Fill(Fill {
            exec: ExecId { seq: Seq(1), index },
            trade: TradeId(u64::from(index)),
            order: OrderId(order),
            account,
            instrument: near,
            side,
            liquidity: Liquidity::Taker,
            price: Ticks(100),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        }))
    };
    // An own fill opens 10 lots long; a liquidation order's fill sells 4.
    view.absorb(&fill(1, Side::Buy, 10, 0));
    view.absorb(&fill(2, Side::Sell, 4, 1));
    assert_eq!(view.lots(0), Some(6), "the pass reduced the position");
    view.absorb(&ViewReport::Lifecycle(Lifecycle::Settlement {
        t: SimTime(3 * SEC),
        instrument: near,
        expiry: SimTime(3 * SEC),
        price: Decimal::ONE_HUNDRED,
        row: SettlementRow {
            account,
            q: 6,
            basis: 0,
            transfer: 0,
            realised: 0,
        },
    }));
    assert_eq!(view.lots(0), Some(0), "flat on the settlement");
    view.absorb(&fill(3, Side::Buy, 5, 2));
    assert_eq!(view.lots(0), Some(0), "no fill applies after the row");
}
