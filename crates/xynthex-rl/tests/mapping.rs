//! ADR 0016 section 9 test 8: the action mapping. The drop rule reports
//! what it drops, the pending rule sends no second `New`, and remembered
//! cancels are issued, kept when dropped and voided by a later quote. (That
//! the drop rule never fires in the gate profile is checked on every step of
//! the episodes of `tests/env.rs`.)

use market_maker_rs::rl::InstrumentAction;
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_driver::agent::AgentCommand;
use xynthex_driver::feed::{Conflation, Feed, FeedMessage, LatencyModel, Top};
use xynthex_rl::account::AccountView;
use xynthex_rl::{Profile, gate_profile};
use xynthex_scenarios::lockstep::Report;
use xynthex_scenarios::rm2::{FUT_ID, PERP_ID};
use xynthex_types::{AgentId, Lots, OrderId, SimDuration, Ticks};

const AGENT: AgentId = AgentId(2);

fn setup() -> (Profile, AccountView, Feed) {
    let profile = gate_profile(20).expect("gate");
    let view = AccountView::new(AGENT, &profile);
    let mut feed = Feed::new(
        1,
        [FUT_ID, PERP_ID],
        Conflation::EveryDelta,
        LatencyModel::Fixed(SimDuration(1)),
        0,
    )
    .expect("feed");
    feed.deliver(&FeedMessage::Tops(vec![
        Top {
            instrument: FUT_ID,
            bid: Some((Ticks(9_990), Lots(100))),
            ask: Some((Ticks(10_010), Lots(100))),
        },
        Top {
            instrument: PERP_ID,
            bid: Some((Ticks(9_995), Lots(5))),
            ask: Some((Ticks(10_005), Lots(5))),
        },
    ]));
    (profile, view, feed)
}

fn action(profile: &Profile, heads: [usize; 7]) -> InstrumentAction {
    profile.spec().decode_action(&heads).expect("in the space")
}

const QUOTE: [usize; 7] = [1, 0, 1, 1, 0, 0, 0];
const CANCEL: [usize; 7] = [6, 0, 0, 0, 0, 0, 0];
const HOLD: [usize; 7] = [0, 0, 0, 0, 0, 0, 0];

fn accepted(view: &mut AccountView, commands: &[AgentCommand], first: u64) -> Vec<OrderId> {
    let mut ids = Vec::new();
    for (n, c) in commands.iter().enumerate() {
        if let AgentCommand::New {
            cl_ord_id: Some(cl),
            instrument,
            ..
        } = c
        {
            let order = OrderId(first + u64::try_from(n).expect("u64"));
            view.absorb(&Report::Order(CoreOutput::Accepted {
                order,
                owner: Owner::Agent(AGENT),
                cl_ord_id: *cl,
                instrument: *instrument,
                limit: Ticks(1),
                side: xynthex_core::orders::Side::Buy,
                qty: xynthex_types::Lots(1),
                display: None,
            }));
            ids.push(order);
        }
    }
    ids
}

#[test]
fn a_quote_sends_a_new_per_side_at_the_mid_offsets() {
    let (profile, mut view, feed) = setup();
    let info = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    // Mid 10_000 ticks; offset index 1 is 5 ticks, counted from the mid.
    let prices: Vec<(Side, Ticks)> = info
        .commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::New {
                side,
                kind: xynthex_core::orders::OrderKind::Limit { price, .. },
                ..
            } => Some((*side, *price)),
            _ => None,
        })
        .collect();
    assert_eq!(
        prices,
        vec![(Side::Buy, Ticks(9_995)), (Side::Sell, Ticks(10_005))],
        "bid before ask"
    );
    assert_eq!(info.dropped, 0);
}

#[test]
fn a_pending_side_gets_no_second_new() {
    let (profile, mut view, feed) = setup();
    let first = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    assert_eq!(first.commands.len(), 2);
    let again = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    assert!(again.commands.is_empty(), "{:?}", again.commands);
    // Once accepted, a quote replaces.
    accepted(&mut view, &first.commands, 10);
    let replace = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    assert!(
        replace
            .commands
            .iter()
            .all(|c| matches!(c, AgentCommand::Replace { .. }))
            && replace.commands.len() == 2
    );
}

