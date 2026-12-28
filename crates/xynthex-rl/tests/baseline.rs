//! The slot rule of DES-BENCH 4.2 and the mapping of 4.3 (XM6-17b) on hand
//! delivered views: an `mm-grid` baseline on the expiry pinning listing,
//! every book at bid 100 and ask 110 ticks, every series' venue mark at
//! the mid.

use market_maker_rs::types::action::OptionStyle;
use rust_decimal::Decimal;
use xynthex_agents::account::ViewReport;
use xynthex_agents::baseline::{BaselineAgent, BaselineSpec};
use xynthex_core::orders::{OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CoreOutput, Fill, Liquidity};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel, Top};
use xynthex_rl::options::{OptionsMappingConfig, options_gate_config};
use xynthex_scenarios::rfull::{CONTROLLED_FIRST, PERP, RFullConfig, RM3_DAY};
use xynthex_types::{
    AccountId, AgentId, ExecId, InstrumentId, InstrumentKind, Lots, OrderId, Seq, SimDuration,
    SimTime, Ticks, TradeId, ValidatedSpec,
};

const SEC: u64 = 1_000_000_000;
const AGENT: AgentId = AgentId(CONTROLLED_FIRST);
const MAX: u64 = 9;

fn listing() -> Vec<ValidatedSpec> {
    xynthex_scenarios::rfull::initial_listing(&RFullConfig::expiry_pinning(54))
        .into_iter()
        .map(|(s, _)| s)
        .collect()
}

fn feed(listing: &[ValidatedSpec]) -> Feed {
    let ids: Vec<InstrumentId> = listing.iter().map(|s| s.spec().id).collect();
    let mut feed = Feed::new(
        0,
        ids.clone(),
        Conflation::EveryDelta,
        LatencyModel::Fixed(SimDuration(0)),
        0,
    )
    .expect("feed");
    feed.deliver(&FeedMessage::Tops(
        ids.into_iter()
            .map(|instrument| Top {
                instrument,
                bid: Some((Ticks(100), Lots(5))),
                ask: Some((Ticks(110), Lots(5))),
            })
            .collect(),
    ));
    feed
}

fn spec(h_trig: i64) -> BaselineSpec {
    spec_sized(h_trig, Decimal::ONE)
}

fn spec_sized(h_trig: i64, base_size: Decimal) -> BaselineSpec {
    let mut p: Vec<(String, Decimal)> = [
        ("base_size", 1),
        ("grid_spacing", 2),
        ("h_trig", h_trig),
        ("max_position", 4),
        ("n_active", 4),
    ]
    .iter()
    .map(|(n, v)| ((*n).to_owned(), Decimal::from(*v)))
    .collect();
    p[0].1 = base_size;
    p.sort();
    BaselineSpec::from_params("mm-grid", &p).expect("spec")
}

/// The median strike: an index mark that fills every slot.
fn central(listing: &[ValidatedSpec]) -> Decimal {
    let mut k: Vec<u64> = listing
        .iter()
        .filter_map(|s| match s.spec().kind {
            InstrumentKind::Option { strike, .. } => Some(strike),
            _ => None,
        })
        .collect();
    k.sort_unstable();
    Decimal::from(k[k.len() / 2])
}

/// Each series' venue mark at the mid of its book: 105 ticks.
fn marks(listing: &[ValidatedSpec], ticks: i64) -> Vec<(InstrumentId, Decimal)> {
    listing
        .iter()
        .map(|s| (s.spec().id, Decimal::from(ticks) * s.spec().tick))
        .collect()
}

struct Setup {
    cfg: OptionsMappingConfig,
    listing: Vec<ValidatedSpec>,
    feed: Feed,
    agent: BaselineAgent,
    next: u64,
}

