//! The adapter on hand built steps, each figure computed by hand
//! (XM5-13 review M2, B3): spot with an endowment, funding, a liquidation
//! fill, an account flow, and an order reduced by a replace and then filled.

use rust_decimal::Decimal;
use xynthex_core::exchange::CoreInput;
use xynthex_core::funding::FundingRecord;
use xynthex_core::ledger::CcpFlow;
use xynthex_core::ledger::{Asset, Cause, JournalEntry, LedgerAccount, LedgerInput, Refs};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::{CoreOutput, Fill, Liquidity, Terminal};
use xynthex_core::reference::{IndexEvent, MarkBranch, MarkEvent};
use xynthex_core::venue::{VenueInput, VenueOutput, VenueStep};
use xynthex_metrics::MetricsError;
use xynthex_metrics::pnl::{AccountResult, PnlParams, PnlReport, pnl};
use xynthex_metrics::tape::Step;
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, ExecId, FeeScheduleId, InstrumentId,
    InstrumentKind, InstrumentSpec, Lots, OrderId, Seq, SimTime, Ticks, TradeId, ValidatedSpec,
};
use xynthex_types::{Exact, Factor};

const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const A: AccountId = AccountId(1);
const B: AccountId = AccountId(2);

fn dec(n: i64, scale: u32) -> Decimal {
    Decimal::new(n, scale)
}

fn spec(id: InstrumentId, kind: InstrumentKind, lot: Decimal) -> ValidatedSpec {
    let mut s = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: Decimal::ONE,
        tick: dec(1, 2),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated: None,
    };
    s.symbol = s.canonical_symbol().unwrap();
    s.validate(CashQuantum::MICRO).unwrap()
}

fn mark(id: InstrumentId, t: u64, value: Decimal) -> VenueOutput {
    VenueOutput::Mark(MarkEvent {
        instrument: id,
        t: SimTime(t),
        value,
        branch: MarkBranch::Index,
        forward: None,
    })
}

fn index(t: u64, value: Decimal) -> VenueOutput {
    VenueOutput::Index(IndexEvent {
        t: SimTime(t),
        value,
        stale: false,
        stale_count: 0,
    })
}

#[expect(clippy::too_many_arguments, reason = "one fill's fields")]
fn fill(
    seq: u64,
    n: u32,
    order: u64,
    account: AccountId,
    id: InstrumentId,
    side: Side,
    price: u128,
    qty: u64,
    leaves: u64,
) -> VenueOutput {
    VenueOutput::Core(CoreOutput::Fill(Fill {
        exec: ExecId {
            seq: Seq(seq),
            index: n,
        },
        trade: TradeId(seq),
        order: OrderId(order),
        account,
        instrument: id,
        side,
        liquidity: Liquidity::Maker,
        price: Ticks(price),
        qty: Lots(qty),
        leaves: Lots(leaves),
        fee: 0,
        leg: None,
    }))
}

#[expect(clippy::too_many_arguments, reason = "one entry's fields")]
fn entry(
    seq: u64,
    t: u64,
    cause: Cause,
    asset: Asset,
    debit: LedgerAccount,
    credit: LedgerAccount,
    amount: i128,
    refs: Refs,
) -> JournalEntry {
    JournalEntry {
        seq: Seq(seq),
        t: SimTime(t),
        cause,
        asset,
        debit,
        credit,
        amount,
        refs,
    }
}

fn fill_refs(seq: u64, n: u32, id: InstrumentId) -> Refs {
    Refs::Fill {
        trade: TradeId(seq),
        exec: ExecId {
            seq: Seq(seq),
            index: n,
        },
        instrument: id,
    }
}

fn p(a: AccountId) -> LedgerAccount {
    LedgerAccount::Participant(a)
}

struct Run {
    steps: Vec<(u64, VenueInput, Vec<VenueOutput>, Vec<JournalEntry>)>,
}

