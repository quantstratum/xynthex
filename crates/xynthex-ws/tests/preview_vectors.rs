//! The pre-trade preview vectors of `frontend/test/vectors/preview.json`
//! (XM8-14): fees, admission verdicts and the largest admitted size, and
//! the ledger's realised amount and fee per fill, computed here by the
//! venue's own ledger and admission gate. The client computes the same
//! figures from the published parameters (`frontend/src/store/preview.ts`)
//! and its test checks them against this file.
//!
//! The file is generated: `XYNTHEX_REGEN_VECTORS=1 cargo test -p xynthex-ws
//! --test preview_vectors` writes it, and otherwise this test fails if the
//! venue's answers differ from it.

use std::collections::BTreeMap;
use std::str::FromStr;

use orderbook_rs::STPMode;
use serde_json::{Value, json};
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::exchange::{CoreInput, Exchange, PriceBand};
use xynthex_core::ledger::collateral::{MarginParams, Prices};
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{self, Ledger, LedgerInput};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::AdmissionReject;
use xynthex_core::outputs::CoreOutput;
use xynthex_core::posting::{FillPrices, LedgeredExchange};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal, ExecId,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, Seq,
    SimDuration, SimTime, Ticks, TradeId, ValidatedSpec,
};
use xynthex_ws::economics::Economics;

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const FUT: InstrumentId = InstrumentId(2);
const CALL: InstrumentId = InstrumentId(3);
const PUT: InstrumentId = InstrumentId(4);
/// A perpetual with a 0.001 tick, for the realised amount of a fill.
const FINE: InstrumentId = InstrumentId(5);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);
const USDC: i128 = 1_000_000;
const MAX_QTY: u64 = 1_000_000;
/// The collar of a market order in ticks, as the live presets list every
/// instrument (`template` of xynthex-scenarios `rfull.rs`).
const COLLAR: u128 = 1_000;
const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../frontend/test/vectors/preview.json"
);

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn spec(id: InstrumentId, kind: InstrumentKind, tick: &str, lot: &str, m: &str) -> ValidatedSpec {
    let dated = matches!(kind, InstrumentKind::Option { .. } | InstrumentKind::Future).then(|| {
        DatedTerms {
            expiry: SimTime::from_millis(10_000_000).unwrap(),
            listing_time: SimTime(0),
            settlement_window: SimDuration::from_millis(1_000).unwrap(),
            date_key: None,
        }
    });
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: d(m),
        tick: d(tick),
        lot: d(lot),
        min_qty: Lots(1),
        max_qty: Lots(MAX_QTY),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn specs() -> Vec<ValidatedSpec> {
    let option = |strike, right| InstrumentKind::Option { strike, right };
    vec![
        spec(SPOT, InstrumentKind::Spot, "0.01", "0.001", "1"),
        spec(PERP, InstrumentKind::Perpetual, "0.01", "1", "1"),
        spec(FUT, InstrumentKind::Future, "0.01", "1", "1"),
        spec(CALL, option(100, OptionRight::Call), "0.01", "1", "0.1"),
        spec(PUT, option(90, OptionRight::Put), "0.01", "1", "0.1"),
        spec(FINE, InstrumentKind::Perpetual, "0.001", "1", "1"),
    ]
}

fn linear_fees() -> FeeSchedule {
    FeeSchedule {
        maker_bps: Decimal::NEGATIVE_ONE,
        taker_bps: d("5"),
        basis: FeeBasis::Notional,
    }
}

fn option_fees() -> FeeSchedule {
    FeeSchedule {
        maker_bps: d("3"),
        taker_bps: d("3"),
        basis: FeeBasis::UnderlyingCapped { cap: d("0.125") },
    }
}

fn fees_of(s: &ValidatedSpec) -> FeeSchedule {
    if matches!(s.spec().kind, InstrumentKind::Option { .. }) {
        option_fees()
    } else {
        linear_fees()
    }
}

fn ledger() -> Ledger {
    Ledger::new(
        CashQuantum::MICRO,
        &[A, B],
        specs()
            .into_iter()
            .map(|s| {
                let f = fees_of(&s);
                (s, f)
            })
            .collect(),
    )
    .unwrap()
}

/// The published prices of a case.
#[derive(Clone)]
struct Marks {
    index: Decimal,
    marks: BTreeMap<InstrumentId, Decimal>,
}

impl Prices for Marks {
    fn index(&self) -> Decimal {
        self.index
    }
    fn mark(&self, id: InstrumentId) -> Option<Decimal> {
        self.marks.get(&id).copied()
    }
}

fn default_marks() -> Marks {
    Marks {
        index: d("100"),
        marks: [
            (SPOT, d("100")),
            (PERP, d("100")),
            (FUT, d("98")),
            (CALL, d("5")),
            (PUT, d("1.5")),
            (FINE, d("10")),
        ]
        .into_iter()
        .collect(),
    }
}

/// `A` takes `q` lots of `id` from `B` at `price` ticks, outside the book.
fn hold(ledger: &mut Ledger, n: u64, id: InstrumentId, q: i64, price: u128) -> ledger::FillRecord {
    let seq = Seq(n);
    ledger
        .apply(&LedgerInput::Fill(ledger::Fill {
            seq,
            t: SimTime(1),
            trade: TradeId(1_000 + n),
            maker_exec: ExecId { seq, index: 0 },
            taker_exec: ExecId { seq, index: 1 },
            instrument: id,
            maker: B,
            taker: A,
            aggressor: if q > 0 {
                ledger::Side::Buy
            } else {
                ledger::Side::Sell
            },
            price: Ticks(price),
            quantity: Lots(q.unsigned_abs()),
            index: d("100"),
            mark: Some(d("100")),
            maker_leg: None,
            taker_leg: None,
        }))
        .unwrap()
        .fill
        .unwrap()
}

/// One admission case: `A`'s endowment and holdings, its resting orders,
/// and the candidate order.
struct Case {
    name: &'static str,
    pm: bool,
    /// Under `xynthex-m2/3` (QA N25), rather than
    /// `xynthex-m2/1`; ignored with `pm`.
    live: bool,
    /// Under `xynthex-m2/4`, the `serve` default since QA N32.
    v4: bool,
    usdc: i128,
    xyz: i128,
    holds: Vec<(InstrumentId, i64, u128)>,
    resting: Vec<(InstrumentId, Side, u128, u64)>,
    order: (InstrumentId, Side, u128, u64),
}

impl Case {
    fn rule(&self) -> MarginRule {
        if self.pm {
            MarginRule::ScenarioPm(PmParams::default())
        } else if self.v4 {
            MarginRule::M2V4
        } else if self.live {
            MarginRule::M2V3
        } else {
            MarginRule::M2
        }
    }

    /// The case's economics in the file.
    const fn key(&self) -> &'static str {
        if self.pm {
            "pm"
        } else if self.v4 {
            "m2v4"
        } else if self.live {
            "m2v3"
        } else {
            "m2"
        }
    }
}

