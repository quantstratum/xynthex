//! What an operator sees of a run (ADR 0033): the actors as configured, and
//! accounts whose positions and orders are the venue's own.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use xynthex_agents::desk_mm::HedgeBook;
use xynthex_core::reference::MarkEvent;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{
    Afap, HubGone, HubSink, Ingress, IngressLimits, NoSession, Paced, RunResults, ScriptedWall,
    Slowed, Speed, Trace,
};
use xynthex_scenarios::board::{Board, actors};
use xynthex_scenarios::desks::{DESK_FIRST, DeskBooks, DeskHedge, DeskLayout, DeskOptions};
use xynthex_scenarios::rfull::{
    HostOptions, MarketProfile, RFullConfig, RFullRun, Watch, run_live, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::takers::{TakerProfile, live_value_agents};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{Decimal, InstrumentId, Lots, SimDuration, SimTime};
use xynthex_ws::venue_state::{Family, VenueNow, VenueState};
use xynthex_ws::wire::{Digits, Published};

#[path = "support/mod.rs"]
mod support;

/// The live preset with two strikes a chain.
fn live(seconds: u64) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(7, seconds)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid()
        .with_roll()
        .with_takers(TakerProfile::live());
    cfg.strikes.count = 2;
    cfg
}

/// A board, the instant of its last outputs, and the last mark of each
/// instrument.
struct Watching(Board, SimTime, BTreeMap<InstrumentId, MarkEvent>);

impl HubSink<Out> for Watching {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.0.observe(t, outputs);
        self.1 = t;
        for o in outputs {
            if let VenueOutput::Mark(m) = &o.0 {
                self.2.insert(m.instrument, *m);
            }
        }
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
}

