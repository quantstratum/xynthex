//! Rolls, strike refresh and release in the venue (XM3-07, ECON 3.8 to
//! 3.10), on the R-M3 compressed calendar.

use rust_decimal_macros::dec;
use uuid::Uuid;
use xynthex_core::SimBookClock;
use xynthex_core::calendar::{Calendar, StrikeParams, days_from_civil};
use xynthex_core::checkpoint::{Checkpoint, SegmentMeta, WorldId, state_digest};
use xynthex_core::exchange::{CoreInput, Exchange};
use xynthex_core::funding::{FundingEngine, FundingParams};
use xynthex_core::ledger::Ledger;
use xynthex_core::ledger::collateral::MarginParams;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::listing::{GridListing, Template};
use xynthex_core::orders::{NewOrder, OrderCommand, OrderKind, Owner, Side, Tif};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::posting::LedgeredExchange;
use xynthex_core::reference::{IndexSource, ReferenceEngine, ReferenceParams, VolSurface};
use xynthex_core::risk::Gate;
use xynthex_core::router::Router;
use xynthex_core::venue::{CarryIn, Venue, VenueInput, VenueOutput, VenueStep};
use xynthex_types::{
    AccountId, AgentId, AssetCode, BaseQ, CashQ, CashQuantum, ClOrdId, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, Lots, OptionRight, PublicationDecimals, Seq, SimDuration,
    SimTime, Ticks,
};

const MM: AccountId = AccountId(1);
const TAKER: AccountId = AccountId(2);
const MS: u64 = 1_000_000;

fn dur_s(s: u64) -> SimDuration {
    SimDuration(s * 1_000 * MS)
}

fn template(m: Decimal, lot: Decimal, fees: FeeSchedule) -> Template {
    Template {
        contract_size: m,
        tick: dec!(0.01),
        lot,
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        collar: Ticks(1_000),
        fees,
    }
}

fn linear() -> FeeSchedule {
    FeeSchedule {
        maker_bps: dec!(-1),
        taker_bps: dec!(5),
        basis: FeeBasis::Notional,
    }
}

fn grid(calendar: Calendar) -> GridListing {
    GridListing {
        calendar,
        strikes: StrikeParams::default(),
        second_weekly: true,
        window: SimDuration(30 * 60_000 * MS),
        near_at_start: false,
        window_starts: std::collections::BTreeMap::new(),
        underlying: AssetCode::new("XYZ").unwrap(),
        quote: AssetCode::new("USDC").unwrap(),
        spot: template(Decimal::ONE, dec!(0.001), linear()),
        future: template(dec!(0.01), Decimal::ONE, linear()),
        perpetual: template(dec!(0.01), Decimal::ONE, linear()),
        option: template(
            dec!(0.1),
            Decimal::ONE,
            FeeSchedule {
                maker_bps: dec!(3),
                taker_bps: dec!(3),
                basis: FeeBasis::UnderlyingCapped { cap: dec!(0.125) },
            },
        ),
        cash_quantum: CashQuantum::MICRO,
    }
}

/// Lists at `t0` and returns the venue, the setter and the listing outputs.
fn list_at(
    g: GridListing,
    t0: SimTime,
    perp: InstrumentId,
) -> (Venue, xynthex_core::BookClockSetter, Vec<VenueOutput>) {
    list_carrying(g, t0, perp, Vec::new())
}

/// [`list_at`] with `carried` positions from a previous run (ADR 0026).
fn list_carrying(
    g: GridListing,
    t0: SimTime,
    perp: InstrumentId,
    carried: Vec<CarryIn>,
) -> (Venue, xynthex_core::BookClockSetter, Vec<VenueOutput>) {
    let (v, mut setter) = fresh(g, t0, perp);
    let mut v = v.with_carried(carried);
    let mut out = Vec::new();
    for (seq, input) in [
        VenueInput::Fundamental(dec!(1000)),
        VenueInput::Step(VenueStep::Index),
        VenueInput::Step(VenueStep::GridListing),
    ]
    .into_iter()
    .enumerate()
    {
        setter.set(t0).unwrap();
        let o = v.apply(Seq(seq as u64 + 1), t0, &input);
        assert!(!o.iter().any(VenueOutput::is_fatal), "{o:?}");
        out = o;
    }
    (v, setter, out)
}

