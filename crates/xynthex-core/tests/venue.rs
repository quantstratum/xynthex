//! The venue state machine (XM2-18a): a whole small run through every step
//! of CORE 2.2, with the ledger at zero after every input, the same outputs
//! on every run and a golden hash in both CI jobs.

use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::checkpoint::{Checkpoint, CheckpointError, SegmentMeta, WorldId, state_digest};
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::collateral::CollateralView;
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::ledger::{Asset, Ledger, LedgerAccount, LedgerInput};
use xynthex_core::liquidation::{
    AdlRecord, LiquidationParams, LiquidationRecord, Outcome, PlanOrder, Target,
};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, ReplaceOrder, Side, Tif};
use xynthex_core::outputs::{CoreOutput, RejectReason};
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{IndexSource, ReferenceEngine, ReferenceParams, VolSurface};
use xynthex_core::risk::Gate;
use xynthex_core::router::{InstrumentStatus, Router};
use xynthex_core::scenario_margin::{MarginRule, PmParams};
use xynthex_core::sessions::{CloseReason, SessionClose, SessionOpen};
use xynthex_core::triggers::{
    CancelTrigger, PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerCommand, TriggerEvent,
    TriggerOp, TriggerReject, TriggerSource,
};
use xynthex_core::venue::{Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, DatedTerms, Decimal,
    FeeScheduleId, InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight,
    PublicationDecimals, Seq, SimDuration, SimTime, Ticks, ValidatedSpec,
};

const MM: AccountId = AccountId(1);
const TAKER: AccountId = AccountId(2);
const SPOT: InstrumentId = InstrumentId(0);
const PERP: InstrumentId = InstrumentId(1);
const FUT: InstrumentId = InstrumentId(2);
const CALL: InstrumentId = InstrumentId(3);
const PUT: InstrumentId = InstrumentId(4);
/// Expiry 120 s after t0, with a 4 s window.
const EXPIRY_S: u64 = 120;

fn sec(s: u64) -> SimTime {
    SimTime::from_millis(s * 1_000).unwrap()
}
fn dur(s: u64) -> SimDuration {
    SimDuration::from_millis(s * 1_000).unwrap()
}

fn spec(id: InstrumentId, kind: InstrumentKind, m: Decimal) -> ValidatedSpec {
    let dated = kind.is_dated().then(|| DatedTerms {
        expiry: sec(EXPIRY_S),
        listing_time: sec(0),
        settlement_window: dur(4),
        date_key: None,
    });
    let lot = if kind == InstrumentKind::Spot {
        dec!(0.001)
    } else {
        Decimal::ONE
    };
    let mut spec = InstrumentSpec {
        id,
        symbol: String::new(),
        kind,
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        settlement: AssetCode::new("USDC").unwrap(),
        contract_size: m,
        tick: dec!(0.01),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec.validate(CashQuantum::MICRO).unwrap()
}

fn specs() -> Vec<ValidatedSpec> {
    vec![
        spec(SPOT, InstrumentKind::Spot, Decimal::ONE),
        spec(PERP, InstrumentKind::Perpetual, Decimal::ONE),
        spec(FUT, InstrumentKind::Future, dec!(0.01)),
        spec(
            CALL,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Call,
            },
            dec!(0.1),
        ),
        spec(
            PUT,
            InstrumentKind::Option {
                strike: 100,
                right: OptionRight::Put,
            },
            dec!(0.1),
        ),
    ]
}

fn fees(spec: &ValidatedSpec) -> FeeSchedule {
    if matches!(spec.spec().kind, InstrumentKind::Option { .. }) {
        FeeSchedule {
            maker_bps: dec!(3),
            taker_bps: dec!(3),
            basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
        }
    } else {
        FeeSchedule {
            maker_bps: dec!(-1),
            taker_bps: dec!(5),
            basis: FeeBasis::Notional,
        }
    }
}

fn venue() -> (Venue, BookClockSetter) {
    venue_with(&[MM, TAKER], 0)
}

/// A venue over `accounts`, each endowed with 1,000,000 USDC and 1000 XYZ,
/// and MM's cash moved by `mm_cash` quanta.
fn venue_with(accounts: &[AccountId], mm_cash: i128) -> (Venue, BookClockSetter) {
    venue_funded(accounts, mm_cash, 0)
}

/// [`venue_with`] with `fund` quanta in `INSURANCE`.
fn venue_funded(accounts: &[AccountId], mm_cash: i128, fund: i128) -> (Venue, BookClockSetter) {
    let grants: Vec<_> = accounts
        .iter()
        .map(|a| {
            let extra = if *a == MM { mm_cash } else { 0 };
            (*a, 1_000_000_000_000 + extra, 1_000_000)
        })
        .collect();
    venue_custom(&grants, fund)
}

/// A venue over `grants` (account, USDC quanta, XYZ lots), with `fund`
/// quanta in `INSURANCE`.
fn venue_custom(grants: &[(AccountId, i128, i128)], fund: i128) -> (Venue, BookClockSetter) {
    venue_rule(grants, fund, MarginRule::M2)
}

/// [`venue_custom`] under `margin.rule = rule`.
fn venue_rule(
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    rule: MarginRule,
) -> (Venue, BookClockSetter) {
    venue_listed(grants, fund, rule, &specs())
}

/// [`venue_rule`] over the instruments `listed`.
fn venue_listed(
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    rule: MarginRule,
    listed: &[ValidatedSpec],
) -> (Venue, BookClockSetter) {
    let gate = Gate::new(MarginParams::default(), None).with_rule(rule);
    venue_gated(grants, fund, gate, listed)
}

/// [`venue_listed`] behind `gate`.
fn venue_gated(
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    gate: Gate,
    listed: &[ValidatedSpec],
) -> (Venue, BookClockSetter) {
    let accounts: Vec<AccountId> = grants.iter().map(|g| g.0).collect();
    let accounts = &accounts[..];
    let (clock, setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(18), false);
    let mut ledger = Ledger::new(
        CashQuantum::MICRO,
        accounts,
        listed
            .iter()
            .cloned()
            .map(|s| {
                let f = fees(&s);
                (s, f)
            })
            .collect(),
    )
    .unwrap();
    ledger
        .apply(&LedgerInput::Endowment {
            seq: Seq(0),
            t: sec(0),
            grants: grants
                .iter()
                .map(|(a, usdc, xyz)| (*a, CashQ(*usdc), BaseQ(*xyz)))
                .collect(),
        })
        .unwrap();
    ledger
        .apply(&LedgerInput::InsuranceEndowment {
            seq: Seq(0),
            t: sec(0),
            amount: CashQ(fund),
        })
        .unwrap();
    let exchange = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    let refs = ReferenceEngine::new(ReferenceParams {
        decimals: PublicationDecimals::default(),
        source: IndexSource::Fundamental,
        initial_index: dec!(100),
        index_interval: dur(1),
        mark_interval: dur(1),
        option_mark_interval: dur(1),
        fixing_interval: dur(1),
        r: dec!(0.04),
        q: Decimal::ZERO,
        mark_max_spread_bps: dec!(100),
        impact_qty: Lots(1),
        half_life: dur(60),
        fut_max_basis: dec!(0.05),
        perp_max_basis: dec!(0.03),
        vol: VolSurface {
            sigma_base: dec!(0.8),
            a: dec!(-0.1),
            c: dec!(0.5),
            f_min: dec!(0.5),
            f_max: dec!(3),
            tau_ref: dur(30 * 86_400),
            beta: Decimal::ZERO,
        },
        vol_source: xynthex_core::book_vol::VolSource::Fundamental,
    })
    .unwrap();
    let funding = FundingEngine::new(
        FundingParams {
            interval: dur(60),
            premium_interval: dur(10),
            impact_qty: Lots(1),
            r: dec!(0.04),
            q: Decimal::ZERO,
            c1: dec!(0.0005),
            cap: dec!(0.0075),
        },
        &[PERP],
    )
    .unwrap();
    let v = Venue::new(
        exchange,
        refs,
        funding,
        MarginParams::default(),
        PublicationDecimals::default(),
        accounts.to_vec(),
    );
    (v, setter)
}

fn order(
    account: AccountId,
    cl: u64,
    id: InstrumentId,
    side: Side,
    price: u128,
    qty: u64,
    tif: Tif,
) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(account.get())),
        account,
        cl_ord_id: ClOrdId(cl),
        instrument: id,
        side,
        qty: Lots(qty),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif,
        },
    })))
}

/// Runs the scenario and returns every output, in order.
/// ADR 0018 section 5: `account`'s M2 admission sums from its record equal
/// those of a record built from scratch (in release builds too). The check
/// syncs the record, which no output reads.
fn assert_sums(v: &mut Venue, account: AccountId) {
    if let Some([record, fresh]) = v.admission_sums(account) {
        assert_eq!(record, fresh, "the M2 sums of {account:?}");
    }
}

fn scenario() -> Vec<String> {
    let (mut v, mut setter) = venue();
    let mut seq = 0_u64;
    let mut log = Vec::new();
    let mut step = |v: &mut Venue, t: SimTime, input: VenueInput, log: &mut Vec<String>| {
        seq += 1;
        setter.set(t).unwrap();
        let out = v.apply(Seq(seq), t, &input);
        assert!(
            !out.iter().any(VenueOutput::is_fatal),
            "{input:?} -> {out:?}"
        );
        v.exchange().ledger().check_zero_sum().unwrap();
        // Every venue event of the run (fills, funding, expiry, marks)
        // keeps the M2 records equal to a recomputation.
        assert_sums(v, MM);
        assert_sums(v, TAKER);
        log.extend(out.iter().map(|o| format!("{seq} {o:?}")));
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    step(
        &mut v,
        sec(0),
        VenueInput::Step(VenueStep::Listing(collars)),
        &mut log,
    );
    let mut cl = 0;
    for s in 1..=EXPIRY_S {
        let t = sec(s);
        // A deterministic walk of the fundamental.
        let walk = Decimal::from(s % 7) * dec!(0.05) - dec!(0.15);
        step(
            &mut v,
            t,
            VenueInput::Fundamental(dec!(100) + walk),
            &mut log,
        );
        for sub in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
            step(&mut v, t, VenueInput::Step(sub), &mut log);
        }
        if s % 10 == 0 {
            step(
                &mut v,
                t,
                VenueInput::Step(VenueStep::PremiumSample),
                &mut log,
            );
        }
        if s % 60 == 0 {
            step(&mut v, t, VenueInput::Step(VenueStep::Funding), &mut log);
        }
        if s == EXPIRY_S {
            step(&mut v, t, VenueInput::Step(VenueStep::Expiry), &mut log);
        }
        step(&mut v, t, VenueInput::Step(VenueStep::Collateral), &mut log);
        if s < EXPIRY_S - 4 && s % 5 == 1 {
            // The MM rests a two-sided book; the taker lifts one lot.
            let at = t.checked_add(SimDuration(1)).unwrap();
            for (id, bid, ask) in [
                (PERP, 9_990, 10_010),
                (FUT, 10_000, 10_020),
                (CALL, 460, 480),
                (PUT, 460, 480),
                (SPOT, 9_995, 10_005),
            ] {
                cl += 1;
                step(
                    &mut v,
                    at,
                    order(MM, cl, id, Side::Buy, bid, 2, Tif::Gtc),
                    &mut log,
                );
                cl += 1;
                step(
                    &mut v,
                    at,
                    order(MM, cl, id, Side::Sell, ask, 2, Tif::Gtc),
                    &mut log,
                );
                cl += 1;
                let side = if s % 2 == 1 { Side::Buy } else { Side::Sell };
                let price = if side == Side::Buy { ask } else { bid };
                step(
                    &mut v,
                    at,
                    order(TAKER, cl, id, side, price, 1, Tif::Ioc),
                    &mut log,
                );
            }
        }
    }
    log
}

fn fnv(lines: &[String]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for line in lines {
        for b in line.bytes().chain(std::iter::once(b'\n')) {
            // FNV-1a, modulo 2^64 by masking a u128 product.
            let x = u128::from(h ^ u64::from(b)) * 0x0100_0000_01b3;
            h = u64::try_from(x & u128::from(u64::MAX)).unwrap();
        }
    }
    h
}

#[test]
fn a_whole_run_settles_and_is_deterministic() {
    let first = scenario();
    assert_eq!(first, scenario());
    let has = |p: &str| first.iter().any(|l| l.contains(p));
    for kind in [
        "Fundamental(",
        "Index(",
        "Fixing(",
        "Mark(",
        "Funding(",
        "Expiry(",
        "Collateral(",
        "Fill(",
    ] {
        assert!(has(kind), "no {kind} output");
    }
    assert_eq!((fnv(&first), first.len()), GOLDEN);
}

/// The hash of every output line of the run, and their count, the same in
/// both CI jobs.
const GOLDEN: (u64, usize) = (0x9234_7100_6bb7_9771, 2774);

/// A failed listing keeps the seed of the listing before it, then stops.
#[test]
fn a_fatal_keeps_the_committed_prefix() {
    let (mut v, mut setter) = venue();
    setter.set(sec(0)).unwrap();
    let spot = spec(SPOT, InstrumentKind::Spot, Decimal::ONE);
    let out = v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(vec![
            (spot.clone(), Ticks(1)),
            (spot, Ticks(1)),
        ])),
    );
    assert!(
        matches!(
            out.as_slice(),
            [VenueOutput::Mark(_), VenueOutput::Fatal(_)]
        ),
        "{out:?}"
    );
}

/// The state a view publishes is the one admission and the next view use.
#[test]
fn a_published_default_persists() {
    let (mut v, mut setter) = venue();
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    setter.set(sec(1)).unwrap();
    v.apply(
        Seq(2),
        sec(1),
        &order(TAKER, 1, CALL, Side::Buy, 500, 100_000, Tif::Gtc),
    );
    v.apply(
        Seq(3),
        sec(1),
        &order(MM, 2, CALL, Side::Sell, 500, 100_000, Tif::Gtc),
    );
    v.apply(Seq(4), sec(1), &VenueInput::Fundamental(dec!(1000)));
    v.apply(Seq(5), sec(1), &VenueInput::Step(VenueStep::Index));
    v.apply(Seq(6), sec(1), &VenueInput::Step(VenueStep::Marks));
    let views = v.apply(Seq(7), sec(1), &VenueInput::Step(VenueStep::Collateral));
    let mm = views.iter().find_map(|o| match o {
        VenueOutput::Collateral(view) if view.account == MM => Some(view.state),
        _ => None,
    });
    assert_eq!(
        mm,
        Some(xynthex_core::ledger::collateral::AccountState::Default)
    );
    assert_eq!(v.exchange().exchange().admission().state(MM), mm);
}

/// A zero fundamental (the R-FULL host's stand-in for a kernel failure)
/// halts the run at the index step: the index refuses a value that is not
/// positive.
#[test]
fn a_zero_fundamental_halts_at_the_index() {
    let (mut v, mut setter) = venue();
    setter.set(sec(1)).unwrap();
    let _ = v.apply(Seq(1), sec(1), &VenueInput::Fundamental(Decimal::ZERO));
    let out = v.apply(Seq(2), sec(1), &VenueInput::Step(VenueStep::Index));
    assert!(out.iter().any(VenueOutput::is_fatal), "{out:?}");
}

/// XM3-10 (ADR 0014 section 7): the exported margin view equals the
/// collateral view of sub-step 2.8 at the same `seq`, with the account's
/// positions and resting orders at that input.
#[test]
fn the_margin_view_equals_the_core_view_at_the_same_seq() {
    let (mut v, mut setter) = venue();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    let mut seq = 0;
    let mut step = |v: &mut Venue, t: SimTime, input: VenueInput| {
        seq += 1;
        setter.set(t).unwrap();
        let out = v.apply(Seq(seq), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        (seq, out)
    };
    step(
        &mut v,
        sec(0),
        VenueInput::Step(VenueStep::Listing(collars)),
    );
    step(&mut v, sec(1), VenueInput::Fundamental(dec!(100)));
    for s in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        step(&mut v, sec(1), VenueInput::Step(s));
    }
    // MM rests a bid and an ask; the taker lifts the ask: MM is short one
    // future and still has its bid resting.
    step(
        &mut v,
        sec(1),
        order(MM, 1, FUT, Side::Buy, 9_900, 2, Tif::Gtc),
    );
    step(
        &mut v,
        sec(1),
        order(MM, 2, FUT, Side::Sell, 10_100, 1, Tif::Gtc),
    );
    step(
        &mut v,
        sec(1),
        order(TAKER, 1, FUT, Side::Buy, 10_100, 1, Tif::Ioc),
    );
    let (at, out) = step(&mut v, sec(2), VenueInput::Step(VenueStep::Collateral));
    let core = out
        .iter()
        .find_map(|o| match o {
            VenueOutput::Collateral(c) if c.account == MM => Some(*c),
            _ => None,
        })
        .unwrap();
    let exported = v.margin_view(MM).unwrap();
    assert_eq!(exported.seq, Seq(at));
    assert_eq!(exported.view, core);
    assert_eq!(exported.positions.len(), 1);
    assert_eq!(exported.positions[0].instrument, FUT);
    assert_eq!(exported.positions[0].contracts, dec!(-1));
    assert_eq!(exported.reservations.len(), 1);
    assert_eq!(exported.reservations[0].side, Side::Buy);
}

/// `liq.*` for the XM3-11a tests: a 5 % cap, 10 levels, to `target`.
fn liq(target: Target) -> LiquidationParams {
    LiquidationParams {
        max_slippage: dec!(0.05),
        option_max_slippage: None,
        max_levels: 10,
        target,
        order: xynthex_core::liquidation::Order::LargestMm,
        bankrupt_wait: None,
    }
}

/// The liquidation records of `out`.
fn records(out: &[VenueOutput]) -> Vec<LiquidationRecord> {
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Liquidation(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

/// A third account, short like MM in [`Shock::shorts`].
const SHORT2: AccountId = AccountId(3);

/// A perp scenario for 2.9: each of `shorts` sells 1500 perps to the
/// taker at 100 (MM also rests a future bid), the fundamental moves to
/// `fundamental`, the taker offers `ask` perps at `ask_at` times the mark
/// and bids for `bid` lots of spot at 990, then 2.8 runs.
struct Shock {
    params: Option<LiquidationParams>,
    accounts: Vec<AccountId>,
    shorts: Vec<AccountId>,
    /// Lots each short sells, in order; 1500 when absent.
    lots: Vec<u64>,
    mm_cash: i128,
    /// Quanta in `INSURANCE`, the plan's loss budget; ample by default, so
    /// the budget does not bind.
    fund: i128,
    fundamental: Decimal,
    ask_at: Decimal,
    ask: u64,
    bid: u64,
    bid_px: u128,
    halt_perp: bool,
    /// Triggers placed before 2.8.
    triggers: Vec<PlaceTrigger>,
    /// External accounts, one session each.
    external: Vec<AccountId>,
}

impl Shock {
    fn new(params: Option<LiquidationParams>) -> Self {
        Self {
            params,
            accounts: vec![MM, TAKER],
            shorts: vec![MM],
            lots: Vec::new(),
            mm_cash: 0,
            fund: 1_000_000_000_000_000,
            fundamental: dec!(1000),
            ask_at: Decimal::ONE,
            ask: 2_000,
            bid: 100_000,
            bid_px: 99_000,
            halt_perp: false,
            triggers: Vec::new(),
            external: Vec::new(),
        }
    }
}

/// A venue mid-scenario: the next `seq` and the book clock.
struct Run {
    v: Venue,
    setter: BookClockSetter,
    seq: u64,
    /// Every input applied, with its outputs, in order.
    log: Vec<(Seq, SimTime, VenueInput, Vec<VenueOutput>)>,
}

impl Run {
    fn step(&mut self, t: SimTime, input: VenueInput) -> Vec<VenueOutput> {
        self.seq += 1;
        self.setter.set(t).unwrap();
        let out = self.v.apply(Seq(self.seq), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        self.log.push((Seq(self.seq), t, input, out.clone()));
        out
    }

    fn mark(&self, id: InstrumentId) -> Decimal {
        self.v.marks()[&id]
    }
}

/// Runs `s` through 2.8 at 2 s; returns the run and the 2.8 outputs.
fn shock(s: &Shock) -> (Run, Vec<VenueOutput>) {
    let (v, setter) = venue_funded(&s.accounts, s.mm_cash, s.fund);
    let v = match s.params {
        Some(p) => v.with_liquidation(p),
        None => v,
    };
    let v = if s.external.is_empty() {
        v
    } else {
        v.with_external_accounts(s.external.iter().map(|a| (*a, 1)))
            .unwrap()
    };
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    for (n, a) in s.shorts.iter().enumerate() {
        let cl = 10 + n as u64;
        let lots = s.lots.get(n).copied().unwrap_or(1_500);
        r.step(
            sec(1),
            order(*a, cl, PERP, Side::Sell, 10_000, lots, Tif::Gtc),
        );
        r.step(
            sec(1),
            order(TAKER, cl, PERP, Side::Buy, 10_000, lots, Tif::Ioc),
        );
    }
    r.step(sec(1), order(MM, 2, FUT, Side::Buy, 9_000, 1, Tif::Gtc));
    r.step(sec(2), VenueInput::Fundamental(s.fundamental));
    r.step(sec(2), VenueInput::Step(VenueStep::Index));
    r.step(sec(2), VenueInput::Step(VenueStep::Marks));
    if s.ask > 0 {
        let ask = (r.mark(PERP) * s.ask_at / dec!(0.01))
            .ceil()
            .to_string()
            .parse::<u128>()
            .unwrap();
        r.step(
            sec(2),
            order(TAKER, 2, PERP, Side::Sell, ask, s.ask, Tif::Gtc),
        );
    }
    if s.bid > 0 {
        r.step(
            sec(2),
            order(TAKER, 3, SPOT, Side::Buy, s.bid_px, s.bid, Tif::Gtc),
        );
    }
    if s.halt_perp {
        assert!(r.v.set_status(PERP, InstrumentStatus::Halted));
    }
    for p in &s.triggers {
        r.step(sec(2), VenueInput::Trigger(TriggerCommand::Place(*p)));
    }
    let views = r.step(sec(2), VenueInput::Step(VenueStep::Collateral));
    (r, views)
}

/// The previous helper's shape: the default shock.
fn shocked_perp(
    params: Option<LiquidationParams>,
) -> (Venue, BookClockSetter, u64, Vec<VenueOutput>) {
    let (r, views) = shock(&Shock::new(params));
    (r.v, r.setter, r.seq + 1, views)
}

/// The view of `account` in `out`.
fn view_of(out: &[VenueOutput], account: AccountId) -> Option<CollateralView> {
    out.iter().find_map(|o| match o {
        VenueOutput::Collateral(c) if c.account == account => Some(*c),
        _ => None,
    })
}

/// The trades of `out` as `(instrument, price, qty)`.
fn trades(out: &[VenueOutput]) -> Vec<(InstrumentId, Ticks, Lots)> {
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Trade(t)) => Some((t.instrument, t.price, t.qty)),
            _ => None,
        })
        .collect()
}

/// A run at 1 s with the index at 100, over `grants` with an ample fund,
/// under `xynthex-m2/3` and liquidating to `target`.
fn live_run(grants: &[(AccountId, i128, i128)], target: Target) -> Run {
    let (v, setter) = venue_rule(grants, 1_000_000 * USDC, MarginRule::M2V3);
    let mut r = Run {
        v: v.with_liquidation(liq(target)),
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    marks_at(&mut r, 1, dec!(100));
    r
}

/// The fundamental at `value` and the marks of `t` s.
fn marks_at(r: &mut Run, t: u64, value: Decimal) {
    r.step(sec(t), VenueInput::Fundamental(value));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(t), VenueInput::Step(st));
    }
}

/// The views of `t` s, and the liquidation if an account is due.
fn views_at(r: &mut Run, t: u64) -> (Vec<VenueOutput>, Vec<VenueOutput>) {
    let views = r.step(sec(t), VenueInput::Step(VenueStep::Collateral));
    let due = records(&views)
        .iter()
        .any(|x| matches!(x, LiquidationRecord::Due(_)));
    let pass = if due {
        r.step(sec(t), VenueInput::Step(VenueStep::Liquidation))
    } else {
        Vec::new()
    };
    (views, pass)
}

/// QA N33: an account short an option whose mark went to zero. The slippage
/// cap was a share of the mark, so zero: the ask at two ticks was never
/// taken, and each retry cancelled the account's own resting buy and its
/// reduce only trigger. Now a retry that can close nothing keeps both, and
/// an ask within 0.1 % of the index is taken.
#[test]
fn qa_n33_a_worthless_short_option_is_closed_and_a_futile_retry_cancels_nothing() {
    let mut r = live_run(
        &[(MM, 1_000_000 * USDC, 0), (TAKER, 97 * USDC, 0)],
        Target::Maintenance,
    );
    // TAKER sells 50 calls near their mark and buys 2 perps at 100.
    let premium = (r.mark(CALL) / dec!(0.01)).floor().to_string();
    let premium = premium.parse::<u128>().unwrap().max(1);
    r.step(sec(1), order(MM, 1, CALL, Side::Buy, premium, 50, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 1, CALL, Side::Sell, premium, 50, Tif::Ioc),
    );
    r.step(sec(1), order(MM, 2, PERP, Side::Sell, 10_000, 2, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 2, PERP, Side::Buy, 10_000, 2, Tif::Ioc),
    );
    let q = |r: &Run, id| r.v.exchange().ledger().position(TAKER, id).q;
    assert_eq!((q(&r, CALL), q(&r, PERP)), (-50, 2));
    // The calls end worthless; the perps lose about 80 USDC.
    marks_at(&mut r, 2, dec!(60));
    assert!(r.mark(CALL) < dec!(0.01), "{}", r.mark(CALL));
    let bid = (r.mark(PERP) / dec!(0.01)).floor().to_string();
    r.step(
        sec(2),
        order(MM, 3, PERP, Side::Buy, bid.parse().unwrap(), 2, Tif::Gtc),
    );
    // The first pass closes the perps and has no ask for the calls.
    let (_, pass) = views_at(&mut r, 2);
    assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Open));
    assert_eq!((q(&r, CALL), q(&r, PERP)), (-50, 0));
    // The account rests its own closing buy and a reduce only trigger.
    let rest = r.step(sec(2), order(TAKER, 3, CALL, Side::Buy, 1, 50, Tif::Gtc));
    let rest = accepted(&rest);
    let closing = PlaceTrigger {
        reduce_only: true,
        ..trigger(
            TAKER,
            4,
            CALL,
            Side::Buy,
            TriggerSource::Mark,
            TriggerOp::AtOrAbove,
            1_000_000,
        )
    };
    let adding = PlaceTrigger {
        reduce_only: false,
        cl_ord_id: ClOrdId(5),
        ..closing
    };
    place(&mut r, sec(2), closing);
    place(&mut r, sec(2), adding);
    for t in 3..6 {
        marks_at(&mut r, t, dec!(60));
        let (views, pass) = views_at(&mut r, t);
        assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Open));
        assert!(
            r.v.exchange().exchange().table().get(rest).is_some(),
            "the closing buy stays at {t} s: {pass:?}"
        );
        // Only the trigger that is not reduce only goes, once.
        assert_eq!(trigger_events(&views).len(), usize::from(t == 3));
        assert_eq!(r.v.triggers().open().count(), 1);
    }
    // An ask far beyond the allowance (0.06) is not taken, one at two ticks
    // is, and the account recovers.
    r.step(sec(5), order(MM, 4, CALL, Side::Sell, 50, 50, Tif::Gtc));
    marks_at(&mut r, 6, dec!(60));
    let (_, pass) = views_at(&mut r, 6);
    assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Open));
    assert!(trades(&pass).is_empty());
    r.step(sec(6), order(MM, 5, CALL, Side::Sell, 2, 50, Tif::Gtc));
    marks_at(&mut r, 7, dec!(60));
    let (_, pass) = views_at(&mut r, 7);
    let traded = trades(&pass);
    assert!(!traded.is_empty(), "{pass:?}");
    assert!(traded.iter().all(|t| (t.0, t.1) == (CALL, Ticks(2))));
    assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Recovered));
    assert!(q(&r, CALL) > -50);
    r.v.exchange().ledger().check_zero_sum().unwrap();
}

/// QA N34: `Maintenance` stops at the first lot that brings collateral back
/// to `mm`, so the account is healthy at the marks of the pass and due again
/// at the next small move. `MaintenanceBuffer` leaves a tenth of `mm` to
/// spare, by selling XYZ first when the account holds it, and closes little
/// more.
#[test]
fn qa_n34_a_liquidation_leaves_a_cushion_over_maintenance() {
    let run = |target: Target, xyz: i128| {
        let mut r = live_run(
            &[
                (MM, 10_000_000 * USDC, 1_000_000),
                (TAKER, 15_100 * USDC, xyz),
            ],
            target,
        );
        r.step(
            sec(1),
            order(MM, 1, PERP, Side::Sell, 10_000, 1_000, Tif::Gtc),
        );
        r.step(
            sec(1),
            order(TAKER, 1, PERP, Side::Buy, 10_000, 1_000, Tif::Ioc),
        );
        // 1,000 long from 100: about 4,050 of collateral against 4,450.
        marks_at(&mut r, 2, dec!(89));
        let bid = (r.mark(PERP) / dec!(0.01)).floor().to_string();
        r.step(
            sec(2),
            order(
                MM,
                2,
                PERP,
                Side::Buy,
                bid.parse().unwrap(),
                1_000,
                Tif::Gtc,
            ),
        );
        r.step(
            sec(2),
            order(MM, 3, SPOT, Side::Buy, 8_900, 100_000, Tif::Gtc),
        );
        let (_, pass) = views_at(&mut r, 2);
        assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Recovered));
        let after = r.v.margin_view(TAKER).unwrap().view;
        // Recovered is true at the marks of the pass under either target.
        assert!(after.collateral >= after.mm, "{after:?}");
        let left = r.v.exchange().ledger().position(TAKER, PERP).q;
        // The next marks: 0.1 % lower.
        marks_at(&mut r, 3, dec!(88.9));
        let (_, again) = views_at(&mut r, 3);
        r.v.exchange().ledger().check_zero_sum().unwrap();
        (after, left, !again.is_empty())
    };
    let (at_mm, plain_left, again) = run(Target::Maintenance, 0);
    assert!(again, "at maintenance the next move makes it due again");
    assert!(at_mm.collateral < at_mm.mm + at_mm.mm / 100);
    let (after, left, again) = run(Target::MaintenanceBuffer, 0);
    assert!(!again, "{after:?}");
    assert!(after.collateral * 10 >= after.mm * 11, "{after:?}");
    // No more than needed: within a lot of the target, far from half.
    assert!(
        after.collateral * 10 < after.mm * 11 + 100 * USDC,
        "{after:?}"
    );
    assert!(left < plain_left && left > 750, "{left} of {plain_left}");
    // 100 XYZ: the sale alone gives the cushion, no perpetual is closed.
    let (after, left, again) = run(Target::MaintenanceBuffer, 100_000);
    assert!(!again && left == 1_000, "{after:?} {left}");
    assert!(after.collateral * 10 >= after.mm * 11, "{after:?}");
    assert!(after.xyz > 80_000, "{after:?}");
}