#[test]
fn a_remembered_cancel_is_issued_after_its_accepted_report() {
    let (profile, mut view, feed) = setup();
    let quote = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    let cancel = view.map(&profile, &feed, &action(&profile, CANCEL), 3);
    assert!(cancel.commands.is_empty(), "no OrderId yet: remembered");
    let ids = accepted(&mut view, &quote.commands, 20);
    let hold = view.map(&profile, &feed, &action(&profile, HOLD), 3);
    let cancelled: Vec<OrderId> = hold
        .commands
        .iter()
        .filter_map(|c| match c {
            AgentCommand::Cancel { order } => Some(*order),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, ids);
    let after = view.map(&profile, &feed, &action(&profile, HOLD), 3);
    assert!(after.commands.is_empty(), "issued once");
}

#[test]
fn a_dropped_remembered_cancel_stays_remembered() {
    let (profile, mut view, feed) = setup();
    let quote = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    view.map(&profile, &feed, &action(&profile, CANCEL), 3);
    let ids = accepted(&mut view, &quote.commands, 30);
    // A forced limit of one command a decision.
    let first = view.map(&profile, &feed, &action(&profile, HOLD), 1);
    assert_eq!(first.commands.len(), 1);
    assert_eq!(first.dropped, 1, "the drop is reported");
    let second = view.map(&profile, &feed, &action(&profile, HOLD), 1);
    assert_eq!(second.commands.len(), 1);
    assert_eq!(second.dropped, 0);
    let all: Vec<AgentCommand> = first.commands.into_iter().chain(second.commands).collect();
    assert_eq!(
        all,
        ids.iter()
            .map(|order| AgentCommand::Cancel { order: *order })
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_later_quote_voids_a_remembered_cancel() {
    let (profile, mut view, feed) = setup();
    let quote = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    view.map(&profile, &feed, &action(&profile, CANCEL), 3);
    let again = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    assert!(again.commands.is_empty(), "pending: no second New");
    accepted(&mut view, &quote.commands, 40);
    let hold = view.map(&profile, &feed, &action(&profile, HOLD), 3);
    assert!(
        hold.commands.is_empty(),
        "the order rests; no cancel is sent"
    );
}

#[test]
fn the_drop_rule_drops_news_before_replaces_before_cancels() {
    let (profile, mut view, feed) = setup();
    // Resting bid and ask, then a one sided bid: cancel the ask, replace the
    // bid. Under a limit of one, the replace is dropped and the cancel sent.
    let quote = view.map(&profile, &feed, &action(&profile, QUOTE), 3);
    let ids = accepted(&mut view, &quote.commands, 50);
    let one_sided = view.map(&profile, &feed, &action(&profile, [2, 0, 1, 0, 0, 0, 0]), 1);
    assert_eq!(one_sided.dropped, 1);
    assert_eq!(
        one_sided.commands,
        vec![AgentCommand::Cancel { order: ids[1] }]
    );
    // A hedge with no known position sends nothing and says so.
    let hedge = view.map(&profile, &feed, &action(&profile, [4, 1, 0, 0, 0, 0, 0]), 3);
    assert!(hedge.skipped_hedge && hedge.commands.is_empty());
}

fn fill(
    view: &mut AccountView,
    instrument: xynthex_types::InstrumentId,
    side: Side,
    price: u128,
    qty: u64,
) {
    view.absorb(&Report::Order(CoreOutput::Fill(
        xynthex_core::outputs::Fill {
            exec: xynthex_types::ExecId {
                seq: xynthex_types::Seq(1),
                index: 0,
            },
            trade: xynthex_types::TradeId(1),
            order: OrderId(99),
            account: xynthex_scenarios::rm2::ARB,
            instrument,
            side,
            liquidity: xynthex_core::outputs::Liquidity::Maker,
            price: Ticks(price),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        },
    )));
}

fn inputs(
    view: &AccountView,
    profile: &Profile,
    feed: &Feed,
) -> Vec<market_maker_rs::backtest::kernel::Observation> {
    view.observations(profile, feed, xynthex_types::SimTime(5), 1)
        .into_iter()
        .map(|(o, _)| o)
        .collect()
}

#[test]
fn a_hedge_never_takes_the_position_past_flat() {
    let (profile, mut view, feed) = setup();
    // Long 10 lots of the future: 0.1 base units. A hedge of 1 perp lot (1
    // base unit) would cross zero, so it is not sent (M4-01).
    fill(&mut view, FUT_ID, Side::Buy, 10_000, 10);
    let hedge = view.map(&profile, &feed, &action(&profile, [4, 1, 0, 0, 0, 0, 0]), 3);
    assert!(hedge.skipped_hedge && hedge.commands.is_empty());
    // Long 200 lots (2 base units): a sell of 1 perp lot at the bid is sent.
    fill(&mut view, FUT_ID, Side::Buy, 10_000, 190);
    let hedge = view.map(&profile, &feed, &action(&profile, [4, 1, 0, 0, 0, 0, 0]), 3);
    assert!(!hedge.skipped_hedge);
    assert!(matches!(
        hedge.commands.as_slice(),
        [AgentCommand::New { instrument, side: Side::Sell, qty: Lots(1), .. }] if *instrument == PERP_ID
    ));
}

#[test]
fn the_average_entry_moves_on_additions_only() {
    let (profile, mut view, feed) = setup();
    fill(&mut view, FUT_ID, Side::Buy, 10_000, 10);
    fill(&mut view, FUT_ID, Side::Buy, 10_100, 30);
    let avg = |v: &AccountView| inputs(v, &profile, &feed)[0].avg_entry;
    // (10 * 100.00 + 30 * 101.00) / 40.
    assert_eq!(avg(&view), rust_decimal::Decimal::new(10_075, 2));
    fill(&mut view, FUT_ID, Side::Sell, 9_000, 25);
    assert_eq!(
        avg(&view),
        rust_decimal::Decimal::new(10_075, 2),
        "a reduction keeps it"
    );
    fill(&mut view, FUT_ID, Side::Sell, 9_500, 20);
    assert_eq!(
        avg(&view),
        rust_decimal::Decimal::new(9_500, 2),
        "a cross resets it"
    );
}

#[test]
fn a_profile_with_an_unmapped_action_is_refused() {
    let gate = gate_profile(20).expect("gate");
    let mut rl = gate.rl().clone();
    rl.config = rl
        .config
        .with_quote_lives(market_maker_rs::rl::QuoteLives::new(&[1_000_000]).expect("lives"));
    assert!(matches!(
        Profile::new(rl, gate.venue().to_vec()),
        Err(xynthex_rl::ProfileError::Unsupported(_))
    ));
}