impl Run {
    fn report(&self) -> Result<PnlReport, MetricsError> {
        let steps = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, (t, input, o, j))| Step {
                seq: i as u64 + 1,
                t: SimTime(*t),
                input,
                outputs: o,
                journal: j,
            });
        pnl(steps, &PnlParams::default())
    }

    fn result(&self, account: AccountId) -> AccountResult {
        self.report()
            .expect("pnl")
            .accounts
            .into_iter()
            .find(|a| a.account == account)
            .expect("account")
    }
}

/// Spot with an endowment, a maker buy and an insurance draw:
/// A holds 1 XYZ at the seed 100; the index goes to 110; A buys 1 XYZ at
/// 105 for a fee of 0.01; the index goes to 120; A receives 1 USDC from
/// the insurance fund.
///
/// spread = +1 * 1 * (110 - 105) = 5; inventory = 1 * 10 + 2 * 10 = 30;
/// net of the lane = 5 + 30 - 0.01 = 34.99; account = 35.99.
#[test]
fn spot_endowment_fill_and_account_flow() {
    let spot = spec(SPOT, InstrumentKind::Spot, dec(1, 3));
    let run = Run {
        steps: vec![
            (
                0,
                VenueInput::Step(VenueStep::Listing(vec![(spot, Ticks(10_000))])),
                vec![mark(SPOT, 0, dec(100, 0))],
                vec![entry(
                    0,
                    0,
                    Cause::Endowment,
                    Asset::Base,
                    LedgerAccount::External,
                    p(A),
                    1_000,
                    Refs::Endowment,
                )],
            ),
            (
                10,
                VenueInput::Step(VenueStep::Index),
                vec![index(10, dec(110, 0))],
                vec![],
            ),
            (
                20,
                VenueInput::Fundamental(Decimal::ONE),
                vec![
                    fill(3, 0, 7, A, SPOT, Side::Buy, 10_500, 1_000, 0),
                    fill(3, 1, 8, B, SPOT, Side::Sell, 10_500, 1_000, 0),
                ],
                vec![
                    entry(
                        3,
                        20,
                        Cause::SpotTrade,
                        Asset::Quote,
                        p(A),
                        p(B),
                        105_000_000,
                        fill_refs(3, 0, SPOT),
                    ),
                    entry(
                        3,
                        20,
                        Cause::SpotTrade,
                        Asset::Base,
                        p(B),
                        p(A),
                        1_000,
                        fill_refs(3, 1, SPOT),
                    ),
                    entry(
                        3,
                        20,
                        Cause::Fee,
                        Asset::Quote,
                        p(A),
                        LedgerAccount::Fees,
                        10_000,
                        fill_refs(3, 0, SPOT),
                    ),
                ],
            ),
            (
                30,
                VenueInput::Step(VenueStep::Index),
                vec![index(30, dec(120, 0))],
                vec![entry(
                    4,
                    30,
                    Cause::InsuranceDraw,
                    Asset::Quote,
                    LedgerAccount::Insurance,
                    p(A),
                    1_000_000,
                    Refs::Account(A),
                )],
            ),
            (40, VenueInput::Stop, vec![], vec![]),
        ],
    };
    let a = run.result(A);
    let lane = &a.lanes[0];
    assert_eq!(lane.attribution.spread_capture, dec(5, 0));
    assert_eq!(lane.attribution.inventory_pnl, dec(30, 0));
    assert_eq!(lane.attribution.quote_fees, dec(1, 2));
    assert_eq!(lane.attribution.net_pnl, dec(3499, 2));
    assert_eq!(a.account_transfers, Decimal::ONE);
    assert_eq!(a.attribution.net_pnl, dec(3599, 2));
    assert_eq!(a.ledger_net, dec(3599, 2));
    assert!(a.residuals.is_zero(), "{:?}", a.residuals);
    let b = run.result(B);
    assert_eq!(b.attribution.net_pnl, dec(-15, 0));
    assert!(b.residuals.is_zero());
}