fn setup(h_trig: i64) -> Setup {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut agent =
        BaselineAgent::new(AGENT, spec(h_trig), cfg.clone(), &listing, RM3_DAY).expect("agent");
    agent.absorb(&ViewReport::Listed(listing.clone()));
    agent.absorb(&ViewReport::Marks(
        Some(central(&listing)),
        marks(&listing, 105),
    ));
    Setup {
        cfg,
        listing,
        feed,
        agent,
        next: 0,
    }
}

impl Setup {
    fn slot(&self, e: usize, k: usize, style: OptionStyle) -> InstrumentId {
        let s = self.cfg.profile.slot_index(e, k, style).expect("slot");
        self.agent.view().slots(&self.cfg).expect("slots")[s].expect("filled")
    }

    fn decide(&mut self, t: u64) -> Vec<AgentCommand> {
        self.agent
            .decide(&self.feed, SimTime(t * SEC), MAX)
            .expect("decides")
            .commands
    }

    /// Accepts every `New` of `commands`.
    fn accept(&mut self, commands: &[AgentCommand]) {
        for c in commands {
            if let AgentCommand::New {
                instrument,
                cl_ord_id: Some(cl),
                kind: OrderKind::Limit { price, .. },
                ..
            } = c
            {
                self.next += 1;
                self.agent.absorb(&ViewReport::Order(CoreOutput::Accepted {
                    order: OrderId(self.next),
                    owner: Owner::Agent(AGENT),
                    cl_ord_id: *cl,
                    instrument: *instrument,
                    limit: *price,
                    side: xynthex_core::orders::Side::Buy,
                    qty: xynthex_types::Lots(1),
                    display: None,
                }));
            }
        }
    }
}

fn instruments(commands: &[AgentCommand]) -> Vec<InstrumentId> {
    let mut v: Vec<InstrumentId> = commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::New { instrument, .. } => Some(*instrument),
            _ => None,
        })
        .collect();
    v.dedup();
    v
}

/// The grid quote of the mid (105 ticks) with a spacing of 2 ticks: a bid
/// at 103 and an ask at 107, one lot (the base size, rounded down to the
/// size grid), GTC.
#[test]
fn the_first_quote_is_the_strategy_price_on_the_grid() {
    let mut s = setup(1);
    let first = s.slot(0, 0, OptionStyle::Call);
    let commands = s.decide(1);
    let limit = |p| OrderKind::Limit {
        price: Ticks(p),
        tif: Tif::Gtc,
    };
    let sides: Vec<(Side, OrderKind, Lots)> = commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::New {
                instrument,
                side,
                kind,
                qty,
                ..
            } if *instrument == first => Some((*side, *kind, *qty)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sides,
        vec![
            (Side::Buy, limit(103), Lots(1)),
            (Side::Sell, limit(107), Lots(1)),
        ]
    );
}

/// Rotation order `(k, e, right)`: the first quote is the call of strike
/// rank 0 of expiry rank 0, then its put, then the call of strike rank 0 of
/// expiry rank 1, then its put; each decision quotes the first eligible slot
/// with no resting quote.
#[test]
fn quotes_follow_the_rotation_order() {
    let mut s = setup(1);
    let order = [
        s.slot(0, 0, OptionStyle::Call),
        s.slot(0, 0, OptionStyle::Put),
        s.slot(1, 0, OptionStyle::Call),
        s.slot(1, 0, OptionStyle::Put),
    ];
    for (n, want) in order.iter().enumerate() {
        let commands = s.decide(u64::try_from(n).expect("u64") + 1);
        assert_eq!(instruments(&commands), vec![*want], "decision {n}");
        s.accept(&commands);
    }
}