/// The venue of `g` before any input: what a checkpoint restores over.
fn fresh(
    g: GridListing,
    t0: SimTime,
    perp: InstrumentId,
) -> (Venue, xynthex_core::BookClockSetter) {
    let (clock, setter) = SimBookClock::pair();
    let router = Router::new(clock, Uuid::from_u128(306), false);
    let mut ledger = Ledger::new(CashQuantum::MICRO, &[MM, TAKER], Vec::new()).unwrap();
    ledger
        .apply(&xynthex_core::ledger::LedgerInput::Endowment {
            seq: Seq(0),
            t: t0,
            grants: vec![
                (MM, CashQ(1_000_000_000_000), BaseQ(1_000_000)),
                (TAKER, CashQ(1_000_000_000_000), BaseQ(1_000_000)),
            ],
        })
        .unwrap();
    let gate = Gate::new(MarginParams::default(), None);
    let exchange = LedgeredExchange::new(Exchange::new(router, gate), ledger).unwrap();
    let refs = ReferenceEngine::new(ReferenceParams {
        decimals: PublicationDecimals::default(),
        source: IndexSource::Fundamental,
        initial_index: dec!(1000),
        index_interval: dur_s(1),
        mark_interval: dur_s(1),
        option_mark_interval: dur_s(1),
        fixing_interval: dur_s(1),
        r: dec!(0.04),
        q: Decimal::ZERO,
        mark_max_spread_bps: dec!(100),
        impact_qty: Lots(1),
        half_life: dur_s(300),
        fut_max_basis: dec!(0.05),
        perp_max_basis: dec!(0.03),
        vol: VolSurface {
            sigma_base: dec!(0.8),
            a: dec!(-0.1),
            c: dec!(0.5),
            f_min: dec!(0.5),
            f_max: dec!(3),
            tau_ref: dur_s(30 * 86_400),
            beta: Decimal::ZERO,
        },
        vol_source: xynthex_core::book_vol::VolSource::Fundamental,
    })
    .unwrap();
    let funding = FundingEngine::new(
        FundingParams {
            interval: dur_s(8 * 3_600),
            premium_interval: dur_s(60),
            impact_qty: Lots(1),
            r: dec!(0.04),
            q: Decimal::ZERO,
            c1: dec!(0.0005),
            cap: dec!(0.0075),
        },
        &[perp],
    )
    .unwrap();
    let v = Venue::new(
        exchange,
        refs,
        funding,
        MarginParams::default(),
        PublicationDecimals::default(),
        vec![MM, TAKER],
    )
    .with_grid(g);
    (v, setter)
}

const S: u64 = 1_000 * MS;

/// The R-M3 calendar from 2027-12-30 at `t0`, a 30 s window.
fn rm3(t0: SimTime) -> GridListing {
    rm3_from(t0, days_from_civil(2027, 12, 30))
}

/// The R-M3 day length and offsets, anchored on day `anchor`.
fn rm3_from(t0: SimTime, anchor: i64) -> GridListing {
    let cal = Calendar {
        day: dur_s(120),
        anchor_instant: t0,
        anchor_day: anchor,
        expiry_time_of_day: dur_s(40),
        min_listing_lead: dur_s(30),
    };
    let mut g = grid(cal);
    g.window = dur_s(30);
    g.strikes.refresh_interval = Some(cal.day);
    g.strikes.count = 8;
    g
}

/// The run: the listing at `t0`, then every second the fundamental, the
/// index and the fixings, and at each expiry instant the settlement and the
/// lifecycle input, and at other refresh instants the lifecycle input. The
/// fundamental is `path(s)` at second `s`. Returns the venue and every
/// output, with the instant of each settlement.
fn run(seconds: u64, path: impl Fn(u64) -> Decimal) -> (Venue, Vec<String>, Vec<VenueOutput>) {
    run_with(seconds, path, &[])
}

fn run_with(
    seconds: u64,
    path: impl Fn(u64) -> Decimal,
    orders: &[VenueInput],
) -> (Venue, Vec<String>, Vec<VenueOutput>) {
    let t0 = SimTime(1_000_000 * S);
    run_on(rm3(t0), t0, seconds, path, orders, 120)
}

/// [`run_with`] on `g` from `t0`, with a lifecycle input at every expiry
/// instant and every `refresh_s` seconds after the first one.
fn run_on(
    g: GridListing,
    t0: SimTime,
    seconds: u64,
    path: impl Fn(u64) -> Decimal,
    orders: &[VenueInput],
    refresh_s: u64,
) -> (Venue, Vec<String>, Vec<VenueOutput>) {
    run_full(g, t0, seconds, path, orders, refresh_s, false, Vec::new())
}

/// [`run_on`], with the marks every second when `marks`.
#[allow(clippy::too_many_arguments)]
fn run_full(
    g: GridListing,
    t0: SimTime,
    seconds: u64,
    path: impl Fn(u64) -> Decimal,
    orders: &[VenueInput],
    refresh_s: u64,
    marks: bool,
    carried: Vec<CarryIn>,
) -> (Venue, Vec<String>, Vec<VenueOutput>) {
    let (mut v, mut setter, first) = list_carrying(g, t0, InstrumentId(6), carried);
    let mut log: Vec<String> = first.iter().map(|o| format!("0 {o:?}")).collect();
    let mut all = first;
    let mut seq = 10_u64;
    for s in 1..=seconds {
        let t = SimTime(t0.0 + s * S);
        setter.set(t).unwrap();
        let expiry = s % 120 == 40;
        let mut inputs = vec![
            VenueInput::Fundamental(path(s)),
            VenueInput::Step(VenueStep::Index),
            VenueInput::Step(VenueStep::Fixings),
        ];
        if marks {
            inputs.push(VenueInput::Step(VenueStep::Marks));
        }
        if s == 1 {
            inputs.extend(orders.iter().cloned());
        }
        if expiry {
            inputs.push(VenueInput::Step(VenueStep::Expiry));
        }
        if s >= 40 && (s - 40) % refresh_s == 0 {
            inputs.push(VenueInput::Step(VenueStep::GridLifecycle));
        }
        for input in inputs {
            seq += 1;
            let out = v.apply(Seq(seq), t, &input);
            assert!(!out.iter().any(VenueOutput::is_fatal), "{s}: {out:?}");
            log.extend(out.iter().map(|o| format!("{seq} {o:?}")));
            all.extend(out);
        }
    }
    (v, log, all)
}

