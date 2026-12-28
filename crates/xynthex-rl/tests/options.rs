//! The in process options mapping (XM6-10a): over a scripted R-FULL
//! lockstep episode of expiry pinning (slots from the delivered listing and
//! index mark, quotes, window cancels when series roll, the hedge of a net
//! delta checked against an independent sum), and over hand delivered
//! reports (refusals, empty slots, prices and sizes, one sided orders and
//! cancels, window cancels under `max_commands` and the drop rule,
//! remembered cancels).

use market_maker_rs::rl::{Lane, OptionsAction, OptionsKind, black_scholes_delta};
use market_maker_rs::types::action::OptionStyle;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use xynthex_core::orders::{OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CancelReason, CoreOutput, Terminal};
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel, Top};
use xynthex_driver::lockstep::Step;
use xynthex_rl::host::ViewReport;
use xynthex_rl::options::{OptionsMappingConfig, OptionsView, options_gate_config};
use xynthex_scenarios::lockstep_rfull::{LockstepRFull, LockstepRFullRun};
use xynthex_scenarios::rfull::{CONTROLLED_FIRST, PERP, RFullConfig, RFullControlled, RM3_DAY};
use xynthex_tape::manifest::LockstepEnd;
use xynthex_types::{
    AgentId, ClOrdId, InstrumentId, InstrumentKind, Lots, OptionRight, OrderId, SimDuration,
    SimTime, Ticks, ValidatedSpec,
};

const SEC: u64 = 1_000_000_000;
const STEPS: u64 = 34;
const MAX_COMMANDS: u64 = 9;

fn run() -> LockstepRFullRun {
    // Four 9 s days: option expiries at +3 s, +12 s, +21 s and +30 s fall
    // inside the episode, so the window rolls.
    let mut base = RFullConfig::expiry_pinning(54);
    base.measured = SimDuration(4 * RM3_DAY.0);
    base.controlled = Some(RFullControlled {
        count: 2,
        kind: "scripted-options".to_owned(),
        crate_name: "xynthex-rl".to_owned(),
        version: "0.1.0".to_owned(),
        think: SimDuration(0),
        step: SimDuration(SEC),
        decision_offset: xynthex_scenarios::rfull::LIBRARY_DECISION_OFFSET,
    });
    let ls = LockstepRFull {
        base,
        max_commands: NonZeroU64::new(MAX_COMMANDS).expect("nonzero"),
    };
    LockstepRFullRun::start(&ls, 54).expect("start")
}

/// The slot invariants of DES-MARL 4.1 against the view's own listing:
/// every filled slot names a listed option of its right; within an expiry
/// rank the strikes rank by distance to the index mark, ties to the lower;
/// the expiry of rank 0 is no later than rank 1's.
fn check_slots(view: &OptionsView, cfg: &OptionsMappingConfig, slots: &[Option<InstrumentId>]) {
    let p = &cfg.profile;
    assert_eq!(slots.len(), p.option_slots());
    let Some(mark) = view.index_mark() else {
        assert!(
            slots.iter().all(Option::is_none),
            "no mark: every slot empty"
        );
        return;
    };
    let specs: BTreeMap<InstrumentId, _> = view
        .listed()
        .map(|s| (s.spec().id, s.spec().clone()))
        .collect();
    let mut expiries: Vec<Option<u64>> = vec![None; usize::from(p.expiry_ranks)];
    for (slot, id) in slots.iter().enumerate() {
        let Some(id) = id else { continue };
        let (e, k, style) = p.slot_ranks(slot).expect("ranks");
        let spec = specs.get(id).expect("a filled slot names a listed series");
        let InstrumentKind::Option { strike, right } = spec.kind else {
            panic!("slot {slot} names a non option {id:?}");
        };
        let want = match style {
            OptionStyle::Call => OptionRight::Call,
            OptionStyle::Put => OptionRight::Put,
        };
        assert_eq!(right, want, "slot {slot}: its right");
        let expiry = spec.dated.expect("dated").expiry.0;
        match expiries[e] {
            Some(x) => assert_eq!(x, expiry, "rank {e}: one expiry"),
            None => expiries[e] = Some(expiry),
        }
        if k > 0
            && let Some(Some(prev)) = slots.get(p.slot_index(e, k - 1, style).expect("slot"))
            && let InstrumentKind::Option { strike: before, .. } = specs[prev].kind
        {
            let d = |s: u64| (Decimal::from(s) - mark).abs();
            assert!(
                (d(before), before) < (d(strike), strike),
                "rank {k} of expiry {e} ranks after rank {}",
                k - 1
            );
        }
    }
    if let (Some(Some(a)), Some(Some(b))) = (expiries.first(), expiries.get(1)) {
        assert!(a <= b, "rank 0 expires no later than rank 1");
    }
}