/// QA N35: an account whose passes end `Open` and that a view then finds
/// healthy leaves the liquidation with a taped `Recovered`; it left it with
/// no output, so every edge kept the last `Open`.
#[test]
fn qa_n35_an_account_that_heals_by_itself_ends_its_liquidation() {
    let mut r = live_run(
        &[(MM, 1_000_000 * USDC, 0), (TAKER, 150 * USDC, 0)],
        Target::MaintenanceBuffer,
    );
    r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 10, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 1, PERP, Side::Buy, 10_000, 10, Tif::Ioc),
    );
    marks_at(&mut r, 2, dec!(86));
    let (_, pass) = views_at(&mut r, 2);
    assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Open));
    marks_at(&mut r, 3, dec!(100));
    let (views, _) = views_at(&mut r, 3);
    assert_eq!(
        records(&views),
        vec![LiquidationRecord::Ended {
            account: TAKER,
            outcome: Outcome::Recovered,
        }]
    );
    assert!(r.v.in_liquidation().is_empty());
    // Once.
    marks_at(&mut r, 4, dec!(100));
    assert!(records(&views_at(&mut r, 4).0).is_empty());
}

/// Liquidation off (`None`, every run before schema 5): no record, no
/// state.
#[test]
fn liquidation_off_records_nothing() {
    let (v, _, _, views) = shocked_perp(None);
    assert!(records(&views).is_empty());
    assert!(v.in_liquidation().is_empty());
}

/// XM3-11a (ADR 0014 sections 2 to 4): the stressed account is due at 2.8;
/// at 2.9 phase 1 cancels its future bid, the spot sale hits the taker's
/// bid, and the margin-rs plan closes the perp against the taker's offer.
/// Flat with base left to sell, the pass ends `Open`.
#[test]
fn a_due_linear_account_is_cancelled_sold_and_closed() {
    let (mut v, mut setter, seq, views) = shocked_perp(Some(liq(Target::Flat)));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    assert!(v.in_liquidation().contains(&MM));
    setter.set(sec(2)).unwrap();
    let out = v.apply(Seq(seq), sec(2), &VenueInput::Step(VenueStep::Liquidation));
    assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
    // Phase 1: the future bid, cancelled for liquidation, first.
    assert!(
        matches!(out.first(), Some(VenueOutput::Core(o)) if format!("{o:?}").contains("Liquidation")),
        "{out:?}"
    );
    let recs = records(&out);
    assert!(matches!(&recs[0], LiquidationRecord::Started(view) if view.account == MM));
    let plan = recs
        .iter()
        .find_map(|r| match r {
            LiquidationRecord::Plan { orders, rule, .. } => Some((orders.clone(), rule.clone())),
            _ => None,
        })
        .expect("a plan");
    assert_eq!(plan.1, "xynthex-m2/1");
    assert_eq!(plan.0.len(), 1);
    assert_eq!(plan.0[0].instrument, PERP);
    assert_eq!(plan.0[0].side, Side::Buy);
    assert_eq!(plan.0[0].qty, Lots(1_500));
    assert_eq!(
        recs.last(),
        Some(&LiquidationRecord::Ended {
            account: MM,
            outcome: Outcome::Open,
        })
    );
    let after = v.margin_view(MM).unwrap();
    assert!(
        after
            .positions
            .iter()
            .all(|p| p.kind == InstrumentKind::Spot || p.contracts.is_zero())
    );
    assert!(after.reservations.is_empty());
    // 100 XYZ sold: the holding fell by the taker's bid.
    assert_eq!(after.view.xyz, 1_000_000 - 100_000);
    assert!(v.in_liquidation().contains(&MM));
    v.exchange().ledger().check_zero_sum().unwrap();
    // The phase 1 cancel and the plan's fills reach MM's M2 record.
    assert_sums(&mut v, MM);
}

/// A liquidation step with no account due is a broken schedule: fatal.
#[test]
fn a_liquidation_step_with_nothing_due_is_fatal() {
    let (mut v, mut setter) = venue();
    v = v.with_liquidation(liq(Target::Maintenance));
    setter.set(sec(1)).unwrap();
    let out = v.apply(Seq(1), sec(1), &VenueInput::Step(VenueStep::Liquidation));
    assert!(out.iter().any(VenueOutput::is_fatal), "{out:?}");
}

/// An option position enters the plan (XM3-11b). The short call finds
/// no ask within the cap, so the plan has no order; with an empty fund the
/// shortfall goes to ADL, which closes the call against the long taker
/// while MM's unsold XYZ keeps the pass `Open`.
/// An option close pays its cash in full, as a premium: the bankrupt side
/// pays `A * (N - Y') / N` = 8100.000117 for a value of 9000.00013 and
/// `Y'` = 900.000013 (the 10 % cap), the taker receives it, and the ledger
/// sums to zero.
#[test]
fn an_option_position_is_planned_and_deleveraged() {
    let (v, mut setter) = venue();
    let mut v = v.with_liquidation(liq(Target::Maintenance));
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    setter.set(sec(1)).unwrap();
    v.apply(
        Seq(2),
        sec(1),
        &order(TAKER, 1, CALL, Side::Buy, 500, 100_000, Tif::Gtc),
    );
    v.apply(
        Seq(3),
        sec(1),
        &order(MM, 2, CALL, Side::Sell, 500, 100_000, Tif::Gtc),
    );
    v.apply(Seq(4), sec(1), &VenueInput::Fundamental(dec!(1000)));
    v.apply(Seq(5), sec(1), &VenueInput::Step(VenueStep::Index));
    v.apply(Seq(6), sec(1), &VenueInput::Step(VenueStep::Marks));
    let views = v.apply(Seq(7), sec(1), &VenueInput::Step(VenueStep::Collateral));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    let out = v.apply(Seq(8), sec(1), &VenueInput::Step(VenueStep::Liquidation));
    assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
    let recs = records(&out);
    assert!(recs.iter().any(|r| matches!(
        r,
        LiquidationRecord::Plan { orders, rule, .. } if orders.is_empty() && rule == "xynthex-m2/1"
    )));
    let closes: Vec<(AccountId, i128, i64)> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::AdlClose(f)) if f.instrument == CALL => {
                Some((f.account, f.cash, f.position))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        closes,
        vec![(MM, -8_100_000_117_000, 0), (TAKER, 8_100_000_117_000, 0)]
    );
    // MM still holds XYZ the empty spot book could not buy: the pass is
    // `Open`, and with an empty fund there is nothing to earmark.
    assert_eq!(outcome_of(&out, MM), Some(Outcome::Open));
    assert!(v.earmarks().is_empty());
    v.exchange().ledger().check_zero_sum().unwrap();
}

/// The outcome of `account` in `out`.
fn outcome_of(out: &[VenueOutput], account: AccountId) -> Option<Outcome> {
    records(out).into_iter().find_map(|r| match r {
        LiquidationRecord::Ended {
            account: a,
            outcome,
        } if a == account => Some(outcome),
        _ => None,
    })
}

/// The plan orders of `account` in `out`.
fn plan_of(out: &[VenueOutput], account: AccountId) -> Option<Vec<PlanOrder>> {
    records(out).into_iter().find_map(|r| match r {
        LiquidationRecord::Plan {
            account: a, orders, ..
        } if a == account => Some(orders),
        _ => None,
    })
}

/// ADR 0014 section 7: the trigger is `collateral < mm`. At
/// `collateral == mm` the account is not due; one quantum less, it is.
#[test]
fn the_trigger_is_strictly_below_maintenance() {
    let mut s = Shock::new(Some(liq(Target::Maintenance)));
    s.fundamental = dec!(110);
    s.ask = 0;
    s.bid = 0;
    let (_, views) = shock(&s);
    let v = view_of(&views, MM).unwrap();
    let excess = v.collateral - v.mm;
    assert!(excess > 0, "{v:?}");
    s.mm_cash = -excess;
    let (_, views) = shock(&s);
    let at = view_of(&views, MM).unwrap();
    assert_eq!(at.collateral, at.mm);
    assert!(records(&views).is_empty(), "{views:?}");
    s.mm_cash = -excess - 1;
    let (_, views) = shock(&s);
    let below = view_of(&views, MM).unwrap();
    assert_eq!(below.collateral, below.mm - 1);
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
}

/// `liq.order = cash-first` reaching the venue (validation bypassed) is
/// fatal at the start of 2.9: no cancel, no spot sale, no plan.
#[test]
fn a_cash_first_order_is_fatal_before_any_cancel() {
    let mut p = liq(Target::Flat);
    p.order = xynthex_core::liquidation::Order::CashFirst;
    let (mut r, _) = shock(&Shock::new(Some(p)));
    r.seq += 1;
    r.setter.set(sec(2)).unwrap();
    let out = r.v.apply(
        Seq(r.seq),
        sec(2),
        &VenueInput::Step(VenueStep::Liquidation),
    );
    assert!(out.iter().any(VenueOutput::is_fatal), "{out:?}");
    assert!(
        out.iter()
            .any(|o| o.is_fatal() && format!("{o:?}").contains("liq.order")),
        "{out:?}"
    );
    assert!(trades(&out).is_empty(), "{out:?}");
    assert!(
        !out.iter()
            .any(|o| format!("{o:?}").contains("Cancelled(Liquidation)")),
        "{out:?}"
    );
}

/// Phase 1 runs before any liquidation order: every cancel of reason
/// `Liquidation` precedes the first trade of the step.
#[test]
fn cancels_come_before_orders() {
    let (mut r, _) = shock(&Shock::new(Some(liq(Target::Flat))));
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    let first_trade = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Core(CoreOutput::Trade(_))))
        .unwrap();
    let cancels: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, o)| format!("{o:?}").contains("Cancelled(Liquidation)"))
        .map(|(n, _)| n)
        .collect();
    assert!(!cancels.is_empty(), "{out:?}");
    assert!(cancels.iter().all(|n| *n < first_trade));
}

/// Two due accounts short the same perp: in id order, the first plan
/// takes 1500 of the 2000 offered, the second the 500 left, and stays
/// `Open`. Partial fill of the spot sale: the second account's sale finds
/// no bid left and nothing trades.
#[test]
fn two_due_accounts_share_one_book_in_id_order() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    s.accounts = vec![MM, TAKER, SHORT2];
    s.shorts = vec![MM, SHORT2];
    let (mut r, views) = shock(&s);
    assert_eq!(
        records(&views),
        vec![LiquidationRecord::Due(vec![MM, SHORT2])]
    );
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    assert_eq!(plan_of(&out, MM).unwrap()[0].qty, Lots(1_500));
    assert_eq!(plan_of(&out, SHORT2).unwrap()[0].qty, Lots(500));
    assert_eq!(outcome_of(&out, SHORT2), Some(Outcome::Open));
    let spot: Vec<_> = trades(&out).into_iter().filter(|t| t.0 == SPOT).collect();
    assert_eq!(spot, vec![(SPOT, Ticks(99_000), Lots(100_000))]);
    r.v.exchange().ledger().check_zero_sum().unwrap();
}

/// The spot sale fills partially (100 of 1000 XYZ); the rest is offered
/// again at the next view when a new bid appears.
#[test]
fn unfilled_base_is_offered_again() {
    let (mut r, _) = shock(&Shock::new(Some(liq(Target::Flat))));
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    assert_eq!(outcome_of(&out, MM), Some(Outcome::Open));
    r.step(
        sec(3),
        order(TAKER, 4, SPOT, Side::Buy, 99_000, 100_000, Tif::Gtc),
    );
    let views = r.step(sec(3), VenueInput::Step(VenueStep::Collateral));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Liquidation));
    assert_eq!(trades(&out), vec![(SPOT, Ticks(99_000), Lots(100_000))]);
    assert_eq!(r.v.margin_view(MM).unwrap().view.xyz, 800_000);
}

/// Nothing trades beyond the cap: perps offered 6 % above the mark and a
/// spot bid below `I_t * 0.95` are left alone; the plan is empty and the
/// account stays `Open`.
#[test]
fn no_order_trades_beyond_the_cap() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    s.ask_at = dec!(1.06);
    s.bid_px = 94_000;
    let (mut r, _) = shock(&s);
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    assert!(trades(&out).is_empty(), "{out:?}");
    assert_eq!(plan_of(&out, MM), Some(Vec::new()));
    assert_eq!(outcome_of(&out, MM), Some(Outcome::Open));
}

/// A position in a halted instrument stays open with no Fatal: it does
/// not enter the plan, and the pass ends `Open`.
#[test]
fn a_halted_instrument_is_not_offered() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    s.halt_perp = true;
    let (mut r, _) = shock(&s);
    // `step` asserts no Fatal.
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    assert_eq!(plan_of(&out, MM), None);
    assert!(trades(&out).iter().all(|t| t.0 != PERP));
    assert_eq!(outcome_of(&out, MM), Some(Outcome::Open));
    let held = r.v.margin_view(MM).unwrap().positions;
    assert!(
        held.iter()
            .any(|p| p.instrument == PERP && p.contracts == dec!(-1500))
    );
}

/// With an empty book the pass ends `Open`, and the account is due again
/// at each later view.
#[test]
fn an_empty_book_leaves_the_account_open_per_view() {
    let mut s = Shock::new(Some(liq(Target::Maintenance)));
    s.ask = 0;
    s.bid = 0;
    let (mut r, _) = shock(&s);
    for t in [2, 3, 4] {
        if t > 2 {
            let views = r.step(sec(t), VenueInput::Step(VenueStep::Collateral));
            assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
        }
        let out = r.step(sec(t), VenueInput::Step(VenueStep::Liquidation));
        assert!(trades(&out).is_empty());
        assert_eq!(outcome_of(&out, MM), Some(Outcome::Open));
    }
    assert!(r.v.in_liquidation().contains(&MM));
}

// XM3-12 (ADR 0014 section 4 step 5 and section 5; section 7 XM3-12 row).

const L: AccountId = AccountId(11);
const C1: AccountId = AccountId(12);
const C2: AccountId = AccountId(13);
const D: AccountId = AccountId(14);
/// 1 USDC in quanta.
const USDC: i128 = 1_000_000;

/// A run over `grants` with `fund` in `INSURANCE` and `adl.max_shift`
/// `shift`: at 1 s each `(seller, buyer, lots)` trades the perp at 100;
/// at 2 s the fundamental moves to 300 and the marks are published.
fn adl_run(
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    shift: Decimal,
    trades: &[(AccountId, AccountId, u64)],
) -> Run {
    let perp: Vec<_> = trades.iter().map(|(s, b, n)| (*s, *b, PERP, *n)).collect();
    adl_run_on(grants, fund, shift, &perp)
}

/// [`adl_run`] with `(seller, buyer, instrument, lots)`, each at 100.
fn adl_run_on(
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    shift: Decimal,
    trades: &[(AccountId, AccountId, InstrumentId, u64)],
) -> Run {
    adl_run_liq(liq(Target::Maintenance), grants, fund, shift, trades)
}

/// [`adl_run_on`] under `params`.
fn adl_run_liq(
    params: LiquidationParams,
    grants: &[(AccountId, i128, i128)],
    fund: i128,
    shift: Decimal,
    trades: &[(AccountId, AccountId, InstrumentId, u64)],
) -> Run {
    let (v, setter) = venue_custom(grants, fund);
    let v = v.with_liquidation(params).with_adl_max_shift(shift);
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    for (n, (seller, buyer, id, lots)) in trades.iter().enumerate() {
        let cl = 100 + n as u64;
        r.step(
            sec(1),
            order(*seller, cl, *id, Side::Sell, 10_000, *lots, Tif::Gtc),
        );
        r.step(
            sec(1),
            order(*buyer, cl, *id, Side::Buy, 10_000, *lots, Tif::Ioc),
        );
    }
    r.step(sec(2), VenueInput::Fundamental(dec!(300)));
    r.step(sec(2), VenueInput::Step(VenueStep::Index));
    r.step(sec(2), VenueInput::Step(VenueStep::Marks));
    assert_eq!(r.mark(PERP), dec!(300));
    r
}

impl Run {
    fn cash(&self, a: AccountId) -> i128 {
        self.v
            .exchange()
            .ledger()
            .balance(LedgerAccount::Participant(a), Asset::Quote)
            .unwrap()
    }

    fn fund(&self) -> i128 {
        self.v
            .exchange()
            .ledger()
            .balance(LedgerAccount::Insurance, Asset::Quote)
            .unwrap()
    }

    fn q(&self, a: AccountId, id: InstrumentId) -> i64 {
        self.v.exchange().ledger().position(a, id).q
    }

    /// `X` of a linear account with no XYZ: `-(cash + upnl)`, at least 0.
    fn x(&self, a: AccountId) -> i128 {
        let upnl = self
            .v
            .exchange()
            .ledger()
            .upnl(a, PERP, self.mark(PERP))
            .unwrap()
            .get();
        (-(self.cash(a) + upnl)).max(0)
    }

    /// 2.8 then 2.9 at `t`; the 2.9 outputs.
    fn liquidate(&mut self, t: u64) -> Vec<VenueOutput> {
        let views = self.step(sec(t), VenueInput::Step(VenueStep::Collateral));
        assert!(
            records(&views)
                .iter()
                .any(|r| matches!(r, LiquidationRecord::Due(_))),
            "{views:?}"
        );
        let out = self.step(sec(t), VenueInput::Step(VenueStep::Liquidation));
        self.v.exchange().ledger().check_zero_sum().unwrap();
        let mut sums: std::collections::BTreeMap<InstrumentId, i64> = Default::default();
        for ((_, id), p) in self.v.exchange().ledger().positions() {
            *sums.entry(*id).or_default() += p.q;
        }
        for (id, sum) in sums {
            if id != SPOT {
                assert_eq!(sum, 0, "positions of {id:?} sum to zero");
            }
        }
        out
    }
}

/// The ADL record of `out`.
fn adl_of(out: &[VenueOutput]) -> Option<AdlRecord> {
    records(out).into_iter().find_map(|r| match r {
        LiquidationRecord::Adl(a) => Some(a),
        _ => None,
    })
}

const RICH: i128 = 1_000_000 * USDC;

/// Section 4 step 5: a flat debtor with no XYZ and a fund that covers it:
/// `INSURANCE` falls by exactly the shortfall, `ClosedCovered`.
#[test]
fn the_fund_covers_a_flat_debtor_exactly() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 0), (C1, RICH, 0)],
        5_000 * USDC,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    // C1 offers the perp back at the mark: the plan closes L.
    r.step(sec(2), order(C1, 9, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
    let fund = r.fund();
    let out = r.liquidate(2);
    assert_eq!(r.q(L, PERP), 0);
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedCovered));
    assert!(adl_of(&out).is_none());
    assert_eq!(r.cash(L), 0);
    let x = fund - r.fund();
    assert!(x > 0);
    assert!(!r.v.in_liquidation().contains(&L));
}

/// A flat debtor and an empty fund: `Uncovered`, and not due again.
#[test]
fn a_flat_debtor_with_an_empty_fund_is_uncovered_once() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 0), (C1, RICH, 0)],
        0,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    r.step(sec(2), order(C1, 9, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
    let out = r.liquidate(2);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Uncovered));
    assert!(r.cash(L) < 0);
    let views = r.step(sec(3), VenueInput::Step(VenueStep::Collateral));
    assert!(records(&views).is_empty(), "{views:?}");
    assert!(!r.v.in_liquidation().contains(&L));
}

/// A flat debtor holding sellable XYZ with an empty spot book: no draw,
/// `Open`; the draw comes at the pass where the XYZ is sold.
#[test]
fn a_flat_debtor_with_sellable_xyz_waits_for_the_sale() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 1_000), (C1, RICH, 0)],
        5_000 * USDC,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    r.step(sec(2), order(C1, 9, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
    let fund = r.fund();
    let out = r.liquidate(2);
    assert_eq!(r.q(L, PERP), 0);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
    assert_eq!(r.fund(), fund);
    // A bid for the XYZ: the next pass sells it, then draws.
    r.step(
        sec(3),
        order(C1, 10, SPOT, Side::Buy, 29_000, 1_000, Tif::Gtc),
    );
    let out = r.liquidate(3);
    assert_eq!(trades(&out), vec![(SPOT, Ticks(29_000), Lots(1_000))]);
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedCovered));
    assert!(r.fund() < fund);
    assert_eq!(r.cash(L), 0);
}

/// Positions and `X <= INSURANCE`: no draw and no ADL; `Open`.
#[test]
fn a_covered_shortfall_with_positions_stays_open() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 0), (C1, RICH, 0)],
        5_000 * USDC,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    let fund = r.fund();
    let out = r.liquidate(2);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
    assert!(adl_of(&out).is_none());
    assert_eq!(r.fund(), fund);
    assert_eq!(r.q(L, PERP), -10);
}

/// The fund exhausted and the shortfall fully allocated
/// (`adl.max_shift` 0.5): `Y`, `Y'`, `N` and `N_all` by hand; the bankrupt
/// account pays `p = m (N - Y') / N`, the fund is drawn after the closes,
/// and its cash ends at exactly zero: `ClosedByAdl`.
#[test]
fn a_fully_allocated_adl_leaves_the_bankrupt_account_at_zero() {
    let fund = 400 * USDC;
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 0), (C1, RICH, 0)],
        fund,
        dec!(0.5),
        &[(L, C1, 10)],
    );
    let x = r.x(L);
    let c1 = r.cash(C1);
    let out = r.liquidate(2);
    let a = adl_of(&out).expect("an ADL");
    let n = 10 * 300 * USDC;
    assert_eq!((a.y, a.n, a.n_all), (x - fund, n, n));
    assert_eq!(a.y_prime, a.y);
    assert_eq!(a.lines.len(), 1);
    assert_eq!((a.lines[0].counterparty, a.lines[0].lots), (C1, Lots(10)));
    assert!(!a.lines[0].at_mark);
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedByAdl));
    assert_eq!(r.cash(L), 0);
    assert_eq!(r.fund(), 0);
    // C1 closes its long at the shifted price: it gives up Y'.
    assert_eq!(r.cash(C1) - c1, 10 * 200 * USDC - a.y_prime);
    assert_eq!((r.q(L, PERP), r.q(C1, PERP)), (0, 0));
    // Each side has its ADL close, addressed to its account.
    let closes: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::AdlClose(f)) => Some((f.account, f.position)),
            _ => None,
        })
        .collect();
    assert_eq!(closes, vec![(L, 0), (C1, 0)]);
    // The ADL closes reach both accounts' M2 records.
    assert_sums(&mut r.v, L);
    assert_sums(&mut r.v, C1);
}

/// The cap (`adl.max_shift` 0.1): `Y' = floor(0.1 N) < Y`, no top-up, and
/// `Y - Y'` stays in the debt of the bankrupt account: `Uncovered`.
#[test]
fn the_cap_leaves_the_rest_in_debt() {
    let fund = 400 * USDC;
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 0), (C1, RICH, 0)],
        fund,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    let out = r.liquidate(2);
    let a = adl_of(&out).expect("an ADL");
    assert_eq!(a.y_prime, 300 * USDC);
    assert!(a.y_prime < a.y);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Uncovered));
    assert_eq!(r.cash(L), -(a.y - a.y_prime));
    assert_eq!(r.fund(), 0);
}

/// The ranking: `u > 0` first, then the score `(u n) / (b k)` descending,
/// then `AccountId`; the last counterparty is closed in part, and its
/// resting perp order is cancelled first, reason `AutoDeleverage`.
#[test]
fn the_ranking_orders_by_score_then_id_and_closes_the_last_in_part() {
    for (c2_cash, first) in [(RICH, C1), (RICH / 10, C2)] {
        let mut r = adl_run(
            &[
                (L, 1_500 * USDC, 0),
                (C1, RICH, 0),
                (C2, c2_cash, 0),
                (D, RICH, 0),
            ],
            0,
            dec!(0.1),
            &[(L, C1, 10), (L, C2, 5), (D, C2, 5)],
        );
        r.step(sec(2), order(C2, 50, PERP, Side::Buy, 1_000, 1, Tif::Gtc));
        let out = r.liquidate(2);
        let a = adl_of(&out).expect("an ADL");
        let got: Vec<_> = a.lines.iter().map(|l| (l.counterparty, l.lots)).collect();
        let second = if first == C1 { C2 } else { C1 };
        assert_eq!(got, vec![(first, Lots(10)), (second, Lots(5))], "{a:?}");
        assert!(
            out.iter()
                .any(|o| format!("{o:?}").contains("Cancelled(AutoDeleverage)"))
        );
        assert_eq!(r.q(D, PERP), -5);
    }
}

const L2: AccountId = AccountId(15);

/// N1: two liquidating accounts on opposite sides of the perp with no
/// other holder and an empty book close against each other. `C2` is
/// bankrupt by its short future, so `L`'s perp closes against it at the
/// mark: `N = 0`, `Y' = 0`, `C2` receives exactly the mark value, and the
/// whole shortfall of `L` stays in its debt.
#[test]
fn two_liquidating_accounts_close_against_each_other_at_the_mark() {
    let mut r = adl_run_on(
        &[(L, 1_000 * USDC, 0), (C2, 20_000 * USDC, 0), (D, RICH, 0)],
        0,
        dec!(0.1),
        &[(L, C2, PERP, 10), (C2, D, FUT, 100_000)],
    );
    let x = r.x(L);
    let out = r.liquidate(2);
    let due = records(&out);
    assert!(
        due.iter()
            .any(|r| matches!(r, LiquidationRecord::Started(v) if v.account == C2))
    );
    let a = adl_of(&out).expect("an ADL");
    assert_eq!(a.account, L);
    assert_eq!((a.n, a.n_all, a.y_prime), (0, 10 * 300 * USDC, 0));
    assert_eq!(a.lines.len(), 1);
    assert!(a.lines[0].at_mark);
    assert_eq!(a.lines[0].counterparty, C2);
    let c2_close = out
        .iter()
        .find_map(|o| match o {
            VenueOutput::Core(CoreOutput::AdlClose(f))
                if f.account == C2 && f.instrument == PERP =>
            {
                Some(f.cash)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(c2_close, 10 * 300 * USDC);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Uncovered));
    assert_eq!(r.cash(L), -x);
    assert_eq!((r.q(L, PERP), r.q(C2, PERP)), (0, 0));
}

/// An account in liquidation ranks after every other counterparty, even
/// with the higher score.
#[test]
fn a_counterparty_in_liquidation_ranks_last() {
    let mut r = adl_run_on(
        &[
            (L, 1_000 * USDC, 0),
            (C1, RICH, 0),
            (C2, 20_000 * USDC, 0),
            (D, RICH, 0),
        ],
        0,
        dec!(0.1),
        &[(L, C1, PERP, 5), (L, C2, PERP, 5), (C2, D, FUT, 100_000)],
    );
    let out = r.liquidate(2);
    let a = adl_of(&out).expect("an ADL");
    let got: Vec<_> = a
        .lines
        .iter()
        .map(|l| (l.counterparty, l.at_mark))
        .collect();
    assert_eq!(got, vec![(C1, false), (C2, true)]);
}

/// The earmark: ADL runs while `L` holds unsold XYZ and only the draw
/// waits; `X - Y` is earmarked, a second debtor cannot draw it, and the
/// later draw of `L` uses it.
#[test]
fn the_earmark_is_kept_for_the_bankrupt_account() {
    let mut r = adl_run(
        &[
            (L, 1_000 * USDC, 1_000),
            (C1, RICH, 0),
            (L2, 1_000 * USDC, 0),
        ],
        400 * USDC,
        dec!(0.5),
        &[(L, C1, 10)],
    );
    let out = r.liquidate(2);
    assert!(adl_of(&out).is_some());
    assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
    assert_eq!(r.q(L, PERP), 0);
    assert_eq!(r.v.earmarks().get(&L), Some(&(400 * USDC)));
    assert_eq!(r.fund(), 400 * USDC);
    // L2 goes short and is flattened at a loss: a flat debtor that finds
    // the whole fund earmarked.
    r.step(sec(3), order(L2, 1, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
    r.step(sec(3), order(C1, 11, PERP, Side::Buy, 30_000, 10, Tif::Ioc));
    r.step(sec(3), VenueInput::Fundamental(dec!(500)));
    r.step(sec(3), VenueInput::Step(VenueStep::Index));
    r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    r.step(
        sec(3),
        order(C1, 12, PERP, Side::Sell, 50_000, 10, Tif::Gtc),
    );
    // The earmark also leaves L2 no loss budget: its plan cannot take the
    // loss, so the fund counts as exhausted and L2 is deleveraged (section
    // 4, earmark: no other draw or loss budget can use it).
    let out = r.liquidate(3);
    assert_eq!(r.q(L2, PERP), 0);
    assert_eq!(outcome_of(&out, L2), Some(Outcome::ClosedByAdl));
    assert_eq!(r.fund(), 400 * USDC);
    // A bid for L's XYZ: sold, then the draw takes the earmark.
    r.step(
        sec(4),
        order(C1, 13, SPOT, Side::Buy, 49_000, 1_000, Tif::Gtc),
    );
    let out = r.liquidate(4);
    assert!(trades(&out).iter().any(|t| t.0 == SPOT));
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedCovered));
    assert!(r.v.earmarks().is_empty());
    assert!(r.fund() < 400 * USDC);
    assert_eq!(r.cash(L), 0);
}

/// The earmark is released when its account is `Recovered`.
#[test]
fn the_earmark_is_released_on_recovery() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 3_000), (C1, RICH, 0)],
        100 * USDC,
        dec!(0.5),
        &[(L, C1, 10)],
    );
    let out = r.liquidate(2);
    assert!(adl_of(&out).is_some());
    assert_eq!(r.v.earmarks().get(&L), Some(&(100 * USDC)));
    // The index moves to 320, so a bid at 330 is inside the spot book's
    // price band (ADR 0027); L is flat on the perpetual after the ADL.
    r.step(sec(3), VenueInput::Fundamental(dec!(320)));
    r.step(sec(3), VenueInput::Step(VenueStep::Index));
    r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    r.step(
        sec(3),
        order(C1, 13, SPOT, Side::Buy, 33_000, 3_000, Tif::Gtc),
    );
    let out = r.liquidate(3);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Recovered));
    assert!(r.v.earmarks().is_empty());
    assert!(records(&out).contains(&LiquidationRecord::Earmark {
        account: L,
        amount: 100 * USDC,
        set: false,
    }));
    assert_eq!(r.fund(), 100 * USDC);
}