fn live(v: &Venue) -> Vec<InstrumentId> {
    let router = v.exchange().exchange().router();
    (0..router.len())
        .map(|i| InstrumentId(u32::try_from(i).unwrap()))
        .filter(|id| {
            router
                .slot(*id)
                .is_some_and(|s| s.status != xynthex_core::router::InstrumentStatus::Expired)
        })
        .collect()
}

#[test]
fn rolls_keep_the_counts_and_the_grid() {
    // Seconds 40, 160, ..., 1240: eleven settlements.
    let (v, _, out) = run(10 * 120 + 50, |_| dec!(1000));
    let rolls: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Roll(r) => Some(r.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(rolls.len(), 11);
    // The first settlement is 2027-12-30 (day 0 of the anchor), a daily.
    assert_eq!(
        xynthex_core::calendar::yyyymmdd(rolls[0].settled),
        "20271230"
    );
    // 2027-12-31 is quarterly: it settles a future and a chain.
    assert_eq!(rolls[1].class, xynthex_core::calendar::Rule::Quarterly);
    assert!(rolls[1].future.is_some());
    let state = v.grid_state().unwrap();
    assert_eq!(state.grid.options.len(), 8);
    assert_eq!(state.grid.futures.len(), 5);
    assert_eq!(state.chains.len(), 8);
    // Live books: what is not expired, and every expired book is released.
    let ids = live(&v);
    let router = v.exchange().exchange().router();
    assert_eq!(router.live_books(), ids.len());
    let futures = ids
        .iter()
        .filter(|id| router.slot(**id).unwrap().spec.spec().kind == InstrumentKind::Future)
        .count();
    assert_eq!(futures, 5);
    // 1 spot + 5 futures + 1 perp + 8 chains of 8 strikes.
    assert_eq!(ids.len(), 7 + 8 * 8 * 2);
    // Expired option expirations left the leaf hierarchy.
    assert_eq!(router.expiration_nodes("XYZ"), 8);
    // No reference state for the released instruments.
    let released: Vec<InstrumentId> = (0..router.len())
        .map(|i| InstrumentId(u32::try_from(i).unwrap()))
        .filter(|id| !ids.contains(id))
        .collect();
    assert!(!released.is_empty());
    for id in &released {
        assert!(matches!(
            router.slot(*id).unwrap().book,
            xynthex_core::router::Book::Released(_)
        ));
    }
}

#[test]
fn ids_after_a_roll_follow_the_listing_order() {
    let (_, _, out) = run(2 * 120 + 50, |_| dec!(1000));
    // The second roll (2027-12-31, quarterly) lists a future, then a chain.
    let mut seen_roll = 0;
    let mut after: Vec<(InstrumentId, InstrumentKind)> = Vec::new();
    for o in &out {
        match o {
            VenueOutput::Roll(_) => {
                seen_roll += 1;
                if seen_roll > 2 {
                    break;
                }
            }
            VenueOutput::Listed(s, _, _) if seen_roll == 2 => {
                after.push((s.spec().id, s.spec().kind));
            }
            _ => {}
        }
    }
    assert_eq!(after[0].1, InstrumentKind::Future);
    assert!(
        after[1..]
            .iter()
            .all(|(_, k)| matches!(k, InstrumentKind::Option { .. }))
    );
    let ids: Vec<u32> = after.iter().map(|(i, _)| i.get()).collect();
    assert!(ids.windows(2).all(|w| w[1] == w[0] + 1));
}

#[test]
fn replay_equals_live_across_rolls() {
    let a = run(3 * 120 + 50, |s| dec!(1000) + Decimal::from(s % 11));
    let b = run(3 * 120 + 50, |s| dec!(1000) + Decimal::from(s % 11));
    assert_eq!(a.1, b.1);
}

#[test]
fn refresh_adds_strikes_and_never_removes() {
    // The index jumps 10 % on day 2; the next refresh widens the chains.
    let path = |s: u64| if s < 2 * 120 { dec!(1000) } else { dec!(1100) };
    let (v, _, out) = run(4 * 120 + 50, path);
    let state = v.grid_state().unwrap();
    assert!(state.refresh_series > 0, "no series added");
    // Every chain is one contiguous run of multiples of d.
    let router = v.exchange().exchange().router();
    for chain in state.chains.values() {
        let mut strikes: Vec<u64> = (0..router.len())
            .filter_map(|i| {
                let s = router.slot(InstrumentId(u32::try_from(i).unwrap()))?;
                let spec = s.spec.spec();
                match spec.kind {
                    InstrumentKind::Option {
                        strike,
                        right: OptionRight::Call,
                    } if spec.dated.unwrap().expiry == chain.expiry => Some(strike),
                    _ => None,
                }
            })
            .collect();
        strikes.sort_unstable();
        assert_eq!(strikes.first(), Some(&chain.lo));
        assert_eq!(strikes.last(), Some(&chain.hi));
        assert!(strikes.windows(2).all(|w| w[1] == w[0] + chain.d));
    }
    // Added series are Listed outputs after their roll's chain, never a
    // release of a live strike.
    let listed = out
        .iter()
        .filter(|o| matches!(o, VenueOutput::Listed(..)))
        .count();
    assert!(listed > 7 + 8 * 8 * 2);
}

#[test]
fn an_order_for_an_expired_instrument_is_rejected() {
    let (mut v, _, _) = run(120 + 50, |_| dec!(1000));
    let router = v.exchange().exchange().router();
    let expired = (0..router.len())
        .map(|i| InstrumentId(u32::try_from(i).unwrap()))
        .find(|id| {
            router.slot(*id).unwrap().status == xynthex_core::router::InstrumentStatus::Expired
        })
        .unwrap();
    let t = SimTime(1_000_000 * S + 200 * S);
    let o = v.apply(
        Seq(1_000_000),
        t,
        &VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
            flags: xynthex_core::orders::OrderFlags::NONE,
            owner: Owner::Agent(AgentId(1)),
            account: MM,
            cl_ord_id: ClOrdId(9),
            instrument: expired,
            side: Side::Buy,
            qty: Lots(1),
            kind: OrderKind::Limit {
                price: Ticks(100),
                tif: Tif::Gtc,
            },
        }))),
    );
    assert!(
        o.iter()
            .any(|x| matches!(x, VenueOutput::Core(CoreOutput::Rejected { .. }))),
        "{o:?}"
    );
}