/// The net delta of DES-MARL 4.4 summed here from the view's lots and the
/// specs, with market-maker-rs's Black Scholes delta of each option: the
/// independent check of `OptionsView::net_delta`.
fn independent_net_delta(view: &OptionsView, cfg: &OptionsMappingConfig, t: SimTime) -> Decimal {
    let mark = view.index_mark().expect("mark");
    let year = Decimal::from(cfg.day_ns) * Decimal::from(365);
    let mut ids: Vec<InstrumentId> = view.listed().map(|s| s.spec().id).collect();
    ids.push(PERP);
    ids.sort_unstable();
    ids.dedup();
    let mut total = Decimal::ZERO;
    for id in ids {
        let lots = view.lots(id);
        if lots == 0 {
            continue;
        }
        let s = view.spec(id).expect("spec").spec().clone();
        let base = Decimal::from(lots) * s.contract_size * s.lot;
        total += match (s.kind, s.dated) {
            (InstrumentKind::Option { strike, right }, Some(d)) => {
                let tau = (Decimal::from(d.expiry.0) - Decimal::from(t.0)) / year;
                let style = match right {
                    OptionRight::Call => OptionStyle::Call,
                    OptionRight::Put => OptionStyle::Put,
                };
                base * black_scholes_delta(
                    mark,
                    Decimal::from(strike),
                    tau,
                    cfg.profile.sigma_delta,
                    style,
                )
                .expect("delta")
            }
            _ => base,
        };
    }
    total
}