/// `liq.*` with the live bound on a shortfall, 30 s.
fn waiting() -> LiquidationParams {
    LiquidationParams {
        bankrupt_wait: Some(dur(30)),
        ..liq(Target::Maintenance)
    }
}

/// The grants and trades of the P71 cases: `L` and `D` short ten of the
/// perpetual each against `C1`, which at 300 leaves each 1,000 USDC short.
const SHORTS: [(AccountId, i128, i128); 3] =
    [(L, 1_000 * USDC, 0), (D, 1_000 * USDC, 0), (C1, RICH, 0)];

/// A run of `L` alone short, with 5,000 USDC in the fund.
fn one_short(params: LiquidationParams) -> Run {
    let trades = [(L, C1, PERP, 10)];
    adl_run_liq(params, &SHORTS, 5_000 * USDC, dec!(0.1), &trades)
}

/// A run of `L` and `D` short, with `fund` quanta in the fund.
fn two_shorts(params: LiquidationParams, fund: i128) -> Run {
    let trades = [(L, C1, PERP, 10), (D, C1, PERP, 10)];
    adl_run_liq(params, &SHORTS, fund, dec!(0.5), &trades)
}

/// The marks of `t` at `value`, the views and the pass if one is due.
fn view_at(r: &mut Run, t: u64, value: Decimal) -> Vec<VenueOutput> {
    marks_at(r, t, value);
    views_at(r, t).1
}

/// QA P71: an account below zero that no book closes is closed by
/// auto-deleveraging after `liq.bankrupt_wait`, at the mark, the fund paying
/// its whole shortfall. Without the bound it stays open.
#[test]
fn an_account_below_zero_for_the_wait_is_closed_at_the_mark() {
    for bounded in [false, true] {
        let params = if bounded {
            waiting()
        } else {
            liq(Target::Maintenance)
        };
        let mut r = one_short(params);
        let out = r.liquidate(2);
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
        let x = r.x(L);
        // The loss of 2,000 less the 1,000 it had and a maker's rebate.
        assert_eq!(x, 1_000 * USDC - 100_000);
        let out = view_at(&mut r, 31, dec!(300));
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open), "29 s");
        assert_eq!((r.q(L, PERP), r.fund()), (-10, 5_000 * USDC));
        let (before, gain) = (r.cash(C1), 2_000 * USDC);
        let out = view_at(&mut r, 32, dec!(300));
        if !bounded {
            assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
            assert_eq!(r.q(L, PERP), -10);
            continue;
        }
        let adl = adl_of(&out).unwrap();
        assert_eq!((adl.y, adl.y_prime), (0, 0), "at the mark");
        // Both sides are told so, and the counterparty is solvent (QA N269).
        assert!(adl.lines.iter().all(|l| l.at_mark));
        let fills = out.iter().filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::AdlClose(f)) => Some(f.at_mark),
            _ => None,
        });
        assert_eq!(fills.collect::<Vec<_>>(), [true, true]);
        assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedByAdl));
        assert_eq!((r.q(L, PERP), r.cash(L)), (0, 0));
        assert_eq!(r.fund(), 5_000 * USDC - x);
        // The counterparty gets its gain at the mark, whole, and its basis.
        assert!(r.cash(C1) - before >= gain, "{}", r.cash(C1) - before);
        assert!(r.v.in_liquidation().is_empty());
    }
}

/// QA P71: a mark that lifts the account above zero for an instant does not
/// start the wait again; a whole wait above zero does.
#[test]
fn a_blink_above_zero_does_not_start_the_wait_again() {
    let mut r = one_short(waiting());
    r.liquidate(2);
    view_at(&mut r, 20, dec!(150));
    assert!(r.v.in_liquidation().is_empty(), "recovered for an instant");
    for t in [21, 32] {
        let out = view_at(&mut r, t, dec!(300));
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open), "{t}");
    }
    // 18 s below zero before the blink and 12 after it.
    let out = view_at(&mut r, 33, dec!(300));
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedByAdl));

    let mut r = one_short(waiting());
    r.liquidate(2);
    view_at(&mut r, 20, dec!(150));
    view_at(&mut r, 50, dec!(150));
    for t in [51, 80] {
        let out = view_at(&mut r, t, dec!(300));
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open), "{t}");
    }
    let out = view_at(&mut r, 81, dec!(300));
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedByAdl));
}

/// QA P71: two accounts the fund covers one by one and not together are both
/// closed at once, and share it in proportion, the odd quantum to the first.
/// Each alone against the whole fund, both stayed open.
#[test]
fn accounts_the_fund_does_not_cover_together_share_it() {
    let fund = 1_500 * USDC + 1;
    let mut r = two_shorts(liq(Target::Maintenance), fund);
    let out = r.liquidate(2);
    for a in [L, D] {
        assert_eq!(outcome_of(&out, a), Some(Outcome::Open));
    }
    assert_eq!(r.fund(), fund);

    let mut r = two_shorts(waiting(), fund);
    let out = r.liquidate(2);
    let adls: Vec<_> = records(&out)
        .into_iter()
        .filter_map(|x| match x {
            LiquidationRecord::Adl(a) => Some((a.account, a.y)),
            _ => None,
        })
        .collect();
    // Each is 999.9 USDC short, and gets half of the fund.
    let y = 249_900_000;
    assert_eq!(adls, vec![(L, y - 1), (D, y)]);
    assert_eq!(r.fund(), 0);
    for a in [L, D] {
        assert_eq!(outcome_of(&out, a), Some(Outcome::ClosedByAdl));
        assert_eq!((r.q(a, PERP), r.cash(a)), (0, 0));
    }

    // A fund that covers both waits for the book.
    let mut r = two_shorts(waiting(), 2_000 * USDC);
    let out = r.liquidate(2);
    for a in [L, D] {
        assert_eq!(outcome_of(&out, a), Some(Outcome::Open));
    }
}

/// What the pair `L` (short 1,000 lots of the future) and `C1` (long them)
/// makes in all when their friend `C2` keeps quoting the future as far above
/// its mark as the price band admits, what the fund pays, and when `L` is
/// closed. The index is at `index` from 2 s, and with `offer`, `C1` offers
/// its position 1 % over the mark at that second.
fn pushed(
    params: LiquidationParams,
    index: Decimal,
    offer: Option<u64>,
) -> (i128, i128, Option<u64>) {
    let grants = [(L, 120 * USDC, 0), (C1, RICH, 0), (C2, RICH, 0)];
    let (v, setter) = venue_custom(&grants, 5_000 * USDC);
    let mut r = Run {
        v: v.with_liquidation(LiquidationParams {
            max_slippage: dec!(0.01),
            ..params
        }),
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    marks_at(&mut r, 1, dec!(100));
    let start = r.cash(L) + r.cash(C1);
    let open = |a, side, tif| order(a, 1, FUT, side, 10_000, 1_000, tif);
    r.step(sec(1), open(L, Side::Sell, Tif::Gtc));
    r.step(sec(1), open(C1, Side::Buy, Tif::Ioc));
    assert_eq!(r.q(L, FUT), -1_000);
    let ticks = |px: Decimal| -> u128 { (px / dec!(0.01)).floor().to_string().parse().unwrap() };
    let mut closed = None;
    let mut quotes = None;
    for t in 2..115 {
        marks_at(&mut r, t, index);
        let at = ticks(r.mark(FUT) * dec!(1.045));
        quotes = Some(match quotes {
            None => {
                let quote = |cl, side, px| order(C2, cl, FUT, side, px, 10, Tif::Gtc);
                let ask = accepted(&r.step(sec(t), quote(2, Side::Sell, at + 10)));
                (ask, accepted(&r.step(sec(t), quote(3, Side::Buy, at))))
            }
            Some((ask, bid)) => {
                r.step(sec(t), replace(C2, ask, at + 10, 10));
                r.step(sec(t), replace(C2, bid, at, 10));
                (ask, bid)
            }
        });
        if offer == Some(t) {
            // `C2` steps down first, so as not to buy it itself.
            if let Some((_, bid)) = quotes.take() {
                r.step(sec(t), replace(C2, bid, 10_000, 10));
            }
            let ask = ticks(r.mark(FUT) * dec!(1.01));
            r.step(sec(t), order(C1, 4, FUT, Side::Sell, ask, 1_000, Tif::Gtc));
        }
        views_at(&mut r, t);
        if closed.is_none() && r.q(L, FUT) == 0 {
            closed = Some(t);
        }
        if offer == Some(t) {
            break;
        }
    }
    let (mark, limit) = (r.mark(FUT), index * dec!(1.01));
    assert!(mark > limit, "the push moves the mark: {mark}");
    assert_eq!(r.q(C2, FUT), 0);
    // What is still open is worth its price with no push.
    let held = |a| r.v.exchange().ledger().upnl(a, FUT, index).unwrap().get();
    let pair = r.cash(L) + held(L) + r.cash(C1) + held(C1) - start;
    (pair, 5_000 * USDC - r.fund(), closed)
}

/// QA P71, the rules of N32: two accounts of one user, one short and one long,
/// with the mark of a thin book held high for longer than the wait. From its
/// initial margin of 10 % the push alone does not take the short below zero (a
/// basis is clamped to 5 % of the index). After a move that spent its margin the
/// fund pays, and the close at the mark pays the pair no more than the same
/// push already did through the book, by an offer within the slippage cap.
#[test]
fn a_held_mark_pays_a_pair_no_more_than_the_book_did() {
    let old = liq(Target::Maintenance);
    let (_, paid, closed) = pushed(waiting(), dec!(100), None);
    assert_eq!((paid, closed), (0, None), "the push alone");
    let (_, paid, closed) = pushed(old, dec!(111), None);
    assert_eq!((paid, closed), (0, None), "no offer and no bound");
    let (by_adl, paid_adl, at) = pushed(waiting(), dec!(111), None);
    assert!(at.is_some());
    let (by_book, paid_book, at_book) = pushed(old, dec!(111), at);
    assert_eq!(at, at_book);
    assert!(paid_adl > 0);
    assert!(paid_adl <= paid_book, "{paid_adl} {paid_book}");
    assert!(by_adl <= by_book, "{by_adl} {by_book}");
}

/// The venue of [`two_shorts`] before its first input.
fn two_shorts_fresh(params: LiquidationParams) -> (Venue, BookClockSetter) {
    let (v, setter) = venue_custom(&SHORTS, 5_000 * USDC);
    let v = v.with_liquidation(params).with_adl_max_shift(dec!(0.5));
    (v, setter)
}

/// QA P71: the clock is in the checkpoint (schema 4), so a run cut at any
/// instant closes the same accounts at the same one. A venue without the
/// bound refuses it, and one with the bound reads a checkpoint without a
/// clock as no time below zero.
#[test]
fn a_checkpoint_keeps_the_time_below_zero() {
    let mut r = two_shorts(waiting(), 5_000 * USDC);
    assert_eq!(r.v.checkpoint(header()).unwrap().header.schema, 1);
    r.liquidate(2);
    view_at(&mut r, 20, dec!(150));
    view_at(&mut r, 21, dec!(300));
    let meta = SegmentMeta {
        t_end: sec(21),
        ..header()
    };
    let written = r.v.checkpoint(meta).unwrap();
    assert_eq!(written.header.schema, 4);
    let (read, _) = Checkpoint::from_file(&written.to_file().unwrap().0).unwrap();
    let (v, mut setter) = two_shorts_fresh(liq(Target::Maintenance));
    setter.set(sec(21)).unwrap();
    let refused = v.restore(&read).err().map(|e| e.to_string());
    assert!(
        refused
            .as_ref()
            .is_some_and(|e| e.contains("liq.bankrupt_wait")),
        "{refused:?}"
    );
    let out = view_at(&mut r, 33, dec!(300));
    for a in [L, D] {
        assert_eq!(outcome_of(&out, a), Some(Outcome::ClosedByAdl));
    }
    assert_eq!(r.v.checkpoint(header()).unwrap().header.schema, 1);
    let cuts = split_at_every_instant(|| two_shorts_fresh(waiting()), &r.log, &r.v);
    assert!(cuts >= 5, "{cuts}");

    // Written by a venue that had no clock to keep.
    let mut old = two_shorts(liq(Target::Maintenance), 5_000 * USDC);
    old.liquidate(2);
    let meta = SegmentMeta {
        t_end: sec(2),
        ..header()
    };
    let written = old.v.checkpoint(meta).unwrap();
    assert_eq!(written.header.schema, 1);
    let (v, mut setter) = two_shorts_fresh(waiting());
    setter.set(sec(2)).unwrap();
    let v = v.restore(&written).unwrap();
    let mut r = Run {
        v,
        setter,
        seq: old.seq,
        log: Vec::new(),
    };
    for t in [3, 32] {
        let out = view_at(&mut r, t, dec!(300));
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open), "{t}");
    }
    let out = view_at(&mut r, 33, dec!(300));
    assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedByAdl));
}

/// The orders of `out` the exchange refused.
fn refused_orders(out: &[VenueOutput]) -> usize {
    out.iter()
        .filter(|o| matches!(o, VenueOutput::Core(CoreOutput::Rejected { .. })))
        .count()
}

/// QA P72: with more XYZ than one order may take and bids that do not cover
/// the need, the sale takes what the bids show; asking for the whole holding
/// was refused (`max_qty`) at every pass and sold nothing.
#[test]
fn a_holding_over_the_order_size_is_sold_to_the_bids_there_are() {
    for holding in [1_000_000, 1_000_001, 3_000_000] {
        let mut r = adl_run(
            &[(L, 1_000 * USDC, holding), (C1, RICH, 0), (C2, RICH, 0)],
            5_000 * USDC,
            dec!(0.1),
            &[(L, C1, 10)],
        );
        // 2 XYZ at 290: 580 USDC, under the loss of 2,000 less 1,000 of cash.
        r.step(
            sec(2),
            order(C2, 9, SPOT, Side::Buy, 29_000, 2_000, Tif::Gtc),
        );
        let out = r.liquidate(2);
        assert_eq!(refused_orders(&out), 0, "{holding}: {out:?}");
        assert_eq!(trades(&out), vec![(SPOT, Ticks(29_000), Lots(2_000))]);
        assert_eq!(outcome_of(&out, L), Some(Outcome::Open), "{holding}");
        assert_eq!(r.q(L, PERP), -10);
        // The next pass goes on with the bids that came.
        r.step(
            sec(3),
            order(C2, 10, SPOT, Side::Buy, 29_000, 50_000, Tif::Gtc),
        );
        let out = r.liquidate(3);
        assert_eq!(refused_orders(&out), 0, "{holding}: {out:?}");
        assert_eq!(outcome_of(&out, L), Some(Outcome::Recovered), "{holding}");
        assert_eq!(r.q(L, PERP), -10, "{holding}: it keeps its position");
    }
}

/// QA P72: bids deeper than one order may take are sold to in several, in
/// the same pass.
#[test]
fn a_sale_over_the_order_size_goes_in_several_orders() {
    let mut r = adl_run(
        &[
            (L, 200_000 * USDC, 3_000_000),
            (C1, RICH, 0),
            (C2, 2 * RICH, 0),
        ],
        5_000_000 * USDC,
        dec!(0.1),
        &[(L, C1, 5_000)],
    );
    for cl in 9..12 {
        r.step(
            sec(2),
            order(C2, cl, SPOT, Side::Buy, 29_000, 800_000, Tif::Gtc),
        );
    }
    let out = r.liquidate(2);
    assert_eq!(refused_orders(&out), 0, "{out:?}");
    let sold: u64 = trades(&out).iter().map(|t| t.2.0).sum();
    assert_eq!(sold, 2_400_000);
}

/// A run where `L` is short `lots` of the future, due at 2 s with a loss of
/// two USDC a lot, and the fund ample or empty.
fn short_future(lots: u64, fund: i128) -> Run {
    let mut parts = Vec::new();
    let mut left = lots;
    while left > 0 {
        let part = left.min(1_000_000);
        parts.push((L, C1, FUT, part));
        left -= part;
    }
    let grants = [
        (L, 2 * i128::from(lots) * USDC / 3, 0),
        (C1, 100 * RICH, 0),
        (C2, 1_000 * RICH, 0),
    ];
    adl_run_on(&grants, fund, dec!(0.5), &parts)
}

impl Run {
    /// `C2` offers `lots` of the future at its mark, in orders of at most
    /// `max_qty`.
    fn offer_future(&mut self, mut lots: u64) {
        let ask = (self.mark(FUT) / dec!(0.01))
            .ceil()
            .to_string()
            .parse::<u128>()
            .unwrap();
        let mut cl = 500;
        while lots > 0 {
            let part = lots.min(1_000_000);
            self.step(sec(2), order(C2, cl, FUT, Side::Sell, ask, part, Tif::Gtc));
            lots -= part;
            cl += 1;
        }
    }
}

/// The liquidation orders of `out` the exchange took, in lots.
fn forced(out: &[VenueOutput]) -> Vec<u64> {
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Accepted {
                owner: Owner::Liquidation,
                qty,
                ..
            }) => Some(qty.0),
            _ => None,
        })
        .collect()
}

/// QA P73: a book that offers more than `max_qty` within the cap closes the
/// position in several orders of one pass. One order for it all was refused,
/// so a second account with a large offer kept the first from being closed.
#[test]
fn a_close_over_the_order_size_goes_in_several_orders() {
    for (lots, orders) in [
        (1_000_000, vec![1_000_000]),
        (1_000_001, vec![1_000_000, 1]),
        (2_500_000, vec![1_000_000, 1_000_000, 500_000]),
    ] {
        let mut r = short_future(lots, 100 * RICH);
        r.offer_future(lots);
        let out = r.liquidate(2);
        assert_eq!(refused_orders(&out), 0, "{out:?}");
        assert_eq!(forced(&out), orders);
        assert_eq!(r.q(L, FUT), 0, "{lots}");
        assert_eq!(outcome_of(&out, L), Some(Outcome::ClosedCovered), "{lots}");
    }
}

/// QA P73: a pass sends at most ten orders on one position, and the next
/// pass closes the rest.
#[test]
fn a_close_sends_a_bounded_number_of_orders_a_pass() {
    let mut r = short_future(10_500_000, 100 * RICH);
    r.offer_future(10_500_000);
    let out = r.liquidate(2);
    assert_eq!(refused_orders(&out), 0);
    assert_eq!(forced(&out), vec![1_000_000; 10]);
    assert_eq!(r.q(L, FUT), -500_000);
    assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
    let out = r.liquidate(3);
    assert_eq!(forced(&out), vec![500_000]);
    assert_eq!(r.q(L, FUT), 0);
}

/// Auto-deleveraging sends no order: `max_qty` does not bind it.
#[test]
fn adl_closes_a_position_over_the_order_size() {
    let mut r = short_future(1_200_000, 0);
    let out = r.liquidate(2);
    assert!(adl_of(&out).is_some());
    assert!(forced(&out).is_empty());
    assert_eq!(r.q(L, FUT), 0);
}

/// XYZ at liquidation value above the derivative loss: no shortfall, no
/// draw.
#[test]
fn xyz_worth_more_than_the_loss_draws_nothing() {
    let mut r = adl_run(
        &[(L, 1_000 * USDC, 10_000), (C1, RICH, 0)],
        5_000 * USDC,
        dec!(0.1),
        &[(L, C1, 10)],
    );
    r.step(sec(2), order(C1, 9, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
    let out = r.liquidate(2);
    assert_eq!(r.q(L, PERP), 0);
    assert_eq!(r.fund(), 5_000 * USDC);
    assert!(adl_of(&out).is_none());
    assert_eq!(outcome_of(&out, L), Some(Outcome::Open));
}

/// n7: the second due account on the same perp is reassessed after the
/// first took its share of the book, and may end `Recovered`: short 1100,
/// it closes the 1000 left and is healthy again.
#[test]
fn the_second_due_account_may_recover() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    s.accounts = vec![MM, TAKER, SHORT2];
    s.shorts = vec![MM, SHORT2];
    s.lots = vec![1_500, 1_100];
    s.ask = 2_500;
    let (mut r, views) = shock(&s);
    assert_eq!(
        records(&views),
        vec![LiquidationRecord::Due(vec![MM, SHORT2])]
    );
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    assert_eq!(plan_of(&out, SHORT2).unwrap()[0].qty, Lots(1_000));
    assert_eq!(outcome_of(&out, SHORT2), Some(Outcome::Recovered));
    assert!(!r.v.in_liquidation().contains(&SHORT2));
}

/// XYZ below one spot lot counts as zero. A balance is a whole number of
/// spot lots, so the boundary is 0 against 1: with no lot the flat debtor
/// is drawn at once; with one lot the XYZ is sellable, its value counts,
/// and the draw waits for the sale.
#[test]
fn xyz_below_one_spot_lot_counts_as_zero() {
    for (xyz, outcome) in [(0, Outcome::ClosedCovered), (1, Outcome::Open)] {
        let mut r = adl_run(
            &[(L, 1_000 * USDC, xyz), (C1, RICH, 0)],
            5_000 * USDC,
            dec!(0.1),
            &[(L, C1, 10)],
        );
        r.step(sec(2), order(C1, 9, PERP, Side::Sell, 30_000, 10, Tif::Gtc));
        let fund = r.fund();
        let out = r.liquidate(2);
        assert_eq!(outcome_of(&out, L), Some(outcome), "xyz {xyz}");
        assert_eq!(r.fund() == fund, xyz == 1, "xyz {xyz}");
    }
}

/// XM3-11b: the plan buys back a short option against visible asks. MM is
/// short 100000 calls; the taker offers them back at the call's mark, well
/// inside the cap, and the fund is ample. The plan sends one privileged
/// buy on the call, it trades, MM's short shrinks and the premium leaves
/// its cash; the ledger sums to zero.
#[test]
fn a_short_option_is_bought_back_by_the_plan() {
    let (v, mut setter) = venue_funded(&[MM, TAKER], 0, 1_000_000_000_000_000);
    let mut v = v.with_liquidation(liq(Target::Maintenance));
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    setter.set(sec(1)).unwrap();
    v.apply(
        Seq(2),
        sec(1),
        &order(TAKER, 1, CALL, Side::Buy, 500, 100_000, Tif::Gtc),
    );
    v.apply(
        Seq(3),
        sec(1),
        &order(MM, 2, CALL, Side::Sell, 500, 100_000, Tif::Gtc),
    );
    v.apply(Seq(4), sec(1), &VenueInput::Fundamental(dec!(1000)));
    v.apply(Seq(5), sec(1), &VenueInput::Step(VenueStep::Index));
    v.apply(Seq(6), sec(1), &VenueInput::Step(VenueStep::Marks));
    let mark = v.marks()[&CALL];
    let ask = (mark / dec!(0.01))
        .ceil()
        .to_string()
        .parse::<u128>()
        .unwrap();
    v.apply(
        Seq(7),
        sec(1),
        &order(TAKER, 3, CALL, Side::Sell, ask, 100_000, Tif::Gtc),
    );
    let views = v.apply(Seq(8), sec(1), &VenueInput::Step(VenueStep::Collateral));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    let cash_before = v.margin_view(MM).unwrap().view.cash_usdc;
    let out = v.apply(Seq(9), sec(1), &VenueInput::Step(VenueStep::Liquidation));
    assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
    let plan = plan_of(&out, MM).expect("a plan");
    assert_eq!(plan.len(), 1);
    assert_eq!((plan[0].instrument, plan[0].side), (CALL, Side::Buy));
    let bought: u64 = trades(&out)
        .iter()
        .filter(|t| t.0 == CALL)
        .map(|t| t.2.0)
        .sum();
    assert_eq!(bought, plan[0].qty.0);
    let after = v.exchange().ledger().position(MM, CALL).q;
    assert_eq!(after, -100_000 + i64::try_from(bought).unwrap());
    assert!(v.margin_view(MM).unwrap().view.cash_usdc < cash_before);
    v.exchange().ledger().check_zero_sum().unwrap();
}

/// XM3-11b: the loss budget is the free fund. The default shock with an
/// ample fund closes all 1500 perps; with an empty fund the plan may not
/// bring the projected equity below zero, so it takes fewer, and the
/// shortfall left goes to the residual.
#[test]
fn the_loss_budget_bounds_the_plan() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    let (mut r, _) = shock(&s);
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    let ample = plan_of(&out, MM).unwrap()[0].qty;
    assert_eq!(ample, Lots(1_500));
    s.fund = 0;
    let (mut r, _) = shock(&s);
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
    let bounded: u64 = plan_of(&out, MM).unwrap().iter().map(|o| o.qty.0).sum();
    assert!(bounded < ample.0, "{bounded}");
    r.v.exchange().ledger().check_zero_sum().unwrap();
}

/// The visible depth of every book, by instrument: `(price, lots)` per
/// level, bids then asks.
/// `(price, lots)` per level of one side.
type Depth = Vec<(u128, u64)>;

fn books(v: &Venue) -> Vec<(InstrumentId, Depth, Depth)> {
    use xynthex_core::router::Book;
    let router = v.exchange().exchange().router();
    let mut out = Vec::new();
    for id in [SPOT, PERP, FUT, CALL, PUT] {
        let Some(slot) = router.slot(id) else {
            continue;
        };
        let snapshot = match &slot.book {
            Book::Linear(b) => b.snapshot(100),
            Book::Leaf(l) => l.snapshot(100),
            Book::Released(_) => continue,
        }
        .unwrap();
        let bids = snapshot
            .bids
            .iter()
            .map(|l| (l.price().as_u128(), l.visible_quantity().as_u64()))
            .collect();
        let asks = snapshot
            .asks
            .iter()
            .map(|l| (l.price().as_u128(), l.visible_quantity().as_u64()))
            .collect();
        out.push((id, bids, asks));
    }
    out
}

/// Replays the inputs of `s` on a fresh venue in CORE order (each instant
/// takes class 1, then class 2 in sub-step order, then class 3), with 2.9
/// applied exactly when the 2.8 input of the instant emitted a due list,
/// and checks CORE 9 item 13 (section 2.2 rule 2, as ADR 0014 amends it):
/// outside class 3 a book changes only in 2.6, 2.7 (listing) and 2.9, and
/// every step of 2.1 to 2.8 at `t` sees the books as they were before `t`.
/// Returns whether 2.9 changed a book.
fn check_books_outside_class_3(s: &Shock) -> bool {
    let (v, setter) = venue_funded(&s.accounts, s.mm_cash, s.fund);
    let mut replay = Run {
        v: v.with_liquidation(s.params.unwrap()),
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let (live, _) = shock(s);
    let class = |input: &VenueInput| match input {
        VenueInput::Fundamental(_) => 1,
        VenueInput::Step(_) => 2,
        _ => 3,
    };
    let mut changed_in_2_9 = false;
    let mut k = 0;
    while k < live.log.len() {
        let t = live.log[k].1;
        let mut instant: Vec<VenueInput> = live.log[k..]
            .iter()
            .take_while(|e| e.1 == t)
            .map(|e| e.2.clone())
            .collect();
        k += instant.len();
        instant.sort_by_key(|input| class(input));
        let at_start = books(&replay.v);
        for input in instant {
            let before = books(&replay.v);
            let out = replay.step(t, input.clone());
            let after = books(&replay.v);
            match input {
                VenueInput::Step(
                    VenueStep::Expiry
                    | VenueStep::Listing(_)
                    | VenueStep::GridListing
                    | VenueStep::GridLifecycle,
                ) => {}
                VenueInput::Step(step) => {
                    assert_eq!(before, after, "{step:?} changed a book");
                    assert_eq!(before, at_start, "{step:?} saw books changed at {t:?}");
                    if step == VenueStep::Collateral && !records(&out).is_empty() {
                        let before = books(&replay.v);
                        replay.step(t, VenueInput::Step(VenueStep::Liquidation));
                        changed_in_2_9 |= before != books(&replay.v);
                    }
                }
                _ => {}
            }
        }
    }
    changed_in_2_9
}

/// The fixed liquidation scenarios: the property holds and 2.9 trades.
#[test]
fn books_change_outside_class_3_only_in_2_6_and_2_9() {
    let mut two = Shock::new(Some(liq(Target::Flat)));
    two.accounts = vec![MM, TAKER, SHORT2];
    two.shorts = vec![MM, SHORT2];
    let mut bounded = Shock::new(Some(liq(Target::Flat)));
    bounded.fund = 0;
    for s in [
        Shock::new(Some(liq(Target::Flat))),
        Shock::new(Some(liq(Target::Maintenance))),
        two,
        bounded,
    ] {
        assert!(check_books_outside_class_3(&s));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 64,
        rng_seed: proptest::test_runner::RngSeed::Fixed(0x11b),
        failure_persistence: None,
        ..proptest::prelude::ProptestConfig::default()
    })]
    /// CORE 9 item 13 as a property over generated shocks: the fundamental
    /// move, the shorts and their sizes, MM's cash, the fund, the target,
    /// and the taker's perp offer and spot bid.
    #[test]
    fn books_outside_class_3_property(
        fundamental in 900_u32..1300,
        second in proptest::prelude::any::<bool>(),
        lots in (100_u64..2_000, 100_u64..2_000),
        mm_cash in -500_000_000_000_i128..500_000_000_000,
        fund in proptest::prop_oneof![
            proptest::strategy::Just(0_i128),
            proptest::strategy::Just(1_000_000_000_i128),
            proptest::strategy::Just(1_000_000_000_000_000_i128),
        ],
        target in 0_u8..3,
        ask in 0_u64..3_000,
        ask_at in 100_u32..108,
        bid in 0_u64..200_000,
    ) {
        let target = [Target::Maintenance, Target::Initial, Target::Flat][usize::from(target)];
        let mut s = Shock::new(Some(liq(target)));
        if second {
            s.accounts = vec![MM, TAKER, SHORT2];
            s.shorts = vec![MM, SHORT2];
        }
        s.lots = vec![lots.0, lots.1];
        s.mm_cash = mm_cash;
        s.fund = fund;
        s.fundamental = Decimal::from(fundamental);
        s.ask = ask;
        s.ask_at = Decimal::new(i64::from(ask_at), 2);
        s.bid = bid;
        check_books_outside_class_3(&s);
    }
}

