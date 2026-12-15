//! The core's outputs do not depend on the hasher seeds of the upstream
//! lookup maps (CORE 2.4 rule 3, the `RandomState` exemption).
//!
//! orderbook-rs and OCOB index orders and symbols in `DashMap`s seeded by
//! std `RandomState`. Each thread draws its own random keys once and every
//! `RandomState::new()` on it derives from them, so books built on two
//! threads have differently seeded maps. The test runs one fixed scenario,
//! on a linear book and on an option leaf with self-trade prevention on,
//! on several threads; it first shows that the threads hash with different
//! keys, then requires every output, ids and order included, to be equal.

use std::collections::BTreeSet;
use std::hash::{BuildHasher, RandomState};
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif,
};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::router::Router;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq, SimDuration, SimTime,
    Ticks,
};

fn spec(id: u32, kind: InstrumentKind, dated: bool) -> xynthex_types::ValidatedSpec {
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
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
        dated: dated.then(|| DatedTerms {
            expiry: SimTime::from_millis(1_900_000_000_000).unwrap(),
            listing_time: SimTime::from_millis(0).unwrap(),
            settlement_window: SimDuration::from_millis(3_600_000).unwrap(),
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

/// A fixed pseudo-random scenario on a spot book and an option leaf: adds
/// of every time in force, market orders, cancels and replaces, from three
/// accounts, with self-trade prevention on both books.
fn scenario() -> Vec<CoreOutput> {
    let (clock, mut setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(42), false);
    router
        .list(
            spec(0, InstrumentKind::Spot, false),
            Ticks(5),
            orderbook_rs::STPMode::CancelMaker,
        )
        .unwrap();
    router
        .list(
            spec(
                1,
                InstrumentKind::Option {
                    strike: 50_000,
                    right: OptionRight::Put,
                },
                true,
            ),
            Ticks(5),
            orderbook_rs::STPMode::CancelBoth,
        )
        .unwrap();
    let mut ex = Exchange::new(router, AdmitAll);
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % n
    };
    let mut out = Vec::new();
    for i in 0..400_u64 {
        let owner = u32::try_from(next(3)).unwrap();
        let instrument = InstrumentId(u32::try_from(next(2)).unwrap());
        let side = if next(2) == 0 { Side::Buy } else { Side::Sell };
        let live: Vec<_> = ex.table().iter().copied().collect();
        let command = match next(10) {
            0..=5 => OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Agent(AgentId(owner)),
                account: AccountId(owner),
                cl_ord_id: ClOrdId(i),
                instrument,
                side,
                qty: Lots(1 + next(5)),
                kind: OrderKind::Limit {
                    price: Ticks(u128::from(96 + next(9))),
                    tif: [Tif::Gtc, Tif::Gtc, Tif::Ioc, Tif::Fok]
                        [usize::try_from(next(4)).unwrap()],
                },
            }),
            6 => OrderCommand::New(NewOrder {
                flags: xynthex_core::orders::OrderFlags::NONE,
                owner: Owner::Agent(AgentId(owner)),
                account: AccountId(owner),
                cl_ord_id: ClOrdId(i),
                instrument,
                side,
                qty: Lots(1 + next(7)),
                kind: OrderKind::Market,
            }),
            7 if !live.is_empty() => {
                let entry = live[usize::try_from(next(live.len() as u64)).unwrap()];
                OrderCommand::Cancel(CancelOrder {
                    owner: entry.owner,
                    order: entry.id,
                })
            }
            _ if !live.is_empty() => {
                let entry = live[usize::try_from(next(live.len() as u64)).unwrap()];
                OrderCommand::Replace(ReplaceOrder {
                    owner: entry.owner,
                    order: entry.id,
                    price: Ticks(u128::from(96 + next(9))),
                    qty: Lots(1 + next(5)),
                })
            }
            _ => continue,
        };
        let t = SimTime::from_millis(i).unwrap();
        setter.set(t).unwrap();
        out.extend(ex.apply(Seq(i + 1), t, &CoreInput::Order(command)));
    }
    assert!(
        !out.iter().any(CoreOutput::is_fatal),
        "the scenario runs clean"
    );
    assert!(
        out.iter().any(|o| matches!(o, CoreOutput::Trade(_))),
        "the scenario trades"
    );
    out
}

#[test]
fn outputs_do_not_depend_on_the_upstream_hasher_seeds() {
    let runs: Vec<(u64, Vec<CoreOutput>)> = (0..4)
        .map(|_| {
            std::thread::spawn(|| (RandomState::new().hash_one(0x5eed_u64), scenario()))
                .join()
                .unwrap()
        })
        .collect();
    let seeds: BTreeSet<u64> = runs.iter().map(|(seed, _)| *seed).collect();
    assert_eq!(
        seeds.len(),
        runs.len(),
        "every thread hashes with its own keys"
    );
    for (_, outputs) in &runs[1..] {
        assert_eq!(outputs, &runs[0].1);
    }
}