/// With every active slot quoted, the slot whose resting quote is furthest
/// from the strategy's price is requoted, with a replace per side.
#[test]
fn the_furthest_resting_quote_is_requoted() {
    let mut s = setup(1);
    for n in 0..4 {
        let c = s.decide(n + 1);
        s.accept(&c);
    }
    // The put of expiry rank 0 moves: its mark is now 112 ticks, so its
    // grid quote maps to 104 / 115 (inside the grid), far from the resting
    // 103 / 107.
    let moved = s.slot(0, 0, OptionStyle::Put);
    let tick = s
        .listing
        .iter()
        .find(|l| l.spec().id == moved)
        .expect("listed")
        .spec()
        .tick;
    s.agent.absorb(&ViewReport::Marks(
        None,
        vec![(moved, Decimal::from(112) * tick)],
    ));
    let commands = s.decide(5);
    let replaced: Vec<OrderId> = commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::Replace { order, .. } => Some(*order),
            _ => None,
        })
        .collect();
    // Orders 3 and 4 are the put's bid and ask (accepted second).
    assert_eq!(replaced, vec![OrderId(3), OrderId(4)], "{commands:?}");
}

/// A slot that leaves the active set but stays in the window holds known
/// orders: the action is a cancel of that slot, before any quote.
#[test]
fn a_slot_that_leaves_the_active_set_is_cancelled() {
    let mut s = setup(1);
    for n in 0..4 {
        let c = s.decide(n + 1);
        s.accept(&c);
    }
    // n_active 4 of the rotation (k, e, right): strike rank 0 of both
    // expiries. Moving the index mark one strike up makes another strike
    // rank 0; the old one becomes rank 1, still in the window, outside the
    // active set.
    let old = s.slot(0, 0, OptionStyle::Call);
    let strike = |id: InstrumentId| match s
        .listing
        .iter()
        .find(|l| l.spec().id == id)
        .expect("listed")
        .spec()
        .kind
    {
        InstrumentKind::Option { strike, .. } => strike,
        _ => panic!("an option"),
    };
    let k0 = strike(old);
    let k1 = strike(s.slot(0, 1, OptionStyle::Call));
    s.agent
        .absorb(&ViewReport::Marks(Some(Decimal::from(k1)), Vec::new()));
    assert_ne!(
        s.slot(0, 0, OptionStyle::Call),
        old,
        "rank 0 moved from {k0}"
    );
    let commands = s.decide(5);
    assert!(
        commands
            .iter()
            .all(|c| matches!(c, AgentCommand::Cancel { .. }))
            && !commands.is_empty(),
        "{commands:?}"
    );
}

/// A net delta of at least `h_trig` hedge lots hedges, never twice in a
/// row: the next decision quotes.
#[test]
fn the_hedge_comes_first_and_never_twice_in_a_row() {
    let mut s = setup(2);
    s.agent.absorb(&ViewReport::Order(CoreOutput::Fill(Fill {
        exec: ExecId {
            seq: Seq(1),
            index: 0,
        },
        trade: TradeId(1),
        order: OrderId(999),
        account: AccountId(CONTROLLED_FIRST),
        instrument: PERP,
        side: Side::Buy,
        liquidity: Liquidity::Taker,
        price: Ticks(100),
        qty: Lots(3),
        leaves: Lots(0),
        fee: 0,
        leg: None,
    })));
    let commands = s.decide(1);
    assert!(
        matches!(
            commands.as_slice(),
            [AgentCommand::New {
                instrument,
                side: Side::Sell,
                qty: Lots(2),
                kind: OrderKind::Limit { tif: Tif::Ioc, .. },
                ..
            }] if *instrument == PERP
        ),
        "a hedge of 2 lots (the grid size under the cap of 3): {commands:?}"
    );
    let next = s.decide(2);
    assert!(
        next.iter()
            .all(|c| !matches!(c, AgentCommand::New { instrument, .. } if *instrument == PERP)),
        "never two hedges in a row: {next:?}"
    );
    assert!(!next.is_empty(), "the next decision quotes");
}