fn limit(account: AccountId, cl: u64, id: InstrumentId, side: Side, price: u128) -> VenueInput {
    VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: Owner::Agent(AgentId(account.get())),
        account,
        cl_ord_id: ClOrdId(cl),
        instrument: id,
        side,
        qty: Lots(1),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif: Tif::Gtc,
        },
    })))
}

/// ECON 3.10: the counters of a released position move to the closed set,
/// and they equal the journal.
#[test]
fn closed_position_counters_equal_the_journal() {
    use xynthex_core::ledger::{Cause, LedgerAccount, Refs};
    // Id 7 is the lowest call of the first chain (2027-12-30), which
    // settles at second 40. It is traded at its mark, about 30: an option
    // has a price band too (ADR 0027).
    let call = InstrumentId(7);
    let orders = [
        limit(MM, 1, call, Side::Sell, 3_000),
        limit(TAKER, 1, call, Side::Buy, 3_000),
    ];
    let (v, _, out) = run_with(120, |_| dec!(1000), &orders);
    assert!(
        out.iter()
            .any(|o| matches!(o, VenueOutput::Core(CoreOutput::Fill(_)))),
        "no fill"
    );
    let ledger = v.exchange().ledger();
    assert!(ledger.positions().keys().all(|(_, i)| *i != call));
    for account in [MM, TAKER] {
        let closed = ledger.closed_positions().get(&(account, call)).unwrap();
        assert_eq!((closed.q, closed.basis), (0, 0));
        let mut fees = 0_i128;
        for e in ledger.journal() {
            let on_call = matches!(e.refs, Refs::Fill { instrument, .. } if instrument == call);
            let me = LedgerAccount::Participant(account);
            if on_call && e.cause == Cause::Fee && e.debit == me {
                fees += e.amount;
            }
            if on_call && e.cause == Cause::Rebate && e.credit == me {
                fees -= e.amount;
            }
        }
        assert_eq!(closed.fees, fees, "{account:?}");
    }
}

