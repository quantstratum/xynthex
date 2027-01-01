//! The linear market makers (XM3-15): one per linear book, quote presence,
//! a roll, venue cancels and position changes, and a golden command
//! sequence on both CI targets; and what a book with several makers adds:
//! sizes growing with the level, a requote threshold, the refill after a
//! fill and the requote in two passes.

use xynthex_agents::linear_mm::{
    LinearBook, LinearMarketMaker, LinearMmConfig, LinearMmConfigError, LmmEvent,
};
use xynthex_agents::market_maker::{Ladder, Pass};
use xynthex_core::orders::{OrderCommand, OrderKind, Owner, Side};
use xynthex_core::outputs::{CancelReason, CoreOutput, RejectReason, Terminal};
use xynthex_driver::agent::{Agent, AgentApi, AgentArrival, AgentSlot, ArrivalSink};
use xynthex_driver::scheduler::{EventQueue, OrderKey, ScheduleError};
use xynthex_tape::manifest::Tier;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, DatedTerms, Decimal, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, SimDuration, SimTime,
    ValidatedSpec,
};

struct Sink {
    queue: EventQueue<(), AgentArrival, ()>,
    sent: Vec<OrderCommand>,
}

impl ArrivalSink<AgentArrival> for Sink {
    fn now(&self) -> SimTime {
        SimTime(0)
    }
    fn push_arrival(&mut self, t: SimTime, a: AgentArrival) -> Result<OrderKey, ScheduleError> {
        self.sent.push(a.command);
        self.queue.push_arrival(t, a)
    }
}

fn config(book: LinearBook) -> LinearMmConfig {
    LinearMmConfig {
        book,
        size: Lots(2),
        half_spread: Decimal::new(1, 2),
        skew: Decimal::new(1, 2),
        limit: 4,
    }
}