/// Without venue marks every slot is declined: hold, nothing sent. `none`
/// holds at every decision.
#[test]
fn declined_slots_and_none_hold() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut a = BaselineAgent::new(AGENT, spec(1), cfg.clone(), &listing, RM3_DAY).expect("agent");
    a.absorb(&ViewReport::Listed(listing.clone()));
    a.absorb(&ViewReport::Marks(Some(central(&listing)), Vec::new()));
    let info = a.decide(&feed, SimTime(SEC), MAX).expect("decides");
    assert!(info.commands.is_empty(), "{info:?}");
    let none = BaselineSpec::from_params("none", &[("n_active".to_owned(), Decimal::from(4))])
        .expect("none");
    let mut n = BaselineAgent::new(AGENT, none, cfg, &listing, RM3_DAY).expect("agent");
    n.absorb(&ViewReport::Listed(listing.clone()));
    n.absorb(&ViewReport::Marks(
        Some(central(&listing)),
        marks(&listing, 105),
    ));
    assert!(
        n.decide(&feed, SimTime(SEC), MAX)
            .expect("d")
            .commands
            .is_empty()
    );
    // A spec with a missing or extra parameter is refused.
    assert!(BaselineSpec::from_params("mm-grid", &[]).is_err());
    assert!(
        BaselineSpec::from_params("mm-as", &[]).is_err(),
        "not in the roster"
    );
}

/// DES-BENCH 4.1, cadence and horizon: a baseline run with `max_steps = 16`
/// ends exactly where the environment truncates a policy episode of the
/// same scenario and seed: the same final instant, the same lockstep end
/// and the same decision count per slot.
#[test]
fn a_baseline_run_ends_where_the_policy_episode_does() {
    use xynthex_rl::host::Scenario;
    use xynthex_rl::{Action, Env, EnvConfig, rfull_gate_profile};
    use xynthex_scenarios::baseline_run;
    use xynthex_scenarios::rfull::{RFullBaselines, RFullControlled};
    use xynthex_tape::manifest::EvalRole;
    const STEPS: u64 = 16;
    let seed = 54;
    let mut env = Env::new(EnvConfig {
        scenario: Scenario::RFull(RFullConfig::expiry_pinning(seed)),
        profile: rfull_gate_profile(STEPS).expect("profile"),
        run_dir: None,
        role: EvalRole::Training,
        training_ref: None,
        policy_hash: [7; 32],
        second_agent: true,
        rate_limit: None,
        direct_view: false,
    })
    .expect("env");
    // The hold row of the space.
    let spec = env.profile().spec();
    let hold = (0..8)
        .map(|k| vec![k, 0, 0, 0, 0, 0, 0])
        .find(|h| {
            spec.decode_action(h)
                .is_ok_and(|d| matches!(d.action, market_maker_rs::rl::RlAction::Hold))
        })
        .expect("a hold row");
    let reset = env.reset(seed).expect("reset");
    let mut order: Vec<AgentId> = reset.agents.iter().map(|a| a.agent).collect();
    loop {
        let actions: Vec<Action> = order
            .iter()
            .map(|a| Action {
                agent: *a,
                heads: hold.clone(),
            })
            .collect();
        let out = env.step(&actions).expect("step");
        order = out.agents.iter().map(|a| a.observation.agent).collect();
        if out.end.is_some() {
            break;
        }
    }
    let policy = env.last_episode().expect("episode").results.clone();
    let d = xynthex_rl::environment::controlled_descriptor();
    let mut p: Vec<(String, Decimal)> = [
        ("base_size", 1),
        ("grid_spacing", 2),
        ("h_trig", 1),
        ("max_position", 4),
        ("n_active", 4),
    ]
    .iter()
    .map(|(n, v)| ((*n).to_owned(), Decimal::from(*v)))
    .collect();
    p.sort();
    let cfg = RFullConfig {
        controlled: Some(RFullControlled {
            count: 2,
            kind: d.kind,
            crate_name: d.crate_name,
            version: d.version,
            think: d.think,
            step: SimDuration(SEC),
            decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
        }),
        baselines: Some(RFullBaselines {
            roster: "mm-grid".to_owned(),
            params: p,
            max_commands: 9,
            max_steps: STEPS,
            initial: Vec::new(),
        }),
        ..RFullConfig::expiry_pinning(seed)
    };
    let baseline = baseline_run::run(&cfg).expect("runs").results;
    assert_eq!(
        baseline.run.final_t, policy.run.final_t,
        "the same final instant"
    );
    assert_eq!(
        baseline.lockstep, policy.lockstep,
        "the same end and decision counts"
    );
    println!(
        "final {:?}, outcome {:?}",
        baseline.run.final_t, baseline.lockstep
    );
}