/// ADR 0026: a carried option whose strike is outside its chain's lattice
/// at `t_0` keeps its instrument: the listing lists the strike (call and
/// put) and sets the position on it. A later refresh that reaches the
/// strike lists the strikes around it but not it again, and counts only
/// the series it lists.
#[test]
fn a_carried_strike_is_listed_once_and_kept_through_refresh() {
    let t0 = SimTime(1_000_000 * S);
    let (plain, _, _) = list_at(rm3(t0), t0, InstrumentId(6));
    let chain = *plain.grid_state().unwrap().chains.values().last().unwrap();
    let router = plain.exchange().exchange().router();
    let top = (0..router.len())
        .filter_map(|i| router.slot(InstrumentId(u32::try_from(i).unwrap())))
        .map(|s| s.spec.spec().clone())
        .find(|s| {
            s.kind
                == InstrumentKind::Option {
                    strike: chain.hi,
                    right: OptionRight::Call,
                }
                && s.dated.unwrap().expiry == chain.expiry
        })
        .unwrap();
    let k = chain.hi + chain.d;
    let symbol = top
        .symbol
        .replace(&format!("-{}-C", chain.hi), &format!("-{k}-C"));
    let carried = vec![CarryIn {
        account: TAKER,
        symbol: symbol.clone(),
        q: 3,
        basis: 1_234_000,
    }];
    // The index jumps 10 % on day 2: the next refresh widens the chain
    // past `k`.
    let path = |s: u64| if s < 2 * 120 { dec!(1000) } else { dec!(1100) };
    let (v, _, out) = run_full(rm3(t0), t0, 4 * 120 + 50, path, &[], 120, false, carried);
    let listed: Vec<(InstrumentId, String)> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Listed(s, ..) => Some((s.spec().id, s.spec().symbol.clone())),
            _ => None,
        })
        .collect();
    let ids: Vec<InstrumentId> = listed
        .iter()
        .filter(|(_, s)| *s == symbol)
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(ids.len(), 1, "{symbol} listed {} times", ids.len());
    let put = symbol.replace("-C", "-P");
    assert_eq!(listed.iter().filter(|(_, s)| *s == put).count(), 1);
    let carried: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Carried(p) => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(carried.len(), 1);
    assert_eq!(
        (
            carried[0].account,
            carried[0].instrument,
            carried[0].q,
            carried[0].basis
        ),
        (TAKER, ids[0], 3, 1_234_000)
    );
    let state = v.grid_state().unwrap();
    let after = state.chains[&chain.expiry];
    assert!(after.hi > k, "the refresh did not reach {k}: {after:?}");
    // Every strike of the lattice, `k` among them, is listed once.
    let mut strikes: Vec<u64> = (0..v.exchange().exchange().router().len())
        .filter_map(|i| {
            let s = v
                .exchange()
                .exchange()
                .router()
                .slot(InstrumentId(u32::try_from(i).unwrap()))?;
            let spec = s.spec.spec();
            match spec.kind {
                InstrumentKind::Option {
                    strike,
                    right: OptionRight::Call,
                } if spec.dated.unwrap().expiry == chain.expiry => Some(strike),
                _ => None,
            }
        })
        .collect();
    strikes.sort_unstable();
    assert_eq!(strikes.first(), Some(&after.lo));
    assert_eq!(strikes.last(), Some(&after.hi));
    assert!(strikes.windows(2).all(|w| w[1] == w[0] + after.d));
    // The refresh counts the strikes it listed: every one but those of
    // `t_0`, the lattice's and `k`.
    let at_t0 = (chain.hi - chain.lo) / chain.d + 1 + 1;
    assert_eq!(after.refresh_series, 2 * (strikes.len() as u64 - at_t0));
}

/// ECON 3.10: over a long lifecycle the number of live books stays the
/// same while the index is flat (no refresh adds a strike).
#[test]
fn live_books_stay_constant_without_refresh() {
    let (v, _, out) = run(400 * 120, |_| dec!(1000));
    let rolls = out
        .iter()
        .filter(|o| matches!(o, VenueOutput::Roll(_)))
        .count();
    assert_eq!(rolls, 400);
    assert_eq!(v.grid_state().unwrap().refresh_series, 0);
    assert_eq!(v.exchange().exchange().router().live_books(), 7 + 8 * 8 * 2);
}

/// ECON 3.9 worked example: the 2027-01-29 chain, `d = 25`, 525 to 1500;
/// a refresh at `c = 1088.40` adds 1525, 1550 and 1575, listed as 1525-C,
/// 1525-P, 1550-C, 1550-P, 1575-C, 1575-P; a later `c = 1012.00` adds
/// nothing.
#[test]
fn refresh_follows_the_worked_example() {
    use xynthex_core::listing::{Builder, Chain};
    let real = Calendar::real(SimDuration(8 * 3_600 * S), SimDuration(3_600 * S));
    let jan29 = days_from_civil(2027, 1, 29);
    let mut chain = Chain {
        expiry: real.expiry(jan29).unwrap(),
        day: jan29,
        d: 25,
        lo: 525,
        hi: 1500,
        listed: SimTime(0),
        refresh_series: 0,
    };
    let added = chain.refresh(dec!(1088.40), 40).unwrap();
    assert_eq!(added, [1525, 1550, 1575]);
    assert_eq!((chain.lo, chain.hi, chain.refresh_series), (525, 1575, 6));
    let g = grid(real);
    let mut b = Builder::new(&g, SimTime(9 * 86_400 * S + 8 * 3_600 * S), 700);
    b.strikes(jan29, &added).unwrap();
    let symbols: Vec<(u32, String)> = b
        .finish()
        .iter()
        .map(|(s, _, _)| (s.spec().id.get(), s.spec().symbol.clone()))
        .collect();
    let want = [
        "XYZ-20270129-1525-C",
        "XYZ-20270129-1525-P",
        "XYZ-20270129-1550-C",
        "XYZ-20270129-1550-P",
        "XYZ-20270129-1575-C",
        "XYZ-20270129-1575-P",
    ];
    for (k, (id, sym)) in symbols.iter().enumerate() {
        assert_eq!(*id, 700 + u32::try_from(k).unwrap());
        assert_eq!(sym, want[k]);
    }
    assert!(chain.refresh(dec!(1012.00), 40).unwrap().is_empty());
    assert_eq!((chain.lo, chain.hi, chain.refresh_series), (525, 1575, 6));
}