#[test]
fn the_options_mapping_follows_the_delivered_window() {
    let cfg = options_gate_config(STEPS).expect("config");
    let first = AgentId(CONTROLLED_FIRST);
    let second = AgentId(CONTROLLED_FIRST + 1);
    let mut views: BTreeMap<AgentId, OptionsView> = [first, second]
        .into_iter()
        .map(|a| (a, OptionsView::new(a)))
        .collect();
    let mut run = run();
    let (mut decisions, mut quoted, mut window_cancels) = (0_u64, 0_u64, 0_u64);
    let (mut hedges, mut option_hedges) = (0_u64, 0_u64);
    let mut mass_cancels = 0_u64;
    let mut calls: Vec<InstrumentId> = Vec::new();
    loop {
        if decisions == STEPS {
            run.end(LockstepEnd::Truncated).expect("end");
            break;
        }
        let d = match run.run_until_decision().expect("runs") {
            Step::Decision(d) => d,
            Step::Ended(_) => break,
        };
        decisions += 1;
        let mut actions = Vec::new();
        for (agent, deliveries) in &d.agents {
            let view = views.get_mut(agent).expect("view");
            for delivery in deliveries {
                for r in &delivery.reports {
                    // The venue's cancels of an expiring series' orders.
                    if format!("{r:?}").contains("Cancelled(MassCancel)") {
                        mass_cancels += 1;
                    }
                    view.absorb(r);
                }
            }
            let last = deliveries.len() - 1;
            let feed = &deliveries[last].feed;
            let slots = view.slots(&cfg).expect("slots");
            check_slots(view, &cfg, &slots);
            // The first agent quotes the slot that rotates with the decision.
            // The second holds for five decisions while it buys calls (below),
            // then quotes slot 0 and hedges every fourth decision.
            let hedge = *agent == second && decisions >= 6 && decisions % 4 == 2;
            let buying = *agent == second && decisions < 6;
            let action = if hedge {
                OptionsAction::new(OptionsKind::Hedge, Lane::Hedge, 0, 0, 2)
            } else if buying {
                OptionsAction::new(OptionsKind::Hold, Lane::Option(0), 0, 0, 0)
            } else {
                let slot = if *agent == first {
                    usize::try_from(decisions).expect("usize") % cfg.profile.option_slots()
                } else {
                    0
                };
                OptionsAction::new(OptionsKind::Quote, Lane::Option(slot), 0, 0, 0)
            };
            let row = cfg.profile.encode_action(&action).expect("a row");
            let independent = view
                .index_mark()
                .map(|_| independent_net_delta(view, &cfg, d.t));
            let info = view
                .map_heads(&cfg, feed, &row, d.t, MAX_COMMANDS)
                .expect("maps");
            assert_eq!(info.refused, None);
            assert!(u64::try_from(info.commands.len()).expect("u64") <= MAX_COMMANDS);
            window_cancels += info.window_cancels;
            // Every known order outside the window and off the hedge lane is
            // cancelled at this decision unless the drop rule dropped one.
            if info.dropped == 0 {
                let window: Vec<InstrumentId> = slots.iter().flatten().copied().collect();
                for listed in view.listed() {
                    let id = listed.spec().id;
                    if id != PERP && !window.contains(&id) {
                        for order in view.known_on(id, None) {
                            assert!(
                                info.commands.contains(&AgentCommand::Cancel { order }),
                                "{order:?} on {id:?} left the window and is not cancelled"
                            );
                        }
                    }
                }
            }
            if !hedge
                && info
                    .commands
                    .iter()
                    .any(|c| matches!(c, AgentCommand::New { .. } | AgentCommand::Replace { .. }))
            {
                quoted += 1;
            }
            if hedge {
                let net = view.net_delta(&cfg, d.t).expect("net delta");
                assert_eq!(net, independent, "the net delta of DES-MARL 4.4");
                let holds_call = calls.iter().any(|c| view.lots(*c) != 0);
                for c in &info.commands {
                    if let AgentCommand::New {
                        instrument,
                        side,
                        qty,
                        kind,
                        ..
                    } = c
                    {
                        let net = independent.expect("a hedge is sent only with a mark");
                        assert_eq!(*instrument, PERP, "the hedge trades the hedge lane");
                        assert!(matches!(kind, OrderKind::Limit { tif: Tif::Ioc, .. }));
                        let want = if net > Decimal::ZERO {
                            Side::Sell
                        } else {
                            Side::Buy
                        };
                        assert_eq!(*side, want, "the hedge reduces the net delta");
                        // The grid size (5 lots) capped by `|net delta|` in
                        // perpetual lots of 1 base unit, rounded toward zero.
                        let cap = net.abs().trunc().to_u64().expect("cap");
                        assert_eq!(qty.0, 5.min(cap), "the grid size capped by the net delta");
                        hedges += 1;
                        if holds_call {
                            option_hedges += 1;
                        }
                    }
                }
            }
            let mut commands = info.commands.clone();
            // The second agent's net delta: for five decisions, market buys of
            // the in the money calls it does not quote, as many as the
            // command limit leaves room for. The option books are thin, so
            // the delta comes from several series.
            if buying && let Some(mark) = view.index_mark() {
                let mut itm: Vec<(u64, InstrumentId)> = view
                    .listed()
                    .filter_map(|s| match s.spec().kind {
                        InstrumentKind::Option {
                            strike,
                            right: OptionRight::Call,
                        } if Decimal::from(strike) < mark => Some((strike, s.spec().id)),
                        _ => None,
                    })
                    .collect();
                itm.sort_unstable();
                let room = usize::try_from(MAX_COMMANDS).expect("usize") - commands.len();
                for (_, id) in itm.into_iter().take(room) {
                    commands.push(AgentCommand::New {
                        instrument: id,
                        side: Side::Buy,
                        qty: Lots(20),
                        kind: OrderKind::Market,
                        cl_ord_id: Some(view.reserve_cl_ord_id()),
                    });
                    if !calls.contains(&id) {
                        calls.push(id);
                    }
                }
            }
            actions.push((*agent, vec![(last, commands)]));
        }
        run.submit(&actions).expect("submit");
    }
    println!(
        "decisions {decisions}, quoted {quoted}, window cancels {window_cancels}, \
         hedges {hedges} ({option_hedges} with the call held)"
    );
    assert_eq!(decisions, STEPS);
    assert!(quoted > 0, "the mapping quotes filled slots");
    // With the decisions a quarter second after the grid (XM6-27), an
    // expiry on the whole second settles before the next decision and the
    // venue cancels the expired series' orders itself (MassCancel); the
    // mapping cancels the series that leave the window otherwise. Someone
    // cancelled the off window orders.
    assert!(
        window_cancels + mass_cancels > 0,
        "the off window orders are cancelled: {window_cancels} by the mapping, {mass_cancels} by the venue"
    );
    assert!(
        option_hedges > 0,
        "a hedge trades a net delta with an option leg"
    );
}