/// A strategy size below the smallest grid size rounds down to 0 lots: both
/// sides drop, every slot is declined, and the action is hold.
#[test]
fn a_size_below_the_grid_drops_the_side() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut a = BaselineAgent::new(
        AGENT,
        spec_sized(1, Decimal::new(5, 1)),
        cfg,
        &listing,
        RM3_DAY,
    )
    .expect("agent");
    a.absorb(&ViewReport::Listed(listing.clone()));
    a.absorb(&ViewReport::Marks(
        Some(central(&listing)),
        marks(&listing, 105),
    ));
    let info = a.decide(&feed, SimTime(SEC), MAX).expect("decides");
    assert!(info.commands.is_empty(), "{info:?}");
}

/// Two active slots whose resting quotes are equally far from the
/// strategy's price: the first in rotation order is requoted.
#[test]
fn furthest_ties_go_to_rotation_order() {
    let mut s = setup(1);
    for n in 0..4 {
        let c = s.decide(n + 1);
        s.accept(&c);
    }
    // The two puts move by the same 7 ticks: equal distances.
    let first = s.slot(0, 0, OptionStyle::Put);
    let second = s.slot(1, 0, OptionStyle::Put);
    let tick = |id: InstrumentId| {
        s.listing
            .iter()
            .find(|l| l.spec().id == id)
            .expect("listed")
            .spec()
            .tick
    };
    let moved = vec![
        (first, Decimal::from(112) * tick(first)),
        (second, Decimal::from(112) * tick(second)),
    ];
    s.agent.absorb(&ViewReport::Marks(None, moved));
    let commands = s.decide(5);
    let replaced: Vec<OrderId> = commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::Replace { order, .. } => Some(*order),
            _ => None,
        })
        .collect();
    // The put of expiry rank 0 (orders 3 and 4) comes first in (k, e, right).
    assert_eq!(replaced, vec![OrderId(3), OrderId(4)], "{commands:?}");
}

