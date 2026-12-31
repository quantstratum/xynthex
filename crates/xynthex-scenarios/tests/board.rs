//! What an operator sees of a run (ADR 0033): the actors as configured, and
//! accounts whose positions and orders are the venue's own.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use xynthex_driver::scheduler::{
    Afap, HubGone, HubSink, Ingress, IngressLimits, NoSession, Paced, RunResults, ScriptedWall,
    Slowed, Speed, Trace,
};
use xynthex_scenarios::board::{Board, actors};
use xynthex_scenarios::rfull::{
    HostOptions, MarketProfile, RFullConfig, Watch, run_live, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::takers::{TakerProfile, live_value_agents};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{Decimal, SimTime};
use xynthex_ws::venue_state::{Family, VenueState};
use xynthex_ws::wire::Digits;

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

struct Watching(Board, SimTime);

impl HubSink<Out> for Watching {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        self.0.observe(t, outputs);
        self.1 = t;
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
    let mut hub = Watching(Board::new(Arc::clone(&out)), SimTime(0));
    let run = run_with_hub(&cfg, &mut Afap, true, HostOptions::CHECKED, &mut hub);
    assert_eq!(run.cycles.fatal, None);
    assert!(out.now().is_some(), "written while it runs");
    let now = hub.0.now(hub.1);
    let exchange = run.venue.exchange();

    let mut want: BTreeMap<(u32, String), (Decimal, Option<Decimal>)> = BTreeMap::new();
    let mut quantity = BTreeMap::new();
    for ((account, id), p) in exchange.ledger().positions() {
        let valid = exchange.ledger().instrument_spec(*id).expect("spec");
        let spec = valid.spec();
        if p.q == 0 || spec.kind == InstrumentKind::Spot {
            continue;
        }
        let q = Decimal::from(p.q) * spec.lot * spec.contract_size;
        let entry = xynthex_gateway::positions::entry_price(p, valid);
        want.insert((account.0, spec.symbol.clone()), (q, entry));
        *quantity.entry(account.0).or_insert(Decimal::ZERO) += q;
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
        assert_eq!(net, quantity.get(&a.id).copied().unwrap_or_default());
    }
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
    assert!(now.books[1].open_interest.is_some() && now.books[0].open_interest.is_none());
    assert_ne!(now.books[1].trades, Digits(0));

    // Who did not trade won nothing, though the price of its XYZ moved; to
    // a cent, for the rounding of each view.
    let of =
        |text: &xynthex_ws::wire::Published| text.as_str().parse::<Decimal>().expect("decimal");
    let idle = |a: &&xynthex_ws::venue_state::AccountLine| of(&a.volume).is_zero();
    let cent = Decimal::new(1, 2);
    assert!(now.accounts.iter().any(|a| idle(&a)));
    for a in now.accounts.iter().filter(idle) {
        assert!(of(&a.trading).abs() <= cent, "{}: {:?}", a.id, a.trading);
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
    let mut hub = Watching(Board::new(Arc::default()), SimTime(0));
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

/// The records and the hashes of a run are the same with an operator
/// watching.
#[test]
fn a_watched_run_is_the_run() {
    let cfg = live(2);
    let plain = run_with_mode(&cfg, &mut Afap, true);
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
    let venue = Arc::new(VenueState::new(actors(&cfg)));
    let mut hub = Watching(Board::new(Arc::default()), SimTime(0));
    let run = run_live(
        &cfg,
        &mut mode,
        &mut ingress,
        &mut hub,
        Some(Watch {
            packages: Arc::default(),
            venue: Arc::clone(&venue),
        }),
    );
    assert_eq!(run.tape, plain.tape);
    assert!(venue.now().is_some());
}