struct Venue {
    venue: LedgeredExchange<Gate>,
    seq: u64,
    marks: Marks,
}

impl Venue {
    fn new(c: &Case) -> Self {
        let gate = Gate::new(MarginParams::default(), None).with_rule(c.rule());
        let (clock, _setter) = SimBookClock::pair();
        let router = Router::new(clock, Uuid::from_u128(1), false);
        let mut l = ledger();
        l.apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: SimTime(0),
            grants: vec![
                (A, CashQ(c.usdc), BaseQ(c.xyz)),
                (B, CashQ(1_000_000 * USDC), BaseQ(1_000_000)),
            ],
        })
        .unwrap();
        for (n, (id, q, price)) in c.holds.iter().enumerate() {
            hold(&mut l, n as u64 + 1, *id, *q, *price);
        }
        let mut venue = LedgeredExchange::new(Exchange::new(router, gate), l).unwrap();
        for s in specs() {
            venue.list(s, Ticks(COLLAR), STPMode::CancelTaker).unwrap();
        }
        let mut v = Self {
            venue,
            seq: 100,
            marks: default_marks(),
        };
        for (id, side, price, qty) in &c.resting {
            let out = v.send(*id, *side, *price, *qty);
            assert!(
                out.iter().any(|o| matches!(o, CoreOutput::Accepted { .. })),
                "{}: a resting order is admitted: {out:?}",
                c.name
            );
        }
        v
    }

    fn order(&self, id: InstrumentId, side: Side, price: u128, qty: u64) -> CoreInput {
        CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(A.get())),
            account: A,
            cl_ord_id: ClOrdId(self.seq + 1),
            instrument: id,
            side,
            qty: Lots(qty),
            kind: OrderKind::Limit {
                price: Ticks(price),
                tif: Tif::Gtc,
            },
        }))
    }

    fn send(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) -> Vec<CoreOutput> {
        self.seq += 1;
        let input = self.order(id, side, price, qty);
        self.apply(&input)
    }

    /// `B` quotes `qty` lots at `price`: what a market order of `A` reads
    /// its collar limit from.
    fn quote(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) {
        self.seq += 1;
        let CoreInput::Order(OrderCommand::New(order)) = self.order(id, side, price, qty) else {
            unreachable!("a new order");
        };
        let out = self.apply(&CoreInput::Order(OrderCommand::New(NewOrder {
            owner: Owner::Agent(AgentId(B.get())),
            account: B,
            ..order
        })));
        assert!(
            out.iter().any(|o| matches!(o, CoreOutput::Accepted { .. })),
            "the quote is admitted: {out:?}"
        );
    }

    /// The largest market order the gate admits, by the client's bisection.
    fn max_market(&mut self, id: InstrumentId, side: Side) -> u64 {
        let marks = self.marks.clone();
        let marks = &marks;
        let prices = move |i| FillPrices {
            index: marks.index,
            mark: marks.mark(i),
        };
        let (mut lo, mut hi) = (0_u64, MAX_QTY);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let CoreInput::Order(OrderCommand::New(order)) = self.order(id, side, 1, mid) else {
                unreachable!("a new order");
            };
            let input = CoreInput::Order(OrderCommand::New(NewOrder {
                kind: OrderKind::Market,
                ..order
            }));
            if matches!(self.venue.admission_verdict(&input, prices), Some(Ok(()))) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }

    fn apply(&mut self, input: &CoreInput) -> Vec<CoreOutput> {
        let marks = self.marks.clone();
        let marks = &marks;
        let prices = move |i| FillPrices {
            index: marks.index,
            mark: marks.mark(i),
        };
        self.venue.apply_admitted(
            Seq(self.seq),
            SimTime::from_millis(self.seq).unwrap(),
            input,
            prices,
        )
    }

    fn admitted(&mut self, id: InstrumentId, side: Side, price: u128, qty: u64) -> bool {
        let input = self.order(id, side, price, qty);
        let marks = self.marks.clone();
        let marks = &marks;
        let prices = move |i| FillPrices {
            index: marks.index,
            mark: marks.mark(i),
        };
        matches!(self.venue.admission_verdict(&input, prices), Some(Ok(())))
    }

    /// The verdict's name and the two figures the gate compared, if any.
    fn figures(
        &mut self,
        id: InstrumentId,
        side: Side,
        price: u128,
        qty: u64,
    ) -> (&'static str, Value) {
        let input = self.order(id, side, price, qty);
        let marks = self.marks.clone();
        let marks = &marks;
        let prices = move |i| FillPrices {
            index: marks.index,
            mark: marks.mark(i),
        };
        let verdict = match self.venue.admission_verdict(&input, prices) {
            Some(Ok(())) => "admitted",
            Some(Err(AdmissionReject::ReduceOnly)) => "reduceOnly",
            Some(Err(AdmissionReject::InsufficientCollateral)) => "insufficientCollateral",
            other => panic!("an unexpected verdict: {other:?}"),
        };
        let figures = self.venue.admission_figures(&input, prices).map_or(
            Value::Null,
            |f| json!({ "required": f.required.to_string(), "available": f.available.to_string() }),
        );
        (verdict, figures)
    }

    /// The largest size in `[0, MAX_QTY]` the bisection of the client
    /// finds: the same search, on the venue's verdict.
    fn max_size(&mut self, id: InstrumentId, side: Side, price: u128) -> u64 {
        let (mut lo, mut hi) = (0_u64, MAX_QTY);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if self.admitted(id, side, price, mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }
}