#[test]
fn the_board_holds_the_positions_and_orders_of_the_venue() {
    let cfg = live(20);
    let out = Arc::new(VenueState::new(actors(&cfg)));
    let mut hub = Watching(Board::new(Arc::clone(&out)), SimTime(0), BTreeMap::new());
    let run = run_with_hub(&cfg, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    assert_eq!(run.cycles.fatal, None);
    assert!(out.now().is_some(), "written while it runs");
    let now = hub.0.now(hub.1);
    let exchange = run.venue.exchange();

    let mut want: BTreeMap<(u32, String), (Decimal, Option<Decimal>)> = BTreeMap::new();
    // What each account holds, by size and by delta.
    let mut held: BTreeMap<u32, (Decimal, Decimal)> = BTreeMap::new();
    for ((account, id), p) in exchange.ledger().positions() {
        let valid = exchange.ledger().instrument_spec(*id).expect("spec");
        let spec = valid.spec();
        if p.q == 0 || spec.kind == InstrumentKind::Spot {
            continue;
        }
        let q = Decimal::from(p.q) * spec.lot * spec.contract_size;
        let entry = xynthex_gateway::positions::entry_price(p, valid);
        want.insert((account.0, spec.symbol.clone()), (q, entry));
        let delta = match spec.kind {
            InstrumentKind::Option { .. } => {
                let m = hub.2[id];
                let forward = m.forward.expect("an option's").value;
                let of = xynthex_gateway::positions::unit_greeks(valid, m.value, m.t, forward);
                of.expect("an option").unit.delta.round_dp(6)
            }
            _ => Decimal::ONE,
        };
        let sum = held.entry(account.0).or_default();
        *sum = (sum.0 + q, sum.1 + q * delta);
    }
    let mut seen = BTreeMap::new();
    let number = |p: &xynthex_ws::wire::Published| p.as_str().parse::<Decimal>().expect("decimal");
    for a in &now.accounts {
        assert_eq!((a.hedge, a.positions), (false, a.lines.len()));
        for l in &a.lines {
            assert_eq!(l.side, None, "a net position");
            assert!(l.upnl.is_some(), "every position has a mark");
            let row = (number(&l.quantity), l.entry_price.as_ref().map(number));
            seen.insert((a.id, l.symbol.clone()), row);
        }
        let net: Decimal = a.net.as_str().parse().expect("decimal");
        let delta = held.get(&a.id).copied().unwrap_or_default().1;
        assert_eq!(net, delta.round_dp(6), "{}", a.id);
        assert_eq!(a.hedges, None);
    }
    let differ = held.values().filter(|(size, delta)| size != delta).count();
    assert!(
        differ > 0,
        "options count by their delta, not by their size"
    );
    assert!(want.len() > 5, "the run trades derivatives");
    assert_eq!(seen, want);

    // The orders of the accounts are the orders of the books.
    let of_accounts: u64 = now.accounts.iter().map(|a| a.open_orders.0).sum();
    let of_books: u64 = now.books.iter().map(|b| b.open_orders.0).sum();
    assert!(of_accounts > 0);
    assert_eq!(of_accounts, of_books);
    // Two sides a trade, and nobody but the accounts trades.
    let traded: Decimal = now
        .accounts
        .iter()
        .map(|a| a.volume.as_str().parse::<Decimal>().expect("decimal"))
        .sum();
    let volume: Decimal = now
        .books
        .iter()
        .map(|b| b.volume.as_str().parse::<Decimal>().expect("decimal"))
        .sum();
    assert!(volume > Decimal::ZERO);
    assert_eq!(traded, volume * Decimal::TWO);
    let sides: u64 = now.accounts.iter().map(|a| a.trades.0).sum();
    let trades: u64 = now.books.iter().map(|b| b.trades.0).sum();
    assert_eq!(sides, trades * 2);
    // A maker moves the orders it has; who takes never does.
    let families: BTreeMap<u32, Family> = actors(&cfg).iter().map(|a| (a.id, a.family)).collect();
    for a in &now.accounts {
        let maker = families.get(&a.id) == Some(&Family::MarketMaker);
        assert!(maker || a.requotes == Digits(0), "{}", a.id);
    }
    assert!(now.accounts.iter().any(|a| a.requotes.0 > a.orders.0));
    // Who quotes and has not traded has its quote beside the best one.
    for a in &now.accounts {
        assert!(a.trades == Digits(0) || a.quote.is_none(), "{}", a.id);
        if let Some(q) = &a.quote {
            let bps = |p: &Published| p.as_str().parse::<Decimal>().expect("decimal");
            assert!(bps(&q.own) >= bps(&q.best), "{}: {q:?}", a.id);
        }
    }
    assert!(now.accounts.iter().any(|a| a.quote.is_some()));
    assert!(now.books[1].open_interest.is_some() && now.books[0].open_interest.is_none());
    assert_ne!(now.books[1].trades, Digits(0));

    // Who did not trade won nothing, though the price of its XYZ moved.
    let of =
        |text: &xynthex_ws::wire::Published| text.as_str().parse::<Decimal>().expect("decimal");
    let idle = |a: &&xynthex_ws::venue_state::AccountLine| of(&a.volume).is_zero();
    assert!(now.accounts.iter().any(|a| idle(&a)));
    for a in now.accounts.iter().filter(idle) {
        assert!(of(&a.trading).is_zero(), "{}: {:?}", a.id, a.trading);
        assert!(
            of(&a.change).abs() > Decimal::TEN,
            "{}: {:?}",
            a.id,
            a.change
        );
    }
}

#[test]
fn the_actors_are_the_accounts_of_the_run() {
    let cfg = live(2);
    let all = actors(&cfg);
    let ids: BTreeSet<u32> = all.iter().map(|a| a.id).collect();
    let names: BTreeSet<&str> = all.iter().map(|a| a.name.as_str()).collect();
    assert_eq!((ids.len(), names.len()), (all.len(), all.len()));
    for f in [
        Family::MarketMaker,
        Family::Arbitrageur,
        Family::Retail,
        Family::Taker,
    ] {
        assert!(all.iter().any(|a| a.family == f), "{f:?}");
    }
    let mut hub = Watching(Board::new(Arc::default()), SimTime(0), BTreeMap::new());
    let _ = run_with_hub(&cfg, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    let accounts: BTreeSet<u32> = hub.0.now(hub.1).accounts.iter().map(|a| a.id).collect();
    assert_eq!(ids, accounts);
}

/// QA P61: a liquidation that starts and ends between two readings stays on
/// the account for the run, once however many passes it took.
#[test]
fn a_liquidation_between_two_readings_is_kept() {
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_core::liquidation::{LiquidationRecord, Outcome};
    use xynthex_core::venue::VenueOutput;
    use xynthex_types::AccountId;
    let account = AccountId(101);
    let view = |state| CollateralView {
        account,
        cash_usdc: 1,
        xyz: 0,
        equity: 1,
        collateral: 1,
        im: 0,
        mm: 0,
        state,
        debt: 0,
    };
    let healthy = || Out(VenueOutput::Collateral(view(AccountState::Healthy)));
    let started = || {
        let stressed = view(AccountState::ReduceOnly);
        Out(VenueOutput::Liquidation(LiquidationRecord::Started(
            stressed,
        )))
    };
    let ended = |outcome| {
        Out(VenueOutput::Liquidation(LiquidationRecord::Ended {
            account,
            outcome,
        }))
    };
    let ms = |n: u64| SimTime(n * 1_000_000);
    let out = Arc::new(VenueState::new(Vec::new()));
    let mut board = Board::new(Arc::clone(&out));
    // Whether it is healthy, the count and the last outcome, and the count
    // of the venue.
    let read = || {
        let now = out.now().expect("written");
        let a = &now.accounts[0];
        let last = a.liquidated.map(|l| (l.count, l.outcome));
        (a.state, last, now.liquidations)
    };
    board.observe(ms(1_000), &[healthy()]);
    assert_eq!(read(), ("healthy", None, 0));
    board.observe(ms(1_200), &[started(), ended(Outcome::Open)]);
    board.observe(ms(1_400), &[started(), ended(Outcome::Recovered)]);
    board.observe(ms(2_000), &[healthy()]);
    assert_eq!(read(), ("healthy", Some((1, Some("recovered"))), 1));
    let at = out.now().expect("written").accounts[0]
        .liquidated
        .map(|l| l.at);
    assert!(at > Some(1_700_000_000), "the wall clock: {at:?}");

    // Another: under way while passes leave work, then over with no pass.
    board.observe(ms(2_200), &[started(), ended(Outcome::PlanUnavailable)]);
    board.observe(ms(3_000), &[healthy()]);
    assert_eq!(read(), ("healthy", Some((2, None)), 2));
    board.observe(ms(4_000), &[healthy(), ended(Outcome::Recovered)]);
    assert_eq!(read(), ("healthy", Some((2, Some("recovered"))), 2));
}

/// The figures of `account`: change and trading.
fn result_of(board: &Board, account: u32) -> (Decimal, Decimal) {
    let now = board.now(SimTime(0));
    let a = now.accounts.iter().find(|a| a.id == account);
    let a = a.expect("seen");
    let of = |p: &xynthex_ws::wire::Published| p.as_str().parse().expect("decimal");
    (of(&a.change), of(&a.trading))
}

/// QA P62 and P63: who has no orders and no position wins nothing by
/// trading, exactly and at every reading, whatever is deposited, withdrawn
/// or the index does; its change leaves out each deposit at the index of
/// its moment, to a millionth of USDC.
#[test]
fn deposits_and_the_index_are_no_result_of_trading() {
    use xynthex_core::ledger::collateral::{AccountState, CollateralView};
    use xynthex_core::reference::IndexEvent;
    use xynthex_core::venue::{AccountAdjust, VenueOutput};
    use xynthex_types::AccountId;
    let account = AccountId(106);
    let quantum = Decimal::new(1, 6);
    // Any sequence will do: a small generator, the same at each run.
    let mut seed = 42_u64;
    let mut below = |n: i64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        i64::try_from(seed >> 33).expect("31 bits") % n
    };
    for case in 0..200 {
        let mut board = Board::new(Arc::default());
        let (mut cash, mut base) = (below(9_000_000_000), below(20_000));
        let mut index = Decimal::new(1_367_790_123_457, 9);
        let (mut first, mut change) = (None, Decimal::ZERO);
        for step in 0..40 {
            match below(4) {
                0 => {
                    index += Decimal::new(below(80_000_000_000) - 40_000_000_000, 9);
                    board.observe(
                        SimTime(0),
                        &[Out(VenueOutput::Index(IndexEvent {
                            t: SimTime(0),
                            value: index,
                            stale: false,
                            stale_count: 0,
                        }))],
                    );
                }
                1 | 2 => {
                    // Before the first view too, and several between two.
                    let give = (below(4_000_000) - 2_000_000, below(8_000) - 4_000);
                    let give = (give.0.max(-cash), give.1.max(-base));
                    (cash, base) = (cash + give.0, base + give.1);
                    if first.is_some() {
                        change -= Decimal::new(give.0, 6) + Decimal::from(give.1) * index;
                    }
                    board.observe(
                        SimTime(0),
                        &[Out(VenueOutput::AccountAdjusted(AccountAdjust {
                            account,
                            cash: i128::from(give.0),
                            base: i128::from(give.1),
                        }))],
                    );
                }
                _ => {
                    // The index of the views is always the last published.
                    let event = IndexEvent {
                        t: SimTime(0),
                        value: index,
                        stale: false,
                        stale_count: 0,
                    };
                    // As the venue values it: half to even, to the quantum.
                    let equity = Decimal::new(cash, 6) + (Decimal::from(base) * index).round_dp(6);
                    let quanta = (equity * Decimal::from(1_000_000)).normalize();
                    let view = CollateralView {
                        account,
                        cash_usdc: i128::from(cash),
                        xyz: i128::from(base),
                        equity: quanta.try_into().expect("quanta"),
                        collateral: i128::from(cash),
                        im: 0,
                        mm: 0,
                        state: AccountState::Healthy,
                        debt: 0,
                    };
                    board.observe(
                        SimTime(0),
                        &[
                            Out(VenueOutput::Index(event)),
                            Out(VenueOutput::Collateral(view)),
                        ],
                    );
                    let from = *first.get_or_insert(equity);
                    let (shown, trading) = result_of(&board, account.0);
                    assert_eq!(trading, Decimal::ZERO, "case {case}, step {step}");
                    let want = equity - from + change;
                    assert!((shown - want).abs() <= quantum, "{shown} is not {want}");
                }
            }
        }
    }
}

/// QA P62: a deposit or a withdrawal in a run changes no result: that of an
/// account with a position carried from the run before, its mark and its
/// funding, and that of the actors, which trade. Each figure is the one its
/// outputs give.
#[test]
fn a_deposit_changes_no_result() {
    use xynthex_core::reference::IndexEvent;
    use xynthex_core::sessions::ExternalAccount;
    use xynthex_core::venue::{AccountAdjust, CarryIn, VenueInput, VenueOutput};
    use xynthex_driver::external::{ExternalFeedSpec, FeedSet};
    use xynthex_driver::feed::{Conflation, LatencyModel};
    use xynthex_driver::scheduler::OrderKey;
    use xynthex_scenarios::rfull::replay_outputs;
    use xynthex_types::{AccountId, BaseQ, CashQ, FeedId, SimDuration};
    const SEC: u64 = 1_000_000_000;
    const CARRIED: u32 = 100;
    const IDLE: u32 = 106;
    let mut cfg = live(12);
    // The 16:00 UTC funding is in the run.
    let funding = cfg.start.0.next_multiple_of(8 * 3_600 * SEC);
    cfg.start = SimTime(funding - 6 * SEC);
    let external = |account: u32| ExternalAccount {
        account: AccountId(account),
        cash: CashQ(1_000_000_000_000),
        base: BaseQ(5_000),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: FeedId(1),
    };
    cfg.external = vec![external(CARRIED), external(IDLE)];
    cfg.external_feeds = vec![ExternalFeedSpec {
        id: 1,
        set: FeedSet::Listed,
        latency: LatencyModel::Fixed(SimDuration(1_000_000)),
        conflation: Conflation::EveryDelta,
    }];
    cfg.carried = vec![CarryIn {
        account: AccountId(CARRIED),
        symbol: "XYZ-PERP".to_owned(),
        q: 7,
        basis: 7_000_000_000,
    }];
    let mut run = run_with_mode(&cfg, &mut Afap, true);
    assert_eq!(run.cycles.fatal, None);
    let plain = run.recorded.take().expect("recorded");

    // Between two views, some of them more than once; a withdrawal; an
    // actor, as its automatic refill does.
    let mut given = plain.clone();
    let deposits = [
        (3_300, CARRIED, 1_000_000, 0),
        (5_200, CARRIED, 0, 250_000),
        (5_700, CARRIED, -40_000_000_123, 1_001),
        (9_500, CARRIED, 77, -100_003),
        (4_500, IDLE, 1_000_000, 0),
        (8_100, IDLE, 0, 10_000_000),
        (8_100, IDLE, 5, -4_999),
        (6_400, 1001, 123_456_789, 7_777),
        (9_900, 1001, -1_000_001, -333),
    ];
    for (ms, account, cash, base) in deposits {
        let at = SimTime(cfg.start.0 + ms * SEC / 1_000);
        let i = given.iter().position(|(_, k, _)| k.t >= at);
        let i = i.expect("within the run");
        let key = OrderKey {
            t: at,
            class: 0,
            sub: 0,
            ..given[i].1
        };
        let adjust = AccountAdjust {
            account: AccountId(account),
            cash,
            base,
        };
        given.insert(i, (0, key, VenueInput::AccountAdjust(adjust)));
    }
    for (i, r) in given.iter_mut().enumerate() {
        r.0 = i as u64 + 1;
    }

    let quantum = Decimal::new(1, 6);
    // The last figures of every account, each checked against its outputs.
    let figures = |inputs: &[(u64, OrderKey, VenueInput)]| {
        let (outputs, _) = replay_outputs(&cfg, inputs).expect("replays");
        let mut board = Board::new(Arc::default());
        let (mut index, mut paid) = (Decimal::ZERO, BTreeSet::new());
        // By account: the first equity, XYZ and index; what was given at the
        // index of its moment, and what the index did to its XYZ since.
        type Sum = (Decimal, Decimal, Decimal, Vec<(Decimal, Decimal, Decimal)>);
        let mut sums: BTreeMap<u32, Sum> = BTreeMap::new();
        let mut last = BTreeMap::new();
        let mut applied = 0;
        let lot = Decimal::new(1, 3);
        let whole = |q: i128| Decimal::from_i128_with_scale(q, 0);
        for ((_, key, _), of) in inputs.iter().zip(outputs) {
            let of: Vec<Out> = of.into_iter().map(Out).collect();
            board.observe(key.t, &of);
            for o in &of {
                match &o.0 {
                    VenueOutput::Index(IndexEvent { value, .. }) => index = *value,
                    VenueOutput::Funding(_) => {
                        paid.insert(key.t);
                    }
                    VenueOutput::AccountAdjusted(a) => {
                        applied += 1;
                        let sum = sums.get_mut(&a.account.0).expect("seen before");
                        sum.3
                            .push((whole(a.cash) * quantum, whole(a.base) * lot, index));
                    }
                    VenueOutput::Collateral(v) => {
                        let equity = whole(v.equity) * quantum;
                        let first = (equity, whole(v.xyz) * lot, index, Vec::new());
                        let (from, held, at, given) = sums.entry(v.account.0).or_insert(first);
                        let given_value: Decimal = given.iter().map(|(c, b, i)| c + b * i).sum();
                        let given_moved: Decimal =
                            given.iter().map(|(_, b, i)| b * (index - i)).sum();
                        let change = equity - *from - given_value;
                        let trading = change - *held * (index - *at) - given_moved;
                        last.insert(v.account.0, (change, trading));
                    }
                    _ => {}
                }
            }
            if of.iter().any(|o| matches!(o.0, VenueOutput::Collateral(_))) {
                for a in board.now(key.t).accounts {
                    let number = |p: &xynthex_ws::wire::Published| {
                        p.as_str().parse::<Decimal>().expect("decimal")
                    };
                    let (change, trading) = last[&a.id];
                    let shown = (number(&a.change), number(&a.trading));
                    assert!(
                        (shown.0 - change).abs() <= quantum
                            && (shown.1 - trading).abs() <= quantum * Decimal::TWO,
                        "{}: {shown:?} is not {change}, {trading}",
                        a.id
                    );
                    if a.id == IDLE {
                        assert_eq!(shown.1, Decimal::ZERO);
                    }
                }
            }
        }
        assert!(!paid.is_empty(), "the funding is in the run");
        (last, applied, board)
    };
    let (without, none, _) = figures(&plain);
    let (with, all, board) = figures(&given);
    assert_eq!((none, all), (0, deposits.len()));
    assert_eq!(without.len(), with.len());
    for (account, (_, trading)) in &without {
        let (_, now) = with[account];
        // To the rounding of the views.
        assert!((now - trading).abs() <= quantum * Decimal::TWO, "{account}");
    }
    // What was carried did win or lose.
    assert!(result_of(&board, CARRIED).1.abs() > Decimal::ONE);
    assert!(result_of(&board, 1001).1 != Decimal::ZERO);
}

/// QA P59: what an actor is configured with and acts on is in its
/// parameters, with the value of the profile.
#[test]
fn the_parameters_of_an_actor_leave_none_out() {
    let mut cfg = live(2);
    let takers = cfg.takers.as_mut().expect("takers");
    takers.value = live_value_agents();
    let all = actors(&cfg);
    let shown = |actor: &str| -> BTreeMap<&str, String> {
        let a = all.iter().find(|a| a.name == actor).expect("actor");
        let text = |p: &xynthex_ws::venue_state::Param| format!("{} {}", p.value, p.unit);
        a.params.iter().map(|p| (p.name, text(p))).collect()
    };
    let t = cfg.takers.clone().expect("takers");
    let (limit, value) = (&t.limit[0], &t.value[0].config);
    let (relation, w) = (&t.relation[0], &t.noise[0].weights);
    let percent = Decimal::new(i64::from(value.weight), 1).normalize();
    let edge = |tau: Decimal| format!("{} USDC", tau.normalize());
    for (actor, name, want) in [
        (
            "arb-parity-1",
            "Least edge per package",
            edge(t.parity[0].tau),
        ),
        (
            "arb-relation-1",
            "Least edge per package",
            edge(relation.tau),
        ),
        (
            "limit-1",
            "Improves the price by, at most",
            format!("{} ticks", limit.improve_ticks),
        ),
        (
            "limit-1",
            "Farthest from the mark",
            format!("{} bps", limit.band_bps),
        ),
        ("value-1", "Weight of what it sees", format!("{percent} %")),
        (
            "arb-relation-1",
            "Funding intervals held",
            format!("{} ", relation.basis_intervals),
        ),
        ("retail-1", "Weight of spot", format!("{} ", w.spot)),
        (
            "retail-1",
            "Weight of the perpetual",
            format!("{} ", w.perpetual),
        ),
        (
            "retail-1",
            "Weight of each future",
            format!("{} ", w.future),
        ),
        (
            "retail-1",
            "Weight of each option",
            format!("{} ", w.option),
        ),
    ] {
        assert_eq!(shown(actor).get(name), Some(&want), "{actor}: {name}");
    }
}

/// `cfg` run with an operator watching, and what its hub and the operator saw.
fn watched(cfg: &RFullConfig) -> (RFullRun, Watching, Arc<VenueState>) {
    let mut ingress: Ingress<NoSession> = Ingress::new(IngressLimits::default(), cfg.start);
    let (wall, script) = ScriptedWall::new(0);
    let paced = Paced::new(
        wall,
        Speed::new(Decimal::from(1_000)).expect("speed"),
        cfg.start,
    )
    .with_signal(ingress.signal());
    let mut mode = Slowed {
        inner: paced,
        script,
        cost: 1,
    };
    let venue = Arc::new(VenueState::new(actors(cfg)));
    let mut hub = Watching(Board::new(Arc::default()), SimTime(0), BTreeMap::new());
    let watch = Watch {
        packages: Arc::default(),
        venue: Arc::clone(&venue),
        live: None,
    };
    let run = run_live(cfg, &mut mode, &mut ingress, &mut hub, Some(watch));
    (run, hub, venue)
}

/// The records and the hashes of a run are the same with an operator
/// watching.
#[test]
fn a_watched_run_is_the_run() {
    let cfg = live(2);
    let plain = run_with_mode(&cfg, &mut Afap, true);
    let (run, _, venue) = watched(&cfg);
    assert_eq!(run.tape, plain.tape);
    assert!(venue.now().is_some());
}

/// The operator reads the net delta a market maker that hedges goes by, and
/// how many hedges it sent; its account at the venue has the same delta.
#[test]
fn the_operator_reads_the_delta_a_desk_goes_by() {
    let options = DeskOptions {
        size: Lots(10),
        half_spread: Decimal::new(4, 3),
        skew: Decimal::new(1, 2),
        limit: 100,
        requote_move: Decimal::new(1, 3),
        requote_interval: SimDuration(5_000_000_000),
        own_move: None,
        mark_inside: false,
    };
    let desk = DeskLayout {
        books: DeskBooks {
            option: true,
            ..DeskBooks::default()
        },
        linear: None,
        options: Some(options),
        hedge: DeskHedge {
            book: Some(HedgeBook::Future),
            band: Decimal::new(1, 1),
            limit: Decimal::from(50),
            gap: SimDuration(1_000_000_000),
        },
    };
    let mut cfg = RFullConfig::live_market(7, 40).with_desks(vec![desk]);
    cfg.strikes.count = 2;
    let (run, hub, venue) = watched(&cfg);
    let number = |p: &Published| p.as_str().parse::<Decimal>().expect("decimal");
    let of = |now: &VenueNow| {
        let line = now.accounts.iter().find(|a| a.id == DESK_FIRST);
        let line = line.expect("its account");
        (number(&line.net), line.hedges)
    };
    let agent = run.desks[0];
    let (seen, hedges) = of(&venue.now().expect("written"));
    let sent = hedges.expect("a desk").0;
    assert!(sent > 0 && sent <= agent.hedges, "{sent} {agent:?}");
    assert!(
        seen != Decimal::ZERO && seen.abs() <= agent.peak,
        "{seen} {agent:?}"
    );
    // The hub's own board has only the outputs of the venue.
    let (account, none) = of(&hub.0.now(hub.1));
    assert_eq!(none, None);
    assert!(
        (account - agent.net).abs() < Decimal::new(5, 2),
        "{account} {agent:?}"
    );
}