/// A reference on a whole tick (116 ticks, the book's mid) quotes exactly
/// 2 ticks either side for mm-grid (spacing 2) and mm-adaptive (base spread
/// 2, a balanced book and no trades): market-maker-rs multiplies the
/// fraction it was given back by the reference, and the snap before the
/// exact tick rounding keeps 1.1399...9 from becoming 113 ticks.
#[test]
fn a_reference_on_a_whole_tick_quotes_exactly() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let ids: Vec<InstrumentId> = listing.iter().map(|s| s.spec().id).collect();
    let mut feed = Feed::new(
        0,
        ids.clone(),
        Conflation::EveryDelta,
        LatencyModel::Fixed(SimDuration(0)),
        0,
    )
    .expect("feed");
    feed.deliver(&FeedMessage::Tops(
        ids.into_iter()
            .map(|instrument| Top {
                instrument,
                bid: Some((Ticks(111), Lots(5))),
                ask: Some((Ticks(121), Lots(5))),
            })
            .collect(),
    ));
    let named = |list: &[(&str, i64, u32)]| {
        let mut v: Vec<(String, Decimal)> = list
            .iter()
            .map(|(n, m, s)| ((*n).to_owned(), Decimal::new(*m, *s)))
            .collect();
        v.sort();
        v
    };
    let specs = [
        (
            "mm-grid",
            named(&[
                ("base_size", 1, 0),
                ("grid_spacing", 2, 0),
                ("h_trig", 1, 0),
                ("max_position", 4, 0),
                ("n_active", 4, 0),
            ]),
        ),
        (
            "mm-adaptive",
            named(&[
                ("base_spread", 2, 0),
                ("h_trig", 1, 0),
                ("max_adjustment", 5, 0),
                ("n_active", 4, 0),
                ("orderbook_sensitivity", 5, 1),
                ("tradeflow_sensitivity", 5, 1),
            ]),
        ),
    ];
    for (roster, params) in specs {
        let spec = BaselineSpec::from_params(roster, &params).expect("spec");
        let mut a = BaselineAgent::new(AGENT, spec, cfg.clone(), &listing, RM3_DAY).expect("agent");
        a.absorb(&ViewReport::Listed(listing.clone()));
        a.absorb(&ViewReport::Marks(
            Some(central(&listing)),
            marks(&listing, 116),
        ));
        let info = a.decide(&feed, SimTime(SEC), MAX).expect("decides");
        let prices: Vec<(Side, u128)> = info
            .commands
            .iter()
            .filter_map(|c| match c {
                AgentCommand::New {
                    side,
                    kind: OrderKind::Limit { price, .. },
                    ..
                } => Some((*side, price.0)),
                _ => None,
            })
            .collect();
        assert_eq!(
            prices,
            vec![(Side::Buy, 114), (Side::Sell, 118)],
            "{roster}: 2 ticks either side of 116"
        );
    }
}

/// A strategy that gives one side only maps to the one sided kind: with the
/// venue mark at 1 tick, mm-grid's bid (2 ticks below) is negative and
/// dropped, so the action is an ask only, a single sell.
#[test]
fn one_side_maps_to_the_one_sided_kind() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut a = BaselineAgent::new(AGENT, spec(1), cfg, &listing, RM3_DAY).expect("agent");
    a.absorb(&ViewReport::Listed(listing.clone()));
    a.absorb(&ViewReport::Marks(
        Some(central(&listing)),
        marks(&listing, 1),
    ));
    let info = a.decide(&feed, SimTime(SEC), MAX).expect("decides");
    let sides: Vec<Side> = info
        .commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::New { side, .. } => Some(*side),
            _ => None,
        })
        .collect();
    assert_eq!(sides, vec![Side::Sell], "{info:?}");
}

