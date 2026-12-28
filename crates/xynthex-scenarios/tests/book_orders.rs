//! ADR 0032: the queues the hub derives from the committed outputs are the
//! books' own, order by order, under a random flow of new orders, icebergs,
//! replaces and cancels, with every self-trade prevention mode, on a linear
//! book and on an option leaf.

use orderbook_rs::STPMode;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderEntry, OrderFlags, OrderKind, Owner, ReplaceOrder,
    Side, Tif,
};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::router::Router;
use xynthex_gateway::queues::Queues;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, Seq, SimDuration,
    SimTime, Ticks, ValidatedSpec,
};

const BOOK: InstrumentId = InstrumentId(0);
const EXPIRY_MS: u64 = 1_900_000_000_000;

fn spec(kind: InstrumentKind) -> ValidatedSpec {
    let dated = matches!(kind, InstrumentKind::Option { .. }).then(|| DatedTerms {
        expiry: SimTime::from_millis(EXPIRY_MS).unwrap(),
        listing_time: SimTime::from_millis(0).unwrap(),
        settlement_window: SimDuration::from_millis(3_600_000).unwrap(),
        date_key: None,
    });
    let mut spec = InstrumentSpec {
        id: BOOK,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: Decimal::new(1, 2),
        lot: Decimal::new(1, 3),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

/// A small generator (splitmix64), so a failure repeats.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

fn command(rng: &mut Rng, cl: u64, live: &[OrderEntry]) -> OrderCommand {
    let picked =
        (!live.is_empty()).then(|| live[usize::try_from(rng.below(live.len() as u64)).unwrap()]);
    let price = Ticks(u128::from(96 + rng.below(9)));
    match (rng.below(12), picked) {
        (0, Some(e)) => OrderCommand::Cancel(CancelOrder {
            owner: e.owner,
            order: e.id,
        }),
        (1..=3, Some(e)) => OrderCommand::Replace(ReplaceOrder {
            owner: e.owner,
            order: e.id,
            price: if rng.below(2) == 0 { e.limit } else { price },
            qty: Lots(1 + rng.below(12)),
        }),
        _ => {
            let owner = u32::try_from(rng.below(3)).unwrap();
            let qty = 1 + rng.below(12);
            let tif = [Tif::Gtc, Tif::Gtc, Tif::Gtc, Tif::Ioc, Tif::Fok]
                [usize::try_from(rng.below(5)).unwrap()];
            let kind = if rng.below(8) == 0 {
                OrderKind::Market
            } else {
                OrderKind::Limit { price, tif }
            };
            let mut flags = OrderFlags::NONE;
            if matches!(kind, OrderKind::Limit { tif: Tif::Gtc, .. }) && rng.below(2) == 0 {
                flags.display = Some(Lots(1 + rng.below(qty)));
            }
            OrderCommand::New(NewOrder {
                flags,
                owner: Owner::Agent(AgentId(owner)),
                account: AccountId(owner),
                cl_ord_id: ClOrdId(cl),
                instrument: BOOK,
                side: if rng.below(2) == 0 {
                    Side::Buy
                } else {
                    Side::Sell
                },
                qty: Lots(qty),
                kind,
            })
        }
    }
}

#[test]
fn the_derived_queues_are_the_books_own() {
    let kinds = [
        InstrumentKind::Spot,
        InstrumentKind::Option {
            strike: 50_000,
            right: OptionRight::Call,
        },
    ];
    let modes = [
        STPMode::None,
        STPMode::CancelTaker,
        STPMode::CancelMaker,
        STPMode::CancelBoth,
    ];
    let (mut levels, mut refills) = (0_u32, 0_u32);
    for (n, (kind, stp)) in kinds
        .into_iter()
        .flat_map(|k| modes.map(|m| (k, m)))
        .enumerate()
    {
        let (clock, mut setter) = SimBookClock::pair();
        let mut router = Router::new(clock, Uuid::from_u128(7), true);
        router.list(spec(kind), Ticks(5), stp).unwrap();
        let mut ex = Exchange::new(router, AdmitAll);
        let mut queues = Queues::default();
        let mut rng = Rng(n as u64);
        for seq in 1..=3_000_u64 {
            let live: Vec<OrderEntry> = ex.table().iter().copied().collect();
            let at = SimTime::from_millis(seq).unwrap();
            setter.set(at).unwrap();
            let c = command(&mut rng, seq, &live);
            let out = ex.apply(Seq(seq), at, &CoreInput::Order(c));
            assert!(!out.iter().any(CoreOutput::is_fatal), "{out:?}");
            for o in &out {
                let Some(got) = queues.apply(o) else { continue };
                let CoreOutput::Level(d) = o else {
                    panic!("a queue without its level")
                };
                let want: Vec<(OrderId, Lots)> = ex
                    .router()
                    .slot(BOOK)
                    .unwrap()
                    .book
                    .queue()
                    .unwrap()
                    .into_iter()
                    .filter(|r| r.side == d.side && r.price == d.price)
                    .inspect(|r| refills += u32::from(r.hidden.0 > 0))
                    .map(|r| (r.id, r.visible))
                    .collect();
                let got: Vec<(OrderId, Lots)> = got.iter().map(|q| (q.order, q.qty)).collect();
                assert_eq!(got, want, "{kind:?} {stp:?} input {seq}: {c:?}");
                levels += 1;
            }
        }
    }
    assert!(levels > 10_000 && refills > 1_000, "{levels} {refills}");
}
