//! The admission cost against the resting orders (ADR 0018, XM6-15): one
//! account rests one short call a series on `N` series, as the B4 options
//! maker does; then the pre-trade verdict on an IOC buy of one series is
//! computed alone (`admission_verdict`) many times, with the index written
//! before every check, every 10, every 100 or never. The mean wall time of
//! a verdict is printed for each `N`, with the M2 aggregates on and off
//! (the full path). Run with
//! `cargo run --release -p xynthex-scenarios --example admission_sweep`.
//! With the aggregates on, the cost is amortised: flat in `N` when no write
//! comes between checks, one walk of the account's lines per write
//! otherwise, and a check right after a write takes the full path.

use orderbook_rs::STPMode;
use rust_decimal_macros::dec;
use std::time::Instant;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Ledger, LedgerInput};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

const A: AccountId = AccountId(1);

fn call(id: u32) -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id: InstrumentId(id),
        symbol: String::new(),
        kind: InstrumentKind::Option {
            strike: 50 + u64::from(id),
            right: OptionRight::Call,
        },
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: Some(DatedTerms {
            expiry: SimTime::from_millis(10_000_000_000).unwrap(),
            listing_time: SimTime(0),
            settlement_window: SimDuration::from_millis(1_000).unwrap(),
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

/// The prices at index `100 + k / 1000`.
fn prices(k: u64) -> impl Fn(InstrumentId) -> FillPrices + Copy {
    let index = dec!(100) + Decimal::from(k) / dec!(1000);
    move |_| FillPrices {
        index,
        mark: Some(dec!(5)),
    }
}

fn order(seq: u64, id: u32, side: Side, price: u128, tif: Tif) -> CoreInput {
    CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(A.get())),
        account: A,
        cl_ord_id: ClOrdId(seq),
        instrument: InstrumentId(id),
        side,
        qty: Lots(1),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif,
        },
    }))
}

/// The mean nanoseconds of a check with `n` resting series, the index
/// written before every `every`-th check (never with 0).
fn sweep(n: u32, on: bool, checks: u64, every: u64) -> f64 {
    let specs: Vec<_> = (0..n).map(call).collect();
    let fee = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
    };
    let mut ledger = Ledger::new(
        CashQuantum::MICRO,
        &[A],
        specs.iter().map(|s| (s.clone(), fee)).collect(),
    )
    .unwrap();
    ledger
        .apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: SimTime(0),
            grants: vec![(A, CashQ(1_000_000_000_000_000), BaseQ(0))],
        })
        .unwrap();
    let (clock, _setter) = SimBookClock::pair();
    let mut gate = Gate::new(MarginParams::default(), None);
    gate.set_admission_aggregates(on);
    let router = Router::new(clock, Uuid::from_u128(1), false);
    let mut venue = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    for s in specs {
        venue.list(s, Ticks(100_000), STPMode::CancelTaker).unwrap();
    }
    let mut seq = 0;
    for id in 0..n {
        seq += 1;
        let t = SimTime::from_millis(seq).unwrap();
        venue.apply_admitted(
            Seq(seq),
            t,
            &order(seq, id, Side::Sell, 2_000, Tif::Gtc),
            prices(0),
        );
    }
    assert_eq!(venue.exchange().table().len(), n as usize);
    let mut spent = std::time::Duration::ZERO;
    let mut k = 0;
    for c in 0..checks {
        if every > 0 && c % every == 0 {
            k += 1;
        }
        let prices = prices(k);
        seq += 1;
        let input = order(seq, 0, Side::Buy, 100, Tif::Ioc);
        let start = Instant::now();
        let verdict = venue.admission_verdict(&input, prices);
        spent += start.elapsed();
        assert_eq!(verdict, Some(Ok(())));
    }
    let ns = spent.as_nanos() as f64 / checks as f64;
    let stats = venue.exchange().admission().admission_stats();
    if on {
        assert_eq!(stats.fallbacks, 0, "{stats:?}");
    }
    ns
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sizes: Vec<u32> = args.get(1).map_or(vec![40, 160, 640, 1_280, 2_560], |a| {
        vec![a.parse().expect("a series count")]
    });
    let checks = args
        .get(2)
        .map_or(2_000, |a| a.parse().expect("a check count"));
    println!(
        "| resting series | index written | check, aggregates on (us) | check, full path (us) |"
    );
    println!("|---:|---|---:|---:|");
    for n in sizes {
        for (every, name) in [
            (1, "every check"),
            (10, "every 10"),
            (100, "every 100"),
            (0, "never"),
        ] {
            let on = sweep(n, true, checks, every);
            let off = sweep(n, false, checks, every);
            println!(
                "| {n} | {name} | {:.1} | {:.1} |",
                on / 1_000.0,
                off / 1_000.0
            );
        }
    }
}
