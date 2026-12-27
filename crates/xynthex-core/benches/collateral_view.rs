//! One account's collateral view while other accounts hold positions
//! (XM8-18). Admission computes the view of the ordering account for every
//! order; reading that account's positions must not visit the other
//! accounts', so the time stays flat as the run's accounts grow.
//!
//! `cargo bench -p xynthex-core --bench collateral_view`

use criterion::{BenchmarkId, Criterion, criterion_main};
use rust_decimal_macros::dec;
use std::hint::black_box;
use xynthex_core::ledger::collateral::{MarginParams, Prices};
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Fill, Ledger, LedgerInput, Side};
use xynthex_types::{
    AccountId, AssetCode, CashQuantum, Decimal, ExecId, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, Seq, SimTime, Ticks, TradeId, ValidatedSpec,
};

/// Perpetuals each account trades.
const INSTRUMENTS: u32 = 8;

fn perp(id: u32) -> ValidatedSpec {
    InstrumentSpec {
        id: InstrumentId(id),
        symbol: format!("XYZ-PERP{id}"),
        kind: InstrumentKind::Perpetual,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: None,
    }
    .validate(CashQuantum::MICRO)
    .unwrap()
}

struct Marks;

impl Prices for Marks {
    fn index(&self) -> Decimal {
        dec!(100)
    }
    fn mark(&self, _: InstrumentId) -> Option<Decimal> {
        Some(dec!(100))
    }
}

/// `accounts` accounts, each long or short one lot of every instrument
/// against its neighbour.
fn ledger(accounts: u32) -> Ledger {
    let ids: Vec<AccountId> = (1..=accounts).map(AccountId).collect();
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let specs = (0..INSTRUMENTS).map(|i| (perp(i), fees)).collect();
    let mut l = Ledger::new(CashQuantum::MICRO, &ids, specs).unwrap();
    let mut trade = 0;
    for pair in ids.chunks(2) {
        let [maker, taker] = pair else { continue };
        for i in 0..INSTRUMENTS {
            trade += 1;
            l.apply(&LedgerInput::Fill(Fill {
                seq: Seq(trade),
                t: SimTime(1),
                trade: TradeId(trade),
                maker_exec: ExecId {
                    seq: Seq(trade),
                    index: 0,
                },
                taker_exec: ExecId {
                    seq: Seq(trade),
                    index: 1,
                },
                instrument: InstrumentId(i),
                maker: *maker,
                taker: *taker,
                aggressor: Side::Buy,
                price: Ticks(10_000),
                quantity: Lots(1),
                index: dec!(100),
                mark: Some(dec!(100)),
                maker_leg: None,
                taker_leg: None,
            }))
            .unwrap();
        }
    }
    l
}

pub(crate) fn collateral_view(c: &mut Criterion) {
    let params = MarginParams::default();
    let mut g = c.benchmark_group("collateral_view");
    for accounts in [16, 256, 4096] {
        let l = ledger(accounts);
        // The middle account: positions on both sides of it in the map.
        let account = AccountId(accounts / 2);
        g.bench_with_input(BenchmarkId::from_parameter(accounts), &l, |b, l| {
            b.iter(|| black_box(l.collateral_view(account, &Marks, &params, None).unwrap()));
        });
    }
    g.finish();
}

/// The criterion group (`criterion_group!` writes no docs of its own).
mod group {
    #![allow(missing_docs)]
    use super::collateral_view;
    criterion::criterion_group!(benches, collateral_view);
}
criterion_main!(group::benches);