// The hand delivered fixtures.

const AGENT: AgentId = AgentId(CONTROLLED_FIRST);
const T: SimTime = SimTime(SEC);

fn listing() -> Vec<ValidatedSpec> {
    xynthex_scenarios::rfull::initial_listing(&RFullConfig::expiry_pinning(54))
        .into_iter()
        .map(|(spec, _)| spec)
        .collect()
}

/// A feed whose every listed instrument has a bid at 100 and an ask at 110
/// ticks: the mid is 105.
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

/// The strike of the median listed option: an index mark that fills every
/// slot.
fn central_mark(listing: &[ValidatedSpec]) -> Decimal {
    let mut strikes: Vec<u64> = listing
        .iter()
        .filter_map(|s| match s.spec().kind {
            InstrumentKind::Option { strike, .. } => Some(strike),
            _ => None,
        })
        .collect();
    strikes.sort_unstable();
    Decimal::from(strikes[strikes.len() / 2])
}

/// Accepts every `New` of `commands`, the order ids from `next + 1` on.
fn accept(view: &mut OptionsView, commands: &[AgentCommand], next: &mut u64) {
    for c in commands {
        if let AgentCommand::New {
            instrument,
            cl_ord_id: Some(cl),
            kind: OrderKind::Limit { price, .. },
            ..
        } = c
        {
            *next += 1;
            view.absorb(&ViewReport::Order(CoreOutput::Accepted {
                order: OrderId(*next),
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

fn cancels(commands: &[AgentCommand]) -> Vec<OrderId> {
    commands
        .iter()
        .map(|c| match c {
            AgentCommand::Cancel { order } => *order,
            other => panic!("a cancel expected, got {other:?}"),
        })
        .collect()
}

/// Refusals are decided by `xynthex-rl` from the heads alone: a hedge on
/// an option slot, a quote on the hedge lane, an instrument past the window
/// and a size outside its grid send nothing and say why (ADR 0016
/// sections 5 and 15); so does an action the profile does not encode.
#[test]
fn refused_rows_send_nothing() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    view.absorb(&ViewReport::Marks(Some(central_mark(&listing)), Vec::new()));
    let hedge_lane = cfg.profile.hedge_lane();
    for row in [
        [4, 0, 0, 0, 0],
        [1, hedge_lane, 0, 0, 0],
        [1, hedge_lane + 1, 0, 0, 0],
        [1, 0, 0, 0, 4],
    ] {
        let info = view
            .map_heads(&cfg, &feed, &row, T, MAX_COMMANDS)
            .expect("maps");
        assert!(info.refused.is_some(), "{row:?} is refused");
        assert!(info.commands.is_empty(), "{row:?} sends nothing");
    }
    let bad = OptionsAction::new(OptionsKind::Hedge, Lane::Option(0), 0, 0, 0);
    let info = view.map(&cfg, &feed, &bad, T, MAX_COMMANDS).expect("maps");
    assert!(
        info.refused.is_some() && info.commands.is_empty(),
        "{info:?}"
    );
    // The gate configuration is DES-MARL's window, and checks its venue.
    assert_eq!(cfg.profile.option_slots(), 20);
    assert_eq!(hedge_lane, 20);
    assert!(cfg.check_venue(&listing, RM3_DAY).is_ok());
    assert!(
        cfg.check_venue(&listing, SimDuration(SEC)).is_err(),
        "another day"
    );
    let mut wrong = cfg.clone();
    wrong.hedge = xynthex_scenarios::rfull::NEAR_FUTURE;
    assert!(
        wrong.check_venue(&listing, RM3_DAY).is_err(),
        "a future as the hedge"
    );
    wrong.day_ns = 0;
    assert!(wrong.validate().is_err());
}

/// Before the first delivered index mark every option slot is empty and the
/// net delta undefined: a quote names an empty slot and a hedge sends
/// nothing. With a mark, a slot the listing cannot fill is still empty.
#[test]
fn empty_slots_send_nothing() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    assert!(view.slots(&cfg).expect("slots").iter().all(Option::is_none));
    assert_eq!(view.net_delta(&cfg, T), Ok(None));
    let quote = OptionsAction::new(OptionsKind::Quote, Lane::Option(0), 0, 0, 0);
    let info = view
        .map(&cfg, &feed, &quote, T, MAX_COMMANDS)
        .expect("maps");
    assert!(info.empty_slot && info.commands.is_empty(), "{info:?}");
    let hedge = OptionsAction::new(OptionsKind::Hedge, Lane::Hedge, 0, 0, 0);
    let info = view
        .map(&cfg, &feed, &hedge, T, MAX_COMMANDS)
        .expect("maps");
    assert!(info.skipped_hedge && info.commands.is_empty(), "{info:?}");
    // One expiry with two strikes listed: expiry rank 1 and strike ranks 2
    // to 4 are empty with a mark.
    let first_expiry = listing
        .iter()
        .filter_map(|s| match s.spec().kind {
            InstrumentKind::Option { .. } => s.spec().dated.map(|d| d.expiry),
            _ => None,
        })
        .min()
        .expect("an option");
    let mut strikes: Vec<u64> = Vec::new();
    let few: Vec<ValidatedSpec> = listing
        .iter()
        .filter(|s| match (s.spec().kind, s.spec().dated) {
            (InstrumentKind::Option { strike, .. }, Some(d)) if d.expiry == first_expiry => {
                if !strikes.contains(&strike) {
                    if strikes.len() == 2 {
                        return false;
                    }
                    strikes.push(strike);
                }
                true
            }
            (InstrumentKind::Option { .. }, _) => false,
            _ => true,
        })
        .cloned()
        .collect();
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(few));
    view.absorb(&ViewReport::Marks(
        Some(Decimal::from(strikes[0])),
        Vec::new(),
    ));
    let slots = view.slots(&cfg).expect("slots");
    let p = &cfg.profile;
    for (slot, filled) in slots.iter().enumerate() {
        let (e, k, _) = p.slot_ranks(slot).expect("ranks");
        assert_eq!(filled.is_some(), e == 0 && k < 2, "slot {slot}");
    }
    let empty = p.slot_index(1, 0, OptionStyle::Call).expect("slot");
    let quote = OptionsAction::new(OptionsKind::Quote, Lane::Option(empty), 0, 0, 0);
    let info = view
        .map(&cfg, &feed, &quote, T, MAX_COMMANDS)
        .expect("maps");
    assert!(info.empty_slot && info.commands.is_empty(), "{info:?}");
}

/// A quote sends a bid and an ask at the grid offsets from the observed
/// mid and the grid size on the slot's series; a requote replaces; a bid
/// only cancels the known ask; an ask only cancels the known bid; a cancel
/// cancels every known order on the series.
#[test]
fn quotes_one_sided_orders_and_cancels() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    view.absorb(&ViewReport::Marks(Some(central_mark(&listing)), Vec::new()));
    let series = view.slots(&cfg).expect("slots")[0].expect("slot 0 filled");
    let mut next = 0;
    let limit = |price| OrderKind::Limit {
        price: Ticks(price),
        tif: Tif::Gtc,
    };
    // Offsets of index 1 (2 ticks) and size of index 2 (5 lots): the mid
    // is 105, so 103 and 107.
    let quote = OptionsAction::new(OptionsKind::Quote, Lane::Option(0), 1, 1, 2);
    let info = view
        .map(&cfg, &feed, &quote, T, MAX_COMMANDS)
        .expect("maps");
    assert_eq!(info.instrument, Some(series));
    assert_eq!(
        info.commands,
        vec![
            AgentCommand::New {
                instrument: series,
                side: Side::Buy,
                qty: Lots(5),
                kind: limit(103),
                cl_ord_id: Some(ClOrdId(1)),
            },
            AgentCommand::New {
                instrument: series,
                side: Side::Sell,
                qty: Lots(5),
                kind: limit(107),
                cl_ord_id: Some(ClOrdId(2)),
            },
        ]
    );
    accept(&mut view, &info.commands, &mut next);
    let (bid, ask) = (OrderId(1), OrderId(2));
    // A requote replaces both sides: 1 tick below, 5 above, 1 lot.
    let requote = OptionsAction::new(OptionsKind::Quote, Lane::Option(0), 0, 2, 0);
    let info = view
        .map(&cfg, &feed, &requote, T, MAX_COMMANDS)
        .expect("maps");
    assert_eq!(
        info.commands,
        vec![
            AgentCommand::Replace {
                order: bid,
                price: Ticks(104),
                qty: Lots(1),
            },
            AgentCommand::Replace {
                order: ask,
                price: Ticks(110),
                qty: Lots(1),
            },
        ]
    );
    // A bid only cancels the ask and replaces the bid.
    let bid_only = OptionsAction::new(OptionsKind::BidOnly, Lane::Option(0), 0, 0, 0);
    let info = view
        .map(&cfg, &feed, &bid_only, T, MAX_COMMANDS)
        .expect("maps");
    assert_eq!(
        info.commands,
        vec![
            AgentCommand::Cancel { order: ask },
            AgentCommand::Replace {
                order: bid,
                price: Ticks(104),
                qty: Lots(1),
            },
        ]
    );
    view.absorb(&ViewReport::Order(CoreOutput::Done {
        order: ask,
        terminal: Terminal::Cancelled(CancelReason::Requested),
    }));
    // An ask only cancels the bid and sends a new ask.
    let ask_only = OptionsAction::new(OptionsKind::AskOnly, Lane::Option(0), 0, 0, 1);
    let info = view
        .map(&cfg, &feed, &ask_only, T, MAX_COMMANDS)
        .expect("maps");
    assert_eq!(
        info.commands,
        vec![
            AgentCommand::Cancel { order: bid },
            AgentCommand::New {
                instrument: series,
                side: Side::Sell,
                qty: Lots(2),
                kind: limit(106),
                cl_ord_id: Some(ClOrdId(3)),
            },
        ]
    );
    accept(&mut view, &info.commands, &mut next);
    // A cancel cancels every known order on the series: the bid, whose
    // earlier cancel has no outcome yet, and the new ask.
    let cancel = OptionsAction::new(OptionsKind::Cancel, Lane::Option(0), 0, 0, 0);
    let info = view
        .map(&cfg, &feed, &cancel, T, MAX_COMMANDS)
        .expect("maps");
    assert_eq!(
        info.commands,
        vec![
            AgentCommand::Cancel { order: bid },
            AgentCommand::Cancel { order: OrderId(3) },
        ]
    );
}

/// Window cancels under `max_commands` and the drop rule: when more known
/// orders leave the window than fit, the cancels are kept over the news of
/// the decision's quote, the rest are sent at the next decision, and a
/// remembered cancel of a pending order is sent once its `Accepted`
/// arrives.
#[test]
fn window_cancels_fit_the_limit_and_the_drop_rule() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    view.absorb(&ViewReport::Marks(Some(central_mark(&listing)), Vec::new()));
    let mut next = 0;
    // Quotes on slots 0 to 2: six known orders.
    let mut known = Vec::new();
    for slot in 0..3 {
        let q = OptionsAction::new(OptionsKind::Quote, Lane::Option(slot), 0, 0, 0);
        let info = view.map(&cfg, &feed, &q, T, MAX_COMMANDS).expect("maps");
        assert_eq!(info.commands.len(), 2);
        accept(&mut view, &info.commands, &mut next);
        known.extend((next - 1)..=next);
    }
    // A quote on slot 3 whose orders stay pending, then a cancel of it:
    // nothing is known to cancel, so the cancels are remembered.
    let q = OptionsAction::new(OptionsKind::Quote, Lane::Option(3), 0, 0, 0);
    let pending = view.map(&cfg, &feed, &q, T, MAX_COMMANDS).expect("maps");
    assert_eq!(pending.commands.len(), 2);
    let c = OptionsAction::new(OptionsKind::Cancel, Lane::Option(3), 0, 0, 0);
    let info = view.map(&cfg, &feed, &c, T, MAX_COMMANDS).expect("maps");
    assert!(info.commands.is_empty(), "nothing known to cancel yet");
    // The mark moves far above every strike: the window now holds the
    // highest strikes and the six known orders lie outside it.
    let far = listing
        .iter()
        .filter_map(|s| match s.spec().kind {
            InstrumentKind::Option { strike, .. } => Some(strike),
            _ => None,
        })
        .max()
        .expect("strikes");
    view.absorb(&ViewReport::Marks(
        Some(Decimal::from(far) * Decimal::from(10)),
        Vec::new(),
    ));
    // With room for 3 commands, a quote on slot 0 plans 6 window cancels
    // and 2 news: the news are dropped first, then the last cancels.
    let q = OptionsAction::new(OptionsKind::Quote, Lane::Option(0), 0, 0, 0);
    let info = view.map(&cfg, &feed, &q, T, 3).expect("maps");
    assert_eq!(info.window_cancels, 6);
    assert_eq!(info.dropped, 5);
    let sent = cancels(&info.commands);
    assert_eq!(sent.len(), 3);
    // The next decision sends the other three, and no cancel twice.
    let hold = OptionsAction::new(OptionsKind::Hold, Lane::Option(0), 0, 0, 0);
    let info = view.map(&cfg, &feed, &hold, T, 3).expect("maps");
    assert_eq!(info.window_cancels, 3);
    let rest = cancels(&info.commands);
    let mut all: Vec<u64> = sent.iter().chain(&rest).map(|o| o.0).collect();
    all.sort_unstable();
    assert_eq!(all, known, "each window cancel sent once");
    let info = view.map(&cfg, &feed, &hold, T, 3).expect("maps");
    assert!(info.commands.is_empty(), "every cancel awaits its outcome");
    // The pending quote's orders are accepted: their remembered cancels are
    // due and sent at the next decision.
    accept(&mut view, &pending.commands, &mut next);
    let info = view.map(&cfg, &feed, &hold, T, MAX_COMMANDS).expect("maps");
    let mut due: Vec<u64> = cancels(&info.commands).iter().map(|o| o.0).collect();
    due.sort_unstable();
    assert_eq!(due, vec![next - 1, next]);
}

/// The hedge sends nothing while its side holds `max_orders` known orders
/// (IOC hedges accepted whose `Done` has not been delivered), as the
/// single instrument mapping does (ADR 0016 section 17).
#[test]
fn the_hedge_stops_at_max_orders_on_its_side() {
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    view.absorb(&ViewReport::Marks(Some(central_mark(&listing)), Vec::new()));
    // A long perpetual position of 100 lots: the hedge sells.
    view.absorb(&ViewReport::Order(CoreOutput::Fill(
        xynthex_core::outputs::Fill {
            exec: xynthex_types::ExecId {
                seq: xynthex_types::Seq(1),
                index: 0,
            },
            trade: xynthex_types::TradeId(1),
            order: OrderId(999),
            account: xynthex_types::AccountId(CONTROLLED_FIRST),
            instrument: PERP,
            side: Side::Buy,
            liquidity: xynthex_core::outputs::Liquidity::Taker,
            price: Ticks(100),
            qty: Lots(100),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        },
    )));
    let hedge = OptionsAction::new(OptionsKind::Hedge, Lane::Hedge, 0, 0, 0);
    let mut next = 0;
    let max = usize::from(cfg.profile.max_orders);
    for n in 0..max {
        let info = view
            .map(&cfg, &feed, &hedge, T, MAX_COMMANDS)
            .expect("maps");
        let news = info
            .commands
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    AgentCommand::New {
                        side: Side::Sell,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(news, 1, "hedge {n} is sent");
        accept(&mut view, &info.commands, &mut next);
    }
    // The side holds `max_orders` known orders: no new hedge, only the
    // cancels of the known ones.
    let info = view
        .map(&cfg, &feed, &hedge, T, MAX_COMMANDS)
        .expect("maps");
    assert!(info.skipped_hedge, "{info:?}");
    assert!(
        info.commands
            .iter()
            .all(|c| matches!(c, AgentCommand::Cancel { .. })),
        "{info:?}"
    );
}

/// The view's own sizes (XM6-17c2): a `New` counts once accepted, at its
/// limit; a `Replaced` moves price and size; a partial fill leaves its
/// `leaves`; `Done` and `Rejected` clear it.
#[test]
fn own_sizes_follow_the_reports() {
    use xynthex_core::outputs::{Fill, Liquidity, RejectReason};
    let cfg = options_gate_config(16).expect("config");
    let listing = listing();
    let feed = feed(&listing);
    let mut view = OptionsView::new(AGENT);
    view.absorb(&ViewReport::Listed(listing.clone()));
    view.absorb(&ViewReport::Marks(Some(central_mark(&listing)), Vec::new()));
    let series = view.slots(&cfg).expect("slots")[0].expect("slot 0");
    let mut next = 0;
    // Bid 103 and ask 107, 5 lots each.
    let q = OptionsAction::new(OptionsKind::Quote, Lane::Option(0), 1, 1, 2);
    let info = view.map(&cfg, &feed, &q, T, MAX_COMMANDS).expect("maps");
    assert_eq!(
        view.own_at(series, Side::Buy, Ticks(103)),
        Lots(0),
        "pending"
    );
    accept(&mut view, &info.commands, &mut next);
    assert_eq!(view.own_at(series, Side::Buy, Ticks(103)), Lots(5));
    assert_eq!(view.own_at(series, Side::Sell, Ticks(107)), Lots(5));
    view.absorb(&ViewReport::Order(CoreOutput::Replaced {
        order: OrderId(1),
        owner: Owner::Agent(AGENT),
        price: Ticks(104),
        qty: Lots(3),
    }));
    assert_eq!(view.own_at(series, Side::Buy, Ticks(103)), Lots(0));
    assert_eq!(view.own_at(series, Side::Buy, Ticks(104)), Lots(3));
    view.absorb(&ViewReport::Order(CoreOutput::Fill(Fill {
        exec: xynthex_types::ExecId {
            seq: xynthex_types::Seq(9),
            index: 0,
        },
        trade: xynthex_types::TradeId(1),
        order: OrderId(2),
        account: xynthex_types::AccountId(CONTROLLED_FIRST),
        instrument: series,
        side: Side::Sell,
        liquidity: Liquidity::Maker,
        price: Ticks(107),
        qty: Lots(2),
        leaves: Lots(3),
        fee: 0,
        leg: None,
    })));
    assert_eq!(
        view.own_at(series, Side::Sell, Ticks(107)),
        Lots(3),
        "the leaves"
    );
    view.absorb(&ViewReport::Order(CoreOutput::Done {
        order: OrderId(1),
        terminal: Terminal::Cancelled(CancelReason::Requested),
    }));
    assert_eq!(view.own_at(series, Side::Buy, Ticks(104)), Lots(0), "done");
    // A rejected New never counts, even if an Accepted of its id came.
    let q = OptionsAction::new(OptionsKind::BidOnly, Lane::Option(1), 1, 0, 2);
    let info = view.map(&cfg, &feed, &q, T, MAX_COMMANDS).expect("maps");
    let other = view.slots(&cfg).expect("slots")[1].expect("slot 1");
    let cl = info
        .commands
        .iter()
        .find_map(|c| match c {
            AgentCommand::New {
                cl_ord_id: Some(cl),
                ..
            } => Some(*cl),
            _ => None,
        })
        .expect("a new");
    view.absorb(&ViewReport::Order(CoreOutput::Rejected {
        owner: Owner::Agent(AGENT),
        cl_ord_id: cl,
        reason: RejectReason::NotActive,
    }));
    view.absorb(&ViewReport::Order(CoreOutput::Accepted {
        order: OrderId(99),
        owner: Owner::Agent(AGENT),
        cl_ord_id: cl,
        instrument: other,
        limit: Ticks(103),
        side: xynthex_core::orders::Side::Buy,
        qty: xynthex_types::Lots(1),
        display: None,
    }));
    assert_eq!(
        view.own_at(other, Side::Buy, Ticks(103)),
        Lots(0),
        "rejected"
    );
}