/// Replay equals live across a liquidation: the recorded inputs of the
/// liquidation scenarios, applied to a fresh venue, give the same outputs
/// input by input, and the same ledger.
#[test]
fn replay_equals_live_across_a_liquidation() {
    let mut cases = vec![Shock::new(Some(liq(Target::Flat)))];
    let mut bounded = Shock::new(Some(liq(Target::Maintenance)));
    bounded.fund = 0;
    cases.push(bounded);
    for s in &cases {
        let (mut live, _) = shock(s);
        live.step(sec(2), VenueInput::Step(VenueStep::Liquidation));
        let (v, setter) = venue_funded(&s.accounts, s.mm_cash, s.fund);
        let mut replay = Run {
            v: v.with_liquidation(s.params.unwrap()),
            setter,
            seq: 0,
            log: Vec::new(),
        };
        for (seq, t, input, out) in &live.log {
            let again = replay.step(*t, input.clone());
            assert_eq!(&again, out, "{seq:?}");
        }
        assert_eq!(
            replay.v.exchange().ledger().journal(),
            live.v.exchange().ledger().journal()
        );
    }
}

/// A short option buy-back with little cash: the core claims options
/// monotone, but buying back spends cash, so the meeting counts can be a
/// band. MM is short 100000 deep in-the-money calls whose full buy-back
/// (about 8.1 million USDC at the mark) is far above its cash (about 1.05
/// million); the taker offers them back at the mark. The pass must end with a valid plan (every order
/// reduce-only, the ledger summing to zero), never a `Fatal`; with
/// margin-rs 0.3.1 it plans rather than ending `PlanUnavailable`.
#[test]
fn a_low_cash_short_option_buy_back_stays_valid() {
    let (v, mut setter) = venue_funded(&[MM, TAKER], 0, 1_000_000_000_000_000);
    let mut v = v.with_liquidation(liq(Target::Maintenance));
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    setter.set(sec(1)).unwrap();
    v.apply(
        Seq(2),
        sec(1),
        &order(TAKER, 1, CALL, Side::Buy, 500, 100_000, Tif::Gtc),
    );
    v.apply(
        Seq(3),
        sec(1),
        &order(MM, 2, CALL, Side::Sell, 500, 100_000, Tif::Gtc),
    );
    v.apply(Seq(4), sec(1), &VenueInput::Fundamental(dec!(1000)));
    v.apply(Seq(5), sec(1), &VenueInput::Step(VenueStep::Index));
    v.apply(Seq(6), sec(1), &VenueInput::Step(VenueStep::Marks));
    let mark = v.marks()[&CALL];
    let ask = (mark / dec!(0.01))
        .ceil()
        .to_string()
        .parse::<u128>()
        .unwrap();
    v.apply(
        Seq(7),
        sec(1),
        &order(TAKER, 3, CALL, Side::Sell, ask, 100_000, Tif::Gtc),
    );
    let views = v.apply(Seq(8), sec(1), &VenueInput::Step(VenueStep::Collateral));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    let out = v.apply(Seq(9), sec(1), &VenueInput::Step(VenueStep::Liquidation));
    assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
    // margin-rs 0.3.1 walks the level whose last count fails on cash, so
    // the plan exists (a regression to `PlanUnavailable` fails here).
    let plan = plan_of(&out, MM).expect("a plan, not PlanUnavailable");
    assert_ne!(outcome_of(&out, MM), Some(Outcome::PlanUnavailable));
    for o in &plan {
        assert_eq!((o.instrument, o.side), (CALL, Side::Buy));
        assert!(o.qty.0 <= 100_000);
    }
    v.exchange().ledger().check_zero_sum().unwrap();
}

// ---- XM3-13: the scenario rule in the venue ----

/// The inputs of a liquidation of a short option position under `rule`:
/// MM sells 100,000 calls at 5, the fundamental jumps to 1000, MM is due
/// and its plan buys back against TAKER's ask at the new mark.
fn option_liquidation(rule: MarginRule) -> Vec<Vec<VenueOutput>> {
    let (v, mut setter) = venue_rule(
        &[
            (MM, 1_000_000_000_000, 1_000_000),
            (TAKER, 1_000_000_000_000_000, 1_000_000),
        ],
        1_000_000_000_000_000,
        rule,
    );
    let mut v = v.with_liquidation(liq(Target::Maintenance));
    let mut outs = Vec::new();
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    outs.push(v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    ));
    setter.set(sec(1)).unwrap();
    outs.push(v.apply(
        Seq(2),
        sec(1),
        &order(TAKER, 1, CALL, Side::Buy, 500, 100_000, Tif::Gtc),
    ));
    outs.push(v.apply(
        Seq(3),
        sec(1),
        &order(MM, 2, CALL, Side::Sell, 500, 100_000, Tif::Gtc),
    ));
    outs.push(v.apply(Seq(4), sec(1), &VenueInput::Fundamental(dec!(1000))));
    outs.push(v.apply(Seq(5), sec(1), &VenueInput::Step(VenueStep::Index)));
    outs.push(v.apply(Seq(6), sec(1), &VenueInput::Step(VenueStep::Marks)));
    let mark = v.marks()[&CALL];
    let ask = (mark / dec!(0.01))
        .ceil()
        .to_string()
        .parse::<u128>()
        .unwrap();
    outs.push(v.apply(
        Seq(7),
        sec(1),
        &order(TAKER, 3, CALL, Side::Sell, ask, 100_000, Tif::Gtc),
    ));
    outs.push(v.apply(Seq(8), sec(1), &VenueInput::Step(VenueStep::Collateral)));
    outs.push(v.apply(Seq(9), sec(1), &VenueInput::Step(VenueStep::Liquidation)));
    v.exchange().ledger().check_zero_sum().unwrap();
    outs
}

/// Under `xynthex-scenario-pm/1` the 2.8 view carries the scenario figures,
/// the plan targets them over the option position and is taped with the
/// Xynthex rule id, and replay (the same inputs on a fresh venue) equals
/// live, output for output.
#[test]
fn under_the_scenario_rule_an_option_liquidation_replays() {
    let rule = MarginRule::ScenarioPm(PmParams::default());
    let live = option_liquidation(rule.clone());
    for step in &live {
        assert!(!step.iter().any(VenueOutput::is_fatal), "{step:?}");
    }
    let views = &live[7];
    assert_eq!(records(views), vec![LiquidationRecord::Due(vec![MM])]);
    let view = view_of(views, MM).unwrap();
    // The scenario figures, not the M2 ones of the same account.
    let m2 = option_liquidation(MarginRule::M2);
    let m2_view = view_of(&m2[7], MM).unwrap();
    assert_eq!(view.collateral, m2_view.collateral);
    assert_ne!((view.im, view.mm), (m2_view.im, m2_view.mm));
    assert!(view.im >= view.mm);
    let plan = live[8]
        .iter()
        .find_map(|o| match o {
            VenueOutput::Liquidation(LiquidationRecord::Plan { rule, orders, .. }) => {
                Some((rule.clone(), orders.clone()))
            }
            _ => None,
        })
        .expect("a plan");
    assert_eq!(plan.0, "xynthex-scenario-pm/1");
    assert_eq!((plan.1[0].instrument, plan.1[0].side), (CALL, Side::Buy));
    assert!(trades(&live[8]).iter().any(|t| t.0 == CALL));
    let replay = option_liquidation(rule);
    assert_eq!(format!("{live:?}"), format!("{replay:?}"));
}

/// D4 fallback: `margin.rule = xynthex-m2/1` gives the outputs of a venue
/// built without a rule, and its plan is taped `xynthex-m2/1`.
#[test]
fn the_m2_rule_is_the_default_venue() {
    let m2 = option_liquidation(MarginRule::M2);
    let plan_rule = m2[8].iter().find_map(|o| match o {
        VenueOutput::Liquidation(LiquidationRecord::Plan { rule, .. }) => Some(rule.clone()),
        _ => None,
    });
    assert_eq!(plan_rule.as_deref(), Some("xynthex-m2/1"));
}

/// XM3-13b review: a hedged book in liquidation under the scenario rule.
/// MM is long 10,000 calls against 500 short perps, both opened at
/// `t_0` prices; the fundamental jumps to 130. The calls more than cover
/// the perps in every scenario (`mm` about 0), but they count zero in
/// collateral while the perps' `upnl` is about -15,000: MM is due. The
/// plan, under the scenario rule, works the book with TAKER's quotes at
/// the new marks; the run has no `Fatal`, the ledger sums to zero, and
/// replay equals live.
fn hedged_liquidation() -> (Vec<Vec<VenueOutput>>, Option<CollateralView>) {
    let (v, mut setter) = venue_rule(
        &[
            (MM, 6_000_000_000, 0),
            (TAKER, 1_000_000_000_000_000, 1_000_000),
        ],
        1_000_000_000_000_000,
        MarginRule::ScenarioPm(PmParams::default()),
    );
    let mut v = v.with_liquidation(liq(Target::Maintenance));
    let mut outs = Vec::new();
    let mut seq = 0;
    let mut step = |v: &mut Venue, t: SimTime, input: VenueInput| {
        seq += 1;
        let out = v.apply(Seq(seq), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        out
    };
    setter.set(sec(0)).unwrap();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    outs.push(step(
        &mut v,
        sec(0),
        VenueInput::Step(VenueStep::Listing(collars)),
    ));
    setter.set(sec(1)).unwrap();
    for (account, cl, id, side, price, qty) in [
        (TAKER, 1, CALL, Side::Sell, 500, 10_000),
        (MM, 2, CALL, Side::Buy, 500, 10_000),
        (TAKER, 3, PERP, Side::Buy, 10_000, 500),
        (MM, 4, PERP, Side::Sell, 10_000, 500),
    ] {
        outs.push(step(
            &mut v,
            sec(1),
            order(account, cl, id, side, price, qty, Tif::Gtc),
        ));
    }
    assert_eq!(v.exchange().ledger().position(MM, CALL).q, 10_000);
    assert_eq!(v.exchange().ledger().position(MM, PERP).q, -500);
    outs.push(step(&mut v, sec(1), VenueInput::Fundamental(dec!(130))));
    outs.push(step(&mut v, sec(1), VenueInput::Step(VenueStep::Index)));
    outs.push(step(&mut v, sec(1), VenueInput::Step(VenueStep::Marks)));
    let ticks = |m: Decimal, up: bool| {
        let t = m / dec!(0.01);
        let t = if up { t.ceil() } else { t.floor() };
        t.to_string().parse::<u128>().unwrap()
    };
    let (call, perp) = (v.marks()[&CALL], v.marks()[&PERP]);
    outs.push(step(
        &mut v,
        sec(1),
        order(
            TAKER,
            5,
            CALL,
            Side::Buy,
            ticks(call, false),
            10_000,
            Tif::Gtc,
        ),
    ));
    outs.push(step(
        &mut v,
        sec(1),
        order(TAKER, 6, PERP, Side::Sell, ticks(perp, true), 500, Tif::Gtc),
    ));
    let views = step(&mut v, sec(1), VenueInput::Step(VenueStep::Collateral));
    let view = view_of(&views, MM);
    outs.push(views);
    outs.push(step(
        &mut v,
        sec(1),
        VenueInput::Step(VenueStep::Liquidation),
    ));
    v.exchange().ledger().check_zero_sum().unwrap();
    (outs, view)
}

#[test]
fn a_hedged_book_is_liquidated_under_the_scenario_rule_and_replays() {
    let (live, view) = hedged_liquidation();
    let view = view.unwrap();
    assert!(view.collateral < view.mm, "{view:?}");
    assert!(view.equity > 0, "{view:?}");
    let n = live.len();
    assert_eq!(
        records(&live[n - 2]),
        vec![LiquidationRecord::Due(vec![MM])]
    );
    let rule = live[n - 1].iter().find_map(|o| match o {
        VenueOutput::Liquidation(LiquidationRecord::Plan { rule, .. }) => Some(rule.clone()),
        _ => None,
    });
    assert_eq!(rule.as_deref(), Some("xynthex-scenario-pm/1"));
    // The plan buys back every short perp first, then sells part of the
    // calls (cash for the perps' realised loss); both fill in full against
    // TAKER's quotes. The account keeps 5302 calls and stays in
    // liquidation: `Open`.
    let plan = plan_of(&live[n - 1], MM).expect("a plan");
    let legs: Vec<_> = plan.iter().map(|o| (o.instrument, o.side, o.qty)).collect();
    assert_eq!(
        legs,
        vec![
            (PERP, Side::Buy, Lots(500)),
            (CALL, Side::Sell, Lots(4_698)),
        ]
    );
    assert_eq!(
        trades(&live[n - 1]),
        vec![
            (PERP, Ticks(13_000), Lots(500)),
            (CALL, Ticks(3_000), Lots(4_698))
        ]
    );
    assert_eq!(outcome_of(&live[n - 1], MM), Some(Outcome::Open));
    let (replay, _) = hedged_liquidation();
    assert_eq!(format!("{live:?}"), format!("{replay:?}"));
}

/// A trigger of `account` on `instrument` (XM8-15a).
fn trigger(
    account: AccountId,
    cl: u64,
    instrument: InstrumentId,
    side: Side,
    source: TriggerSource,
    op: TriggerOp,
    level: u128,
) -> PlaceTrigger {
    PlaceTrigger {
        owner: Owner::Agent(AgentId(account.get())),
        account,
        cl_ord_id: ClOrdId(cl),
        instrument,
        side,
        qty: Lots(1),
        source,
        op,
        level: Ticks(level),
        child: TriggerChild::Limit {
            price: Ticks(10_100),
            tif: Tif::Ioc,
        },
        reduce_only: false,
        oco: None,
        leg: None,
    }
}

/// The trigger outputs of `out`.
fn trigger_events(out: &[VenueOutput]) -> Vec<TriggerEvent> {
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Trigger(e) => Some(*e),
            _ => None,
        })
        .collect()
}

/// XM8-15a: a run that places no trigger keeps a pristine table, which
/// encodes to no bytes, and outputs no trigger event; the golden of
/// [`a_whole_run_settles_and_is_deterministic`] pins its outputs.
#[test]
fn a_run_without_triggers_keeps_a_pristine_table() {
    let (r, views) = shock(&Shock::new(Some(liq(Target::Flat))));
    assert!(r.v.triggers().is_pristine());
    assert!(r.v.triggers().to_bytes().unwrap().is_empty());
    assert!(trigger_events(&views).is_empty());
    assert!(
        r.log
            .iter()
            .all(|(_, _, _, out)| trigger_events(out).is_empty())
    );
}

/// XM8-15a: a trade fires a `Last` trigger inside the same input, after
/// the input's own outputs; the child trades in that input, with the next
/// execution indices.
#[test]
fn a_trade_fires_a_trigger_within_its_input() {
    // A calm book: no shock, no resting order of the taker.
    let mut s = Shock::new(None);
    s.fundamental = dec!(100);
    s.ask = 0;
    s.bid = 0;
    let (mut r, _) = shock(&s);
    let placed = r.step(
        sec(3),
        VenueInput::Trigger(TriggerCommand::Place(trigger(
            TAKER,
            900,
            PERP,
            Side::Buy,
            TriggerSource::Last,
            TriggerOp::AtOrAbove,
            9_000,
        ))),
    );
    assert!(matches!(
        trigger_events(&placed)[..],
        [TriggerEvent::Accepted { .. }]
    ));
    // The MM rests two asks; the TAKER lifts one, and its trade fires the
    // trigger, whose child lifts the other.
    r.step(
        sec(3),
        order(MM, 900, PERP, Side::Sell, 10_050, 2, Tif::Gtc),
    );
    let out = r.step(
        sec(3),
        order(TAKER, 901, PERP, Side::Buy, 10_050, 1, Tif::Ioc),
    );
    assert_eq!(trades(&out).len(), 2, "{out:?}");
    let fired = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Trigger(TriggerEvent::Fired { .. })))
        .unwrap();
    let first_trade = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Core(CoreOutput::Trade(_))))
        .unwrap();
    assert!(first_trade < fired);
    assert!(r.v.triggers().is_empty() && !r.v.triggers().is_pristine());
    let execs: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Fill(f)) => Some(f.exec),
            _ => None,
        })
        .collect();
    let mut unique = execs.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), execs.len(), "{execs:?}");
}

/// XM8-15a: an account due for liquidation at 2.8 loses its triggers, in
/// the step that makes it due; another account keeps its own.
#[test]
fn liquidation_cancels_the_accounts_triggers() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    let far = |a, cl| {
        trigger(
            a,
            cl,
            PERP,
            Side::Buy,
            TriggerSource::Mark,
            TriggerOp::AtOrAbove,
            1_000_000,
        )
    };
    s.triggers = vec![far(MM, 800), far(TAKER, 801)];
    let (r, views) = shock(&s);
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    let events = trigger_events(&views);
    assert!(
        matches!(
            events[..],
            [TriggerEvent::Cancelled {
                account: MM,
                reason: TriggerCancelReason::Liquidation,
                ..
            }]
        ),
        "{events:?}"
    );
    let open: Vec<_> = r.v.triggers().open().map(|(_, p)| p.account).collect();
    assert_eq!(open, vec![TAKER]);
}

/// A calm book at 2 s: no shock, no resting order of the taker.
fn calm() -> Run {
    calm_with(Vec::new())
}

fn calm_with(external: Vec<AccountId>) -> Run {
    let mut s = Shock::new(None);
    s.fundamental = dec!(100);
    s.ask = 0;
    s.bid = 0;
    s.external = external;
    shock(&s).0
}

fn place(r: &mut Run, t: SimTime, p: PlaceTrigger) -> Vec<TriggerEvent> {
    trigger_events(&r.step(t, VenueInput::Trigger(TriggerCommand::Place(p))))
}

fn ms(t: SimTime, n: u64) -> SimTime {
    t.checked_add(SimDuration::from_millis(n).unwrap()).unwrap()
}

/// A `Mark` at or above trigger of `account` on `instrument` that any
/// mark crosses.
fn any_mark(account: AccountId, cl: u64, instrument: InstrumentId) -> PlaceTrigger {
    trigger(
        account,
        cl,
        instrument,
        Side::Buy,
        TriggerSource::Mark,
        TriggerOp::AtOrAbove,
        1,
    )
}

fn fired_ids(events: &[TriggerEvent]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|e| match e {
            TriggerEvent::Fired { id, .. } => Some(id.0),
            _ => None,
        })
        .collect()
}

/// Review blocker: a level whose price does not fit is refused at
/// placement, and nothing panics after it.
#[test]
fn a_level_that_does_not_fit_is_rejected() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, PERP);
    p.level = Ticks(1 << 100);
    let events = place(&mut r, sec(3), p);
    assert!(
        matches!(
            events[..],
            [TriggerEvent::Rejected {
                reason: TriggerReject::Invalid,
                ..
            }]
        ),
        "{events:?}"
    );
    let mut q = any_mark(TAKER, 901, PERP);
    q.child = TriggerChild::Limit {
        price: Ticks(1 << 100),
        tif: Tif::Ioc,
    };
    assert!(matches!(
        place(&mut r, sec(3), q)[..],
        [TriggerEvent::Rejected {
            reason: TriggerReject::Invalid,
            ..
        }]
    ));
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(trigger_events(&out).is_empty());
    assert!(r.v.triggers().is_empty());
}

/// Review finding 2: an option off its mark interval is not marked by a
/// marks step, so its `Mark` trigger is not evaluated there; the next
/// option mark fires it.
#[test]
fn a_mark_trigger_sees_only_the_marks_of_its_input() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, CALL);
    p.op = TriggerOp::AtOrBelow;
    p.level = Ticks(1_000_000);
    place(&mut r, sec(2), p);
    let off = r.step(ms(sec(2), 500), VenueInput::Step(VenueStep::Marks));
    assert!(
        !off.iter()
            .any(|o| matches!(o, VenueOutput::Mark(m) if m.instrument == CALL)),
        "the call is marked off its interval: {off:?}"
    );
    assert!(trigger_events(&off).is_empty(), "{off:?}");
    assert_eq!(r.v.triggers().open().count(), 1);
    let on = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(
        on.iter()
            .any(|o| matches!(o, VenueOutput::Mark(m) if m.instrument == CALL))
    );
    assert_eq!(fired_ids(&trigger_events(&on)).len(), 1, "{on:?}");
}

/// Review finding 2: an `Index` trigger is evaluated at an index step,
/// not at a marks step.
#[test]
fn an_index_trigger_fires_at_an_index_step() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, PERP);
    p.source = TriggerSource::Index;
    place(&mut r, sec(3), p);
    let marks = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(trigger_events(&marks).is_empty());
    let index = r.step(sec(3), VenueInput::Step(VenueStep::Index));
    assert_eq!(fired_ids(&trigger_events(&index)), vec![1]);
}

/// Review finding 10: cap 1 fires one and defers the rest; the next
/// input fires the deferred first, and OCO cancels its sibling.
#[test]
fn the_cap_defers_and_oco_cancels_across_inputs() {
    let mut r = calm();
    r.v.set_trigger_cascade_cap(1);
    place(&mut r, sec(3), any_mark(TAKER, 900, PERP));
    let mut a = any_mark(TAKER, 901, PERP);
    let mut b = any_mark(TAKER, 902, PERP);
    a.oco = Some(5);
    b.oco = Some(5);
    place(&mut r, sec(3), a);
    place(&mut r, sec(3), b);
    let first = trigger_events(&r.step(sec(3), VenueInput::Step(VenueStep::Marks)));
    assert_eq!(fired_ids(&first), vec![1]);
    let deferred: Vec<u64> = first
        .iter()
        .filter_map(|e| match e {
            TriggerEvent::Deferred { id } => Some(id.0),
            _ => None,
        })
        .collect();
    assert_eq!(deferred, vec![2, 3]);
    let next = trigger_events(&r.step(sec(4), VenueInput::Fundamental(dec!(100))));
    assert_eq!(fired_ids(&next), vec![2]);
    assert!(next.iter().any(|e| matches!(
        e,
        TriggerEvent::Cancelled {
            id,
            reason: TriggerCancelReason::Oco,
            ..
        } if id.0 == 3
    )));
    assert!(r.v.triggers().is_empty());
}

/// Review finding 4: a child the gate refuses ends its trigger: `Fired`,
/// then the core's `Rejected`.
#[test]
fn a_refused_child_ends_its_trigger() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, PERP);
    // The max order size, more than the account's collateral carries: a
    // larger one is refused at placement (8.3.5).
    p.qty = Lots(1_000_000);
    place(&mut r, sec(3), p);
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    let fired = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Trigger(TriggerEvent::Fired { .. })))
        .unwrap();
    assert!(
        matches!(&out[fired + 1], VenueOutput::Core(CoreOutput::Rejected { cl_ord_id, .. }) if cl_ord_id.0 == 900),
        "{out:?}"
    );
    assert!(r.v.triggers().is_empty());
}

/// Review finding 4: a halt does not consume stops: the trigger is not
/// evaluated and fires once the instrument is active again.
#[test]
fn a_halt_keeps_the_trigger_resting() {
    let mut r = calm();
    place(&mut r, sec(3), any_mark(TAKER, 900, PERP));
    assert!(r.v.set_status(PERP, InstrumentStatus::Halted));
    let halted = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(trigger_events(&halted).is_empty(), "{halted:?}");
    assert_eq!(r.v.triggers().open().count(), 1);
    assert!(r.v.set_status(PERP, InstrumentStatus::Active));
    let active = r.step(sec(4), VenueInput::Step(VenueStep::Marks));
    assert_eq!(fired_ids(&trigger_events(&active)), vec![1]);
}

/// Review finding 10: reduce-only is checked at fire time against the
/// position: the taker is long, so a reduce-only buy is cancelled.
#[test]
fn a_reduce_only_trigger_that_would_add_is_cancelled() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, PERP);
    p.reduce_only = true;
    place(&mut r, sec(3), p);
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(matches!(
        trigger_events(&out)[..],
        [TriggerEvent::Cancelled {
            reason: TriggerCancelReason::ReduceOnly,
            ..
        }]
    ));
    assert!(!out.iter().any(|o| matches!(o, VenueOutput::Core(_))));
}

/// Review finding 3: a client id the owner used is refused, for an order
/// before or a trigger that fired; an order cannot take an open
/// trigger's id, which its child then uses.
#[test]
fn a_used_client_id_is_refused_and_reserved() {
    let mut r = calm();
    let dup = |e: &[TriggerEvent]| {
        matches!(
            e,
            [TriggerEvent::Rejected {
                reason: TriggerReject::DuplicateClOrdId,
                ..
            }]
        )
    };
    // An order's id.
    r.step(
        sec(3),
        order(TAKER, 970, PERP, Side::Buy, 9_000, 1, Tif::Ioc),
    );
    assert!(dup(&place(&mut r, sec(3), any_mark(TAKER, 970, PERP))));
    // A fired trigger's id.
    place(&mut r, sec(3), any_mark(TAKER, 971, PERP));
    r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert!(dup(&place(&mut r, sec(3), any_mark(TAKER, 971, PERP))));
    // An open trigger's id: the order is refused, the child keeps it.
    place(&mut r, sec(4), any_mark(TAKER, 972, PERP));
    let refused = r.step(
        sec(4),
        order(TAKER, 972, PERP, Side::Buy, 9_000, 1, Tif::Ioc),
    );
    assert!(matches!(
        refused[..],
        [VenueOutput::Core(CoreOutput::Rejected {
            reason: RejectReason::DuplicateClOrdId,
            ..
        })]
    ));
    let out = r.step(sec(4), VenueInput::Step(VenueStep::Marks));
    // Refused placements take no id: 971 was 1, 972 is 2.
    assert_eq!(fired_ids(&trigger_events(&out)), vec![2]);
    assert!(
        !out.iter().any(|o| matches!(
            o,
            VenueOutput::Core(CoreOutput::Rejected {
                reason: RejectReason::DuplicateClOrdId,
                ..
            })
        )),
        "{out:?}"
    );
}

/// Review finding 5: a session's trigger fires while its session is
/// open; after the session closed, it is cancelled with no child.
#[test]
fn a_session_trigger_needs_its_session_open() {
    let mut r = calm_with(vec![TAKER]);
    let opened = r.step(
        sec(3),
        VenueInput::SessionOpen(SessionOpen {
            account: TAKER,
            cancel_on_disconnect: false,
        }),
    );
    let Some(VenueOutput::SessionOpened { session, .. }) = opened.first() else {
        panic!("{opened:?}");
    };
    let session = *session;
    let mut p = any_mark(TAKER, 900, PERP);
    p.owner = Owner::Session(session);
    assert!(matches!(
        place(&mut r, sec(3), p)[..],
        [TriggerEvent::Accepted { .. }]
    ));
    let open = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    assert_eq!(fired_ids(&trigger_events(&open)), vec![1]);
    let mut q = any_mark(TAKER, 901, PERP);
    q.owner = Owner::Session(session);
    place(&mut r, sec(4), q);
    let close = r.step(
        sec(4),
        VenueInput::SessionClose(SessionClose {
            session,
            reason: CloseReason::Logout,
        }),
    );
    // Closed without cancel on disconnect: the trigger is still cancelled
    // at the close, since it could never send its child.
    assert!(matches!(
        trigger_events(&close)[..],
        [TriggerEvent::Cancelled {
            reason: TriggerCancelReason::SessionClosed,
            ..
        }]
    ));
    assert!(matches!(
        close.last(),
        Some(VenueOutput::SessionClosed { cancelled: 0, .. })
    ));
    assert_eq!(r.v.triggers().open().count(), 0);
    let later = r.step(sec(4), VenueInput::Step(VenueStep::Marks));
    assert!(trigger_events(&later).is_empty());
    assert!(!later.iter().any(|o| matches!(o, VenueOutput::Core(_))));
}

/// Review findings 2 and 8 under `declared`: at its expiry an
/// instrument's triggers are cancelled with its resting orders; after it
/// its frozen mark fires nothing.
#[test]
fn expiry_cancels_its_triggers_under_declared() {
    let mut r = calm();
    let mut p = any_mark(TAKER, 900, FUT);
    p.level = Ticks(1_000_000);
    place(&mut r, sec(2), p);
    let mut expiry = Vec::new();
    for s in 3..=EXPIRY_S {
        let t = sec(s);
        r.step(t, VenueInput::Fundamental(dec!(100)));
        for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
            r.step(t, VenueInput::Step(st));
        }
        if s == EXPIRY_S {
            expiry = r.step(t, VenueInput::Step(VenueStep::Expiry));
        }
    }
    let cancelled = trigger_events(&expiry);
    assert!(
        matches!(
            cancelled[..],
            [TriggerEvent::Cancelled {
                reason: TriggerCancelReason::Expired,
                ..
            }]
        ),
        "{expiry:?}"
    );
    let at = expiry
        .iter()
        .position(|o| matches!(o, VenueOutput::Trigger(_)))
        .unwrap();
    assert!(matches!(expiry.last(), Some(VenueOutput::Expiry(_))) && at < expiry.len() - 1);
    // Under `declared` the expired future keeps its last mark; a trigger
    // that mark would cross is not evaluated.
    assert!(r.v.marks().contains_key(&FUT));
    // A trigger on the expired future is refused at placement: nothing
    // would evaluate or cancel it.
    let mut q = any_mark(TAKER, 901, FUT);
    q.op = TriggerOp::AtOrBelow;
    q.level = Ticks(1_000_000);
    assert!(matches!(
        place(&mut r, sec(EXPIRY_S + 1), q)[..],
        [TriggerEvent::Rejected {
            reason: TriggerReject::Invalid,
            ..
        }]
    ));
    let after = r.step(sec(EXPIRY_S + 1), VenueInput::Step(VenueStep::Marks));
    assert!(trigger_events(&after).is_empty(), "{after:?}");
    assert!(r.v.triggers().is_empty());
    // The expiry-cancelled trigger's id stays used; the refused
    // placement took none, so 901 is free.
    let reuse = place(&mut r, sec(EXPIRY_S + 1), any_mark(TAKER, 900, PERP));
    assert_eq!(rejected_with(&reuse), Some(TriggerReject::DuplicateClOrdId));
    let free = place(&mut r, sec(EXPIRY_S + 1), any_mark(TAKER, 901, PERP));
    assert!(
        matches!(free[..], [TriggerEvent::Accepted { .. }]),
        "{free:?}"
    );
}