/// A perp: A buys 2 at 100 on an order of 5 reduced to 2 by a replace;
/// pays 0.5 of funding; the mark goes to 103; a liquidation order sells 2
/// at 99.
///
/// spread = 0 + (-1) * 2 * (103 - 99) = -8, all of it liquidation spread;
/// inventory = 2 * 3 = 6; funding = -0.5; net = -2.5.
#[test]
fn perp_funding_liquidation_and_a_reduced_order() {
    let perp = spec(PERP, InstrumentKind::Perpetual, Decimal::ONE);
    let new = NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(1)),
        account: A,
        cl_ord_id: ClOrdId(1),
        instrument: PERP,
        side: Side::Buy,
        qty: Lots(5),
        kind: OrderKind::Limit {
            price: Ticks(10_000),
            tif: Tif::Gtc,
        },
    };
    let accepted = |order: u64, owner: Owner| {
        VenueOutput::Core(CoreOutput::Accepted {
            order: OrderId(order),
            owner,
            cl_ord_id: ClOrdId(order),
            instrument: PERP,
            limit: Ticks(10_000),
            side: xynthex_core::orders::Side::Buy,
            qty: xynthex_types::Lots(1),
            display: None,
        })
    };
    let run = Run {
        steps: vec![
            (
                0,
                VenueInput::Step(VenueStep::Listing(vec![(perp, Ticks(10_000))])),
                vec![mark(PERP, 0, dec(100, 0))],
                vec![],
            ),
            (
                10,
                VenueInput::Order(CoreInput::Order(OrderCommand::New(new))),
                vec![accepted(7, Owner::Agent(AgentId(1)))],
                vec![],
            ),
            (
                15,
                VenueInput::Fundamental(Decimal::ONE),
                vec![VenueOutput::Core(CoreOutput::Replaced {
                    order: OrderId(7),
                    owner: Owner::Agent(AgentId(1)),
                    price: Ticks(10_000),
                    qty: Lots(2),
                })],
                vec![],
            ),
            (
                20,
                VenueInput::Fundamental(Decimal::ONE),
                vec![
                    fill(4, 0, 7, A, PERP, Side::Buy, 10_000, 2, 0),
                    VenueOutput::Core(CoreOutput::Done {
                        order: OrderId(7),
                        terminal: Terminal::Filled,
                    }),
                ],
                vec![],
            ),
            (
                30,
                VenueInput::Step(VenueStep::Funding),
                vec![VenueOutput::Funding(FundingRecord {
                    instrument: PERP,
                    t: SimTime(30),
                    premium: Decimal::ZERO,
                    valid_samples: 1,
                    interest: Decimal::ZERO,
                    rate: Decimal::ZERO,
                    mark: dec(100, 0),
                    input: LedgerInput::CcpFlows {
                        seq: Seq(5),
                        t: SimTime(30),
                        cause: Cause::Funding,
                        refs: Refs::FundingInstant(SimTime(30)),
                        flows: vec![],
                    },
                })],
                vec![entry(
                    5,
                    30,
                    Cause::Funding,
                    Asset::Quote,
                    p(A),
                    LedgerAccount::Ccp,
                    500_000,
                    Refs::FundingInstant(SimTime(30)),
                )],
            ),
            (
                40,
                VenueInput::Step(VenueStep::Marks),
                vec![mark(PERP, 40, dec(103, 0))],
                vec![],
            ),
            (
                50,
                VenueInput::Step(VenueStep::Liquidation),
                vec![
                    accepted(9, Owner::Liquidation),
                    fill(7, 1, 9, A, PERP, Side::Sell, 9_900, 2, 0),
                    VenueOutput::Core(CoreOutput::Done {
                        order: OrderId(9),
                        terminal: Terminal::Filled,
                    }),
                ],
                // Closing 2 at 99 against a basis of 200 realises -2.
                vec![entry(
                    7,
                    50,
                    Cause::Realise,
                    Asset::Quote,
                    p(A),
                    LedgerAccount::Ccp,
                    2_000_000,
                    fill_refs(7, 1, PERP),
                )],
            ),
            (60, VenueInput::Stop, vec![], vec![]),
        ],
    };
    let a = run.result(A);
    let lane = &a.lanes[0];
    assert_eq!(lane.attribution.spread_capture, dec(-8, 0));
    assert_eq!(lane.liquidation_spread, dec(-8, 0));
    assert_eq!(lane.attribution.inventory_pnl, dec(6, 0));
    assert_eq!(lane.attribution.funding, dec(-5, 1));
    assert_eq!(lane.attribution.net_pnl, dec(-25, 1));
    assert_eq!(lane.ledger, (dec(-25, 1), Decimal::ZERO));
    assert!(a.residuals.is_zero(), "{:?}", a.residuals);
    // The liquidation fill is left out of fill quality.
    assert!(lane.quality.iter().all(|q| q.flagged == 1));
    // B3: the order reduced from 5 to 2 and filled for 2 ends filled for
    // its fillable quantity, and is counted; the quantity ratio keeps the
    // offered 5.
    assert_eq!(lane.reduced_then_filled, 1);
    assert_eq!(lane.orders.ended_cancelled, 0);
    // M5: the liquidation order is counted apart.
    assert_eq!(lane.orders.liquidation_orders, 1);
    assert_eq!(lane.orders.orders, 1);
    assert_eq!(lane.orders.ended_filled, 1);
    assert_eq!(lane.orders.accepted_quantity, dec(5, 0));
    assert_eq!(lane.orders.filled_quantity, dec(2, 0));
}