/// ECON 3.9: refresh skips the chain listed in the same input; each chain
/// keeps its own count, and the counts add up to the total.
#[test]
fn refresh_skips_the_chain_listed_in_the_same_input() {
    let t0 = SimTime(1_000_000 * S);
    // The index jumps 10 % at second 279, just before the roll at 280.
    let path = |s: u64| if s < 279 { dec!(1000) } else { dec!(1100) };
    let (v, _, _) = run_on(rm3(t0), t0, 285, path, &[], 120);
    let state = v.grid_state().unwrap();
    let at = SimTime(t0.0 + 280 * S);
    let new = state.chains.values().find(|c| c.listed == at).unwrap();
    assert_eq!(new.refresh_series, 0, "the new chain was refreshed");
    assert!(
        state
            .chains
            .values()
            .any(|c| c.listed < at && c.refresh_series > 0)
    );
    let sum: u64 = state.chains.values().map(|c| c.refresh_series).sum();
    assert_eq!(sum, state.refresh_series);
}

/// ECON 3.9: refresh skips a chain inside `min_listing_lead` of its
/// expiry. With refresh every 30 s, the instant 370 s is 30 s before the
/// expiry at 400 s; the index jumps at 361 s, so 370 s is the first refresh
/// after the jump, and every chain but the one expiring at 400 s gains
/// strikes there.
#[test]
fn refresh_skips_a_chain_inside_the_lead() {
    let t0 = SimTime(1_000_000 * S);
    let mut g = rm3(t0);
    g.strikes.refresh_interval = Some(dur_s(30));
    let path = |s: u64| if s < 361 { dec!(1000) } else { dec!(1100) };
    let (v, _, _) = run_on(g, t0, 375, path, &[], 30);
    let state = v.grid_state().unwrap();
    let inside = SimTime(t0.0 + 400 * S);
    for chain in state.chains.values() {
        if chain.expiry == inside {
            assert_eq!(
                chain.refresh_series, 0,
                "a chain inside the lead was refreshed"
            );
        } else {
            assert!(
                chain.refresh_series > 0,
                "{:?} was not refreshed",
                chain.expiry
            );
        }
    }
}

/// ECON 6.3 "Rules under rolls", the worked table, on a compressed calendar
/// anchored on 2027-01-01 (the dates and rolls of sections 3.6 and 3.8).
#[test]
fn forward_rules_follow_the_listed_futures() {
    use xynthex_core::reference::ForwardRule;
    use xynthex_core::venue::ForwardEvent;
    let t0 = SimTime(1_000_000 * S);
    let mut g = rm3_from(t0, days_from_civil(2027, 1, 1));
    g.strikes.count = 2;
    let (_, _, out) = run_full(
        g.clone(),
        t0,
        43 * 120,
        |_| dec!(1000),
        &[],
        120,
        true,
        Vec::new(),
    );
    let cal = g.calendar;
    let at = |y, m, d| cal.expiry(days_from_civil(y, m, d)).unwrap();
    let rule = |f: &ForwardEvent| match f.forward.rule {
        ForwardRule::SameExpiry => 1,
        ForwardRule::Interpolated { .. } => 2,
        ForwardRule::Carry { .. } => 3,
    };
    let forwards: Vec<ForwardEvent> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Forward(f) => Some(*f),
            _ => None,
        })
        .collect();
    // Every mark event records its forwards in ascending expiry order,
    // also after a roll has put ids out of expiry order.
    let mut by_t: std::collections::BTreeMap<SimTime, Vec<SimTime>> = Default::default();
    for f in &forwards {
        by_t.entry(f.t).or_default().push(f.expiry);
    }
    assert!(by_t.values().all(|e| e.windows(2).all(|w| w[0] < w[1])));
    let rules_of = |expiry: SimTime| -> Vec<(SimTime, u8)> {
        forwards
            .iter()
            .filter(|f| f.expiry == expiry)
            .map(|f| (f.t, rule(f)))
            .collect()
    };
    // 2027-01-29: rule 1 from the first mark, its future listed at t_0.
    let jan29 = rules_of(at(2027, 1, 29));
    assert!(jan29.iter().all(|(_, r)| *r == 1));
    // 2027-01-02: rule 2, before and after 2027-01-01 settles.
    let jan02 = rules_of(at(2027, 1, 2));
    assert!(!jan02.is_empty() && jan02.iter().all(|(_, r)| *r == 2));
    // 2027-02-26: rule 2 until the future is listed at 2027-01-15T(n);
    // the mark event of that instant keeps rule 2, then rule 1.
    let listed = at(2027, 1, 15);
    let feb26 = rules_of(at(2027, 2, 26));
    assert!(
        feb26
            .iter()
            .filter(|(t, _)| *t <= listed)
            .all(|(_, r)| *r == 2)
    );
    assert!(
        feb26
            .iter()
            .filter(|(t, _)| *t > listed)
            .all(|(_, r)| *r == 1)
    );
    assert!(feb26.iter().any(|(t, _)| *t == listed));
    // 2027-09-24: listed on 2027-01-13 beyond the last future: rule 3,
    // until its future is listed on 2027-02-12, then rule 1.
    let listed = at(2027, 2, 12);
    let sep24 = rules_of(at(2027, 9, 24));
    assert!(sep24.first().is_some_and(|(t, _)| *t > at(2027, 1, 13)));
    assert!(
        sep24
            .iter()
            .filter(|(t, _)| *t <= listed)
            .all(|(_, r)| *r == 3)
    );
    assert!(
        sep24
            .iter()
            .filter(|(t, _)| *t > listed)
            .all(|(_, r)| *r == 1)
    );
    assert!(sep24.iter().any(|(t, r)| *t > listed && *r == 1));
}