fn rejected_with(events: &[TriggerEvent]) -> Option<TriggerReject> {
    match events {
        [TriggerEvent::Rejected { reason, .. }] => Some(*reason),
        _ => None,
    }
}

/// Client ids are per owner: an owner cancelling its own id after the
/// trigger is gone gets `UnknownTrigger`, even when another owner of the
/// account has an open trigger with that id; an owner that never used it
/// gets `NotOwner`.
#[test]
fn a_cancel_of_a_gone_own_trigger_is_unknown_not_not_owner() {
    let mut r = calm();
    let by = |agent: u32, cl: u64| {
        let mut p = any_mark(TAKER, cl, PERP);
        p.owner = Owner::Agent(AgentId(agent));
        p.level = Ticks(1_000_000_000);
        p
    };
    let cancel = |r: &mut Run, agent: u32, cl: u64| {
        trigger_events(&r.step(
            sec(3),
            VenueInput::Trigger(TriggerCommand::Cancel(CancelTrigger {
                owner: Owner::Agent(AgentId(agent)),
                account: TAKER,
                cl_ord_id: ClOrdId(cl),
            })),
        ))
    };
    place(&mut r, sec(3), by(70, 980));
    place(&mut r, sec(3), by(71, 980));
    assert!(matches!(
        cancel(&mut r, 71, 980)[..],
        [TriggerEvent::Cancelled {
            reason: TriggerCancelReason::Requested,
            ..
        }]
    ));
    assert_eq!(
        rejected_with(&cancel(&mut r, 71, 980)),
        Some(TriggerReject::UnknownTrigger)
    );
    assert_eq!(
        rejected_with(&cancel(&mut r, 72, 980)),
        Some(TriggerReject::NotOwner)
    );
    assert_eq!(r.v.triggers().open().count(), 1);
}

fn id_used(r: &Run, account: AccountId, cl: u64) -> bool {
    r.v.exchange()
        .exchange()
        .table()
        .cl_ord_id_used(Owner::Agent(AgentId(account.get())), ClOrdId(cl))
}

fn order_dup(r: &mut Run, t: SimTime, account: AccountId, cl: u64) -> bool {
    let out = r.step(t, order(account, cl, PERP, Side::Buy, 9_000, 1, Tif::Ioc));
    matches!(
        out[..],
        [VenueOutput::Core(CoreOutput::Rejected {
            reason: RejectReason::DuplicateClOrdId,
            ..
        })]
    )
}

fn trigger_dup(r: &mut Run, t: SimTime, account: AccountId, cl: u64) -> bool {
    rejected_with(&place(r, t, any_mark(account, cl, PERP)))
        == Some(TriggerReject::DuplicateClOrdId)
}

/// However a trigger ends (a refused child, a requested cancel, an OCO
/// cancel, a reduce-only cancel, a fire) its client id stays used: an
/// order and a trigger with it are refused. A refused placement takes no
/// id.
#[test]
fn a_client_id_stays_used_however_its_trigger_ended() {
    let mut r = calm();
    let check = |r: &mut Run, case: &str, happened: bool, t: SimTime, cl: u64| {
        assert!(happened, "{case}");
        assert!(id_used(r, TAKER, cl), "{case}");
        assert!(order_dup(r, t, TAKER, cl), "{case}");
        assert!(trigger_dup(r, t, TAKER, cl), "{case}");
    };
    // A child the gate refuses.
    let mut p = any_mark(TAKER, 980, PERP);
    // The max order size, more than the account's collateral carries: a
    // larger one is refused at placement (8.3.5).
    p.qty = Lots(1_000_000);
    place(&mut r, sec(3), p);
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Marks));
    let refused = out.iter().any(|o| {
        matches!(o, VenueOutput::Core(CoreOutput::Rejected { cl_ord_id, .. }) if cl_ord_id.0 == 980)
    });
    check(&mut r, "refused child", refused, sec(3), 980);
    // A requested cancel.
    place(&mut r, sec(4), any_mark(TAKER, 981, PERP));
    let c = r.step(
        sec(4),
        VenueInput::Trigger(TriggerCommand::Cancel(CancelTrigger {
            owner: Owner::Agent(AgentId(TAKER.get())),
            account: TAKER,
            cl_ord_id: ClOrdId(981),
        })),
    );
    let cancelled = matches!(trigger_events(&c)[..], [TriggerEvent::Cancelled { .. }]);
    check(&mut r, "requested cancel", cancelled, sec(4), 981);
    // OCO: the sibling is cancelled.
    let mut a = any_mark(TAKER, 982, PERP);
    a.oco = Some(5);
    let mut b = any_mark(TAKER, 983, PERP);
    b.oco = Some(5);
    place(&mut r, sec(5), a);
    place(&mut r, sec(5), b);
    let o = r.step(sec(5), VenueInput::Step(VenueStep::Marks));
    let oco = trigger_events(&o).iter().any(|e| {
        matches!(
            e,
            TriggerEvent::Cancelled {
                reason: TriggerCancelReason::Oco,
                ..
            }
        )
    });
    check(&mut r, "oco sibling", oco, sec(5), 983);
    // Reduce only that would add.
    let mut ro = any_mark(TAKER, 984, PERP);
    ro.reduce_only = true;
    ro.qty = Lots(1_000_000);
    place(&mut r, sec(6), ro);
    let x = r.step(sec(6), VenueInput::Step(VenueStep::Marks));
    let reduce = trigger_events(&x).iter().any(|e| {
        matches!(
            e,
            TriggerEvent::Cancelled {
                reason: TriggerCancelReason::ReduceOnly,
                ..
            }
        )
    });
    check(&mut r, "reduce only", reduce, sec(6), 984);
    // A fired child that trades.
    place(&mut r, sec(7), any_mark(TAKER, 985, PERP));
    let f = r.step(sec(7), VenueInput::Step(VenueStep::Marks));
    let fired = !fired_ids(&trigger_events(&f)).is_empty();
    check(&mut r, "fired child", fired, sec(7), 985);
    // A refused placement takes no id.
    let mut z = any_mark(TAKER, 986, PERP);
    z.qty = Lots(0);
    assert!(rejected_with(&place(&mut r, sec(8), z)).is_some());
    assert!(!id_used(&r, TAKER, 986));
}

/// A liquidation cancel and an expiry cancel keep the id used.
#[test]
fn a_client_id_stays_used_after_liquidation_and_expiry() {
    let mut s = Shock::new(Some(liq(Target::Flat)));
    s.triggers = vec![trigger(
        MM,
        800,
        PERP,
        Side::Buy,
        TriggerSource::Mark,
        TriggerOp::AtOrAbove,
        1_000_000,
    )];
    let (r, views) = shock(&s);
    assert!(trigger_events(&views).iter().any(|e| matches!(
        e,
        TriggerEvent::Cancelled {
            reason: TriggerCancelReason::Liquidation,
            ..
        }
    )));
    assert!(id_used(&r, MM, 800));
    // Expiry: `expiry_cancels_its_triggers_under_declared` checks 900.
}

/// XM8-15b: a close with cancel on disconnect cancels the session's
/// resting orders, then its open triggers (reason `SessionClosed`, id
/// order), then `SessionClosed`, whose count is the orders only; another
/// owner's trigger on the account stays.
#[test]
fn a_close_with_cancel_on_disconnect_cancels_the_sessions_triggers() {
    let mut r = calm_with(vec![TAKER]);
    let opened = r.step(
        sec(3),
        VenueInput::SessionOpen(SessionOpen {
            account: TAKER,
            cancel_on_disconnect: true,
        }),
    );
    let Some(VenueOutput::SessionOpened { session, .. }) = opened.first() else {
        panic!("{opened:?}");
    };
    let session = *session;
    let far = |cl: u64, owner: Owner| {
        let mut p = any_mark(TAKER, cl, PERP);
        p.owner = owner;
        p.level = Ticks(1_000_000_000);
        p
    };
    place(&mut r, sec(3), far(900, Owner::Session(session)));
    place(&mut r, sec(3), far(901, Owner::Agent(AgentId(70))));
    place(&mut r, sec(3), far(902, Owner::Session(session)));
    let mut resting = order(TAKER, 903, PERP, Side::Buy, 1, 1, Tif::Gtc);
    if let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) = &mut resting {
        o.owner = Owner::Session(session);
    }
    r.step(sec(3), resting);
    let out = r.step(
        sec(3),
        VenueInput::SessionClose(SessionClose {
            session,
            reason: CloseReason::Logout,
        }),
    );
    let cancelled: Vec<u64> = trigger_events(&out)
        .iter()
        .filter_map(|e| match e {
            TriggerEvent::Cancelled {
                id,
                reason: TriggerCancelReason::SessionClosed,
                ..
            } => Some(id.0),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, vec![1, 3], "{out:?}");
    let first_trigger = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Trigger(_)))
        .unwrap();
    assert!(
        out[..first_trigger]
            .iter()
            .any(|o| matches!(o, VenueOutput::Core(CoreOutput::Done { .. }))),
        "the orders first: {out:?}"
    );
    assert!(matches!(
        out.last(),
        Some(VenueOutput::SessionClosed { cancelled: 1, .. })
    ));
    assert_eq!(r.v.triggers().open().count(), 1);
}

/// A perpetual with `min_qty` 5 and `max_qty` 10, listed with the others,
/// on which `TAKER` holds a long of 2 lots below `min_qty`: 7 bought from
/// `MM`, 5 sold back.
const DUST: InstrumentId = InstrumentId(5);

fn dust_run() -> Run {
    let mut s = spec(DUST, InstrumentKind::Perpetual, Decimal::ONE)
        .spec()
        .clone();
    (s.min_qty, s.max_qty) = (Lots(5), Lots(10));
    let mut listed = specs();
    listed.push(s.validate(CashQuantum::MICRO).unwrap());
    let grants = [
        (MM, 1_000_000_000_000, 1_000_000),
        (TAKER, 1_000_000_000_000, 1_000_000),
    ];
    let (v, setter) = venue_listed(&grants, 1_000_000_000_000_000, MarginRule::M2, &listed);
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = listed.into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    r.step(
        sec(2),
        order(MM, 700, DUST, Side::Sell, 10_000, 7, Tif::Gtc),
    );
    r.step(
        sec(2),
        order(TAKER, 700, DUST, Side::Buy, 10_000, 7, Tif::Ioc),
    );
    r.step(sec(2), order(MM, 701, DUST, Side::Buy, 10_000, 5, Tif::Gtc));
    r.step(
        sec(2),
        order(TAKER, 701, DUST, Side::Sell, 10_000, 5, Tif::Ioc),
    );
    assert_eq!(
        r.v.exchange().ledger().position(TAKER, DUST).q,
        2,
        "the dust long"
    );
    r
}

fn admitted(out: &[VenueOutput], cl: u64) -> Option<bool> {
    out.iter().find_map(|o| match o {
        VenueOutput::Core(CoreOutput::Accepted { cl_ord_id, .. }) if cl_ord_id.0 == cl => {
            Some(true)
        }
        VenueOutput::Core(CoreOutput::Rejected {
            cl_ord_id,
            reason: RejectReason::QuantityOutOfRange,
            ..
        }) if cl_ord_id.0 == cl => Some(false),
        _ => None,
    })
}

/// `order` from `account`, market.
fn market(account: AccountId, cl: u64, id: InstrumentId, side: Side, qty: u64) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(account.get())),
        account,
        cl_ord_id: ClOrdId(cl),
        instrument: id,
        side,
        qty: Lots(qty),
        kind: OrderKind::Market,
    })))
}

/// CORE 8.3.5, the dust close: an order below `min_qty` is admitted only
/// when it is immediate (market, IOC or FOK), reduces the account's
/// position and is at most its size. A resting one, one on the adding
/// side, one past the position and anything over `max_qty` are refused.
#[test]
fn an_order_below_min_qty_is_admitted_only_as_an_immediate_reducing_close() {
    let mut r = dust_run();
    let out = r.step(
        sec(4),
        order(TAKER, 710, DUST, Side::Sell, 9_600, 2, Tif::Gtc),
    );
    assert_eq!(admitted(&out, 710), Some(false), "a resting close: {out:?}");
    let out = r.step(
        sec(4),
        order(TAKER, 711, DUST, Side::Buy, 9_600, 2, Tif::Ioc),
    );
    assert_eq!(admitted(&out, 711), Some(false), "the adding side: {out:?}");
    let out = r.step(
        sec(4),
        order(TAKER, 712, DUST, Side::Buy, 9_600, 11, Tif::Ioc),
    );
    assert_eq!(admitted(&out, 712), Some(false), "over max_qty: {out:?}");
    let out = r.step(
        sec(4),
        order(TAKER, 713, DUST, Side::Sell, 9_600, 3, Tif::Ioc),
    );
    assert_eq!(
        admitted(&out, 713),
        Some(false),
        "past the position: {out:?}"
    );
    r.step(sec(4), order(MM, 714, DUST, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(
        sec(4),
        order(TAKER, 715, DUST, Side::Sell, 9_600, 2, Tif::Fok),
    );
    assert_eq!(admitted(&out, 715), Some(true), "the dust close: {out:?}");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 0, "closed");
}

/// Stacked immediate dust closes can neither flip nor open a position:
/// each is checked against the position the one before it left.
#[test]
fn stacked_immediate_dust_closes_cannot_flip_or_open() {
    let mut r = dust_run();
    r.step(sec(4), order(MM, 730, DUST, Side::Buy, 9_600, 10, Tif::Gtc));
    let close = |r: &mut Run, cl: u64, qty: u64| {
        let out = r.step(
            sec(4),
            order(TAKER, cl, DUST, Side::Sell, 9_600, qty, Tif::Ioc),
        );
        admitted(&out, cl)
    };
    assert_eq!(close(&mut r, 731, 1), Some(true), "a partial close");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 1);
    assert_eq!(close(&mut r, 732, 2), Some(false), "it would flip");
    assert_eq!(close(&mut r, 733, 1), Some(true), "the rest");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 0);
    assert_eq!(close(&mut r, 734, 1), Some(false), "it would open");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 0);
}

/// Close all on a position below `min_qty`: a market order for the whole
/// position is admitted and flattens it.
#[test]
fn close_all_closes_a_dust_position_at_market() {
    let mut r = dust_run();
    r.step(sec(4), order(MM, 740, DUST, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(sec(4), market(TAKER, 741, DUST, Side::Sell, 2));
    assert_eq!(admitted(&out, 741), Some(true), "{out:?}");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 0);
}

/// A liquidation order (IOC) for a position below `min_qty` is admitted,
/// so a dust position stays closable by the liquidation pass.
#[test]
fn a_liquidation_order_closes_a_dust_position() {
    let mut r = dust_run();
    r.step(sec(4), order(MM, 750, DUST, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(
        sec(4),
        VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Liquidation,
            account: TAKER,
            cl_ord_id: ClOrdId(751),
            instrument: DUST,
            side: Side::Sell,
            qty: Lots(2),
            kind: OrderKind::Limit {
                price: Ticks(9_600),
                tif: Tif::Ioc,
            },
        }))),
    );
    assert_eq!(admitted(&out, 751), Some(true), "{out:?}");
    assert_eq!(r.v.exchange().ledger().position(TAKER, DUST).q, 0);
}

/// CORE 8.3.5: a trigger's quantity is checked against the static size
/// limits at placement, with the reason an order takes. A trigger rests,
/// so none below `min_qty` is placed, not even for the whole position.
#[test]
fn a_trigger_outside_the_size_limits_is_refused_at_placement() {
    let mut r = dust_run();
    let refused = |e: &[TriggerEvent]| {
        matches!(
            e,
            [TriggerEvent::Rejected {
                reason: TriggerReject::QuantityOutOfRange,
                ..
            }]
        )
    };
    let stop = |cl: u64, qty: u64, reduce_only: bool| {
        let mut p = trigger(
            TAKER,
            cl,
            DUST,
            Side::Sell,
            TriggerSource::Mark,
            TriggerOp::AtOrBelow,
            1,
        );
        (p.qty, p.reduce_only) = (Lots(qty), reduce_only);
        p
    };
    let e = place(&mut r, sec(4), stop(720, 11, true));
    assert!(refused(&e), "over max_qty: {e:?}");
    let e = place(&mut r, sec(4), stop(721, 1, true));
    assert!(refused(&e), "a partial reduce-only below min_qty: {e:?}");
    let e = place(&mut r, sec(4), stop(722, 2, false));
    assert!(refused(&e), "the whole size, not reduce-only: {e:?}");
    let e = place(&mut r, sec(4), stop(723, 2, true));
    assert!(refused(&e), "no dust close for a trigger: {e:?}");
    let e = place(&mut r, sec(4), stop(724, 10, false));
    assert!(
        matches!(e[..], [TriggerEvent::Accepted { .. }]),
        "within the limits: {e:?}"
    );
    // Refused placements take no id: the same ids are free again.
    let e = place(&mut r, sec(4), stop(720, 5, false));
    assert!(matches!(e[..], [TriggerEvent::Accepted { .. }]), "{e:?}");
}

// XM9 M2: the core checkpoint (`docs/design/checkpoint.md` 3).

/// A checkpoint is taken only at an instant boundary: between the 2.8
/// that found an account due and its 2.9 it is refused, after 2.9 it is
/// written.
#[test]
fn a_checkpoint_between_2_8_and_2_9_is_refused() {
    let (mut v, mut setter, seq, views) = shocked_perp(Some(liq(Target::Flat)));
    assert_eq!(records(&views), vec![LiquidationRecord::Due(vec![MM])]);
    assert_eq!(
        v.checkpoint(SegmentMeta::default()).err(),
        Some(CheckpointError::MidInstant("accounts due at 2.9"))
    );
    setter.set(sec(2)).unwrap();
    let out = v.apply(Seq(seq), sec(2), &VenueInput::Step(VenueStep::Liquidation));
    assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
    assert!(v.checkpoint(SegmentMeta::default()).is_ok());
}

/// The id of the order `out` accepted.
fn accepted(out: &[VenueOutput]) -> xynthex_types::OrderId {
    out.iter()
        .find_map(|o| match o {
            VenueOutput::Core(CoreOutput::Accepted { order, .. }) => Some(*order),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no order accepted: {out:?}"))
}

fn replace(account: AccountId, order: xynthex_types::OrderId, price: u128, qty: u64) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::Replace(ReplaceOrder {
        owner: Owner::Agent(AgentId(account.get())),
        order,
        price: Ticks(price),
        qty: Lots(qty),
    })))
}

/// Queues at two prices on a linear book (PERP) and an option leaf
/// (CALL): three orders at the best bid, the first sized down in place
/// (it keeps its place, orderbook-rs #203), the second sized up (it goes
/// to the back), and one order a tick lower; one ask. Returns the run and
/// the expected bid queue of each book, front to back.
fn queued() -> (Run, Vec<(InstrumentId, Vec<xynthex_types::OrderId>)>) {
    let (v, setter) = venue_with(&[MM, TAKER, SHORT2], 0);
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    let mut expected = Vec::new();
    let mut cl = 0_u64;
    for (id, best, lower, ask) in [(PERP, 9_990, 9_980, 10_010), (CALL, 40, 30, 60)] {
        let mut next = |r: &mut Run, a: AccountId, side: Side, px: u128, qty: u64| {
            cl += 1;
            accepted(&r.step(sec(1), order(a, cl, id, side, px, qty, Tif::Gtc)))
        };
        let a = next(&mut r, MM, Side::Buy, best, 3);
        let b = next(&mut r, TAKER, Side::Buy, best, 2);
        let c = next(&mut r, MM, Side::Buy, best, 4);
        let d = next(&mut r, TAKER, Side::Buy, lower, 1);
        next(&mut r, MM, Side::Sell, ask, 2);
        r.step(sec(1), replace(MM, a, best, 1));
        r.step(sec(1), replace(TAKER, b, best, 3));
        expected.push((id, vec![a, c, b, d]));
    }
    (r, expected)
}

/// The bid queue of `id`, front to back.
fn bids(v: &Venue, id: InstrumentId) -> Vec<xynthex_types::OrderId> {
    let slot = v.exchange().exchange().router().slot(id).unwrap();
    slot.book
        .queue()
        .unwrap()
        .into_iter()
        .filter(|o| o.side == Side::Buy)
        .map(|o| o.id)
        .collect()
}

fn header() -> SegmentMeta {
    SegmentMeta {
        world: WorldId([0x58; 16]),
        segment: 1,
        t_end: sec(1),
        parent: Some([1; 32]),
        input_hash: [2; 32],
        output_hash: [3; 32],
        fingerprint: [4; 32],
    }
}

/// Restored books equal the originals in priority order on both backends
/// (the differential book test of `core-sequencer.md` 9 item 8, extended):
/// the same queues, the same state digest, and the same outputs for the
/// same sweep on each book.
#[test]
fn restored_books_keep_their_priority_on_both_backends() {
    let (mut r, expected) = queued();
    for (id, queue) in &expected {
        assert_eq!(&bids(&r.v, *id), queue, "the original queue of {id}");
    }
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    assert_eq!(read.header.applied, Seq(r.seq));
    let (fresh, mut setter) = venue_with(&[MM, TAKER, SHORT2], 0);
    let mut restored = fresh.restore(&read).unwrap();
    setter.set(sec(1)).unwrap();
    for (id, queue) in &expected {
        assert_eq!(&bids(&restored, *id), queue, "the restored queue of {id}");
    }
    assert_eq!(
        state_digest(&restored).unwrap(),
        state_digest(&r.v).unwrap()
    );
    // The same sweep on each: the fills follow the queue on both.
    let mut seq = r.seq;
    for (id, px) in [(PERP, 9_000), (CALL, 1)] {
        seq += 1;
        let sweep = order(SHORT2, 100 + seq, id, Side::Sell, px, 20, Tif::Ioc);
        r.setter.set(sec(2)).unwrap();
        setter.set(sec(2)).unwrap();
        let a = r.v.apply(Seq(seq), sec(2), &sweep);
        let b = restored.apply(Seq(seq), sec(2), &sweep);
        assert!(!a.iter().any(VenueOutput::is_fatal), "{a:?}");
        assert_eq!(a, b, "the sweep of {id}");
        let makers: Vec<_> = trades_of(&a).into_iter().map(|t| t.maker).collect();
        let queue = &expected.iter().find(|(e, _)| *e == id).unwrap().1;
        assert_eq!(&makers, queue, "fills in priority order on {id}");
    }
    assert_eq!(
        state_digest(&restored).unwrap(),
        state_digest(&r.v).unwrap()
    );
}

fn trades_of(out: &[VenueOutput]) -> Vec<xynthex_core::outputs::Trade> {
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Trade(t)) => Some(*t),
            _ => None,
        })
        .collect()
}

/// Checks `file` against the fixture at `path` (under `tests/fixtures`):
/// on a difference the new bytes go to the test target directory and the
/// test fails. Used by the writer tests only: the decode tests read the
/// fixtures as they are.
fn check_writer(name: &str, file: &[u8]) {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    if std::fs::read(&path).ok().as_deref() != Some(file) {
        let new = format!("{}/{name}", env!("CARGO_TARGET_TMPDIR"));
        std::fs::write(&new, file).unwrap();
        panic!("{name} differs from this build's writer: the new bytes are in {new}");
    }
}

/// Reads a fixture.
fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// The meta of a read checkpoint, to write it again.
fn meta_of(c: &Checkpoint) -> SegmentMeta {
    SegmentMeta {
        world: c.header.world,
        segment: c.header.segment,
        t_end: c.header.t_end,
        parent: c.header.parent,
        input_hash: c.header.input_hash,
        output_hash: c.header.output_hash,
        fingerprint: c.header.fingerprint,
    }
}

/// The golden checkpoint of schema 1 (`tests/fixtures/checkpoint-v1.xc`,
/// the state of [`queued`]) decodes and restores, and the restored venue
/// writes the same file: the books keep their priority. A shipped
/// schema's fixture is never rewritten, only added to; this test reads it
/// as it is.
#[test]
fn the_golden_checkpoint_of_schema_1_decodes_and_restores() {
    let golden = fixture("checkpoint-v1.xc");
    let (read, hash) = Checkpoint::from_file(&golden).unwrap();
    assert_eq!(hash, *blake3::hash(&golden[..golden.len() - 42]).as_bytes());
    assert_eq!(read.header.schema, 1);
    assert_eq!(read.header.world, WorldId([0x58; 16]));
    let (fresh, _) = venue_with(&[MM, TAKER, SHORT2], 0);
    let restored = fresh.restore(&read).unwrap();
    let (again, _) = restored
        .checkpoint(meta_of(&read))
        .unwrap()
        .to_file()
        .unwrap();
    assert!(again == golden, "the restored venue writes the same file");
    let (_, expected) = queued();
    for (id, queue) in &expected {
        assert_eq!(&bids(&restored, *id), queue);
    }
}

/// This build's writer gives the bytes of `checkpoint-v1.xc` for the
/// state of [`queued`], on every platform (both CI jobs run it). A
/// deliberate change of that state (a rule, a fee) re-records the
/// fixture; a change of the encoding needs a new schema.
#[test]
fn the_writer_gives_the_schema_1_fixture_bytes() {
    let (r, _) = queued();
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    check_writer("checkpoint-v1.xc", &file);
}

/// Asks keep their priority too: two asks at the best level, the first
/// sized down in place, and one a tick higher, on both backends; after a
/// restore a buy sweep fills them in that order.
#[test]
fn restored_asks_keep_their_priority_on_both_backends() {
    let (v, setter) = venue_with(&[MM, TAKER, SHORT2], 0);
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    let mut expected = Vec::new();
    let mut cl = 500_u64;
    for (id, best, higher) in [(PERP, 10_010, 10_020), (CALL, 60, 70)] {
        let mut next = |r: &mut Run, a: AccountId, px: u128, qty: u64| {
            cl += 1;
            accepted(&r.step(sec(1), order(a, cl, id, Side::Sell, px, qty, Tif::Gtc)))
        };
        let a = next(&mut r, MM, best, 3);
        let b = next(&mut r, TAKER, best, 2);
        let c = next(&mut r, MM, higher, 1);
        r.step(sec(1), replace(MM, a, best, 1));
        expected.push((id, vec![a, b, c]));
    }
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    let (fresh, mut setter) = venue_with(&[MM, TAKER, SHORT2], 0);
    setter.set(sec(1)).unwrap();
    let mut restored = fresh.restore(&read).unwrap();
    let mut seq = r.seq;
    for (id, px) in [(PERP, 20_000), (CALL, 500)] {
        seq += 1;
        let sweep = order(SHORT2, 900 + seq, id, Side::Buy, px, 20, Tif::Ioc);
        r.setter.set(sec(2)).unwrap();
        setter.set(sec(2)).unwrap();
        let a = r.v.apply(Seq(seq), sec(2), &sweep);
        let b = restored.apply(Seq(seq), sec(2), &sweep);
        assert!(!a.iter().any(VenueOutput::is_fatal), "{a:?}");
        assert_eq!(a, b, "the sweep of {id}");
        let makers: Vec<_> = trades_of(&a).into_iter().map(|t| t.maker).collect();
        let queue = &expected.iter().find(|(e, _)| *e == id).unwrap().1;
        assert_eq!(&makers, queue, "fills in priority order on {id}");
    }
}

/// Replays `log` over `fresh()`, cut before every instant: the venue
/// writes its checkpoint file, a fresh venue is restored from the bytes
/// and takes over. The outputs must be the log's, and the end state the
/// writer's. Returns the number of cuts.
fn split_at_every_instant(
    fresh: impl Fn() -> (Venue, BookClockSetter),
    log: &[(Seq, SimTime, VenueInput, Vec<VenueOutput>)],
    end: &Venue,
) -> usize {
    let (mut v, mut setter) = fresh();
    let mut last: Option<SimTime> = None;
    let mut cuts = 0;
    for (seq, t, input, expected) in log {
        if let Some(t_end) = last
            && *t > t_end
        {
            let meta = SegmentMeta {
                t_end,
                ..SegmentMeta::default()
            };
            let written = v.checkpoint(meta).unwrap();
            let (file, _) = written.to_file().unwrap();
            let (read, _) = Checkpoint::from_file(&file).unwrap();
            let (f, mut f_setter) = fresh();
            f_setter.set(t_end).unwrap();
            let restored = f.restore(&read).unwrap();
            assert_eq!(
                state_digest(&restored).unwrap(),
                written.state_digest().unwrap()
            );
            (v, setter) = (restored, f_setter);
            cuts += 1;
        }
        last = Some(*t);
        setter.set(*t).unwrap();
        let out = v.apply(*seq, *t, input);
        assert_eq!(&out, expected, "input {seq:?}");
    }
    assert_eq!(state_digest(&v).unwrap(), state_digest(end).unwrap());
    cuts
}