/// A pinned point where mm-grid and mm-adaptive differ: a multi lot book
/// with imbalance (10 lots bid, 2 offered, at 100 and 110 ticks; the mark
/// at the mid, 105). mm-grid quotes 2 ticks either side, 103 / 107.
/// mm-adaptive (base spread 2, max adjustment 5, sensitivities 0.5) reads a
/// book imbalance of 2/3, tightens its bid to 1.5 ticks and widens its ask
/// to 3: 103.5 down to 103 and 108 up to the 5 tick offset, 110.
#[test]
fn an_imbalanced_book_separates_grid_and_adaptive() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let ids: Vec<InstrumentId> = listing.iter().map(|s| s.spec().id).collect();
    let mut feed = Feed::new(
        0,
        ids.clone(),
        Conflation::EveryDelta,
        LatencyModel::Fixed(SimDuration(0)),
        0,
    )
    .expect("feed");
    feed.deliver(&FeedMessage::Tops(
        ids.into_iter()
            .map(|instrument| Top {
                instrument,
                bid: Some((Ticks(100), Lots(10))),
                ask: Some((Ticks(110), Lots(2))),
            })
            .collect(),
    ));
    let named = |list: &[(&str, i64, u32)]| {
        let mut v: Vec<(String, Decimal)> = list
            .iter()
            .map(|(n, m, s)| ((*n).to_owned(), Decimal::new(*m, *s)))
            .collect();
        v.sort();
        v
    };
    let cases = [
        (
            "mm-grid",
            named(&[
                ("base_size", 1, 0),
                ("grid_spacing", 2, 0),
                ("h_trig", 1, 0),
                ("max_position", 4, 0),
                ("n_active", 4, 0),
            ]),
            vec![(Side::Buy, 103), (Side::Sell, 107)],
        ),
        (
            "mm-adaptive",
            named(&[
                ("base_spread", 2, 0),
                ("h_trig", 1, 0),
                ("max_adjustment", 5, 0),
                ("n_active", 4, 0),
                ("orderbook_sensitivity", 5, 1),
                ("tradeflow_sensitivity", 5, 1),
            ]),
            vec![(Side::Buy, 103), (Side::Sell, 110)],
        ),
    ];
    for (roster, params, want) in cases {
        let spec = BaselineSpec::from_params(roster, &params).expect("spec");
        let mut a = BaselineAgent::new(AGENT, spec, cfg.clone(), &listing, RM3_DAY).expect("agent");
        a.absorb(&ViewReport::Listed(listing.clone()));
        a.absorb(&ViewReport::Marks(
            Some(central(&listing)),
            marks(&listing, 105),
        ));
        let info = a.decide(&feed, SimTime(SEC), MAX).expect("decides");
        let prices: Vec<(Side, u128)> = info
            .commands
            .iter()
            .filter_map(|c| match c {
                AgentCommand::New {
                    side,
                    kind: OrderKind::Limit { price, .. },
                    ..
                } => Some((*side, price.0)),
                _ => None,
            })
            .collect();
        assert_eq!(prices, want, "{roster}");
    }
}

/// DES-BENCH 4.3 (XM6-17c2): a side that needs more than the widest grid
/// offset (10 ticks) is declined, not clipped. With the mark at 120 ticks
/// and the mid at 105, the grid's ask (122) needs 17 ticks: only the bid is
/// sent.
#[test]
fn a_side_past_the_widest_offset_is_declined() {
    let mut s = setup(1);
    s.agent
        .absorb(&ViewReport::Marks(None, marks(&s.listing, 120)));
    let commands = s.decide(1);
    let sides: Vec<Side> = commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::New { side, .. } => Some(*side),
            _ => None,
        })
        .collect();
    assert_eq!(sides, vec![Side::Buy], "{commands:?}");
}

/// DES-BENCH 4.2 (XM6-17c2): an active slot where the strategy gives no
/// side cancels its known orders. The first slot is quoted, then its book
/// loses its ask (no two sided touch, so the strategy gives no side): the
/// action cancels that slot's orders.
#[test]
fn a_slot_with_no_side_cancels_its_orders() {
    let mut s = setup(1);
    let quoted = s.slot(0, 0, OptionStyle::Call);
    let first = s.decide(1);
    s.accept(&first);
    s.feed.deliver(&FeedMessage::Tops(vec![Top {
        instrument: quoted,
        bid: Some((Ticks(100), Lots(5))),
        ask: None,
    }]));
    let commands = s.decide(2);
    assert_eq!(
        commands,
        vec![
            AgentCommand::Cancel { order: OrderId(1) },
            AgentCommand::Cancel { order: OrderId(2) },
        ],
        "{commands:?}"
    );
    // The cancels await their outcome: the slot is not cancelled again, so
    // the decision moves on (here to the next slot's quote).
    let next = s.decide(3);
    assert!(
        next.iter()
            .all(|c| !matches!(c, AgentCommand::Cancel { .. })),
        "{next:?}"
    );
}