/// XM8-15a review finding 8 under `grid`: an instrument's triggers are
/// cancelled at its expiry, in the expiry step, with reason `Expired`.
#[test]
fn expiry_cancels_its_triggers_under_grid() {
    use xynthex_core::triggers::{
        PlaceTrigger, TriggerCancelReason, TriggerChild, TriggerCommand, TriggerEvent, TriggerOp,
        TriggerSource,
    };
    // The first instrument that expires, at 40 s.
    let (v, _, _) = run(50, |_| dec!(1000));
    let expired = live_and_expired(&v);
    let place = VenueInput::Trigger(TriggerCommand::Place(PlaceTrigger {
        owner: Owner::Agent(AgentId(1)),
        account: MM,
        cl_ord_id: ClOrdId(900),
        instrument: expired,
        side: Side::Buy,
        qty: Lots(1),
        source: TriggerSource::Mark,
        op: TriggerOp::AtOrAbove,
        level: Ticks(1_000_000_000),
        child: TriggerChild::Market,
        reduce_only: false,
        oco: None,
        leg: None,
    }));
    let (v, _, out) = run_with(50, |_| dec!(1000), &[place]);
    let cancelled: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            VenueOutput::Trigger(TriggerEvent::Cancelled { reason, .. }) => Some(*reason),
            _ => None,
        })
        .collect();
    assert_eq!(cancelled, vec![TriggerCancelReason::Expired]);
    assert!(v.triggers().is_empty());
}

/// The first instrument of `v` that is `Expired`.
fn live_and_expired(v: &Venue) -> InstrumentId {
    let router = v.exchange().exchange().router();
    (0..router.len())
        .map(|i| InstrumentId(u32::try_from(i).unwrap()))
        .find(|id| {
            router.slot(*id).unwrap().status == xynthex_core::router::InstrumentStatus::Expired
        })
        .unwrap()
}

// XM9 M2: the core checkpoint across grid rolls (`docs/design/checkpoint.md`
// 6): grid state, chains, refresh series, settlements, closed positions,
// forward rules and volatility records all cross a cut.

/// The inputs of [`run_full`] with the marks, a trade on the first
/// chain's lowest call (settled at second 40) and a resting bid on the
/// perpetual, second by second.
fn grid_inputs(seconds: u64) -> Vec<(SimTime, VenueInput)> {
    let t0 = SimTime(1_000_000 * S);
    let orders = [
        limit(MM, 1, InstrumentId(7), Side::Sell, 3_000),
        limit(TAKER, 1, InstrumentId(7), Side::Buy, 3_000),
        // A bid inside the perpetual's price band (ADR 0027), which rests:
        // the book has no ask.
        limit(MM, 2, InstrumentId(6), Side::Buy, 99_000),
    ];
    let mut all = Vec::new();
    for s in 1..=seconds {
        let t = SimTime(t0.0 + s * S);
        all.push((
            t,
            VenueInput::Fundamental(dec!(1000) + Decimal::from(s % 7)),
        ));
        all.push((t, VenueInput::Step(VenueStep::Index)));
        all.push((t, VenueInput::Step(VenueStep::Fixings)));
        all.push((t, VenueInput::Step(VenueStep::Marks)));
        if s == 1 {
            all.extend(orders.iter().cloned().map(|o| (t, o)));
        }
        if s % 120 == 40 {
            all.push((t, VenueInput::Step(VenueStep::Expiry)));
        }
        if s >= 40 && (s - 40) % 120 == 0 {
            all.push((t, VenueInput::Step(VenueStep::GridLifecycle)));
        }
    }
    all
}