const PERP2: InstrumentId = InstrumentId(2);
const C: AccountId = AccountId(3);

fn funding(id: InstrumentId, t: u64, flows: Vec<(AccountId, i128)>) -> VenueOutput {
    VenueOutput::Funding(FundingRecord {
        instrument: id,
        t: SimTime(t),
        premium: Decimal::ZERO,
        valid_samples: 1,
        interest: Decimal::ZERO,
        rate: Decimal::ZERO,
        mark: dec(100, 0),
        input: LedgerInput::CcpFlows {
            seq: Seq(2),
            t: SimTime(t),
            cause: Cause::Funding,
            refs: Refs::FundingInstant(SimTime(t)),
            flows: flows
                .into_iter()
                .map(|(account, q)| CcpFlow {
                    account,
                    instrument: Some(id),
                    // `q` is in cash quanta (micro USDC); the flow is in USDC.
                    amount: Exact::product(&[Factor::Dec(dec(q.try_into().unwrap(), 6))], "flow")
                        .unwrap(),
                    long: None,
                })
                .collect(),
        },
    })
}

fn pays(t: u64, a: AccountId, quanta: i128) -> JournalEntry {
    entry(
        2,
        t,
        Cause::Funding,
        Asset::Quote,
        p(a),
        LedgerAccount::Ccp,
        quanta,
        Refs::FundingInstant(SimTime(t)),
    )
}

/// Two perps fund at one instant: A holds perp 1 and pays 0.5, B holds perp
/// 2 and pays 0.3. Each payment goes to the lane of its account's flow. C
/// pays on both: its journal entries are matched to its flows in record
/// order (DES-METRICS 3.2, "Funding").
fn two_perps(with_c: bool) -> Run {
    two_perps_paying(with_c, 200_000)
}

