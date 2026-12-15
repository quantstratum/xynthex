//! Expiry and the grid (XM2-13, ECON 9 and 3.6).

use orderbook_rs::STPMode;
use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{AdmitAll, CoreInput, Exchange};
use xynthex_core::ledger::Ledger;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::lifecycle::{LifecycleError, expire};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::reference::{IndexSource, ReferenceEngine, ReferenceParams, VolSurface};
use xynthex_core::router::{InstrumentStatus, Router};
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, PublicationDecimals, Seq,
    SimDuration, SimTime, Ticks, ValidatedSpec,
};

fn sec(s: u64) -> SimTime {
    SimTime::from_millis(s * 1_000).unwrap()
}
fn dur(s: u64) -> SimDuration {
    SimDuration::from_millis(s * 1_000).unwrap()
}

const T: u64 = 1_000;
const FUT: InstrumentId = InstrumentId(0);
const CALL: InstrumentId = InstrumentId(1);
const PUT: InstrumentId = InstrumentId(2);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);

fn spec(id: InstrumentId, kind: InstrumentKind) -> ValidatedSpec {
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec!(0.01),
        lot: Decimal::ONE,
        min_qty: Lots(1),
        max_qty: Lots(1_000),
        fee_schedule: FeeScheduleId(0),
        dated: Some(DatedTerms {
            expiry: sec(T),
            listing_time: sec(0),
            settlement_window: dur(2),
            date_key: None,
        }),
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn specs() -> Vec<ValidatedSpec> {
    vec![
        spec(FUT, InstrumentKind::Future),
        spec(
            CALL,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Call,
            },
        ),
        spec(
            PUT,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Put,
            },
        ),
    ]
}

fn params() -> ReferenceParams {
    ReferenceParams {
        decimals: PublicationDecimals::default(),
        source: IndexSource::Fundamental,
        initial_index: dec!(100),
        index_interval: dur(1),
        mark_interval: dur(1),
        option_mark_interval: dur(1),
        fixing_interval: dur(1),
        r: Decimal::ZERO,
        q: Decimal::ZERO,
        mark_max_spread_bps: dec!(100),
        impact_qty: Lots(1),
        half_life: dur(60),
        fut_max_basis: dec!(0.05),
        perp_max_basis: dec!(0.03),
        vol: VolSurface {
            sigma_base: dec!(0.5),
            a: Decimal::ZERO,
            c: Decimal::ZERO,
            f_min: dec!(0.5),
            f_max: dec!(3),
            tau_ref: dur(86_400),
            beta: Decimal::ZERO,
        },
        vol_source: xynthex_core::book_vol::VolSource::Fundamental,
    }
}

struct Run {
    venue: LedgeredExchange<AdmitAll>,
    refs: ReferenceEngine,
    seq: u64,
}

fn run() -> Run {
    let (clock, _setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(1), false);
    let fees = FeeSchedule {
        maker_bps: Decimal::ZERO,
        taker_bps: Decimal::ZERO,
        basis: FeeBasis::Notional,
    };
    let ledger = Ledger::new(
        CashQuantum::MICRO,
        &[A, B],
        specs()
            .into_iter()
            .map(|s| {
                let fees = if matches!(s.spec().kind, InstrumentKind::Option { .. }) {
                    FeeSchedule {
                        basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
                        ..fees
                    }
                } else {
                    fees
                };
                (s, fees)
            })
            .collect(),
    )
    .unwrap();
    let mut venue = LedgeredExchange::new(Exchange::new(router, AdmitAll), ledger).unwrap();
    let mut refs = ReferenceEngine::new(params()).unwrap();
    for s in specs() {
        venue
            .list(s.clone(), Ticks(1_000), STPMode::CancelTaker)
            .unwrap();
        refs.list(&s, sec(0)).unwrap();
    }
    Run {
        venue,
        refs,
        seq: 0,
    }
}

impl Run {
    fn order(
        &mut self,
        account: AccountId,
        id: InstrumentId,
        side: Side,
        price: u128,
        qty: u64,
    ) -> Vec<CoreOutput> {
        self.seq += 1;
        let order = NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(account.get())),
            account,
            cl_ord_id: ClOrdId(self.seq),
            instrument: id,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        };
        let prices = |_| FillPrices {
            index: dec!(100),
            mark: None,
        };
        self.venue.apply(
            Seq(self.seq),
            sec(1),
            &CoreInput::Order(OrderCommand::New(order)),
            prices,
        )
    }

    fn fix(&mut self, s: u64, value: Decimal) {
        let router = self.venue.exchange().router();
        self.refs.update_index(sec(s), Some(value), router).unwrap();
        self.refs.fix(sec(s)).unwrap();
    }
}

#[test]
fn expiry_halts_cancels_settles_and_closes_every_instrument() {
    let mut r = run();
    // A buys 2 futures at 100 and 1 call at 3 from B; B rests a put bid.
    r.order(B, FUT, Side::Sell, 10_000, 2);
    r.order(A, FUT, Side::Buy, 10_000, 2);
    r.order(B, CALL, Side::Sell, 300, 1);
    r.order(A, CALL, Side::Buy, 300, 1);
    r.order(B, PUT, Side::Buy, 50, 1);
    r.fix(T - 1, dec!(104));
    // Not due before the last fixing.
    assert!(matches!(
        expire(
            &mut r.venue,
            &r.refs,
            &PublicationDecimals::default(),
            Seq(90),
            sec(T)
        ),
        Err(LifecycleError::NotDue { .. })
    ));
    r.fix(T, dec!(106));
    let out = expire(
        &mut r.venue,
        &r.refs,
        &PublicationDecimals::default(),
        Seq(91),
        sec(T),
    )
    .unwrap();
    // The resting put bid is mass cancelled.
    assert!(
        out.outputs
            .iter()
            .any(|o| matches!(o, CoreOutput::Done { .. }))
    );
    assert_eq!(out.record.price, dec!(105));
    assert_eq!((out.record.samples, out.record.fixings.len()), (2, 2));
    assert_eq!(out.record.settlements.len(), 3);
    let ledger = r.venue.ledger();
    for id in [FUT, CALL, PUT] {
        assert_eq!(
            r.venue.exchange().router().slot(id).unwrap().status,
            InstrumentStatus::Expired
        );
        assert_eq!(ledger.position(A, id).q, 0);
        assert_eq!(ledger.position(B, id).q, 0);
    }
    // Futures: 2 * (105 - 100); call: 105 - 100 - premium 3.
    assert_eq!(ledger.position(A, FUT).realised, 10_000_000);
    ledger.check_zero_sum().unwrap();
    // Nothing trades after expiry.
    let late = r.order(A, FUT, Side::Buy, 10_000, 1);
    assert!(
        late.iter()
            .any(|o| matches!(o, CoreOutput::Rejected { .. }))
    );
}