/// mm-depth leaves its own resting size out of the depth (DES-BENCH 5.1,
/// XM6-17c2). The book bids 5 lots at 100 (mid 105, offsets 1, 2, 5, 10):
/// with `target_depth` 1 it bids one tick inside, 101, which the grid maps
/// to 100. With its own bid of 1 lot resting at 103 as the touch, the depth
/// of others is still the 100 level, so it bids one tick inside that, 101;
/// counting its own lot it would step inside it, to 104.
#[test]
fn mm_depth_does_not_step_inside_its_own_quote() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let mut feed = feed(&listing);
    let mut p: Vec<(String, Decimal)> = [
        ("h_trig", 1),
        ("max_exposure", 1),
        ("n_active", 4),
        ("target_depth", 1),
    ]
    .iter()
    .map(|(n, v)| ((*n).to_owned(), Decimal::from(*v)))
    .collect();
    p.sort();
    let spec = BaselineSpec::from_params("mm-depth", &p).expect("spec");
    let mut a = BaselineAgent::new(AGENT, spec, cfg.clone(), &listing, RM3_DAY).expect("agent");
    a.absorb(&ViewReport::Listed(listing.clone()));
    a.absorb(&ViewReport::Marks(
        Some(central(&listing)),
        marks(&listing, 105),
    ));
    let series = a.view().slots(&cfg).expect("slots")[0].expect("slot 0");
    let bid = |commands: &[AgentCommand]| {
        commands.iter().find_map(|c| match c {
            AgentCommand::New {
                instrument,
                side: Side::Buy,
                kind: OrderKind::Limit { price, .. },
                cl_ord_id,
                ..
            } if *instrument == series => Some((price.0, *cl_ord_id)),
            AgentCommand::Replace { price, .. } => Some((price.0, None)),
            _ => None,
        })
    };
    // Accepts every New, the series' bid at `own` (its resting price).
    let mut next = 0_u64;
    let mut accept = |a: &mut BaselineAgent, commands: &[AgentCommand], own: Option<u128>| {
        for c in commands {
            if let AgentCommand::New {
                instrument,
                side,
                cl_ord_id: Some(cl),
                kind: OrderKind::Limit { price, .. },
                ..
            } = c
            {
                next += 1;
                let limit = match (own, *instrument == series && *side == Side::Buy) {
                    (Some(p), true) => Ticks(p),
                    _ => *price,
                };
                a.absorb(&ViewReport::Order(CoreOutput::Accepted {
                    order: OrderId(next),
                    owner: Owner::Agent(AGENT),
                    cl_ord_id: *cl,
                    instrument: *instrument,
                    limit,
                    side: xynthex_core::orders::Side::Buy,
                    qty: xynthex_types::Lots(1),
                    display: None,
                }));
            }
        }
    };
    let first = a
        .decide(&feed, SimTime(SEC), MAX)
        .expect("decides")
        .commands;
    assert_eq!(
        bid(&first).map(|(p, _)| p),
        Some(100),
        "one tick inside the touch, on the grid"
    );
    // Its 1 lot bid rests at 103 and the replica shows that level.
    accept(&mut a, &first, Some(103));
    feed.deliver(&FeedMessage::Deltas(vec![
        xynthex_core::outputs::LevelDelta {
            instrument: series,
            side: Side::Buy,
            price: Ticks(103),
            qty: Lots(1),
        },
    ]));
    // The other three active slots get their quotes, which rest where the
    // strategy wants them.
    for k in 2..5 {
        let c = a
            .decide(&feed, SimTime(k * SEC), MAX)
            .expect("decides")
            .commands;
        accept(&mut a, &c, None);
    }
    // Now the series' resting bid (103) is the furthest from the strategy's
    // price: it is requoted one tick inside the others' 100 level, 101 (the
    // touch is its own 103, so the mid is 106 and the grid offset 5 gives
    // 101), not one tick inside its own lot, 104.
    let fifth = a
        .decide(&feed, SimTime(5 * SEC), MAX)
        .expect("decides")
        .commands;
    let replaced: Vec<u128> = fifth
        .iter()
        .filter_map(|c| match c {
            AgentCommand::Replace {
                order: OrderId(1),
                price,
                ..
            } => Some(price.0),
            _ => None,
        })
        .collect();
    assert_eq!(replaced, vec![101], "{fifth:?}");
}