/// The accounts and configuration of [`rich`].
fn rich_fresh() -> (Venue, BookClockSetter) {
    let (v, setter) = venue_custom(
        &[
            (L, 1_000 * USDC, 1_000),
            (C1, RICH, 0),
            (L2, 1_000 * USDC, 0),
        ],
        400 * USDC,
    );
    let v = v
        .with_liquidation(liq(Target::Maintenance))
        .with_adl_max_shift(dec!(0.5))
        .with_external_accounts([(C1, 2)])
        .unwrap();
    (v, setter)
}

/// A run that reaches every encoder the venue writes but the grid's: a
/// liquidation that ends with an earmark, an account still in
/// liquidation, sessions (one open with a resting order and trigger, one
/// closed with cancel on disconnect), agent triggers resting, client ids
/// out of order, and resting orders on a linear book and an option leaf.
fn rich() -> Run {
    let (v, setter) = rich_fresh();
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    r.step(
        sec(1),
        order(L, 100, PERP, Side::Sell, 10_000, 10, Tif::Gtc),
    );
    r.step(
        sec(1),
        order(C1, 100, PERP, Side::Buy, 10_000, 10, Tif::Ioc),
    );
    // Client ids out of order: 105 before 103 and 104.
    r.step(sec(1), order(C1, 105, CALL, Side::Buy, 30, 1, Tif::Gtc));
    r.step(sec(1), order(C1, 103, PERP, Side::Buy, 5_000, 1, Tif::Gtc));
    // Two sessions of C1: the first keeps an order and a trigger.
    let mut sessions = Vec::new();
    for cancel_on_disconnect in [false, true] {
        let opened = r.step(
            sec(1),
            VenueInput::SessionOpen(SessionOpen {
                account: C1,
                cancel_on_disconnect,
            }),
        );
        let Some(VenueOutput::SessionOpened { session, .. }) = opened.first() else {
            panic!("{opened:?}");
        };
        sessions.push(*session);
    }
    for (n, session) in sessions.iter().enumerate() {
        let n = n as u64;
        let mut resting = order(
            C1,
            7 + n,
            PERP,
            Side::Buy,
            4_000 + u128::from(n),
            1,
            Tif::Gtc,
        );
        if let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) = &mut resting {
            o.owner = Owner::Session(*session);
        }
        r.step(sec(1), resting);
        let mut far = any_mark(C1, 9 + n, PERP);
        far.owner = Owner::Session(*session);
        far.level = Ticks(1_000_000_000);
        place(&mut r, sec(1), far);
    }
    let mut far = any_mark(L2, 300, PERP);
    far.level = Ticks(1_000_000_000);
    place(&mut r, sec(1), far);
    r.step(
        sec(1),
        VenueInput::SessionClose(SessionClose {
            session: sessions[1],
            reason: CloseReason::Logout,
        }),
    );
    r.step(sec(2), VenueInput::Fundamental(dec!(300)));
    r.step(sec(2), VenueInput::Step(VenueStep::Index));
    r.step(sec(2), VenueInput::Step(VenueStep::Marks));
    let out = r.liquidate(2);
    assert!(adl_of(&out).is_some());
    assert_eq!(r.v.earmarks().get(&L), Some(&(400 * USDC)));
    r.step(sec(3), VenueInput::Step(VenueStep::Fixings));
    r
}

/// Sessions, triggers, a liquidation with an earmark and out of order
/// client ids cross a cut at every instant unchanged (the split anywhere
/// of the session and trigger tables, which no R-FULL run reaches).
#[test]
fn a_checkpoint_at_every_instant_of_a_rich_run_changes_nothing() {
    let r = rich();
    assert!(r.v.triggers().open().count() >= 2);
    let cuts = split_at_every_instant(rich_fresh, &r.log, &r.v);
    assert_eq!(cuts, 3);
}

/// The same with the queues of [`queued`] and their replaces.
#[test]
fn a_checkpoint_at_every_instant_of_the_queues_changes_nothing() {
    let (r, _) = queued();
    let fresh = || venue_with(&[MM, TAKER, SHORT2], 0);
    assert_eq!(split_at_every_instant(fresh, &r.log, &r.v), 1);
}

/// The golden checkpoint of [`rich`] (`tests/fixtures/checkpoint-v1-rich.xc`):
/// sessions, triggers, earmarks, an account in liquidation, out of order
/// client ids. It decodes, restores and writes itself again; read as it is.
#[test]
fn the_rich_golden_checkpoint_of_schema_1_decodes_and_restores() {
    let golden = fixture("checkpoint-v1-rich.xc");
    let (read, _) = Checkpoint::from_file(&golden).unwrap();
    let (fresh, mut setter) = rich_fresh();
    setter.set(read.header.t_end).unwrap();
    let restored = fresh.restore(&read).unwrap();
    let (again, _) = restored
        .checkpoint(meta_of(&read))
        .unwrap()
        .to_file()
        .unwrap();
    assert!(again == golden, "the restored venue writes the same file");
    assert!(!restored.earmarks().is_empty());
    assert!(restored.triggers().open().count() >= 2);
}

/// This build's writer gives the rich fixture's bytes (both CI jobs).
#[test]
fn the_writer_gives_the_rich_fixture_bytes() {
    let r = rich();
    let meta = SegmentMeta {
        t_end: sec(3),
        ..header()
    };
    let (file, _) = r.v.checkpoint(meta).unwrap().to_file().unwrap();
    check_writer("checkpoint-v1-rich.xc", &file);
}

/// Hostile but hash valid files are refused, not restored: a book frame
/// repeated, `applied` other than the header's, a section with a byte
/// more. (Client ids that are not compacted: the decoder's unit test.)
#[test]
fn a_hash_valid_inconsistent_checkpoint_is_refused() {
    use xynthex_core::checkpoint::{CheckpointHeader, KIND_BOOK, KIND_ORDERS};
    type Edit = dyn Fn(&mut Vec<(u16, Vec<u8>)>, &mut CheckpointHeader);
    let (r, _) = queued();
    let ck = r.v.checkpoint(header()).unwrap();
    let restore = |edit: &Edit| {
        let mut sections = ck.sections().to_vec();
        let mut h = ck.header;
        edit(&mut sections, &mut h);
        let (file, _) = Checkpoint::from_sections(h, sections).to_file().unwrap();
        let (read, _) = Checkpoint::from_file(&file).unwrap();
        let (fresh, _) = venue_with(&[MM, TAKER, SHORT2], 0);
        fresh.restore(&read).err()
    };
    assert_eq!(restore(&|_, _| {}), None, "unchanged, it restores");
    let repeated = restore(&|s, _| {
        let i = s.iter().position(|(k, _)| *k == KIND_BOOK).unwrap();
        let book = s[i].clone();
        s.insert(i, book);
    });
    assert!(repeated.is_some());
    assert!(restore(&|_, h| h.applied = Seq(h.applied.0 + 1)).is_some());
    let longer = restore(&|s, _| {
        let i = s.iter().position(|(k, _)| *k == KIND_ORDERS).unwrap();
        s[i].1.push(0);
    });
    assert!(longer.is_some());
}

/// A restore needs a venue fresh from its configuration.
#[test]
fn a_restore_over_a_used_venue_is_refused() {
    let (r, _) = queued();
    let ck = r.v.checkpoint(header()).unwrap();
    let (used, _) = queued();
    assert!(matches!(
        used.v.restore(&ck),
        Err(xynthex_core::checkpoint::RestoreError::NotFresh(_))
    ));
}

/// `xynthex-m2/2` survives `Venue::checkpoint` and `Venue::restore`:
/// after restore on a fresh venue built with `MarginRule::M2V2`, resting
/// opposite sides still do not net IM, and fast aggregates stay exact.
#[test]
fn m2_v2_checkpoint_restore_preserves_rule() {
    use xynthex_core::outputs::AdmissionReject;

    let mut restored_outputs = Vec::new();
    let mut restored_digests = Vec::new();
    for aggregates in [true, false] {
        let fresh = || {
            let (mut v, setter) = venue_rule(&[(TAKER, 101 * USDC, 0)], 0, MarginRule::M2V2);
            v.set_fast_scenario_figures(aggregates);
            (v, setter)
        };
        let (mut v, mut setter) = fresh();
        let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
        setter.set(sec(0)).unwrap();
        let listed = v.apply(
            Seq(1),
            sec(0),
            &VenueInput::Step(VenueStep::Listing(collars)),
        );
        assert!(!listed.iter().any(VenueOutput::is_fatal), "{listed:?}");
        setter.set(sec(1)).unwrap();
        assert!(
            !v.apply(Seq(2), sec(1), &VenueInput::Fundamental(dec!(100)))
                .is_empty()
        );
        for (idx, sub) in [VenueStep::Index, VenueStep::Marks].into_iter().enumerate() {
            let _ = v.apply(Seq(3 + idx as u64), sec(1), &VenueInput::Step(sub));
        }
        // Buy 10 at mark (IM = 100 USDC, max_fee = 0.5 USDC <= 101 USDC).
        let out_buy = v.apply(
            Seq(5),
            sec(1),
            &order(TAKER, 1, PERP, Side::Buy, 10_000, 10, Tif::Gtc),
        );
        assert!(
            matches!(
                out_buy.as_slice(),
                [VenueOutput::Core(CoreOutput::Accepted { .. }), ..]
            ),
            "{out_buy:?}"
        );

        let ck = v.checkpoint(header()).unwrap();
        let (bytes, _) = ck.to_file().unwrap();
        let (read, _) = Checkpoint::from_file(&bytes).unwrap();

        let (r_fresh, mut r_setter) = fresh();
        r_setter.set(sec(1)).unwrap();
        let mut restored = r_fresh.restore(&read).unwrap();
        assert_eq!(state_digest(&restored).unwrap(), ck.state_digest().unwrap());

        // Resting Buy 10 + new Sell 11 at 12_000 (non-crossing) must be
        // rejected under xynthex-m2/2 (IM(-11) = 110 USDC > 101 USDC).
        r_setter.set(sec(2)).unwrap();
        let out_sell = restored.apply(
            Seq(6),
            sec(2),
            &order(TAKER, 2, PERP, Side::Sell, 12_000, 11, Tif::Gtc),
        );
        assert!(
            matches!(
                out_sell.as_slice(),
                [VenueOutput::Core(CoreOutput::Rejected {
                    reason: RejectReason::Admission(AdmissionReject::InsufficientCollateral),
                    ..
                })]
            ),
            "{out_sell:?}"
        );
        // Submitting Sell 10 passive above Buy 10 (IM = 100 USDC <= 100.5 USDC) passes.
        let out_sell10 = restored.apply(
            Seq(7),
            sec(2),
            &order(TAKER, 3, PERP, Side::Sell, 10_100, 10, Tif::Gtc),
        );
        assert!(
            matches!(
                out_sell10.as_slice(),
                [VenueOutput::Core(CoreOutput::Accepted { .. }), ..]
            ),
            "{out_sell10:?}"
        );
        assert_sums(&mut restored, TAKER);
        restored_outputs.push((out_sell, out_sell10));
        restored_digests.push(state_digest(&restored).unwrap());
    }
    assert_eq!(restored_outputs[0], restored_outputs[1]);
    assert_eq!(restored_digests[0], restored_digests[1]);
}

/// XM9-M4 (continuous market design 9.3): an account adjustment moves
/// signed USDC and XYZ between `EXTERNAL` and the account, posted and
/// recorded; one for an unknown account, or a withdrawal past a balance, is
/// refused with nothing posted, and the run goes on.
#[test]
fn an_account_adjustment_posts_against_external() {
    use xynthex_core::ledger::Cause;
    use xynthex_core::venue::AccountAdjust;
    let (mut v, mut setter) = venue();
    setter.set(sec(1)).unwrap();
    let cash = |v: &Venue, asset| {
        v.exchange()
            .ledger()
            .balance(LedgerAccount::Participant(TAKER), asset)
            .unwrap()
    };
    let (usdc0, xyz0) = (cash(&v, Asset::Quote), cash(&v, Asset::Base));
    let deposit = AccountAdjust {
        account: TAKER,
        cash: 5_000_000,
        base: -1_000,
    };
    let out = v.apply(Seq(1), sec(1), &VenueInput::AccountAdjust(deposit));
    assert_eq!(out.last(), Some(&VenueOutput::AccountAdjusted(deposit)));
    let posted: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Posting(e)) => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(posted.len(), 2);
    assert!(posted.iter().all(|e| e.cause == Cause::Adjust));
    assert_eq!(cash(&v, Asset::Quote), usdc0 + 5_000_000);
    assert_eq!(cash(&v, Asset::Base), xyz0 - 1_000);
    v.exchange().ledger().check_zero_sum().unwrap();
    // Refused: past the XYZ balance, and an unknown account.
    for refused in [
        AccountAdjust {
            account: TAKER,
            cash: 0,
            base: -(xyz0 + 1),
        },
        AccountAdjust {
            account: AccountId(99),
            cash: 1,
            base: 0,
        },
    ] {
        let out = v.apply(Seq(2), sec(1), &VenueInput::AccountAdjust(refused));
        assert_eq!(out, vec![VenueOutput::AccountAdjustRejected(refused)]);
    }
    assert_eq!(cash(&v, Asset::Base), xyz0 - 1_000);
}

/// XM9-M4 + XM9-M2: `VenueInput::AccountAdjust` (applied and refused) survives
/// `Venue::checkpoint` and `Venue::restore`, preserving ledger balances,
/// zero-sum invariants, and `state_digest`.
#[test]
fn account_adjustment_survives_checkpoint_and_restore() {
    use xynthex_core::venue::AccountAdjust;

    let (mut v, mut setter) = venue();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    setter.set(sec(0)).unwrap();
    let listed = v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    assert!(!listed.iter().any(VenueOutput::is_fatal), "{listed:?}");
    setter.set(sec(1)).unwrap();
    let cash = |v: &Venue, asset| {
        v.exchange()
            .ledger()
            .balance(LedgerAccount::Participant(TAKER), asset)
            .unwrap()
    };
    let (usdc0, xyz0) = (cash(&v, Asset::Quote), cash(&v, Asset::Base));
    let deposit = AccountAdjust {
        account: TAKER,
        cash: 25_000_000,
        base: -2_000,
    };
    let out1 = v.apply(Seq(2), sec(1), &VenueInput::AccountAdjust(deposit));
    assert_eq!(out1.last(), Some(&VenueOutput::AccountAdjusted(deposit)));

    let ck = v.checkpoint(header()).unwrap();
    let (bytes, _) = ck.to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&bytes).unwrap();

    let (fresh, mut f_setter) = venue();
    f_setter.set(sec(1)).unwrap();
    let mut restored = fresh.restore(&read).unwrap();
    assert_eq!(state_digest(&restored).unwrap(), ck.state_digest().unwrap());
    assert_eq!(cash(&restored, Asset::Quote), usdc0 + 25_000_000);
    assert_eq!(cash(&restored, Asset::Base), xyz0 - 2_000);

    // Refused adjustment must leave restored balances and zero-sum intact.
    f_setter.set(sec(2)).unwrap();
    let overdraw = AccountAdjust {
        account: TAKER,
        cash: -(usdc0 + 25_000_001),
        base: 0,
    };
    let out_refused = restored.apply(Seq(3), sec(2), &VenueInput::AccountAdjust(overdraw));
    assert_eq!(
        out_refused,
        vec![VenueOutput::AccountAdjustRejected(overdraw)]
    );

    // Further valid withdrawal on the restored venue matches original.
    let withdraw = AccountAdjust {
        account: TAKER,
        cash: -5_000_000,
        base: 500,
    };
    setter.set(sec(2)).unwrap();
    let orig_refused = v.apply(Seq(3), sec(2), &VenueInput::AccountAdjust(overdraw));
    assert_eq!(orig_refused, out_refused);
    let orig_w = v.apply(Seq(4), sec(2), &VenueInput::AccountAdjust(withdraw));
    let rest_w = restored.apply(Seq(4), sec(2), &VenueInput::AccountAdjust(withdraw));
    assert_eq!(orig_w, rest_w);
    assert_eq!(state_digest(&v).unwrap(), state_digest(&restored).unwrap());
    restored.exchange().ledger().check_zero_sum().unwrap();
}

#[test]
fn account_open_creates_funds_opens_session_and_survives_checkpoint() {
    use xynthex_core::sessions::SessionOpen;
    use xynthex_core::venue::{AccountAdjust, AccountOpen};

    let (mut v, mut setter) = venue();
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    setter.set(sec(0)).unwrap();
    let listed = v.apply(
        Seq(1),
        sec(0),
        &VenueInput::Step(VenueStep::Listing(collars)),
    );
    assert!(!listed.iter().any(VenueOutput::is_fatal), "{listed:?}");
    setter.set(sec(1)).unwrap();

    let new_acc = AccountId(42_001);
    let open = AccountOpen {
        account: new_acc,
        max_sessions: 4,
        cash: 100_000_000,
        base: 500,
    };
    let out = v.apply(Seq(2), sec(1), &VenueInput::AccountOpen(open));
    assert_eq!(out.last(), Some(&VenueOutput::AccountOpened(open)));
    assert_eq!(
        v.exchange()
            .ledger()
            .balance(LedgerAccount::Participant(new_acc), Asset::Quote)
            .unwrap(),
        100_000_000
    );
    assert_eq!(
        v.exchange()
            .ledger()
            .balance(LedgerAccount::Participant(new_acc), Asset::Base)
            .unwrap(),
        500
    );
    v.exchange().ledger().check_zero_sum().unwrap();

    // Duplicate open, zero max_sessions, and negative funding are rejected.
    for bad in [
        open,
        AccountOpen {
            account: AccountId(42_002),
            max_sessions: 0,
            cash: 0,
            base: 0,
        },
        AccountOpen {
            account: AccountId(42_003),
            max_sessions: 2,
            cash: -1,
            base: 0,
        },
    ] {
        let rej = v.apply(Seq(3), sec(1), &VenueInput::AccountOpen(bad));
        assert_eq!(rej, vec![VenueOutput::AccountOpenRejected(bad)]);
    }

    // Dynamically opened account can open an external session immediately.
    let opened = v.apply(
        Seq(4),
        sec(1),
        &VenueInput::SessionOpen(SessionOpen {
            account: new_acc,
            cancel_on_disconnect: true,
        }),
    );
    assert!(matches!(
        opened.as_slice(),
        [VenueOutput::SessionOpened { account, .. }] if *account == new_acc
    ));

    // Checkpoint and restore over a fresh venue preserves the dynamic account.
    let ck = v.checkpoint(header()).unwrap();
    let (bytes, _) = ck.to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&bytes).unwrap();
    let (fresh, mut f_setter) = venue();
    f_setter.set(sec(1)).unwrap();
    let mut restored = fresh.restore(&read).unwrap();
    assert_eq!(state_digest(&v).unwrap(), state_digest(&restored).unwrap());
    assert_eq!(
        restored
            .exchange()
            .ledger()
            .balance(LedgerAccount::Participant(new_acc), Asset::Quote)
            .unwrap(),
        100_000_000
    );

    // Subsequent deposit on restored venue matches original identically.
    setter.set(sec(2)).unwrap();
    f_setter.set(sec(2)).unwrap();
    let dep = AccountAdjust {
        account: new_acc,
        cash: 25_000_000,
        base: 0,
    };
    let o1 = v.apply(Seq(5), sec(2), &VenueInput::AccountAdjust(dep));
    let o2 = restored.apply(Seq(5), sec(2), &VenueInput::AccountAdjust(dep));
    assert_eq!(o1, o2);
    assert_eq!(state_digest(&v).unwrap(), state_digest(&restored).unwrap());
    restored.exchange().ledger().check_zero_sum().unwrap();
}

// Order flags and mass cancel (issues #20, #21, #22).

/// A listed venue over MM and TAKER with marks at 1 s, ready for orders.
fn flags_run() -> Run {
    let (v, setter) = venue_with(&[MM, TAKER], 0);
    let mut r = Run {
        v,
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.step(sec(1), VenueInput::Fundamental(dec!(100)));
    for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        r.step(sec(1), VenueInput::Step(st));
    }
    r
}

/// `input` (a new order) with `flags`.
fn with_flags(mut input: VenueInput, flags: xynthex_core::orders::OrderFlags) -> VenueInput {
    if let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) = &mut input {
        o.flags = flags;
    }
    input
}

fn rejected_for(out: &[VenueOutput], cl: u64) -> Option<RejectReason> {
    out.iter().find_map(|o| match o {
        VenueOutput::Core(CoreOutput::Rejected {
            cl_ord_id, reason, ..
        }) if cl_ord_id.0 == cl => Some(reason.clone()),
        _ => None,
    })
}

fn mass_cancel(
    owner: Owner,
    account: AccountId,
    instrument: Option<InstrumentId>,
    side: Option<Side>,
    triggers: bool,
) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::MassCancel(
        xynthex_core::orders::MassCancel {
            owner,
            account,
            instrument,
            side,
            triggers,
        },
    )))
}

/// The orders `out` cancelled with `reason`, in output order.
fn cancelled_with(
    out: &[VenueOutput],
    reason: xynthex_core::outputs::CancelReason,
) -> Vec<xynthex_types::OrderId> {
    use xynthex_core::outputs::Terminal;
    out.iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Done {
                order,
                terminal: Terminal::Cancelled(r),
            }) if *r == reason => Some(*order),
            _ => None,
        })
        .collect()
}

/// The counts of the one `MassCancelled` in `out`, last.
fn mass_cancelled(out: &[VenueOutput]) -> (u32, u32) {
    match out.last() {
        Some(VenueOutput::Core(CoreOutput::MassCancelled(r))) => (r.orders, r.triggers),
        _ => panic!("no MassCancelled last: {out:?}"),
    }
}

/// Issue #22: a mass cancel cancels the sender's own live orders on its
/// filters, in `OrderId` order, with `MassCancel`, then answers with the
/// count; another owner's orders on the same book stay.
#[test]
fn a_mass_cancel_cancels_only_the_senders_orders_on_its_filters() {
    use xynthex_core::outputs::CancelReason;
    let mut r = flags_run();
    let mm = Owner::Agent(AgentId(MM.get()));
    let a = accepted(&r.step(sec(1), order(MM, 1, PERP, Side::Buy, 9_000, 1, Tif::Gtc)));
    let b = accepted(&r.step(sec(1), order(MM, 2, PERP, Side::Sell, 11_000, 1, Tif::Gtc)));
    let c = accepted(&r.step(sec(1), order(MM, 3, PERP, Side::Buy, 8_000, 1, Tif::Gtc)));
    let theirs = accepted(&r.step(sec(1), order(TAKER, 4, PERP, Side::Buy, 9_000, 1, Tif::Gtc)));
    // Another instrument: nothing there.
    let out = r.step(sec(1), mass_cancel(mm, MM, Some(FUT), None, false));
    assert_eq!(mass_cancelled(&out), (0, 0));
    assert_eq!(out.len(), 1, "{out:?}");
    // The buys only.
    let out = r.step(
        sec(1),
        mass_cancel(mm, MM, Some(PERP), Some(Side::Buy), false),
    );
    assert_eq!(cancelled_with(&out, CancelReason::MassCancel), vec![a, c]);
    assert_eq!(mass_cancelled(&out), (2, 0));
    // Everything left of the sender's.
    let out = r.step(sec(1), mass_cancel(mm, MM, None, None, false));
    assert_eq!(cancelled_with(&out, CancelReason::MassCancel), vec![b]);
    assert_eq!(mass_cancelled(&out), (1, 0));
    let table = r.v.exchange().exchange().table();
    assert!(table.get(theirs).is_some());
    assert_eq!(table.iter().count(), 1);
    // The sender on another account than the orders': none is its own.
    let out = r.step(sec(1), mass_cancel(mm, TAKER, None, None, false));
    assert_eq!(mass_cancelled(&out), (0, 0));
    assert!(r.v.exchange().exchange().table().get(theirs).is_some());
}

/// Issue #22: a session's mass cancel takes its own orders and, with
/// `triggers`, its open triggers; the account's orders of another owner
/// stay. Another account is `NotOwner`, a closed session
/// `SessionNotOpen`; neither cancels anything.
#[test]
fn a_session_mass_cancel_takes_its_own_orders_and_triggers() {
    use xynthex_core::outputs::{CancelReason, CancelReject};
    let mut r = calm_with(vec![TAKER]);
    let opened = r.step(
        sec(3),
        VenueInput::SessionOpen(SessionOpen {
            account: TAKER,
            cancel_on_disconnect: false,
        }),
    );
    let Some(VenueOutput::SessionOpened { session, .. }) = opened.first() else {
        panic!("{opened:?}");
    };
    let owner = Owner::Session(*session);
    let session = *session;
    let mut mine = order(TAKER, 10, PERP, Side::Buy, 9_000, 1, Tif::Gtc);
    if let VenueInput::Order(CoreInput::Order(OrderCommand::New(o))) = &mut mine {
        o.owner = owner;
    }
    let own = accepted(&r.step(sec(3), mine));
    let agents = accepted(&r.step(
        sec(3),
        order(TAKER, 11, PERP, Side::Buy, 9_000, 1, Tif::Gtc),
    ));
    let mut p = any_mark(TAKER, 900, PERP);
    p.owner = owner;
    assert!(matches!(
        place(&mut r, sec(3), p)[..],
        [TriggerEvent::Accepted { .. }]
    ));
    let refused = |out: &[VenueOutput], why: CancelReject| {
        matches!(
            out,
            [VenueOutput::Core(CoreOutput::MassCancelRejected { reason, .. })] if *reason == why
        )
    };
    let out = r.step(sec(3), mass_cancel(owner, MM, None, None, true));
    assert!(refused(&out, CancelReject::NotOwner), "{out:?}");
    // QA N27: an instrument the venue does not list is refused as a new
    // order on it is, with nothing cancelled, not applied as zero orders.
    let unlisted = Some(InstrumentId(9_999));
    let out = r.step(sec(3), mass_cancel(owner, TAKER, unlisted, None, true));
    assert!(refused(&out, CancelReject::UnknownInstrument), "{out:?}");
    let out = r.step(sec(3), mass_cancel(owner, TAKER, None, None, true));
    assert_eq!(cancelled_with(&out, CancelReason::MassCancel), vec![own]);
    assert!(matches!(
        trigger_events(&out)[..],
        [TriggerEvent::Cancelled {
            reason: TriggerCancelReason::Requested,
            ..
        }]
    ));
    assert_eq!(mass_cancelled(&out), (1, 1));
    assert!(r.v.exchange().exchange().table().get(agents).is_some());
    assert_eq!(r.v.triggers().open().count(), 0);
    r.step(
        sec(4),
        VenueInput::SessionClose(SessionClose {
            session,
            reason: CloseReason::Logout,
        }),
    );
    let out = r.step(sec(4), mass_cancel(owner, TAKER, None, None, true));
    assert!(refused(&out, CancelReject::SessionNotOpen), "{out:?}");
}

/// Issue #20: a post-only order that would trade on entry is rejected with
/// its own reason and nothing trades; one that does not cross rests. A
/// post-only market order always crosses.
#[test]
fn a_crossing_post_only_order_is_rejected_and_a_passive_one_rests() {
    use xynthex_core::orders::OrderFlags;
    let mut r = flags_run();
    r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 5, Tif::Gtc));
    r.step(sec(1), order(MM, 2, PERP, Side::Buy, 9_600, 5, Tif::Gtc));
    for (cl, input) in [
        (10, order(TAKER, 10, PERP, Side::Buy, 10_000, 1, Tif::Gtc)),
        (11, order(TAKER, 11, PERP, Side::Buy, 10_500, 1, Tif::Gtc)),
        (12, order(TAKER, 12, PERP, Side::Sell, 9_600, 1, Tif::Gtc)),
        (13, market(TAKER, 13, PERP, Side::Buy, 1)),
    ] {
        let out = r.step(sec(1), with_flags(input, OrderFlags::POST_ONLY));
        assert_eq!(
            rejected_for(&out, cl),
            Some(RejectReason::PostOnlyWouldCross),
            "{out:?}"
        );
        assert!(trades_of(&out).is_empty(), "nothing trades: {out:?}");
    }
    let out = r.step(
        sec(1),
        with_flags(
            order(TAKER, 14, PERP, Side::Buy, 9_999, 1, Tif::Gtc),
            OrderFlags::POST_ONLY,
        ),
    );
    let id = accepted(&out);
    let entry = r.v.exchange().exchange().table().get(id).copied().unwrap();
    assert_eq!(entry.flags, OrderFlags::POST_ONLY, "it rests with its flag");
    assert_eq!(entry.leaves, Lots(1));
    // The same order with no flag trades at once.
    let out = r.step(
        sec(1),
        order(TAKER, 15, PERP, Side::Buy, 10_000, 1, Tif::Gtc),
    );
    assert_eq!(trades_of(&out).len(), 1, "{out:?}");
}

/// Issue #20: a replace keeps the flag. A new price that would cross is
/// refused and the order stays as it was (price, quantity, queue); a
/// passive one is applied.
#[test]
fn a_post_only_replace_that_would_cross_is_rejected_and_the_order_stays() {
    use xynthex_core::orders::OrderFlags;
    use xynthex_core::outputs::ReplaceReject;
    let mut r = flags_run();
    r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 5, Tif::Gtc));
    let out = r.step(
        sec(1),
        with_flags(
            order(TAKER, 2, PERP, Side::Buy, 9_600, 2, Tif::Gtc),
            OrderFlags::POST_ONLY,
        ),
    );
    let id = accepted(&out);
    let before = r.v.exchange().exchange().table().get(id).copied().unwrap();
    let out = r.step(sec(1), replace(TAKER, id, 10_000, 2));
    assert!(
        out.iter().any(|o| matches!(
            o,
            VenueOutput::Core(CoreOutput::ReplaceRejected {
                reason: ReplaceReject::PostOnlyWouldCross,
                ..
            })
        )),
        "{out:?}"
    );
    assert!(trades_of(&out).is_empty());
    assert_eq!(
        r.v.exchange().exchange().table().get(id).copied(),
        Some(before),
        "the order stays as it was"
    );
    let out = r.step(sec(1), replace(TAKER, id, 9_500, 3));
    assert!(
        out.iter()
            .any(|o| matches!(o, VenueOutput::Core(CoreOutput::Replaced { .. }))),
        "{out:?}"
    );
    let after = r.v.exchange().exchange().table().get(id).copied().unwrap();
    assert_eq!((after.limit, after.leaves), (Ticks(9_500), Lots(3)));
    assert_eq!(after.flags, OrderFlags::POST_ONLY, "the flag is kept");
}