/// As [`two_perps`], C's second journal entry paying `c2` quanta.
fn two_perps_paying(with_c: bool, c2: i128) -> Run {
    let listing = vec![
        (
            spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
            Ticks(10_000),
        ),
        (
            spec(PERP2, InstrumentKind::Perpetual, Decimal::ONE),
            Ticks(10_000),
        ),
    ];
    let mut f1 = vec![(A, -500_000)];
    let mut f2 = vec![(B, -300_000)];
    let mut journal = vec![pays(30, A, 500_000), pays(30, B, 300_000)];
    if with_c {
        f1.push((C, -100_000));
        f2.push((C, -200_000));
        journal.push(pays(30, C, 100_000));
        journal.push(pays(30, C, c2));
    }
    Run {
        steps: vec![
            (
                0,
                VenueInput::Step(VenueStep::Listing(listing)),
                vec![mark(PERP, 0, dec(100, 0)), mark(PERP2, 0, dec(100, 0))],
                vec![],
            ),
            (
                30,
                VenueInput::Step(VenueStep::Funding),
                vec![funding(PERP, 30, f1), funding(PERP2, 30, f2)],
                journal,
            ),
            (40, VenueInput::Stop, vec![], vec![]),
        ],
    }
}

#[test]
fn funding_of_two_perps_at_one_instant_goes_to_each_flow_lane() {
    let run = two_perps(false);
    let a = run.result(A);
    assert_eq!(a.lanes.len(), 1);
    assert_eq!(a.lanes[0].instrument, PERP);
    assert_eq!(a.lanes[0].attribution.funding, dec(-5, 1));
    let b = run.result(B);
    assert_eq!(b.lanes[0].instrument, PERP2);
    assert_eq!(b.lanes[0].attribution.funding, dec(-3, 1));
    let c = two_perps(true).result(C);
    assert_eq!(c.lanes.len(), 2);
    assert_eq!(c.lanes[0].instrument, PERP);
    assert_eq!(c.lanes[0].attribution.funding, dec(-1, 1));
    assert_eq!(c.lanes[1].instrument, PERP2);
    assert_eq!(c.lanes[1].attribution.funding, dec(-2, 1));
    // An entry that is not its flow's rounded amount is refused.
    assert_eq!(
        two_perps_paying(true, 100_000).report().unwrap_err(),
        MetricsError::AmbiguousFunding(SimTime(30), C)
    );
}

/// A fill at an instant whose mark comes later on the tape is counted in
/// `tape_order` and valued at the mark in force before it.
#[test]
fn a_fill_before_a_mark_of_its_instant_is_counted() {
    let perp = spec(PERP, InstrumentKind::Perpetual, Decimal::ONE);
    let run = Run {
        steps: vec![
            (
                0,
                VenueInput::Step(VenueStep::Listing(vec![(perp, Ticks(10_000))])),
                vec![mark(PERP, 0, dec(100, 0))],
                vec![],
            ),
            (
                20,
                VenueInput::Fundamental(Decimal::ONE),
                vec![fill(2, 0, 7, A, PERP, Side::Buy, 10_000, 1, 0)],
                vec![],
            ),
            (
                20,
                VenueInput::Step(VenueStep::Marks),
                vec![mark(PERP, 20, dec(101, 0))],
                vec![],
            ),
            (30, VenueInput::Stop, vec![], vec![]),
        ],
    };
    let lane = &run.result(A).lanes[0];
    assert_eq!(lane.tape_order, 1);
    // Bought 1 at 100 with the mark at 100: no spread; the mark to 101
    // that follows is inventory.
    assert_eq!(lane.attribution.spread_capture, Decimal::ZERO);
    assert_eq!(lane.attribution.inventory_pnl, Decimal::ONE);
}

/// Two listed instruments with different cash quanta are refused.
#[test]
fn two_cash_quanta_are_refused() {
    let mut s = spec(PERP2, InstrumentKind::Perpetual, Decimal::ONE)
        .spec()
        .clone();
    s.id = PERP2;
    let cents = s.validate(CashQuantum::new(dec(1, 2)).unwrap()).unwrap();
    let run = Run {
        steps: vec![(
            0,
            VenueInput::Step(VenueStep::Listing(vec![
                (
                    spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
                    Ticks(10_000),
                ),
                (cents, Ticks(10_000)),
            ])),
            vec![],
            vec![],
        )],
    };
    assert_eq!(run.report().unwrap_err(), MetricsError::MixedCashQuantum);
}
