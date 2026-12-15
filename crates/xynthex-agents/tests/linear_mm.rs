//! The linear market makers (XM3-15): one per linear book, quote presence,
//! a roll, venue cancels and position changes, and a golden command
//! sequence on both CI targets.

use xynthex_agents::linear_mm::{
    LinearBook, LinearMarketMaker, LinearMmConfig, LinearMmConfigError, LmmEvent,
};
use xynthex_agents::market_maker::Ladder;
use xynthex_core::orders::{OrderCommand, OrderKind, Owner};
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