/// Runs [`grid_inputs`], cut before every instant when `cut`: the venue
/// writes its checkpoint file, a fresh venue is restored from the bytes,
/// and the run goes on with it. Returns the venue and every output.
fn grid_split(seconds: u64, cut: bool) -> (Venue, Vec<Vec<VenueOutput>>, usize) {
    let t0 = SimTime(1_000_000 * S);
    let (mut v, mut setter, _) = list_at(rm3(t0), t0, InstrumentId(6));
    let mut outs = Vec::new();
    let mut cuts = 0;
    let mut last = t0;
    for (n, (t, input)) in grid_inputs(seconds).into_iter().enumerate() {
        if cut && t > last {
            let meta = SegmentMeta {
                t_end: last,
                ..SegmentMeta::default()
            };
            let written = v.checkpoint(meta).unwrap();
            let (file, _) = written.to_file().unwrap();
            let (read, _) = Checkpoint::from_file(&file).unwrap();
            let (fresh, mut fresh_setter) = fresh(rm3(t0), t0, InstrumentId(6));
            fresh_setter.set(last).unwrap();
            let restored = fresh.restore(&read).unwrap();
            assert_eq!(
                state_digest(&restored).unwrap(),
                written.state_digest().unwrap()
            );
            (v, setter) = (restored, fresh_setter);
            cuts += 1;
        }
        last = t;
        setter.set(t).unwrap();
        let out = v.apply(Seq(10 + n as u64), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        outs.push(out);
    }
    (v, outs, cuts)
}

/// Split at every instant across an expiry, a settlement and a grid
/// lifecycle: the same outputs and the same end state as the run without
/// cuts.
#[test]
fn a_checkpoint_at_every_instant_across_rolls_changes_nothing() {
    let (a, live, _) = grid_split(130, false);
    let (b, split, cuts) = grid_split(130, true);
    assert_eq!(cuts, 130);
    assert_eq!(live, split);
    assert_eq!(state_digest(&a).unwrap(), state_digest(&b).unwrap());
    assert!(!a.exchange().ledger().closed_positions().is_empty());
}

/// The second golden checkpoint of schema 1
/// (`tests/fixtures/checkpoint-v1-grid.xc`), the state of
/// [`grid_split`] after an expiry: grid state, chains, settlements, closed
/// positions, forward rules and volatility records. The file must keep
/// decoding and restoring to the state it holds; it is never rewritten.
#[test]
fn the_grid_golden_checkpoint_of_schema_1_decodes_and_restores() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/checkpoint-v1-grid.xc"
    );
    let golden = std::fs::read(path).unwrap();
    let (read, _) = Checkpoint::from_file(&golden).unwrap();
    assert_eq!(read.header.schema, 1);
    let t0 = SimTime(1_000_000 * S);
    let (fresh, mut setter) = fresh(rm3(t0), t0, InstrumentId(6));
    setter.set(read.header.t_end).unwrap();
    let restored = fresh.restore(&read).unwrap();
    assert_eq!(
        restored
            .checkpoint(read_meta(&read))
            .unwrap()
            .to_file()
            .unwrap()
            .0,
        golden,
        "restored, it writes the same file"
    );
    assert!(!restored.exchange().ledger().closed_positions().is_empty());
}

/// This build's writer on the state of the grid fixture: equal bytes on
/// every platform (both CI jobs run it). A deliberate change of the state
/// (a rule) re-records it: the new bytes go to the test target directory.
#[test]
fn the_writer_gives_the_grid_fixture_bytes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/checkpoint-v1-grid.xc"
    );
    let (v, _, _) = grid_split(100, false);
    let t0 = SimTime(1_000_000 * S);
    let meta = SegmentMeta {
        world: WorldId([0x47; 16]),
        segment: 2,
        t_end: SimTime(t0.0 + 100 * S),
        ..SegmentMeta::default()
    };
    let (file, _) = v.checkpoint(meta).unwrap().to_file().unwrap();
    if std::fs::read(path).ok().as_deref() != Some(file.as_slice()) {
        let new = concat!(env!("CARGO_TARGET_TMPDIR"), "/checkpoint-v1-grid.xc");
        std::fs::write(new, &file).unwrap();
        panic!("checkpoint-v1-grid.xc differs: the new bytes are in {new}");
    }
}

/// The meta of a read checkpoint, to write it again.
fn read_meta(c: &Checkpoint) -> SegmentMeta {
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

/// The growth of the ledger section across expiries (`docs/design/checkpoint.md`
/// 5, the frame size projection): prints its size after every settlement.
/// A measurement, not a check.
#[test]
#[ignore = "measurement: docs/design/checkpoint.md 5"]
fn the_ledger_section_grows_by_settlement() {
    use xynthex_core::checkpoint::KIND_LEDGER;
    let t0 = SimTime(1_000_000 * S);
    let (mut v, mut setter, _) = list_at(rm3(t0), t0, InstrumentId(6));
    let inputs = grid_inputs(5 * 120 + 50);
    let mut settled = 0;
    for (n, (t, input)) in inputs.into_iter().enumerate() {
        setter.set(t).unwrap();
        let expiry = matches!(input, VenueInput::Step(VenueStep::Expiry));
        let out = v.apply(Seq(10 + n as u64), t, &input);
        assert!(!out.iter().any(VenueOutput::is_fatal), "{out:?}");
        if expiry {
            settled += 1;
            let ck = v.checkpoint(SegmentMeta::default()).unwrap();
            let ledger = ck
                .sections()
                .iter()
                .find(|(k, _)| *k == KIND_LEDGER)
                .unwrap();
            let l = v.exchange().ledger();
            println!(
                "expiry {settled}: ledger section {} bytes, {} instruments, {} settled, {} closed",
                ledger.1.len(),
                l.instrument_specs_len(),
                l.settled_len(),
                l.closed_positions().len()
            );
        }
    }
}