/// Issue #20: a resting post-only order makes the checkpoint schema 2,
/// which restores the flag and writes itself again; with no flagged order
/// the checkpoint is still schema 1.
#[test]
fn a_flagged_order_is_kept_by_a_schema_2_checkpoint() {
    use xynthex_core::orders::OrderFlags;
    let mut r = flags_run();
    let plain = r.v.checkpoint(header()).unwrap();
    assert_eq!(plain.header.schema, 1, "no flagged order: schema 1");
    let out = r.step(
        sec(1),
        with_flags(
            order(TAKER, 2, PERP, Side::Buy, 9_600, 2, Tif::Gtc),
            OrderFlags::POST_ONLY,
        ),
    );
    let id = accepted(&out);
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    assert_eq!(read.header.schema, 2);
    let (fresh, mut setter) = venue_with(&[MM, TAKER], 0);
    setter.set(sec(1)).unwrap();
    let restored = fresh.restore(&read).unwrap();
    assert_eq!(
        restored
            .exchange()
            .exchange()
            .table()
            .get(id)
            .map(|e| e.flags),
        Some(OrderFlags::POST_ONLY)
    );
    let (again, _) = restored
        .checkpoint(meta_of(&read))
        .unwrap()
        .to_file()
        .unwrap();
    assert!(again == file, "the restored venue writes the same file");
    assert_eq!(
        state_digest(&restored).unwrap(),
        state_digest(&r.v).unwrap()
    );
    // A schema 1 header over a section with flags is refused.
    let mut header1 = read.header;
    header1.schema = 1;
    let forged = Checkpoint::from_sections(header1, read.sections().to_vec());
    let (fresh, _) = venue_with(&[MM, TAKER], 0);
    assert!(fresh.restore(&forged).is_err());
}

/// ADR 0031: a checkpoint keeps how much of an iceberg order shows, so the
/// restored venue answers the next order as the one that wrote it.
#[test]
fn an_iceberg_is_kept_by_a_checkpoint_as_it_shows() {
    use xynthex_core::orders::OrderFlags;
    let mut r = flags_run();
    let flags = OrderFlags {
        display: Some(Lots(2)),
        ..OrderFlags::NONE
    };
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 2, PERP, Side::Buy, 9_600, 7, Tif::Gtc), flags),
    );
    let id = accepted(&out);
    r.step(sec(2), order(MM, 902, PERP, Side::Sell, 9_600, 1, Tif::Ioc));
    assert_eq!(
        r.v.exchange().exchange().table().get(id).map(|e| e.leaves),
        Some(Lots(6)),
        "1 of the 2 that showed is left, 5 are hidden"
    );
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    let (fresh, mut setter) = venue_with(&[MM, TAKER], 0);
    setter.set(sec(2)).unwrap();
    let mut restored = fresh.restore(&read).unwrap();
    let entry = restored.exchange().exchange().table().get(id).copied();
    assert_eq!(entry.map(|e| (e.leaves, e.flags)), Some((Lots(6), flags)));
    let (again, _) = restored
        .checkpoint(meta_of(&read))
        .unwrap()
        .to_file()
        .unwrap();
    assert!(again == file, "the restored venue writes the same file");
    let next = order(MM, 903, PERP, Side::Sell, 9_600, 4, Tif::Ioc);
    setter.set(sec(3)).unwrap();
    let seq = xynthex_types::Seq(r.seq + 1);
    let theirs = restored.apply(seq, sec(3), &next);
    let ours = r.step(sec(3), next);
    assert_eq!(trades(&ours).len(), 3, "1, then 2, then 1: {ours:?}");
    assert_eq!(ours, theirs);
}

/// Issue #21: a reduce-only order is admitted only when its side reduces
/// the position and its quantity, with the account's other reduce-only
/// orders on that side, fits in the position; a replace may not grow past
/// it; a resting one the position no longer covers is cancelled
/// `ReduceOnly`, and the position never flips.
#[test]
fn a_reduce_only_order_only_reduces_and_is_cancelled_when_uncovered() {
    use xynthex_core::orders::OrderFlags;
    use xynthex_core::outputs::{CancelReason, ReplaceReject, Terminal};
    const RO: OrderFlags = OrderFlags::REDUCE_ONLY;
    let mut r = flags_run();
    let position = |r: &Run| r.v.exchange().ledger().position(TAKER, PERP).q;
    let refused = |out: &[VenueOutput], cl: u64| {
        rejected_for(out, cl) == Some(RejectReason::ReduceOnlyWouldIncrease)
    };
    // Flat: nothing to reduce.
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 1, PERP, Side::Sell, 20_000, 1, Tif::Gtc), RO),
    );
    assert!(refused(&out, 1), "flat: {out:?}");
    // Long 2.
    r.step(sec(1), order(MM, 2, PERP, Side::Sell, 10_000, 2, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 3, PERP, Side::Buy, 10_000, 2, Tif::Ioc),
    );
    assert_eq!(position(&r), 2);
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 4, PERP, Side::Buy, 9_600, 1, Tif::Gtc), RO),
    );
    assert!(refused(&out, 4), "the adding side: {out:?}");
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 5, PERP, Side::Sell, 20_000, 5, Tif::Gtc), RO),
    );
    assert!(refused(&out, 5), "past the position: {out:?}");
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 6, PERP, Side::Sell, 20_000, 1, Tif::Gtc), RO),
    );
    let a = accepted(&out);
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 7, PERP, Side::Sell, 20_000, 1, Tif::Gtc), RO),
    );
    let b = accepted(&out);
    let out = r.step(
        sec(1),
        with_flags(order(TAKER, 8, PERP, Side::Sell, 20_000, 1, Tif::Gtc), RO),
    );
    assert!(refused(&out, 8), "with the resting ones, past it: {out:?}");
    // A replace may not grow past the position; shrinking is free.
    let out = r.step(sec(1), replace(TAKER, a, 20_000, 2));
    assert!(
        out.iter().any(|o| matches!(
            o,
            VenueOutput::Core(CoreOutput::ReplaceRejected {
                reason: ReplaceReject::ReduceOnlyWouldIncrease,
                ..
            })
        )),
        "{out:?}"
    );
    // The position shrinks to 1 by a plain sell: the later order is
    // cancelled, the earlier one stays.
    r.step(sec(1), order(MM, 9, PERP, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(
        sec(1),
        order(TAKER, 10, PERP, Side::Sell, 9_600, 1, Tif::Ioc),
    );
    assert_eq!(position(&r), 1);
    let cancelled: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Core(CoreOutput::Done {
                order,
                terminal: Terminal::Cancelled(CancelReason::ReduceOnly),
            }) => Some(*order),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, vec![b], "{out:?}");
    let table = r.v.exchange().exchange().table();
    assert!(table.get(a).is_some() && table.get(b).is_none());
    // The resting one already covers the position: another reduce-only
    // sell is refused, even at market.
    let out = r.step(
        sec(1),
        with_flags(market(TAKER, 11, PERP, Side::Sell, 1), RO),
    );
    assert!(refused(&out, 11), "{out:?}");
    // A plain sell closes; the resting one is then uncovered and
    // cancelled, and the position never goes short.
    r.step(sec(1), market(TAKER, 12, PERP, Side::Sell, 1));
    assert_eq!(position(&r), 0);
    assert!(r.v.exchange().exchange().table().get(a).is_none());
    assert!(r.v.exchange().exchange().table().reduce_only().is_empty());
}

/// QA batch 34: a reduce-only trigger is cancelled `ReduceOnly` when an
/// input changes its position and leaves it flat or on the trigger's side,
/// as a resting reduce-only order is; a trigger placed while flat waits for
/// the position, a shrink keeps it, and a plain trigger is never touched.
#[test]
fn a_reduce_only_trigger_is_cancelled_when_the_position_closes() {
    let mut r = flags_run();
    let position = |r: &Run| r.v.exchange().ledger().position(TAKER, PERP).q;
    let open =
        |r: &Run| -> Vec<u64> { r.v.triggers().open().map(|(_, p)| p.cl_ord_id.0).collect() };
    let disarmed = |out: &[VenueOutput]| -> Vec<u64> {
        trigger_events(out)
            .iter()
            .filter_map(|e| match e {
                TriggerEvent::Cancelled {
                    id,
                    reason: TriggerCancelReason::ReduceOnly,
                    ..
                } => Some(id.0),
                _ => None,
            })
            .collect()
    };
    // A stop that only a trade at or below 1 tick fires: never here.
    let stop = |cl: u64, side: Side, reduce_only: bool| {
        let mut p = trigger(
            TAKER,
            cl,
            PERP,
            side,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            1,
        );
        p.child = TriggerChild::Market;
        p.reduce_only = reduce_only;
        p
    };
    // Placed while flat (a bracket placed before its entry): it waits.
    assert!(matches!(
        place(&mut r, sec(1), stop(50, Side::Sell, true))[..],
        [TriggerEvent::Accepted { .. }]
    ));
    let out = r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 3, Tif::Gtc));
    assert!(disarmed(&out).is_empty(), "{out:?}");
    // Long 2: the stop sell reduces it and stays.
    let out = r.step(
        sec(1),
        order(TAKER, 2, PERP, Side::Buy, 10_000, 2, Tif::Ioc),
    );
    assert_eq!(position(&r), 2);
    assert!(disarmed(&out).is_empty(), "{out:?}");
    // A reduce-only buy against the long rests until the position moves,
    // and a plain stop rests whatever happens.
    place(&mut r, sec(1), stop(51, Side::Buy, true));
    place(&mut r, sec(1), stop(52, Side::Sell, false));
    assert_eq!(open(&r), vec![50, 51, 52]);
    // The position shrinks to 1: the buy would add, so it is cancelled;
    // the sell still reduces (clipped when it fires) and stays.
    r.step(sec(1), order(MM, 3, PERP, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(sec(1), market(TAKER, 4, PERP, Side::Sell, 1));
    assert_eq!(position(&r), 1);
    assert_eq!(disarmed(&out), vec![2], "{out:?}");
    assert_eq!(open(&r), vec![50, 52]);
    // Closed: the reduce-only stop is cancelled after the trade, in the
    // same input; the plain one stays.
    let out = r.step(sec(1), market(TAKER, 5, PERP, Side::Sell, 1));
    assert_eq!(position(&r), 0);
    assert_eq!(disarmed(&out), vec![1], "{out:?}");
    let last_trade = out
        .iter()
        .rposition(|o| matches!(o, VenueOutput::Core(CoreOutput::Trade(_))))
        .unwrap();
    let cancel = out
        .iter()
        .position(|o| matches!(o, VenueOutput::Trigger(_)))
        .unwrap();
    assert!(last_trade < cancel, "{out:?}");
    assert_eq!(open(&r), vec![52]);
    // Reopening a long finds no stale stop to close it.
    r.step(sec(1), market(TAKER, 6, PERP, Side::Buy, 1));
    assert_eq!(position(&r), 1);
    assert_eq!(open(&r), vec![52]);
}

/// QA batch 34: a reduce-only trigger whose position flips to its own side
/// in one input is cancelled with it.
#[test]
fn a_reduce_only_trigger_is_cancelled_when_the_position_flips() {
    let mut r = flags_run();
    r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 1, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 2, PERP, Side::Buy, 10_000, 1, Tif::Ioc),
    );
    let mut p = trigger(
        TAKER,
        50,
        PERP,
        Side::Sell,
        TriggerSource::Last,
        TriggerOp::AtOrBelow,
        1,
    );
    p.reduce_only = true;
    place(&mut r, sec(1), p);
    r.step(sec(1), order(MM, 3, PERP, Side::Buy, 9_600, 5, Tif::Gtc));
    let out = r.step(sec(1), market(TAKER, 4, PERP, Side::Sell, 3));
    assert_eq!(r.v.exchange().ledger().position(TAKER, PERP).q, -2);
    assert!(
        matches!(
            trigger_events(&out)[..],
            [TriggerEvent::Cancelled {
                reason: TriggerCancelReason::ReduceOnly,
                ..
            }]
        ),
        "{out:?}"
    );
    assert!(r.v.triggers().is_empty());
}

/// Issue #21: a resting reduce-only order survives a checkpoint (schema
/// 2) with its flag, and the restored venue keeps the index.
#[test]
fn a_reduce_only_order_survives_a_checkpoint() {
    use xynthex_core::orders::OrderFlags;
    let mut r = flags_run();
    r.step(sec(1), order(MM, 2, PERP, Side::Sell, 10_000, 2, Tif::Gtc));
    r.step(
        sec(1),
        order(TAKER, 3, PERP, Side::Buy, 10_000, 2, Tif::Ioc),
    );
    let out = r.step(
        sec(1),
        with_flags(
            order(TAKER, 6, PERP, Side::Sell, 20_000, 2, Tif::Gtc),
            OrderFlags::REDUCE_ONLY,
        ),
    );
    let id = accepted(&out);
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    let (read, _) = Checkpoint::from_file(&file).unwrap();
    assert_eq!(read.header.schema, 2);
    let (fresh, mut setter) = venue_with(&[MM, TAKER], 0);
    setter.set(sec(1)).unwrap();
    let restored = fresh.restore(&read).unwrap();
    let table = restored.exchange().exchange().table();
    assert_eq!(
        table.get(id).map(|e| e.flags),
        Some(OrderFlags::REDUCE_ONLY)
    );
    assert_eq!(
        table.reduce_only().iter().copied().collect::<Vec<_>>(),
        vec![id]
    );
}

/// QA 44 (ADR 0027): the perpetual's maker bids are swept, so the bid
/// side is one far resting buy (87.00, 13 % under a mark of about 100)
/// until the maker refills on the next mark. A market sell in that gap
/// takes its collar from the best bid, 87.00, and printed there. The venue
/// now bands every order around the instrument's published mark: the sell
/// is rejected `PriceBand`, nothing prints and the far bid rests.
#[test]
fn a_market_sell_in_a_swept_book_cannot_print_far_from_the_mark() {
    const SWEEPER: AccountId = AccountId(3);
    let (mut v, mut setter) = venue_with(&[MM, TAKER, SWEEPER], 0);
    let mut seq = 0_u64;
    let mut step = |v: &mut Venue, t: SimTime, input: VenueInput| {
        seq += 1;
        setter.set(t).unwrap();
        let out = v.apply(Seq(seq), t, &input);
        assert!(
            !out.iter().any(VenueOutput::is_fatal),
            "{input:?} -> {out:?}"
        );
        v.exchange().ledger().check_zero_sum().unwrap();
        out
    };
    let market = |account: AccountId, cl: u64, side: Side, qty: u64| {
        VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(account.get())),
            account,
            cl_ord_id: ClOrdId(cl),
            instrument: PERP,
            side,
            qty: Lots(qty),
            kind: OrderKind::Market,
        })))
    };
    let collars = specs().into_iter().map(|s| (s, Ticks(1_000))).collect();
    step(
        &mut v,
        sec(0),
        VenueInput::Step(VenueStep::Listing(collars)),
    );
    step(&mut v, sec(1), VenueInput::Fundamental(dec!(100)));
    let mut mark = None;
    for sub in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
        for o in step(&mut v, sec(1), VenueInput::Step(sub)) {
            if let VenueOutput::Mark(m) = o
                && m.instrument == PERP
            {
                mark = Some(m.value);
            }
        }
    }
    let mark = mark.expect("a perpetual mark");
    assert!((dec!(99)..=dec!(101)).contains(&mark), "{mark}");
    let at = sec(1).checked_add(SimDuration(1)).unwrap();
    // The far bid: 87.00.
    step(
        &mut v,
        at,
        order(TAKER, 1, PERP, Side::Buy, 8_700, 1, Tif::Gtc),
    );
    // The maker's bid, swept by a market sell (its collar, 89.90, stops
    // above the far bid).
    step(
        &mut v,
        at,
        order(MM, 1, PERP, Side::Buy, 9_990, 2, Tif::Gtc),
    );
    let swept = step(&mut v, at, market(SWEEPER, 1, Side::Sell, 5));
    assert_eq!(trades(&swept), [(PERP, Ticks(9_990), Lots(2))]);
    // The market sell in the gap.
    let out = step(&mut v, at, market(SWEEPER, 2, Side::Sell, 1));
    assert!(trades(&out).is_empty(), "no print at 87.00: {out:?}");
    assert!(
        out.iter().any(|o| matches!(
            o,
            VenueOutput::Core(CoreOutput::Rejected {
                reason: RejectReason::PriceBand,
                ..
            })
        )),
        "{out:?}"
    );
    assert_eq!(
        v.exchange()
            .exchange()
            .router()
            .slot(PERP)
            .unwrap()
            .book
            .best_bid(),
        Some(Ticks(8_700))
    );
    // A GTC sell priced at the far bid is refused too; a buy there rests.
    let out = step(
        &mut v,
        at,
        order(SWEEPER, 3, PERP, Side::Sell, 8_700, 1, Tif::Gtc),
    );
    assert!(trades(&out).is_empty(), "{out:?}");
    assert!(out.iter().any(|o| matches!(
        o,
        VenueOutput::Core(CoreOutput::Rejected {
            reason: RejectReason::PriceBand,
            ..
        })
    )));
}

/// QA N25, at fill time. A fill of a resting order is never checked again
/// (the maker's fill is the taker's too): its admission reserved its
/// initial margin at the marks of then. Here `TAKER` (150 USDC) holds 10
/// perps bought at 100 and rests a buy of 4 at 90 (admitted: `im(14)` =
/// 140 USDC at the mark) and a reducing sell of 5 at 110; the index then
/// falls to 86 and 2.8 finds the account below `mm`. Under `xynthex-m2/2`
/// the buy stays and a seller fills it, deepening an account that may only
/// reduce risk (liquidation is off, as in the `serve` presets). Under
/// `xynthex-m2/3` 2.8 cancels it (`ReduceOnly`) and keeps the reducing
/// sell, so the same sell finds no bid.
#[test]
fn qa_n25_a_stressed_account_loses_its_risk_increasing_orders() {
    use xynthex_core::outputs::{CancelReason, Terminal};
    let run = |rule: MarginRule| {
        let (v, setter) = venue_rule(
            &[(MM, 1_000_000 * USDC, 1_000_000), (TAKER, 150 * USDC, 0)],
            0,
            rule,
        );
        let mut r = Run {
            v,
            setter,
            seq: 0,
            log: Vec::new(),
        };
        let collars = specs().into_iter().map(|s| (s, Ticks(1_000_000))).collect();
        r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
        r.step(sec(1), VenueInput::Fundamental(dec!(100)));
        for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
            r.step(sec(1), VenueInput::Step(st));
        }
        r.step(sec(1), order(MM, 1, PERP, Side::Sell, 10_000, 10, Tif::Gtc));
        r.step(
            sec(1),
            order(TAKER, 1, PERP, Side::Buy, 10_000, 10, Tif::Ioc),
        );
        assert_eq!(r.v.exchange().ledger().position(TAKER, PERP).q, 10);
        let bid = r.step(sec(1), order(TAKER, 2, PERP, Side::Buy, 9_000, 4, Tif::Gtc));
        let ask = r.step(
            sec(1),
            order(TAKER, 3, PERP, Side::Sell, 11_000, 5, Tif::Gtc),
        );
        let id = |out: &[VenueOutput]| {
            out.iter()
                .find_map(|o| match o {
                    VenueOutput::Core(CoreOutput::Accepted { order, .. }) => Some(*order),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("accepted: {out:?}"))
        };
        let (bid, ask) = (id(&bid), id(&ask));
        r.step(sec(2), VenueInput::Fundamental(dec!(86)));
        r.step(sec(2), VenueInput::Step(VenueStep::Index));
        r.step(sec(2), VenueInput::Step(VenueStep::Marks));
        let views = r.step(sec(2), VenueInput::Step(VenueStep::Collateral));
        let view = view_of(&views, TAKER).unwrap();
        assert_ne!(
            view.state,
            xynthex_core::ledger::collateral::AccountState::Healthy,
            "{view:?}"
        );
        let cancelled: Vec<_> = views
            .iter()
            .filter_map(|o| match o {
                VenueOutput::Core(CoreOutput::Done {
                    order,
                    terminal: Terminal::Cancelled(CancelReason::ReduceOnly),
                }) => Some(*order),
                _ => None,
            })
            .collect();
        // A seller comes to the bid.
        let sold = r.step(sec(2), order(MM, 2, PERP, Side::Sell, 9_000, 4, Tif::Ioc));
        (r, bid, ask, cancelled, trades(&sold))
    };
    let (r, bid, ask, cancelled, sold) = run(MarginRule::M2V2);
    assert!(cancelled.is_empty());
    assert_eq!(sold, vec![(PERP, Ticks(9_000), Lots(4))]);
    assert_eq!(r.v.exchange().ledger().position(TAKER, PERP).q, 14);
    assert!(r.v.exchange().exchange().table().get(ask).is_some());
    let _ = bid;

    let (mut r, bid, ask, cancelled, sold) = run(MarginRule::M2V3);
    assert_eq!(cancelled, vec![bid]);
    assert!(sold.is_empty());
    assert_eq!(r.v.exchange().ledger().position(TAKER, PERP).q, 10);
    let table = r.v.exchange().exchange().table();
    assert!(table.get(bid).is_none() && table.get(ask).is_some());
    assert_sums(&mut r.v, TAKER);
}

/// The far call of QA N32: worth 0 at an index of 100.
const FAR: InstrumentId = InstrumentId(5);
const FUND: i128 = 1_000 * USDC;

/// QA N32's market under `rule`, liquidation and an insurance fund of
/// 1,000 USDC on: `TAKER` (A of the report) holds `usdc`, `MM` (B) is
/// rich; the index and the marks are published at 1 s. The collar is 10
/// USDC, as the live one. `banded` false takes the price band off, to
/// test the margin rule alone.
fn n32(rule: MarginRule, usdc: i128, banded: bool) -> Run {
    let mut listed = specs();
    listed.push(spec(
        FAR,
        InstrumentKind::Option {
            strike: 100_000,
            right: OptionRight::Call,
        },
        dec!(0.1),
    ));
    let gate = Gate::new(MarginParams::default(), None).with_rule(rule);
    let gate = if banded {
        gate
    } else {
        gate.without_price_band()
    };
    let grants = [(MM, 1_000_000 * USDC, 1_000_000), (TAKER, usdc * USDC, 0)];
    let (v, setter) = venue_gated(&grants, FUND, gate, &listed);
    let mut r = Run {
        v: v.with_liquidation(liq(Target::Maintenance)),
        setter,
        seq: 0,
        log: Vec::new(),
    };
    let collars = listed.into_iter().map(|s| (s, Ticks(1_000))).collect();
    r.step(sec(0), VenueInput::Step(VenueStep::Listing(collars)));
    r.publish(1, dec!(100));
    r
}

impl Run {
    /// Publishes the index and the marks of `index` at `s` seconds.
    fn publish(&mut self, s: u64, index: Decimal) {
        self.step(sec(s), VenueInput::Fundamental(index));
        for st in [VenueStep::Index, VenueStep::Fixings, VenueStep::Marks] {
            self.step(sec(s), VenueInput::Step(st));
        }
    }

    /// The collateral views at `s` seconds and, if an account is due, the
    /// liquidation.
    fn view_and_liquidate(&mut self, s: u64) -> Vec<VenueOutput> {
        let mut out = self.step(sec(s), VenueInput::Step(VenueStep::Collateral));
        if records(&out)
            .iter()
            .any(|r| matches!(r, LiquidationRecord::Due(_)))
        {
            out.extend(self.step(sec(s), VenueInput::Step(VenueStep::Liquidation)));
        }
        out
    }

    /// `TAKER` trades `qty` lots of `id` on `side` with `MM` at `price`.
    fn open(&mut self, cl: u64, id: InstrumentId, side: Side, price: u128, qty: u64) {
        let other = if side == Side::Buy {
            Side::Sell
        } else {
            Side::Buy
        };
        self.step(sec(1), order(MM, cl, id, other, price, qty, Tif::Gtc));
        self.step(sec(1), order(TAKER, cl, id, side, price, qty, Tif::Ioc));
    }
}

fn insufficient(out: &[VenueOutput], cl: u64) -> bool {
    rejected_for(out, cl)
        == Some(RejectReason::Admission(
            xynthex_core::outputs::AdmissionReject::InsufficientCollateral,
        ))
}

/// The limit of the order accepted in `out`.
fn accepted_limit(out: &[VenueOutput]) -> Option<Ticks> {
    out.iter().find_map(|o| match o {
        VenueOutput::Core(CoreOutput::Accepted { limit, .. }) => Some(*limit),
        _ => None,
    })
}

/// QA N32 as reported: A (68.70 USDC) is long 4 perps and short 2 calls
/// worth 0, and buys them back IOC at 782.57 against B's resting offer.
/// The buy only reduces, so `xynthex-m2/3` admits it with no margin test
/// (shown with the band off, as options had none): A pays B 156.51 USDC it
/// does not have, and the fund pays for it. Under `xynthex-m2/4` it is
/// refused with the band on and with it off, B is paid nothing and the
/// fund keeps every quantum.
#[test]
fn qa_n32_a_worthless_buy_back_cannot_draw_the_fund() {
    let attack = |rule: MarginRule, banded: bool| {
        let mut r = n32(rule, 69, banded);
        assert_eq!(r.mark(FAR), Decimal::ZERO);
        r.open(1, PERP, Side::Buy, 10_000, 4);
        r.open(2, FAR, Side::Sell, 1, 2);
        assert_eq!((r.q(TAKER, PERP), r.q(TAKER, FAR)), (4, -2));
        // B's far offer rests, as in the report: only the aggressive side
        // of an order is banded. The bids let a liquidation close A.
        r.step(sec(1), order(MM, 3, FAR, Side::Sell, 78_257, 2, Tif::Gtc));
        r.step(sec(1), order(MM, 4, PERP, Side::Buy, 9_990, 10, Tif::Gtc));
        let paid = r.cash(MM);
        let out = r.step(sec(1), order(TAKER, 3, FAR, Side::Buy, 78_257, 2, Tif::Ioc));
        let paid = r.cash(MM) - paid;
        r.publish(2, dec!(100));
        let end = r.view_and_liquidate(2);
        (r, out, paid, end)
    };
    let (r, out, paid, end) = attack(MarginRule::M2V3, false);
    assert_eq!(trades(&out), [(FAR, Ticks(78_257), Lots(2))]);
    assert!(paid > 156 * USDC, "{paid}");
    assert_eq!(outcome_of(&end, TAKER), Some(Outcome::ClosedCovered));
    assert!(r.fund() < FUND - 80 * USDC);

    for banded in [false, true] {
        let (r, out, paid, end) = attack(MarginRule::M2V4, banded);
        if banded {
            assert_eq!(rejected_for(&out, 3), Some(RejectReason::PriceBand));
        } else {
            assert!(insufficient(&out, 3), "{out:?}");
        }
        assert_eq!(paid, 0);
        assert_eq!(r.fund(), FUND);
        let view = view_of(&end, TAKER).unwrap();
        assert!(view.equity > 0 && view.cash_usdc > 0, "{view:?}");
        assert_eq!((r.q(TAKER, PERP), r.q(TAKER, FAR)), (4, -2));
    }
}

/// QA N32 on a linear book: A bought 40 perps at 100 with 420 USDC; at a
/// mark near 93 it has about 140 USDC, 3.5 USDC a lot, and sells to B's bid
/// 4.9 % under the mark, inside the band. `xynthex-m2/3` admits it, and A
/// ends about 40 USDC under water at the fund's cost. Under
/// `xynthex-m2/4` nothing trades there; at a bid the account can pay
/// the same order fills, clipped to the worst price it can pay.
#[test]
fn qa_n32_a_leveraged_perp_sale_cannot_draw_the_fund() {
    let attack = |rule: MarginRule, near: bool| {
        let mut r = n32(rule, 420, true);
        r.open(1, PERP, Side::Buy, 10_000, 40);
        r.publish(2, dec!(93));
        let mark = r.mark(PERP);
        let ticks = |x: Decimal| -> u128 { (x * dec!(100)).ceil().to_string().parse().unwrap() };
        let bid = ticks(mark * if near { dec!(0.99) } else { dec!(0.951) });
        r.step(sec(2), order(MM, 3, PERP, Side::Buy, bid, 40, Tif::Gtc));
        let low = ticks(mark * dec!(0.951));
        let out = r.step(sec(2), order(TAKER, 3, PERP, Side::Sell, low, 40, Tif::Ioc));
        let end = r.view_and_liquidate(2);
        (r, out, end, bid, low)
    };
    let (r, out, _, bid, _) = attack(MarginRule::M2V3, false);
    assert_eq!(trades(&out), [(PERP, Ticks(bid), Lots(40))]);
    assert!(r.fund() < FUND - 20 * USDC);

    // A is still solvent and B was paid nothing. (Then the venue closes A,
    // here at B's bid for want of another: a liquidation's slippage from a
    // gap past maintenance, which no admission rule removes.)
    let (_, out, end, _, _) = attack(MarginRule::M2V4, false);
    assert!(insufficient(&out, 3), "{out:?}");
    assert!(trades(&out).is_empty());
    assert!(view_of(&end, TAKER).unwrap().equity > 100 * USDC);

    let (r, out, end, bid, low) = attack(MarginRule::M2V4, true);
    assert_eq!(trades(&out), [(PERP, Ticks(bid), Lots(40))]);
    let limit = accepted_limit(&out).unwrap();
    assert!(limit > Ticks(low) && limit <= Ticks(bid), "{limit:?}");
    assert_eq!(r.fund(), FUND);
    assert!(view_of(&end, TAKER).unwrap().equity > 0);
}