fn spec(id: u32, kind: InstrumentKind, expiry_s: u64) -> ValidatedSpec {
    let dated = kind.is_dated().then(|| DatedTerms {
        expiry: SimTime::from_millis(expiry_s * 1_000).unwrap(),
        listing_time: SimTime(0),
        settlement_window: SimDuration::from_millis(4_000).unwrap(),
        date_key: None,
    });
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: Decimal::new(1, 2),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

const SPOT: u32 = 0;
const PERP: u32 = 1;
/// Futures 2 to 6, expiring at days 1 to 5.
const DAY: u64 = 86_400;

/// The listing at `t_0`: spot, perp, 5 futures and one option.
fn listing() -> Vec<ValidatedSpec> {
    let mut v = vec![
        spec(SPOT, InstrumentKind::Spot, 0),
        spec(PERP, InstrumentKind::Perpetual, 0),
    ];
    // Listed out of expiry order: the rank follows the expiry, not the id.
    for (id, day) in [(2, 3), (3, 1), (4, 5), (5, 2), (6, 4)] {
        v.push(spec(id, InstrumentKind::Future, day * DAY));
    }
    v.push(spec(
        7,
        InstrumentKind::Option {
            strike: 100,
            right: OptionRight::Call,
        },
        DAY,
    ));
    v
}

struct Run {
    mm: LinearMarketMaker,
    slot: AgentSlot,
    sink: Sink,
}

fn run(book: LinearBook) -> Run {
    let mm = LinearMarketMaker::new(config(book));
    let slot = AgentSlot::new(AgentId(1), AccountId(1), mm.descriptor(), SimDuration(1));
    Run {
        mm,
        slot,
        sink: Sink {
            queue: EventQueue::new(),
            sent: Vec::new(),
        },
    }
}

impl Run {
    fn send(&mut self, event: &LmmEvent) -> Vec<OrderCommand> {
        let before = self.sink.sent.len();
        let mut api = AgentApi::new(&mut self.slot, &mut self.sink);
        self.mm.on_event(&mut api, event);
        self.sink.sent[before..].to_vec()
    }
    fn list(&mut self, specs: &[ValidatedSpec]) {
        for s in specs {
            assert!(self.send(&LmmEvent::Listed(s.clone())).is_empty());
        }
    }
    fn mark(&mut self, instrument: u32, value: &str) -> Vec<OrderCommand> {
        self.send(&LmmEvent::Mark {
            instrument: InstrumentId(instrument),
            value: value.parse().unwrap(),
        })
    }
    /// Acknowledges every new order in `sent`, numbering orders from `next`.
    fn accept_all(&mut self, sent: &[OrderCommand], next: &mut u64) {
        for c in sent {
            if let OrderCommand::New(o) = c {
                let OrderKind::Limit { price, .. } = o.kind else {
                    panic!("a market maker sends limits");
                };
                *next += 1;
                self.send(&LmmEvent::Report(CoreOutput::Accepted {
                    order: OrderId(*next),
                    owner: Owner::Agent(AgentId(1)),
                    cl_ord_id: o.cl_ord_id,
                    instrument: o.instrument,
                    limit: price,
                    side: xynthex_core::orders::Side::Buy,
                    qty: xynthex_types::Lots(1),
                    display: None,
                }));
            }
        }
    }
}

fn shape(c: &OrderCommand) -> String {
    match c {
        OrderCommand::New(o) => match o.kind {
            OrderKind::Limit { price, .. } => {
                format!(
                    "new {} {:?} {}x{}",
                    o.instrument.0, o.side, o.qty.0, price.0
                )
            }
            OrderKind::Market => format!("market {}", o.instrument.0),
        },
        OrderCommand::Replace(r) => format!("replace {} {}x{}", r.order.0, r.qty.0, r.price.0),
        OrderCommand::Cancel(c) => format!("cancel {}", c.order.0),
        OrderCommand::MassCancel(_) => "mass cancel".to_owned(),
    }
}

#[test]
fn it_is_cross_platform() {
    assert_eq!(
        run(LinearBook::Spot).mm.descriptor().tier,
        Tier::CrossPlatform
    );
}

#[test]
fn the_config_is_validated() {
    let ok = config(LinearBook::Spot);
    assert_eq!(ok.validate(), Ok(()));
    let cases = [
        (
            LinearMmConfig {
                size: Lots(0),
                ..ok
            },
            LinearMmConfigError::ZeroSize,
        ),
        (
            LinearMmConfig { limit: 1, ..ok },
            LinearMmConfigError::LimitBelowSize,
        ),
        (
            LinearMmConfig {
                half_spread: Decimal::ZERO,
                ..ok
            },
            LinearMmConfigError::HalfSpread,
        ),
        (
            LinearMmConfig {
                half_spread: Decimal::ONE,
                ..ok
            },
            LinearMmConfigError::HalfSpread,
        ),
        (
            LinearMmConfig {
                skew: Decimal::new(-1, 2),
                ..ok
            },
            LinearMmConfigError::Skew,
        ),
    ];
    for (c, e) in cases {
        assert_eq!(c.validate(), Err(e));
    }
}

/// CORE 14 B4: 7 linear makers, each on its own book, none on the option.
#[test]
fn there_is_one_maker_per_linear_book() {
    let configs = config(LinearBook::Spot).per_book(5);
    assert_eq!(configs.len(), 7);
    let mut targets = Vec::new();
    for c in &configs {
        let mut r = run(c.book);
        r.list(&listing());
        let target = r.mm.target().expect("every book is listed");
        // It quotes its own book only.
        for id in 0..8 {
            let sent = r.mark(id, "100");
            if InstrumentId(id) == target {
                assert_eq!(
                    sent.iter().map(shape).collect::<Vec<_>>(),
                    [
                        format!("new {id} Buy 2x9900"),
                        format!("new {id} Sell 2x10100")
                    ]
                );
            } else {
                assert!(sent.is_empty(), "{:?} quoted {id}", c.book);
            }
        }
        targets.push(target.0);
    }
    // Spot, perp, then the futures by expiry: days 1 to 5 are ids 3, 5, 2, 6, 4.
    assert_eq!(targets, [0, 1, 3, 5, 2, 6, 4]);
}

/// Section 6.1: both sides are present at every mark once the first quotes
/// are acknowledged, across moves.
#[test]
fn both_sides_stay_present_across_marks() {
    let mut r = run(LinearBook::Perpetual);
    r.list(&listing());
    let mut next = 0;
    let marks = ["100", "100.5", "99", "99", "101.25", "100"];
    for m in marks {
        let sent = r.mark(PERP, m);
        r.accept_all(&sent, &mut next);
        assert_eq!(r.mm.sides(), (true, true), "at mark {m}");
    }
}

/// A roll: the nearest future expires and only its maker moves, to the
/// replacement, after the replacement's listing. The other makers keep their
/// instrument, quotes and positions.
#[test]
fn it_survives_a_roll() {
    let mut makers: Vec<Run> = (0..5)
        .map(|rank| {
            let mut r = run(LinearBook::Future { rank });
            r.list(&listing());
            r
        })
        .collect();
    let before: Vec<u32> = makers.iter().map(|r| r.mm.target().unwrap().0).collect();
    assert_eq!(before, [3, 5, 2, 6, 4]);
    for r in &mut makers {
        let t = r.mm.target().unwrap().0;
        let mut next = 0;
        let sent = r.mark(t, "100");
        r.accept_all(&sent, &mut next);
    }
    // Rank 1 holds a position in id 5, which keeps trading.
    makers[1].send(&LmmEvent::Report(adl(5, 2)));
    // Id 3 settles: the venue mass cancels its orders, then the expiry.
    for order in [1, 2] {
        makers[0].send(&LmmEvent::Report(CoreOutput::Done {
            order: OrderId(order),
            terminal: Terminal::Cancelled(CancelReason::MassCancel),
        }));
    }
    for r in &mut makers {
        assert!(r.send(&LmmEvent::Expired(InstrumentId(3))).is_empty());
    }
    let after: Vec<Option<u32>> = makers.iter().map(|r| r.mm.target().map(|i| i.0)).collect();
    assert_eq!(after, [None, Some(5), Some(2), Some(6), Some(4)]);
    for r in &makers[1..] {
        assert_eq!(r.mm.sides(), (true, true));
    }
    assert_eq!(makers[1].mm.position(InstrumentId(5)), 2);
    // Unchanged marks send nothing: no churn on the makers that stay.
    for (r, id) in makers[2..].iter_mut().zip([2, 6, 4]) {
        assert!(r.mark(id, "100").is_empty());
    }
    // A mark of the replacement before its listing is ignored.
    assert!(makers[0].mark(8, "100").is_empty());
    let replacement = spec(8, InstrumentKind::Future, 6 * DAY);
    for r in &mut makers {
        assert!(r.send(&LmmEvent::Listed(replacement.clone())).is_empty());
    }
    let after: Vec<Option<u32>> = makers.iter().map(|r| r.mm.target().map(|i| i.0)).collect();
    assert_eq!(after, [Some(8), Some(5), Some(2), Some(6), Some(4)]);
    assert_eq!(
        makers[0]
            .mark(8, "100")
            .iter()
            .map(shape)
            .collect::<Vec<_>>(),
        ["new 8 Buy 2x9900", "new 8 Sell 2x10100"]
    );
}

/// A quote still pending at expiry cannot rest as an orphan: the maker
/// sends nothing for the expired instrument, and the venue's answer to the
/// order in flight (a rejection) changes nothing.
#[test]
fn a_pending_quote_at_expiry_leaves_no_orphan() {
    let mut r = run(LinearBook::Future { rank: 0 });
    r.list(&listing());
    let sent = r.mark(3, "100");
    assert_eq!(sent.len(), 2);
    assert!(r.send(&LmmEvent::Expired(InstrumentId(3))).is_empty());
    assert_eq!(r.mm.target(), None);
    assert_eq!(r.mm.sides(), (false, false));
    for c in &sent {
        let OrderCommand::New(o) = c else {
            panic!("new orders")
        };
        let reply = r.send(&LmmEvent::Report(CoreOutput::Rejected {
            cl_ord_id: o.cl_ord_id,
            owner: Owner::Agent(AgentId(1)),
            reason: RejectReason::NotActive,
        }));
        assert!(reply.is_empty());
    }
    assert!(r.mark(3, "100").is_empty());
}

/// A future without dated terms cannot be ranked. `InstrumentSpec::validate`
/// refuses it, so no `ValidatedSpec` of an undated future reaches the
/// maker; the maker refuses one anyway (`refused`).
#[test]
fn a_future_without_dated_terms_never_reaches_the_maker() {
    let mut undated = spec(9, InstrumentKind::Spot, 0).spec().clone();
    undated.kind = InstrumentKind::Future;
    assert!(undated.validate(CashQuantum::MICRO).is_err());
    assert_eq!(run(LinearBook::Future { rank: 0 }).mm.refused(), 0);
}

/// A position change for an instrument it does not quote is a no-op.
#[test]
fn a_position_change_elsewhere_is_ignored() {
    let mut r = run(LinearBook::Spot);
    r.list(&listing());
    r.send(&LmmEvent::Report(adl(PERP, 3)));
    assert_eq!(r.mm.position(InstrumentId(PERP)), 0);
}

/// A venue cancel it did not ask for (a mass cancel here; the
/// `AutoDeleverage` cancel of ADR 0014 takes the same path) frees the side,
/// and the next mark quotes it again.
#[test]
fn a_venue_cancel_is_requoted() {
    let mut r = run(LinearBook::Spot);
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    r.accept_all(&sent, &mut next);
    r.send(&LmmEvent::Report(CoreOutput::Done {
        order: OrderId(1),
        terminal: Terminal::Cancelled(CancelReason::MassCancel),
    }));
    assert_eq!(r.mm.sides(), (false, true));
    assert_eq!(
        r.mark(SPOT, "100").iter().map(shape).collect::<Vec<_>>(),
        ["new 0 Buy 2x9900"]
    );
}

/// A position change without one of its fills (the `AdlClose` of ADR 0014
/// takes this path) moves the skew and the limit at the next mark.
#[test]
fn a_venue_position_change_is_requoted() {
    let mut r = run(LinearBook::Future { rank: 0 });
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(3, "100");
    r.accept_all(&sent, &mut next);
    r.send(&LmmEvent::Report(adl(3, 4)));
    assert_eq!(r.mm.position(InstrumentId(3)), 4);
    // At the limit it stops bidding and skews the ask down by 1%.
    assert_eq!(
        r.mark(3, "100").iter().map(shape).collect::<Vec<_>>(),
        ["cancel 1", "replace 2 2x10000"]
    );
}

/// The golden command sequence of a fixed run, the same on both targets.
#[test]
fn the_command_sequence_is_golden() {
    let mut r = run(LinearBook::Future { rank: 1 });
    r.list(&listing());
    let mut next = 0;
    let mut all = Vec::new();
    for m in ["100", "100.37", "99.81", "102"] {
        let sent = r.mark(5, m);
        r.accept_all(&sent, &mut next);
        let replaced: Vec<_> = sent
            .iter()
            .filter_map(|c| match c {
                OrderCommand::Replace(x) => Some(*x),
                _ => None,
            })
            .collect();
        for x in replaced {
            r.send(&LmmEvent::Report(CoreOutput::Replaced {
                order: x.order,
                price: x.price,
                qty: x.qty,
                owner: Owner::Agent(AgentId(1)),
            }));
        }
        all.extend(sent.iter().map(shape));
    }
    assert_eq!(
        all,
        [
            "new 5 Buy 2x9900",
            "new 5 Sell 2x10100",
            "replace 2 2x10138",
            "replace 1 2x9936",
            "replace 1 2x9881",
            "replace 2 2x10081",
            "replace 2 2x10302",
            "replace 1 2x10098",
        ]
    );
}

/// XM3-16b: a ladder of 2 levels, 10 ticks apart; it follows the mark and
/// moves the leading side first, level by level.
#[test]
fn a_ladder_rests_depth_on_its_book() {
    let mut r = run(LinearBook::Spot);
    r.mm = LinearMarketMaker::new(config(LinearBook::Spot)).with_ladder(Ladder {
        levels: 2,
        step: 10,
    });
    assert_eq!(
        r.mm.ladder(),
        Ladder {
            levels: 2,
            step: 10
        }
    );
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    assert_eq!(
        sent.iter().map(shape).collect::<Vec<_>>(),
        [
            "new 0 Buy 2x9900",
            "new 0 Buy 2x9890",
            "new 0 Sell 2x10100",
            "new 0 Sell 2x10110"
        ]
    );
    r.accept_all(&sent, &mut next);
    assert_eq!(r.mm.depth(), (2, 2));
    assert_eq!(
        r.mark(SPOT, "101").iter().map(shape).collect::<Vec<_>>(),
        [
            "replace 3 2x10201",
            "replace 4 2x10211",
            "replace 1 2x9999",
            "replace 2 2x9989"
        ]
    );
}

/// XM3-16b: the default ladder is one level a side.
#[test]
fn the_default_ladder_is_one_level() {
    let r = run(LinearBook::Spot);
    assert_eq!(r.mm.ladder(), Ladder::ONE);
}

/// An ADL close of the maker's account to `position` in `instrument`.
fn adl(instrument: u32, position: i64) -> CoreOutput {
    CoreOutput::AdlClose(xynthex_core::outputs::AdlFill {
        exec: xynthex_types::ExecId {
            seq: xynthex_types::Seq(1),
            index: 0,
        },
        account: xynthex_types::AccountId(1),
        instrument: InstrumentId(instrument),
        lots: xynthex_types::Lots(1),
        position,
        cash: 0,
        at_mark: false,
    })
}

/// A fill of the whole of order `order` of the maker's account, then its
/// `Done`.
fn filled(r: &mut Run, order: u64, instrument: u32, side: Side, qty: u64) -> Vec<OrderCommand> {
    let mut sent = r.send(&LmmEvent::Report(CoreOutput::Fill(
        xynthex_core::outputs::Fill {
            exec: xynthex_types::ExecId {
                seq: xynthex_types::Seq(1),
                index: 0,
            },
            trade: xynthex_types::TradeId(order),
            order: OrderId(order),
            account: AccountId(1),
            instrument: InstrumentId(instrument),
            side,
            liquidity: xynthex_core::outputs::Liquidity::Maker,
            price: xynthex_types::Ticks(1),
            qty: Lots(qty),
            leaves: Lots(0),
            fee: 0,
            leg: None,
        },
    )));
    sent.extend(r.send(&LmmEvent::Report(CoreOutput::Done {
        order: OrderId(order),
        terminal: Terminal::Filled,
    })));
    sent
}

/// With a size step each level rests more than the one before, and the
/// inventory limit counts the lots of the levels up to it: at a position
/// that leaves room for the first level only, the others are cancelled.
#[test]
fn a_size_step_grows_the_levels_away_from_the_mark() {
    let mut r = run(LinearBook::Spot);
    r.mm = LinearMarketMaker::new(LinearMmConfig {
        limit: 20,
        ..config(LinearBook::Spot)
    })
    .with_ladder(Ladder {
        levels: 3,
        step: 10,
    })
    .with_size_step(3);
    assert_eq!(
        [r.mm.lots_at(0), r.mm.lots_at(1), r.mm.lots_at(2)],
        [Lots(2), Lots(5), Lots(8)]
    );
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    assert_eq!(
        sent.iter().map(shape).collect::<Vec<_>>(),
        [
            "new 0 Buy 2x9900",
            "new 0 Buy 5x9890",
            "new 0 Buy 8x9880",
            "new 0 Sell 2x10100",
            "new 0 Sell 5x10110",
            "new 0 Sell 8x10120"
        ]
    );
    r.accept_all(&sent, &mut next);
    // Long 14 of a limit of 20: one more level of 2 fits (16), the second
    // (2 + 5) does not. The skew moves both sides down by 0.7 %.
    r.send(&LmmEvent::Report(adl(SPOT, 14)));
    assert_eq!(
        r.mark(SPOT, "100").iter().map(shape).collect::<Vec<_>>(),
        [
            "replace 1 2x9830",
            "cancel 2",
            "cancel 3",
            "replace 4 2x10030",
            "replace 5 5x10040",
            "replace 6 8x10050"
        ]
    );
}

/// With a requote threshold the quotes stay around the mark of the last
/// requote (the anchor) until a mark is that fraction away from it.
#[test]
fn a_requote_threshold_keeps_the_quotes_until_the_mark_moves_past_it() {
    let mut r = run(LinearBook::Spot);
    r.mm = LinearMarketMaker::new(config(LinearBook::Spot)).with_requote_move(Decimal::new(5, 3));
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    r.accept_all(&sent, &mut next);
    assert_eq!(r.mm.anchor(), Some(Decimal::from(100)));
    // 0.4 % away: below the threshold of 0.5 %, nothing moves.
    assert!(r.mark(SPOT, "100.4").is_empty());
    assert!(r.mark(SPOT, "99.6").is_empty());
    assert_eq!(r.mm.anchor(), Some(Decimal::from(100)));
    // 0.5 % away: the quotes move there, the leading side first.
    assert_eq!(
        r.mark(SPOT, "100.5").iter().map(shape).collect::<Vec<_>>(),
        ["replace 2 2x10151", "replace 1 2x9949"]
    );
    assert_eq!(r.mm.anchor(), Some("100.5".parse().unwrap()));
}

/// ADR 0035: it quotes around the mark, the fair price, or between them by its
/// weight, and around the mark where there is no fair price.
#[test]
fn a_maker_quotes_between_the_mark_and_the_fair_price_by_its_weight() {
    let of = |weight: &str| {
        LinearMarketMaker::new(config(LinearBook::Perpetual))
            .with_fair_weight(weight.parse().unwrap())
    };
    let (mark, fair) = (Decimal::from(102), Some(Decimal::from(100)));
    for (weight, price) in [("0", "102"), ("0.25", "101.5"), ("1", "100")] {
        let want: Decimal = price.parse().unwrap();
        assert_eq!(of(weight).around(mark, fair), want, "{weight}");
        assert_eq!(of(weight).around(mark, None), mark, "{weight}");
    }
}

/// ADR 0035: past its limit a maker goes on buying for the lots it takes past
/// it, at the prices of the limit; without them it stops there.
#[test]
fn a_maker_takes_lots_past_its_limit_at_the_skew_of_the_limit() {
    let at = |past: u64, position: i64| {
        let mut r = run(LinearBook::Spot);
        r.mm = LinearMarketMaker::new(config(LinearBook::Spot)).with_past_limit(past);
        r.list(&listing());
        let side = if position < 0 { Side::Sell } else { Side::Buy };
        filled(&mut r, 99, SPOT, side, position.unsigned_abs());
        r.mark(SPOT, "100").iter().map(shape).collect::<Vec<_>>()
    };
    // Halfway to the limit of 4 both lean by 0.5 %.
    for past in [0, 4] {
        assert_eq!(at(past, 2), ["new 0 Buy 2x9850", "new 0 Sell 2x10050"]);
    }
    assert_eq!(at(0, 4), ["new 0 Sell 2x10000"]);
    for position in [4, 6] {
        let both = ["new 0 Buy 2x9800", "new 0 Sell 2x10000"];
        assert_eq!(at(4, position), both, "{position}");
    }
    assert_eq!(at(4, 8), ["new 0 Sell 2x10000"]);
    assert_eq!(at(4, -8), ["new 0 Buy 2x10000"]);
}

/// With refill on, a fill of its instrument asks the host for one refill,
/// and the refill rests the filled level again around the anchor, at the
/// skew of the new position, with no mark.
#[test]
fn a_fill_asks_for_a_refill_and_the_refill_rests_the_level_again() {
    let mut r = run(LinearBook::Spot);
    r.mm = LinearMarketMaker::new(config(LinearBook::Spot)).with_refill(true);
    r.list(&listing());
    // No anchor yet: a refill has nothing to quote around.
    assert!(r.send(&LmmEvent::Refill).is_empty());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    r.accept_all(&sent, &mut next);
    assert!(!r.mm.take_refill());
    // The fill itself sends nothing: the host arms the refill.
    assert!(filled(&mut r, 1, SPOT, Side::Buy, 2).is_empty());
    assert_eq!(r.mm.sides(), (false, true));
    assert!(r.mm.take_refill());
    assert!(!r.mm.take_refill(), "asked once");
    // Long 2 of a limit of 4: the skew is 0.5 %, both sides step down.
    assert_eq!(
        r.send(&LmmEvent::Refill)
            .iter()
            .map(shape)
            .collect::<Vec<_>>(),
        ["new 0 Buy 2x9850", "replace 2 2x10050"]
    );
    assert_eq!(r.mm.sides(), (true, true));
    // A fill elsewhere is not its instrument's.
    filled(&mut r, 9, PERP, Side::Buy, 2);
    assert!(!r.mm.take_refill());
}

/// Without refill a fill asks for nothing: the level waits for the mark,
/// as every maker before the roster.
#[test]
fn without_refill_a_fill_waits_for_the_mark() {
    let mut r = run(LinearBook::Spot);
    r.list(&listing());
    let mut next = 0;
    let sent = r.mark(SPOT, "100");
    r.accept_all(&sent, &mut next);
    filled(&mut r, 1, SPOT, Side::Buy, 2);
    assert!(!r.mm.take_refill());
    assert_eq!(
        r.mark(SPOT, "100").iter().map(shape).collect::<Vec<_>>(),
        ["new 0 Buy 2x9850", "replace 2 2x10050"]
    );
}

/// The two passes of a mark send together what the mark sends, the leading
/// side in the first: the asks when the quotes rise, the bids when they
/// fall.
#[test]
fn the_two_passes_of_a_mark_send_what_the_mark_sends() {
    for (value, lead, follow) in [
        ("101", "replace 2 2x10201", "replace 1 2x9999"),
        ("99", "replace 1 2x9801", "replace 2 2x9999"),
    ] {
        let mut one = run(LinearBook::Spot);
        let mut two = run(LinearBook::Spot);
        for r in [&mut one, &mut two] {
            r.list(&listing());
            let mut next = 0;
            let sent = r.mark(SPOT, "100");
            r.accept_all(&sent, &mut next);
        }
        let pass = |r: &mut Run, pass| {
            r.send(&LmmEvent::MarkPass {
                instrument: InstrumentId(SPOT),
                value: value.parse().unwrap(),
                pass,
            })
            .iter()
            .map(shape)
            .collect::<Vec<_>>()
        };
        let first = pass(&mut two, Pass::Lead);
        let second = pass(&mut two, Pass::Follow);
        assert_eq!(first, [lead], "{value}");
        assert_eq!(second, [follow], "{value}");
        let whole: Vec<String> = one.mark(SPOT, value).iter().map(shape).collect();
        assert_eq!(whole, [first, second].concat(), "{value}");
    }
}