fn side_name(s: Side) -> &'static str {
    match s {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn cases() -> Vec<Case> {
    use Side::{Buy, Sell};
    let live = |name, usdc, resting, order| Case {
        name,
        pm: false,
        live: true,
        v4: false,
        usdc,
        xyz: 0,
        holds: vec![],
        resting,
        order,
    };
    let v4 = |name, usdc, holds, resting, order| Case {
        name,
        pm: false,
        live: false,
        v4: true,
        usdc,
        xyz: 0,
        holds,
        resting,
        order,
    };
    let case = |name, pm, usdc, holds, resting, order| Case {
        name,
        pm,
        live: false,
        v4: false,
        usdc,
        xyz: 0,
        holds,
        resting,
        order,
    };
    vec![
        case(
            "m2 perp open",
            false,
            15 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 10_000, 1),
        ),
        case(
            "m2 perp flip past a resting reduction",
            false,
            40 * USDC,
            vec![(PERP, 2, 10_000)],
            vec![(PERP, Sell, 10_100, 1)],
            (PERP, Sell, 9_900, 3),
        ),
        case(
            "m2 future reduction at a loss",
            false,
            5 * USDC,
            vec![(FUT, -3, 10_000)],
            vec![],
            (FUT, Buy, 9_850, 2),
        ),
        case(
            "m2 perp and future with resting orders",
            false,
            60 * USDC,
            vec![(PERP, 1, 9_950), (FUT, -1, 9_900)],
            vec![(FUT, Sell, 9_900, 1), (PERP, Buy, 9_900, 1)],
            (PERP, Buy, 10_010, 2),
        ),
        Case {
            name: "m2 spot buy with a resting buy",
            pm: false,
            live: false,
            v4: false,
            usdc: 500 * USDC,
            xyz: 0,
            holds: vec![],
            resting: vec![(SPOT, Buy, 9_900, 1_000)],
            order: (SPOT, Buy, 10_000, 2_000),
        },
        Case {
            name: "m2 spot sell needs the xyz",
            pm: false,
            live: false,
            v4: false,
            usdc: 0,
            xyz: 3_000,
            holds: vec![],
            resting: vec![(SPOT, Sell, 10_100, 1_000)],
            order: (SPOT, Sell, 10_050, 1_500),
        },
        case(
            "m2 long call",
            false,
            10 * USDC,
            vec![],
            vec![],
            (CALL, Buy, 500, 3),
        ),
        case(
            "m2 short call and put",
            false,
            30 * USDC,
            vec![(PUT, -2, 150)],
            vec![],
            (CALL, Sell, 480, 4),
        ),
        case(
            "m2 perp under a short call",
            false,
            25 * USDC,
            vec![(CALL, -2, 500)],
            vec![(PERP, Buy, 9_900, 1)],
            (PERP, Sell, 10_000, 1),
        ),
        case(
            "pm perp open",
            true,
            15 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 10_000, 1),
        ),
        case(
            "pm perp and future spread with resting orders",
            true,
            40 * USDC,
            vec![(PERP, 2, 10_000), (FUT, -1, 9_800)],
            vec![(FUT, Sell, 9_810, 1)],
            (PERP, Buy, 10_020, 1),
        ),
        case(
            "pm reduction against a resting order",
            true,
            45 * USDC,
            vec![(PERP, 3, 10_000)],
            vec![(PERP, Buy, 9_950, 1)],
            (PERP, Sell, 10_000, 2),
        ),
        case(
            "m2 perp open past its max size",
            false,
            15 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 10_000, 2),
        ),
        case(
            "pm perp open past its max size",
            true,
            15 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 10_000, 2),
        ),
        case(
            "m2 spot buy short of cash",
            false,
            50 * USDC,
            vec![],
            vec![],
            (SPOT, Buy, 10_000, 1_000),
        ),
        case(
            "m2 unhealthy account opens",
            false,
            4 * USDC,
            vec![(PERP, 1, 10_000)],
            vec![],
            (PERP, Buy, 10_000, 1),
        ),
        case(
            "m2 unhealthy account reduces",
            false,
            4 * USDC,
            vec![(PERP, 1, 10_000)],
            vec![],
            (PERP, Sell, 10_000, 1),
        ),
        case(
            "pm unhealthy account opens",
            true,
            4 * USDC,
            vec![(PERP, 1, 10_000)],
            vec![],
            (PERP, Buy, 10_000, 1),
        ),
        case(
            "pm short perp at a loss",
            true,
            8 * USDC,
            vec![(PERP, -1, 9_700)],
            vec![],
            (PERP, Sell, 10_000, 1),
        ),
        // QA N25: a limit far from the mark pays for itself under
        // `xynthex-m2/1`, and never under `xynthex-m2/3`.
        case(
            "m2 perp bid at half the mark",
            false,
            100 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 5_000, 10),
        ),
        case(
            "m2 short call far over its mark",
            false,
            10 * USDC,
            vec![],
            vec![],
            (CALL, Sell, 2_000, 10),
        ),
        live(
            "m2/3 perp bid at half the mark",
            100 * USDC,
            vec![],
            (PERP, Buy, 5_000, 10),
        ),
        live(
            "m2/3 perp offer at 120 % of the mark",
            100 * USDC,
            vec![],
            (PERP, Sell, 12_000, 10),
        ),
        live(
            "m2/3 far bids rest one after another",
            100 * USDC,
            vec![(PERP, Buy, 5_000, 5)],
            (PERP, Buy, 5_000, 5),
        ),
        live(
            "m2/3 perp bid over the mark",
            200 * USDC,
            vec![(PERP, Sell, 12_000, 3)],
            (PERP, Buy, 10_100, 10),
        ),
        live(
            "m2/3 short call far over its mark",
            10 * USDC,
            vec![],
            (CALL, Sell, 2_000, 10),
        ),
        live(
            "m2/3 future bid under the mark",
            50 * USDC,
            vec![],
            (FUT, Buy, 8_000, 5),
        ),
        // QA N32: under `xynthex-m2/4` a risk-reducing order must be able
        // to pay what it loses against the mark.
        v4(
            "m2/4 perp sale the collateral cannot pay",
            8 * USDC,
            vec![(PERP, 2, 10_000)],
            vec![],
            (PERP, Sell, 9_500, 2),
        ),
        v4(
            "m2/4 perp sale the collateral pays",
            8 * USDC,
            vec![(PERP, 2, 10_000)],
            vec![],
            (PERP, Sell, 9_700, 2),
        ),
        v4(
            "m2/4 perp sale at the mark with no collateral",
            8 * USDC,
            vec![(PERP, 2, 11_000)],
            vec![],
            (PERP, Sell, 10_000, 2),
        ),
        v4(
            "m2/4 short call bought back over a resting buy",
            5 * USDC,
            vec![(CALL, -20, 500)],
            vec![(CALL, Buy, 900, 5)],
            (CALL, Buy, 900, 10),
        ),
        v4(
            "m2/4 long call sold under its mark with no collateral",
            3 * USDC,
            vec![(CALL, 4, 500), (PERP, 1, 10_500)],
            vec![],
            (CALL, Sell, 480, 4),
        ),
        v4(
            "m2/4 perp bid over the mark",
            200 * USDC,
            vec![(PERP, 1, 10_000)],
            vec![(PERP, Sell, 9_900, 1)],
            (PERP, Buy, 10_100, 10),
        ),
        // QA N40: the ticket's Max is this size, so the venue admits it.
        v4(
            "m2/4 perp at the mark with 10 M USDC",
            10_000_000 * USDC,
            vec![],
            vec![],
            (PERP, Buy, 10_000, 1),
        ),
        v4(
            "m2/4 short call with 1 M USDC",
            1_000_000 * USDC,
            vec![],
            vec![],
            (CALL, Sell, 502, 1),
        ),
    ]
}