/// The clip is exact: at the limit the venue accepts, A's collateral
/// covers the loss and the largest fee, and one tick further it does not.
#[test]
fn qa_n32_an_immediate_reduction_is_clipped_to_what_the_account_can_pay() {
    let mut r = n32(MarginRule::M2V4, 420, true);
    r.open(1, PERP, Side::Buy, 10_000, 40);
    r.publish(2, dec!(93));
    let mark = r.mark(PERP);
    r.step(sec(2), order(MM, 3, PERP, Side::Buy, 9_200, 10, Tif::Gtc));
    let low: u128 = 8_900;
    // A FOK that the clip leaves short is refused for its collateral.
    let out = r.step(sec(2), order(TAKER, 4, PERP, Side::Sell, low, 40, Tif::Fok));
    assert!(insufficient(&out, 4), "{out:?}");
    // 40 lots offered, 10 bid: the rest is cancelled as an IOC's.
    let cash = r.cash(TAKER);
    let out = r.step(sec(2), order(TAKER, 3, PERP, Side::Sell, low, 40, Tif::Ioc));
    let limit = accepted_limit(&out).unwrap().0;
    assert!(limit > low);
    assert_eq!(trades(&out), [(PERP, Ticks(9_200), Lots(10))]);
    let quanta = |ticks: u128| 40 * i128::try_from(ticks).unwrap() * 10_000;
    let mark_value: i128 = (mark * dec!(40) * dec!(1_000_000))
        .round()
        .to_string()
        .parse()
        .unwrap();
    // The collateral before: cash and the upnl of 40 lots bought at 100.
    let collateral = cash + mark_value - 4_000 * USDC;
    let left = |ticks: u128| {
        // 5 bps of the notional, truncated.
        collateral - (mark_value - quanta(ticks)) - quanta(ticks) * 5 / 10_000
    };
    assert!(left(limit) >= 0 && left(limit - 1) < 0, "{limit}");
    assert_eq!(r.q(TAKER, PERP), 30);
}

/// A resting reduction's loss is reserved: a second one that would spend
/// the same collateral is refused, a replace takes the same test, and a
/// resting order that no longer fits when the collateral falls is
/// cancelled at the view (`ReduceOnly`) before anybody can hit it.
#[test]
fn qa_n32_resting_reductions_reserve_their_loss_and_are_cancelled_at_the_view() {
    let run = |rule: MarginRule| {
        let mut r = n32(rule, 72, true);
        r.open(1, PERP, Side::Buy, 10_000, 3);
        r.open(2, FAR, Side::Sell, 1, 40);
        r
    };
    // Short 40 calls worth 0 (im 40 USDC) and long 3 perps (im 30). A buy
    // back of 20 at 4.90 costs 9.80 USDC of nearly 72.
    let mut r = run(MarginRule::M2V4);
    let first = r.step(sec(1), order(TAKER, 3, FAR, Side::Buy, 490, 20, Tif::Gtc));
    let first = accepted(&first);
    let second = r.step(sec(1), order(TAKER, 4, FAR, Side::Buy, 100, 20, Tif::Gtc));
    let second = accepted(&second);
    // The perps fall to 81: about 15 USDC are left, not the 17.80 of both.
    r.publish(2, dec!(81));
    let out = r.step(sec(2), replace(TAKER, second, 400, 20));
    assert!(
        out.iter().any(|o| matches!(
            o,
            VenueOutput::Core(CoreOutput::ReplaceRejected {
                reason: xynthex_core::outputs::ReplaceReject::Admission(
                    xynthex_core::outputs::AdmissionReject::InsufficientCollateral
                ),
                ..
            })
        )),
        "{out:?}"
    );
    let out = r.step(sec(2), replace(TAKER, second, 1, 20));
    assert!(
        out.iter()
            .any(|o| matches!(o, VenueOutput::Core(CoreOutput::Replaced { .. }))),
        "{out:?}"
    );
    // At 78 about 6 USDC are left: the first order no longer fits. The
    // second, 0.01 a call, does.
    r.publish(3, dec!(78));
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Collateral));
    let reduce_only =
        |out: &[VenueOutput]| cancelled_with(out, xynthex_core::outputs::CancelReason::ReduceOnly);
    assert_eq!(reduce_only(&out), [first]);
    assert!(r.v.exchange().exchange().table().get(second).is_some());

    // Under `xynthex-m2/3` it stays.
    let mut r = run(MarginRule::M2V3);
    r.step(sec(1), order(TAKER, 3, FAR, Side::Buy, 490, 20, Tif::Gtc));
    r.publish(3, dec!(78));
    let out = r.step(sec(3), VenueInput::Step(VenueStep::Collateral));
    assert!(reduce_only(&out).is_empty());
}

/// The same at a `Healthy` account: its resting bid for a worthless call,
/// paid in cash, was admitted when the collateral covered it. The perps
/// then lose most of it, the account stays above maintenance, and a sale
/// into the bid would leave it insolvent: the view cancels the bid.
#[test]
fn qa_n32_a_healthy_account_loses_a_resting_bid_it_can_no_longer_pay() {
    let mut r = n32(MarginRule::M2V4, 100, true);
    r.open(1, PERP, Side::Buy, 10_000, 3);
    let out = r.step(sec(1), order(TAKER, 3, FAR, Side::Buy, 400, 100, Tif::Gtc));
    let bid = accepted(&out);
    r.publish(2, dec!(78));
    let out = r.step(sec(2), VenueInput::Step(VenueStep::Collateral));
    let view = view_of(&out, TAKER).unwrap();
    assert_eq!(
        view.state,
        xynthex_core::ledger::collateral::AccountState::Healthy
    );
    assert!(view.collateral < 40 * USDC);
    assert_eq!(
        cancelled_with(&out, xynthex_core::outputs::CancelReason::ReduceOnly),
        [bid]
    );
}

/// An ordinary close passes in every state, with a collar (10 USDC, over
/// 10 % of the mark) whose limit the account could never pay: a perpetual
/// sold at market 0.1 % under the mark, a short option bought back over its
/// mark, a long option sold under it by an account with no collateral
/// left, and any price at the mark or better.
#[test]
fn qa_n32_an_ordinary_close_passes_in_every_state() {
    use xynthex_core::ledger::collateral::AccountState;
    for (index, state) in [
        (dec!(100), AccountState::Healthy),
        (dec!(92), AccountState::ReduceOnly),
    ] {
        let mut r = n32(MarginRule::M2V4, 420, true);
        r.open(1, PERP, Side::Buy, 10_000, 40);
        r.publish(2, index);
        let mark = r.mark(PERP);
        let bid: u128 = (mark * dec!(99.9)).floor().to_string().parse().unwrap();
        r.step(sec(2), order(MM, 3, PERP, Side::Buy, bid, 40, Tif::Gtc));
        let out = r.step(sec(2), market(TAKER, 3, PERP, Side::Sell, 40));
        assert_eq!(trades(&out), [(PERP, Ticks(bid), Lots(40))], "{state:?}");
        assert_eq!(
            r.v.exchange().exchange().admission().state(TAKER),
            Some(state)
        );
        assert_eq!(r.q(TAKER, PERP), 0);
    }
    // A short call, bought back 0.20 over its mark.
    let mut r = n32(MarginRule::M2V4, 30, true);
    let at = |r: &Run, id| -> u128 { (r.mark(id) * dec!(100)).ceil().to_string().parse().unwrap() };
    let mark = at(&r, CALL);
    r.open(1, CALL, Side::Sell, mark, 5);
    r.step(
        sec(1),
        order(MM, 3, CALL, Side::Sell, mark + 20, 5, Tif::Gtc),
    );
    let out = r.step(sec(1), market(TAKER, 3, CALL, Side::Buy, 5));
    assert_eq!(trades(&out), [(CALL, Ticks(mark + 20), Lots(5))]);
    // Long puts, and perps whose loss leaves less than no collateral: the
    // puts still sell under their mark, and the perps at it.
    let mut r = n32(MarginRule::M2V4, 60, true);
    let mark = at(&r, PUT);
    r.open(1, PERP, Side::Buy, 10_000, 5);
    r.open(2, PUT, Side::Buy, mark, 10);
    r.publish(2, dec!(87));
    let put = at(&r, PUT);
    r.step(sec(2), order(MM, 3, PUT, Side::Buy, put - 20, 10, Tif::Gtc));
    let out = r.step(sec(2), market(TAKER, 3, PUT, Side::Sell, 10));
    assert_eq!(trades(&out), [(PUT, Ticks(put - 20), Lots(10))]);
    let perp = at(&r, PERP);
    r.step(sec(2), order(MM, 4, PERP, Side::Buy, perp, 5, Tif::Gtc));
    let out = r.step(sec(2), order(TAKER, 4, PERP, Side::Sell, perp, 5, Tif::Ioc));
    assert_eq!(trades(&out), [(PERP, Ticks(perp), Lots(5))]);
}

/// ADR 0027 on options (QA N32): a buy over the mark plus 5 % of the index
/// or a sell under the mark less 5 % of it is refused resting and clipped
/// immediate, also at a mark of 0, by rich accounts and under every rule.
#[test]
fn an_option_order_beyond_the_band_is_refused_or_clipped() {
    use xynthex_core::outputs::{CancelReason, ReplaceReject};
    let mut r = n32(MarginRule::M2V3, 1_000_000, true);
    // Mark 0, index 100: the high is 5.00.
    let out = r.step(sec(1), order(TAKER, 1, FAR, Side::Buy, 501, 1, Tif::Gtc));
    assert_eq!(rejected_for(&out, 1), Some(RejectReason::PriceBand));
    let out = r.step(sec(1), order(TAKER, 2, FAR, Side::Buy, 500, 1, Tif::Gtc));
    let bid = accepted(&out);
    let out = r.step(sec(1), replace(TAKER, bid, 501, 1));
    assert!(out.iter().any(|o| matches!(
        o,
        VenueOutput::Core(CoreOutput::ReplaceRejected {
            reason: ReplaceReject::PriceBand,
            ..
        })
    )));
    // A sell at one tick is inside it: the low is never under a tick.
    let out = r.step(sec(1), order(MM, 1, FAR, Side::Sell, 1, 1, Tif::Ioc));
    assert_eq!(trades(&out), [(FAR, Ticks(500), Lots(1))]);
    // Offers at 4.00 and 60.00: an IOC at 78.00 takes the first, clipped.
    r.step(sec(1), order(MM, 2, FAR, Side::Sell, 400, 1, Tif::Gtc));
    r.step(sec(1), order(MM, 3, FAR, Side::Sell, 6_000, 1, Tif::Gtc));
    let out = r.step(sec(1), order(TAKER, 3, FAR, Side::Buy, 7_800, 2, Tif::Ioc));
    assert_eq!(accepted_limit(&out), Some(Ticks(500)));
    assert_eq!(trades(&out), [(FAR, Ticks(400), Lots(1))]);
    assert_eq!(cancelled_with(&out, CancelReason::PriceBand).len(), 1);
    let out = r.step(sec(1), market(TAKER, 4, FAR, Side::Buy, 1));
    assert_eq!(rejected_for(&out, 4), Some(RejectReason::PriceBand));
    assert!(trades(&out).is_empty());
    // A sell under the band of a call with a mark over 5 % of the index.
    r.publish(2, dec!(120));
    let mark = r.mark(CALL);
    assert!(mark > dec!(6), "{mark}");
    let low: u128 = ((mark - dec!(6)) * dec!(100))
        .ceil()
        .to_string()
        .parse()
        .unwrap();
    let out = r.step(sec(2), order(MM, 5, CALL, Side::Sell, low - 1, 1, Tif::Gtc));
    assert_eq!(rejected_for(&out, 5), Some(RejectReason::PriceBand));
    let out = r.step(sec(2), order(MM, 6, CALL, Side::Sell, low, 1, Tif::Gtc));
    assert_eq!(accepted_limit(&out), Some(Ticks(low)));
}

/// `flags_run` with TAKER an external account in hedge mode (ADR 0028).
fn hedge_run() -> Run {
    let r = flags_run();
    let mut r = Run {
        v: r.v.with_external_accounts([(TAKER, 1)]).unwrap(),
        ..r
    };
    let out = r.step(sec(1), mode(TAKER, true));
    assert!(matches!(out[..], [VenueOutput::PositionModeChanged(_)]));
    r
}

fn mode(account: AccountId, hedge: bool) -> VenueInput {
    VenueInput::PositionMode(xynthex_core::venue::PositionModeChange { account, hedge })
}

fn mode_refusal(out: &[VenueOutput]) -> Option<xynthex_core::venue::PositionModeReject> {
    match out {
        [VenueOutput::PositionModeRejected { reason, .. }] => Some(*reason),
        _ => None,
    }
}

fn on_leg(input: VenueInput, leg: xynthex_core::orders::PositionSide) -> VenueInput {
    with_flags(
        input,
        xynthex_core::orders::OrderFlags {
            leg: Some(leg),
            ..xynthex_core::orders::OrderFlags::NONE
        },
    )
}

fn legs_of(r: &Run, id: InstrumentId) -> (i64, i64) {
    let l = r.v.exchange().ledger().legs(TAKER, id);
    (l.long.q, l.short.q)
}

/// TAKER opens a long of `long` and a short of `short` perps at 100.
fn open_pair(r: &mut Run, long: u64, short: u64) {
    use xynthex_core::orders::PositionSide::{Long, Short};
    r.step(
        sec(1),
        order(MM, 101, PERP, Side::Sell, 10_000, long, Tif::Gtc),
    );
    r.step(
        sec(1),
        on_leg(
            order(TAKER, 101, PERP, Side::Buy, 10_000, long, Tif::Ioc),
            Long,
        ),
    );
    r.step(
        sec(1),
        order(MM, 102, PERP, Side::Buy, 10_000, short, Tif::Gtc),
    );
    r.step(
        sec(1),
        on_leg(
            order(TAKER, 102, PERP, Side::Sell, 10_000, short, Tif::Ioc),
            Short,
        ),
    );
    let (l, s) = (i64::try_from(long).unwrap(), i64::try_from(short).unwrap());
    assert_eq!(legs_of(r, PERP), (l, -s));
    assert_eq!(r.v.exchange().ledger().position(TAKER, PERP).q, l - s);
}

/// ADR 0028: the mode changes only for an external account with no open
/// derivative position, live order or trigger, and an order names a leg
/// exactly when its account is hedged and its instrument a derivative.
#[test]
fn the_position_mode_changes_only_when_flat_and_orders_name_their_leg() {
    use xynthex_core::orders::PositionSide::Long;
    use xynthex_core::venue::PositionModeReject as No;
    let mut r = hedge_run();
    let out = r.step(sec(1), mode(MM, true));
    assert_eq!(mode_refusal(&out), Some(No::UnknownAccount), "an agent");
    let refused =
        |out: &[VenueOutput], cl| rejected_for(out, cl) == Some(RejectReason::PositionSide);
    let out = r.step(sec(1), order(TAKER, 1, PERP, Side::Buy, 9_600, 1, Tif::Gtc));
    assert!(refused(&out, 1), "a hedged perp order with no leg");
    let spot = order(TAKER, 2, SPOT, Side::Buy, 9_600, 1_000, Tif::Gtc);
    let out = r.step(sec(1), on_leg(spot, Long));
    assert!(refused(&out, 2), "a leg on spot");
    let out = r.step(
        sec(1),
        on_leg(order(MM, 3, PERP, Side::Buy, 9_600, 1, Tif::Gtc), Long),
    );
    assert!(refused(&out, 3), "a leg on a one way account");
    // The same three for a trigger.
    let bare = any_mark(TAKER, 4, PERP);
    assert!(matches!(
        place(&mut r, sec(1), bare)[..],
        [TriggerEvent::Rejected {
            reason: TriggerReject::PositionSide,
            ..
        }]
    ));
    // A live order, then a trigger, then a position hold the mode.
    let out = r.step(
        sec(1),
        on_leg(order(TAKER, 5, PERP, Side::Buy, 9_600, 1, Tif::Gtc), Long),
    );
    let id = accepted(&out);
    let out = r.step(sec(1), mode(TAKER, false));
    assert_eq!(mode_refusal(&out), Some(No::LiveOrder));
    let out = r.step(sec(1), mode(TAKER, true));
    assert!(mode_refusal(&out).is_none(), "the mode it has is accepted");
    r.step(
        sec(1),
        VenueInput::Order(CoreInput::Order(OrderCommand::Cancel(
            xynthex_core::orders::CancelOrder {
                owner: Owner::Agent(AgentId(TAKER.get())),
                order: id,
            },
        ))),
    );
    let armed = PlaceTrigger {
        leg: Some(Long),
        ..trigger(
            TAKER,
            6,
            PERP,
            Side::Buy,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            1,
        )
    };
    assert!(matches!(
        place(&mut r, sec(1), armed)[..],
        [TriggerEvent::Accepted { .. }]
    ));
    let out = r.step(sec(1), mode(TAKER, false));
    assert_eq!(mode_refusal(&out), Some(No::OpenTrigger));
    r.step(
        sec(1),
        VenueInput::Trigger(TriggerCommand::Cancel(CancelTrigger {
            owner: Owner::Agent(AgentId(TAKER.get())),
            account: TAKER,
            cl_ord_id: ClOrdId(6),
        })),
    );
    open_pair(&mut r, 5, 5);
    let out = r.step(sec(1), mode(TAKER, false));
    assert_eq!(
        mode_refusal(&out),
        Some(No::OpenPosition),
        "a matched pair is open though its net position is flat"
    );
}

/// ADR 0028: a resting order and an open trigger on the spot book name no
/// leg in either mode, so they do not hold the mode.
#[test]
fn a_spot_order_and_a_spot_trigger_do_not_hold_the_position_mode() {
    let mut r = hedge_run();
    let out = r.step(
        sec(1),
        order(TAKER, 1, SPOT, Side::Buy, 9_600, 1_000, Tif::Gtc),
    );
    let id = accepted(&out);
    let on_spot = PlaceTrigger {
        qty: Lots(1_000),
        ..trigger(
            TAKER,
            2,
            SPOT,
            Side::Buy,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            1,
        )
    };
    assert!(matches!(
        place(&mut r, sec(1), on_spot)[..],
        [TriggerEvent::Accepted { .. }]
    ));
    for hedge in [false, true] {
        let out = r.step(sec(1), mode(TAKER, hedge));
        assert!(
            matches!(out[..], [VenueOutput::PositionModeChanged(_)]),
            "{out:?}"
        );
        assert_eq!(r.v.exchange().ledger().is_hedged(TAKER), hedge);
    }
    // Both are still there.
    assert!(r.v.triggers().open().any(|(_, p)| p.instrument == SPOT));
    let out = r.step(
        sec(1),
        VenueInput::Order(CoreInput::Order(OrderCommand::Cancel(
            xynthex_core::orders::CancelOrder {
                owner: Owner::Agent(AgentId(TAKER.get())),
                order: id,
            },
        ))),
    );
    assert_eq!(
        cancelled_with(&out, xynthex_core::outputs::CancelReason::Requested),
        vec![id]
    );
}

/// ADR 0028: a matched pair needs no margin and keeps its equity when the
/// mark halves; a close never flips its leg; a stop at market closes its leg
/// though a take profit rests on it, which is then cancelled; the other
/// leg and its trigger stay.
#[test]
fn a_matched_pair_is_flat_risk_and_each_leg_closes_alone() {
    use xynthex_core::orders::PositionSide::{Long, Short};
    use xynthex_core::outputs::CancelReason;
    let mut r = hedge_run();
    open_pair(&mut r, 5, 5);
    let before = r.v.margin_view(TAKER).unwrap().view;
    assert_eq!((before.im, before.mm), (0, 0));
    let xyz =
        r.v.exchange()
            .ledger()
            .balance(LedgerAccount::Participant(TAKER), Asset::Base)
            .unwrap();
    let of_xyz = |r: &Run| {
        // 1 lot of spot is 0.001 XYZ: its value in quanta at the index.
        let index = r.v.references().index();
        (Decimal::from(xyz) * dec!(0.001) * index * dec!(1_000_000)).normalize()
    };
    let rest = Decimal::from(before.equity) - of_xyz(&r);
    marks_at(&mut r, 2, dec!(50));
    let after = r.v.margin_view(TAKER).unwrap().view;
    assert_eq!((after.im, after.mm), (0, 0));
    let moved = Decimal::from(after.equity) - of_xyz(&r) - rest;
    assert!(moved.abs() <= Decimal::ONE, "the pair moved {moved} quanta");

    let tick = |r: &Run, k: Decimal| -> u128 {
        (r.mark(PERP) * k / dec!(0.01))
            .floor()
            .to_string()
            .parse()
            .unwrap()
    };
    let (up, down) = (tick(&r, dec!(1.03)), tick(&r, dec!(0.97)));
    let refused = |out: &[VenueOutput], cl| {
        rejected_for(out, cl) == Some(RejectReason::ReduceOnlyWouldIncrease)
    };
    let sell = |cl, qty| order(TAKER, cl, PERP, Side::Sell, up, qty, Tif::Gtc);
    let out = r.step(sec(2), on_leg(sell(1, 6), Long));
    assert!(refused(&out, 1), "past the leg: {out:?}");
    let out = r.step(sec(2), on_leg(sell(2, 5), Long));
    let take_profit = accepted(&out);
    let out = r.step(sec(2), on_leg(sell(3, 1), Long));
    assert!(refused(&out, 3), "the resting close covers the leg");
    // Each leg's stop, reached only by a trade at or below its level.
    let stop = |cl, side, leg, level| PlaceTrigger {
        qty: Lots(9),
        leg: Some(leg),
        child: TriggerChild::Market,
        ..trigger(
            TAKER,
            cl,
            PERP,
            side,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            level,
        )
    };
    place(&mut r, sec(2), stop(4, Side::Sell, Long, down));
    place(&mut r, sec(2), stop(5, Side::Buy, Short, 1));
    // MM trades with itself through a third price: TAKER's own short adds 1.
    r.step(sec(2), order(MM, 201, PERP, Side::Buy, down, 9, Tif::Gtc));
    let out = r.step(
        sec(2),
        on_leg(order(TAKER, 6, PERP, Side::Sell, down, 1, Tif::Ioc), Short),
    );
    // The trade fires the long's stop, clipped to the leg: 5 of its 9.
    let sold: u64 = trades_of(&out).iter().map(|t| t.qty.0).sum();
    assert_eq!(sold, 6, "{out:?}");
    assert_eq!(legs_of(&r, PERP), (0, -6));
    assert_eq!(
        cancelled_with(&out, CancelReason::ReduceOnly),
        vec![take_profit]
    );
    let open: Vec<u64> = r.v.triggers().open().map(|(_, p)| p.cl_ord_id.0).collect();
    assert_eq!(open, vec![5], "the short keeps its stop");
    r.v.exchange().ledger().check_zero_sum().unwrap();
}

/// ADR 0028: a market close leaves the take profit of its leg uncovered; a
/// trigger of another account fired by the same trade finds it cancelled,
/// so the close never opens the other leg.
#[test]
fn an_uncovered_close_of_a_leg_is_gone_before_the_triggers_of_its_input() {
    use xynthex_core::orders::PositionSide::Long;
    use xynthex_core::outputs::CancelReason;
    let mut r = hedge_run();
    open_pair(&mut r, 5, 3);
    let t = sec(1);
    let sell = |cl, price, tif| order(TAKER, cl, PERP, Side::Sell, price, 5, tif);
    let take_profit = accepted(&r.step(t, on_leg(sell(1, 10_300, Tif::Gtc), Long)));
    let buyer = PlaceTrigger {
        qty: Lots(5),
        child: TriggerChild::Limit {
            price: Ticks(10_300),
            tif: Tif::Ioc,
        },
        ..trigger(
            MM,
            300,
            PERP,
            Side::Buy,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            9_900,
        )
    };
    place(&mut r, t, buyer);
    r.step(t, order(MM, 301, PERP, Side::Buy, 9_900, 5, Tif::Gtc));
    let out = r.step(t, on_leg(sell(2, 9_900, Tif::Ioc), Long));
    assert!(
        trigger_events(&out)
            .iter()
            .any(|e| matches!(e, TriggerEvent::Fired { .. })),
        "{out:?}"
    );
    assert_eq!(
        cancelled_with(&out, CancelReason::ReduceOnly),
        vec![take_profit]
    );
    assert_eq!(legs_of(&r, PERP), (0, -3), "{out:?}");
}

/// ADR 0028: a stop whose child rests takes the place of the take profit
/// that covers the same leg, instead of being refused and lost.
#[test]
fn a_stop_with_a_resting_child_replaces_the_take_profit_of_its_leg() {
    use xynthex_core::orders::PositionSide::{Long, Short};
    use xynthex_core::outputs::CancelReason;
    let mut r = hedge_run();
    open_pair(&mut r, 5, 3);
    let t = sec(1);
    let sell = |cl, price, qty, tif| order(TAKER, cl, PERP, Side::Sell, price, qty, tif);
    let take_profit = accepted(&r.step(t, on_leg(sell(1, 10_300, 5, Tif::Gtc), Long)));
    let stop = PlaceTrigger {
        qty: Lots(5),
        leg: Some(Long),
        child: TriggerChild::Limit {
            price: Ticks(9_950),
            tif: Tif::Gtc,
        },
        ..trigger(
            TAKER,
            2,
            PERP,
            Side::Sell,
            TriggerSource::Last,
            TriggerOp::AtOrBelow,
            9_900,
        )
    };
    place(&mut r, t, stop);
    r.step(t, order(MM, 301, PERP, Side::Buy, 9_900, 1, Tif::Gtc));
    let out = r.step(t, on_leg(sell(3, 9_900, 1, Tif::Ioc), Short));
    assert_eq!(rejected_for(&out, 2), None, "{out:?}");
    assert_eq!(
        cancelled_with(&out, CancelReason::ReduceOnly),
        vec![take_profit]
    );
    r.step(t, order(MM, 302, PERP, Side::Buy, 9_950, 5, Tif::Ioc));
    assert_eq!(legs_of(&r, PERP), (0, -4));
}

/// ADR 0028: a liquidation closes net exposure on the larger leg and never
/// touches the smaller one.
#[test]
fn a_liquidation_of_a_hedged_account_closes_the_larger_leg() {
    use xynthex_core::orders::PositionSide::Long;
    let r = live_run(
        &[
            (MM, 10_000_000 * USDC, 1_000_000),
            (TAKER, 15_100 * USDC, 0),
        ],
        Target::Maintenance,
    );
    let mut r = Run {
        v: r.v.with_external_accounts([(TAKER, 1)]).unwrap(),
        ..r
    };
    r.step(sec(1), mode(TAKER, true));
    open_pair(&mut r, 1_000, 300);
    r.step(
        sec(1),
        order(MM, 1, PERP, Side::Sell, 10_000, 300, Tif::Gtc),
    );
    r.step(
        sec(1),
        on_leg(
            order(TAKER, 1, PERP, Side::Buy, 10_000, 300, Tif::Ioc),
            Long,
        ),
    );
    assert_eq!(legs_of(&r, PERP), (1_300, -300));
    marks_at(&mut r, 2, dec!(89));
    let bid = (r.mark(PERP) / dec!(0.01)).floor().to_string();
    let bid = order(
        MM,
        2,
        PERP,
        Side::Buy,
        bid.parse().unwrap(),
        1_000,
        Tif::Gtc,
    );
    r.step(sec(2), bid);
    let (_, pass) = views_at(&mut r, 2);
    assert_eq!(outcome_of(&pass, TAKER), Some(Outcome::Recovered));
    let (long, short) = legs_of(&r, PERP);
    assert_eq!(short, -300, "the smaller leg is not touched");
    assert!((300..1_300).contains(&long), "{long}");
    let net = r.v.exchange().ledger().position(TAKER, PERP).q;
    assert_eq!(net, long + short);
    r.v.exchange().ledger().check_zero_sum().unwrap();
}

/// ADR 0028: a hedged account makes the checkpoint schema 3, which restores
/// the mode, the legs and an order's leg and writes itself again; the same
/// inputs then give the same outputs. Back in one way mode it is schema 1.
#[test]
fn a_hedged_account_is_kept_by_a_schema_3_checkpoint() {
    use xynthex_core::orders::PositionSide::Long;
    let mut r = hedge_run();
    let mut idle = hedge_run();
    assert_eq!(idle.v.checkpoint(header()).unwrap().header.schema, 3);
    idle.step(sec(1), mode(TAKER, false));
    assert_eq!(idle.v.checkpoint(header()).unwrap().header.schema, 1);
    open_pair(&mut r, 5, 3);
    let out = r.step(
        sec(1),
        on_leg(order(TAKER, 1, PERP, Side::Sell, 10_300, 5, Tif::Gtc), Long),
    );
    let id = accepted(&out);
    let (file, _) = r.v.checkpoint(header()).unwrap().to_file().unwrap();
    // The golden file of schema 3: never rewritten once shipped.
    check_writer("checkpoint-v3-hedge.xc", &file);
    let (read, _) = Checkpoint::from_file(&fixture("checkpoint-v3-hedge.xc")).unwrap();
    assert_eq!(read.header.schema, 3);
    let (fresh, mut setter) = venue_with(&[MM, TAKER], 0);
    setter.set(sec(1)).unwrap();
    let mut restored = fresh.restore(&read).unwrap();
    let ledger = restored.exchange().ledger();
    assert!(ledger.is_hedged(TAKER) && !ledger.is_hedged(MM));
    assert_eq!(
        ledger.legs(TAKER, PERP),
        r.v.exchange().ledger().legs(TAKER, PERP)
    );
    let entry = restored.exchange().exchange().table().get(id).copied();
    assert_eq!(entry.and_then(|e| e.flags.leg), Some(Long));
    let again = restored.checkpoint(meta_of(&read)).unwrap();
    assert!(again.to_file().unwrap().0 == file, "the same file");
    // MM lifts the resting close in both.
    let lift = order(MM, 900, PERP, Side::Buy, 10_300, 5, Tif::Ioc);
    let a = r.v.apply(Seq(900), sec(1), &lift);
    let b = restored.apply(Seq(900), sec(1), &lift);
    assert_eq!(a, b);
    assert_eq!(legs_of(&r, PERP), (0, -3));
    assert_eq!(
        state_digest(&restored).unwrap(),
        state_digest(&r.v).unwrap()
    );
    // An older header over the section is refused, not read without legs.
    let mut header2 = read.header;
    header2.schema = 2;
    let forged = Checkpoint::from_sections(header2, read.sections().to_vec());
    let (fresh, _) = venue_with(&[MM, TAKER], 0);
    assert!(fresh.restore(&forged).is_err());
}