/// Market orders (QA N40): the largest one the gate admits, which it
/// reserves at the collar limit from `best`, not at the prices it fills at.
fn market() -> Vec<Value> {
    use Side::{Buy, Sell};
    let mut out = Vec::new();
    for (name, usdc, holds, id, side, best) in [
        ("perp buy", 1_000 * USDC, vec![], PERP, Buy, 10_010_u128),
        ("perp sell", 1_000 * USDC, vec![], PERP, Sell, 9_990),
        ("future buy", 5_000 * USDC, vec![], FUT, Buy, 9_803),
        ("call buy in cash", 1_000 * USDC, vec![], CALL, Buy, 505),
        (
            "short call, the limit at one tick",
            1_000 * USDC,
            vec![],
            CALL,
            Sell,
            495,
        ),
        (
            "perp buy over a long",
            1_000 * USDC,
            vec![(PERP, 3, 10_000)],
            PERP,
            Buy,
            10_010,
        ),
    ] {
        let c = Case {
            name,
            pm: false,
            live: false,
            v4: true,
            usdc,
            xyz: 0,
            holds,
            resting: vec![],
            order: (id, side, best, 1),
        };
        let mut v = Venue::new(&c);
        v.quote(id, if side == Buy { Sell } else { Buy }, best, 1);
        let view = xynthex_core::scenario_margin::collateral_view(
            v.venue.ledger(),
            A,
            &v.marks,
            &MarginParams::default(),
            &c.rule(),
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let positions: Vec<Value> = c
            .holds
            .iter()
            .map(|(i, q, _)| json!([i.0, q.to_string()]))
            .collect();
        out.push(json!({
            "name": name,
            "view": {
                "cash": view.cash_usdc.to_string(),
                "xyz": view.xyz.to_string(),
                "collateral": view.collateral.to_string(),
                "equity": view.equity.to_string(),
                "mm": view.mm.to_string(),
            },
            "positions": positions,
            "instrument": id.0,
            "side": side_name(side),
            "best": best.to_string(),
            "maxSize": v.max_market(id, side).to_string(),
        }));
    }
    out
}

/// The price band's edges (ADR 0027 and its addendum, QA N39): linear and
/// option marks on and off the grid, at 0 and past half the index.
fn bands() -> Vec<Value> {
    [
        ("Perpetual", "1284.19", "1284.21", "0.01"),
        ("Perpetual", "1009", "1009", "0.01"),
        ("Spot", "100.003", "100.003", "0.01"),
        ("Future", "0.02", "100", "0.01"),
        ("Future", "0.004", "100", "0.01"),
        ("Perpetual", "10.0007", "10", "0.001"),
        ("Option", "20.02", "1284.21", "0.01"),
        ("Option", "0", "1284.21", "0.01"),
        ("Option", "0.005", "0.1", "0.01"),
        ("Option", "70.005", "100", "0.01"),
        ("Option", "50", "100", "0.01"),
        ("Option", "5", "100.013", "0.05"),
    ]
    .into_iter()
    .map(|(kind, mark, index, tick)| {
        let band = if kind == "Option" {
            PriceBand::around_option(d(mark), d(index), d(tick))
        } else {
            PriceBand::around(d(mark), d(tick))
        };
        json!({
            "kind": kind,
            "mark": mark,
            "index": index,
            "tick": tick,
            "band": band.map(|b| json!({
                "low": b.low.0.to_string(),
                "high": b.high.0.to_string(),
            })),
        })
    })
    .collect()
}

fn fees() -> Vec<Value> {
    let specs = specs();
    let mut out = Vec::new();
    for (id, p, n, index) in [
        (SPOT, 10_000_u128, 2_000_u64, "100"),
        (SPOT, 10_003, 7, "100"),
        (PERP, 10_000, 1, "100"),
        (PERP, 9_999, 3, "100"),
        (FUT, 9_801, 5, "100"),
        (FINE, 10_000, 1, "10"),
        (FINE, 10_085, 1, "10"),
        (CALL, 500, 3, "101.4037"),
        (CALL, 1, 10, "101.4037"),
        (PUT, 37, 9, "99.99"),
    ] {
        let s = specs.iter().find(|s| s.spec().id == id).unwrap();
        for maker in [true, false] {
            let fee = fees_of(s)
                .fee(maker, s, Ticks(p), Lots(n), d(index))
                .unwrap();
            out.push(json!({
                "instrument": id.0,
                "maker": maker,
                "price": p.to_string(),
                "qty": n.to_string(),
                "index": index,
                "fee": fee.to_string(),
            }));
        }
    }
    out
}

/// `A`'s fills on the fine perp, as taker: the ledger's realised amount
/// and fee of each.
fn realised() -> Value {
    let mut l = ledger();
    l.apply(&LedgerInput::Endowment {
        seq: Seq(0),
        t: SimTime(0),
        grants: vec![
            (A, CashQ(100 * USDC), BaseQ(0)),
            (B, CashQ(100 * USDC), BaseQ(0)),
        ],
    })
    .unwrap();
    let fills: [(i64, u128); 6] = [
        (1, 10_000),
        (-1, 10_085),
        (3, 10_001),
        (-1, 10_002),
        (-4, 10_000),
        (2, 9_997),
    ];
    let mut out = Vec::new();
    for (n, (q, p)) in fills.iter().enumerate() {
        let r = hold(&mut l, n as u64 + 1, FINE, *q, *p);
        out.push(json!({
            "side": if *q > 0 { "buy" } else { "sell" },
            "price": p.to_string(),
            "qty": q.unsigned_abs().to_string(),
            "realised": r.taker_realised.to_string(),
            "fee": r.taker_fee.to_string(),
        }));
    }
    json!({ "instrument": FINE.0, "fills": out })
}

fn generate() -> Value {
    let specs = specs();
    let instruments: Vec<Value> = specs
        .iter()
        .map(|s| {
            let s = s.spec();
            let (kind, strike, put_call) = match s.kind {
                InstrumentKind::Spot => ("Spot", None, None),
                InstrumentKind::Future => ("Future", None, None),
                InstrumentKind::Perpetual => ("Perpetual", None, None),
                InstrumentKind::Option { strike, right } => (
                    "Option",
                    Some(strike.to_string()),
                    Some(match right {
                        OptionRight::Call => "Call",
                        OptionRight::Put => "Put",
                    }),
                ),
            };
            json!({
                "id": s.id.0,
                "kind": kind,
                "tick": s.tick.to_string(),
                "lot": s.lot.to_string(),
                "contractSize": s.contract_size.to_string(),
                "strike": strike,
                "putCall": put_call,
            })
        })
        .collect();
    let marks = default_marks();
    let economics = |rule: &MarginRule| {
        serde_json::to_value(Economics::new(
            &linear_fees(),
            &option_fees(),
            &MarginParams::default(),
            rule,
        ))
        .unwrap()
    };
    let mut admission = Vec::new();
    for c in cases() {
        let mut v = Venue::new(&c);
        let rule = c.rule();
        let view = xynthex_core::scenario_margin::collateral_view(
            v.venue.ledger(),
            A,
            &v.marks,
            &MarginParams::default(),
            &rule,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        let (id, side, price, qty) = c.order;
        let admitted = v.admitted(id, side, price, qty);
        let (verdict, figures) = v.figures(id, side, price, qty);
        let max_size = v.max_size(id, side, price);
        let positions: Vec<Value> = v
            .venue
            .ledger()
            .positions()
            .iter()
            .filter(|((a, _), p)| *a == A && p.q != 0)
            .map(|((_, i), p)| json!([i.0, p.q.to_string()]))
            .collect();
        admission.push(json!({
            "name": c.name,
            "rule": c.key(),
            "view": {
                "cash": view.cash_usdc.to_string(),
                "xyz": view.xyz.to_string(),
                "collateral": view.collateral.to_string(),
                "equity": view.equity.to_string(),
                "mm": view.mm.to_string(),
            },
            "positions": positions,
            "resting": c.resting.iter().map(|(i, s, p, q)| json!({
                "instrument": i.0, "side": side_name(*s), "price": p.to_string(), "leaves": q.to_string(),
            })).collect::<Vec<_>>(),
            "order": {
                "instrument": id.0, "side": side_name(side), "price": price.to_string(), "qty": qty.to_string(),
            },
            "admitted": admitted,
            "verdict": verdict,
            "figures": figures,
            "maxSize": max_size.to_string(),
        }));
    }
    json!({
        "comment": "Generated by crates/xynthex-ws/tests/preview_vectors.rs (XM8-14); do not edit.",
        "cashDecimals": 6,
        "maxQty": MAX_QTY.to_string(),
        "index": marks.index.to_string(),
        "marks": marks.marks.iter().map(|(i, m)| json!([i.0, m.to_string()])).collect::<Vec<_>>(),
        "economics": {
            "m2": economics(&MarginRule::M2),
            "m2v3": economics(&MarginRule::M2V3),
            "m2v4": economics(&MarginRule::M2V4),
            "pm": economics(&MarginRule::ScenarioPm(PmParams::default())),
        },
        "instruments": instruments,
        "fees": fees(),
        "admission": admission,
        "collarTicks": COLLAR.to_string(),
        "market": market(),
        "bands": bands(),
        "realised": realised(),
    })
}

#[test]
fn the_preview_vectors_are_the_venues_answers() {
    let generated = generate();
    let text = serde_json::to_string_pretty(&generated).unwrap() + "\n";
    if std::env::var_os("XYNTHEX_REGEN_VECTORS").is_some() {
        std::fs::write(PATH, &text).unwrap();
        return;
    }
    let stored = std::fs::read_to_string(PATH).expect("the vectors file");
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        stored, generated,
        "frontend/test/vectors/preview.json differs from the venue: regenerate it"
    );
}
