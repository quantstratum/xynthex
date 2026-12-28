//! XM2-06b acceptance: option leaves behind the same order flow as linear
//! books (CORE 8.1, 8.3.1), replace (CORE 8.3.2, CORE 9 item 11),
//! self-trade prevention reconciled against the books (CORE 8.3.3, CORE 9
//! item 10), the committed path under random flows (CORE 9 item 9) and the
//! two-phase admission holds. Every scenario runs on a linear book and on
//! an option leaf.

use orderbook_rs::STPMode;
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;
use xynthex_core::exchange::{Admission, CoreInput, Exchange};
use xynthex_core::ledger::Ledger;
use xynthex_core::ledger::fees::{FeeBasis, FeeSchedule};
use xynthex_core::orders::{
    CancelOrder, NewOrder, OrderCommand, OrderEntry, OrderKind, Owner, ReplaceOrder, Side, Tif,
};
use xynthex_core::outputs::{
    AdmissionReject, CancelReason, CoreOutput, LevelDelta, RejectReason, ReplaceReject, Terminal,
};
use xynthex_core::posting::{FillPrices, LedgeredExchange, VenueError};
use xynthex_core::router::{ListingError, Router};
use xynthex_core::{BookClockSetter, SimBookClock};
use xynthex_types::{
    AccountId, AgentId, AssetCode, CashQuantum, ClOrdId, DatedTerms, Decimal, FeeScheduleId,
    InstrumentId, InstrumentKind, InstrumentSpec, Lots, OptionRight, OrderId, Seq, SimDuration,
    SimTime, Ticks, ValidatedSpec,
};

const BOOK: InstrumentId = InstrumentId(0);
/// 2030-03-17T17:46:40Z, a whole millisecond.
const EXPIRY_MS: u64 = 1_900_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    Linear,
    Leaf,
}

const BACKENDS: [Backend; 2] = [Backend::Linear, Backend::Leaf];

fn base_spec(id: u32, kind: InstrumentKind, expiry_ms: Option<u64>) -> InstrumentSpec {
    let dated = expiry_ms.map(|ms| DatedTerms {
        expiry: SimTime::from_millis(ms).unwrap(),
        listing_time: SimTime::from_millis(0).unwrap(),
        settlement_window: SimDuration::from_millis(3_600_000).unwrap(),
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
        lot: Decimal::new(1, 3),
        min_qty: Lots(1),
        max_qty: Lots(1_000_000),
        fee_schedule: FeeScheduleId(0),
        dated,
    };
    spec.symbol = spec.canonical_symbol().unwrap();
    spec
}

fn option_spec(id: u32, strike: u64, right: OptionRight, expiry_ms: u64) -> ValidatedSpec {
    base_spec(
        id,
        InstrumentKind::Option { strike, right },
        Some(expiry_ms),
    )
    .validate(CashQuantum::MICRO)
    .unwrap()
}

fn backend_spec(backend: Backend) -> ValidatedSpec {
    match backend {
        Backend::Linear => base_spec(0, InstrumentKind::Spot, None)
            .validate(CashQuantum::MICRO)
            .unwrap(),
        Backend::Leaf => option_spec(0, 50_000, OptionRight::Call, EXPIRY_MS),
    }
}

/// Counts holds and checks that each one is settled exactly once, that a
/// commit comes before any release of its order, and that an order is
/// released once.
#[derive(Debug, Default)]
struct Counting {
    reserved: u64,
    resized: u64,
    committed: u64,
    rolled_back: u64,
    live: BTreeSet<OrderId>,
    released: Vec<OrderId>,
    refuse_resize: bool,
}

#[derive(Debug)]
struct Hold;

impl Admission for Counting {
    type Hold = Hold;

    fn reserve(&mut self, _: &NewOrder, _: Ticks, _: SimTime) -> Result<Hold, AdmissionReject> {
        self.reserved += 1;
        Ok(Hold)
    }

    fn resize(
        &mut self,
        _: &OrderEntry,
        _: Ticks,
        _: Lots,
        _: SimTime,
    ) -> Result<Hold, AdmissionReject> {
        if self.refuse_resize {
            return Err(AdmissionReject::RateLimited);
        }
        self.resized += 1;
        Ok(Hold)
    }

    fn commit(&mut self, _: Hold, entry: &OrderEntry) {
        self.committed += 1;
        self.live.insert(entry.id);
    }

    fn rollback(&mut self, _: Hold) {
        self.rolled_back += 1;
    }

    fn released(&mut self, entry: &OrderEntry) {
        assert!(
            self.live.remove(&entry.id),
            "{} released without a live commit",
            entry.id
        );
        self.released.push(entry.id);
    }
}

impl Counting {
    fn balanced(&self) -> bool {
        self.reserved + self.resized == self.committed + self.rolled_back
    }
}

struct Venue {
    ex: Exchange<Counting>,
    setter: BookClockSetter,
    seq: u64,
}

fn venue(backend: Backend, stp: STPMode) -> Venue {
    let (clock, setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(7), true);
    router.list(backend_spec(backend), Ticks(5), stp).unwrap();
    Venue {
        ex: Exchange::new(router, Counting::default()),
        setter,
        seq: 0,
    }
}

const fn agent(n: u32) -> Owner {
    Owner::Agent(AgentId(n))
}

/// A limit order of agent `owner`, trading for account `owner`.
fn limit(owner: u32, cl: u64, side: Side, price: u128, qty: u64, tif: Tif) -> OrderCommand {
    OrderCommand::New(NewOrder {
        flags: xynthex_core::orders::OrderFlags::NONE,
        owner: agent(owner),
        account: AccountId(owner),
        cl_ord_id: ClOrdId(cl),
        instrument: BOOK,
        side,
        qty: Lots(qty),
        kind: OrderKind::Limit {
            price: Ticks(price),
            tif,
        },
    })
}

fn gtc(owner: u32, cl: u64, side: Side, price: u128, qty: u64) -> OrderCommand {
    limit(owner, cl, side, price, qty, Tif::Gtc)
}

fn replace(owner: u32, order: u64, price: u128, qty: u64) -> OrderCommand {
    OrderCommand::Replace(ReplaceOrder {
        owner: agent(owner),
        order: OrderId(order),
        price: Ticks(price),
        qty: Lots(qty),
    })
}

impl Venue {
    fn send(&mut self, t_ms: u64, command: OrderCommand) -> Vec<CoreOutput> {
        self.seq += 1;
        let t = SimTime::from_millis(t_ms).unwrap();
        self.setter.set(t).unwrap();
        let out = self.ex.apply(Seq(self.seq), t, &CoreInput::Order(command));
        assert!(
            self.ex.admission().balanced(),
            "holds settled exactly once after {command:?}: {:?}",
            self.ex.admission()
        );
        out
    }

    fn level(&self, side: Side, price: u128) -> u64 {
        self.ex
            .router()
            .slot(BOOK)
            .unwrap()
            .book
            .level(side, Ticks(price))
            .0
    }

    /// The table and the book agree on every live order, and the hold
    /// fixture's live set is the table.
    fn check(&self) {
        let book = &self.ex.router().slot(BOOK).unwrap().book;
        let mut ids = BTreeSet::new();
        for entry in self.ex.table().iter() {
            assert_eq!(
                book.order(entry.id),
                Some((entry.limit, entry.leaves)),
                "{}",
                entry.id
            );
            ids.insert(entry.id);
        }
        assert_eq!(ids, self.ex.admission().live);
    }
}

fn done(order: u64, terminal: Terminal) -> CoreOutput {
    CoreOutput::Done {
        order: OrderId(order),
        terminal,
    }
}

fn stp_done(order: u64) -> CoreOutput {
    done(
        order,
        Terminal::Cancelled(CancelReason::SelfTradePrevention),
    )
}

fn level(side: Side, price: u128, qty: u64) -> CoreOutput {
    CoreOutput::Level(LevelDelta {
        instrument: BOOK,
        side,
        price: Ticks(price),
        qty: Lots(qty),
    })
}

/// The makers filled by `out`, in output order.
fn filled_makers(out: &[CoreOutput]) -> Vec<OrderId> {
    out.iter()
        .filter_map(|o| match o {
            CoreOutput::Fill(fill) if fill.liquidity == xynthex_core::outputs::Liquidity::Maker => {
                Some(fill.order)
            }
            _ => None,
        })
        .collect()
}

// ---- Listing ----

#[test]
fn an_option_leaf_takes_the_canonical_symbol_of_its_spec() {
    let (clock, _setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(1), false);
    let cases = [
        (1_u64, OptionRight::Call, EXPIRY_MS),
        (50_000, OptionRight::Put, EXPIRY_MS),
        (u64::MAX, OptionRight::Call, EXPIRY_MS),
        (7, OptionRight::Put, 86_400_000),
    ];
    for (id, &(strike, right, expiry)) in cases.iter().enumerate() {
        let spec = option_spec(u32::try_from(id).unwrap(), strike, right, expiry);
        let symbol = spec.spec().symbol.clone();
        let listed = router.list(spec, Ticks(1), STPMode::None).unwrap();
        let leaf = router.slot(listed).unwrap().book.leaf().unwrap();
        assert_eq!(leaf.symbol(), symbol, "strike units and date match OCOB");
    }
    assert_eq!(
        router
            .slot(InstrumentId(0))
            .unwrap()
            .book
            .leaf()
            .unwrap()
            .symbol(),
        "XYZ-20300317-1-C"
    );
}

#[test]
fn colliding_option_listings_are_refused_before_any_node_exists() {
    let (clock, _setter) = SimBookClock::pair();
    let mut router = Router::new(clock, Uuid::from_u128(1), false);
    router
        .list(
            option_spec(0, 100, OptionRight::Call, EXPIRY_MS),
            Ticks(1),
            STPMode::CancelMaker,
        )
        .unwrap();
    // The same leaf again.
    assert_eq!(
        router.list(
            option_spec(1, 100, OptionRight::Call, EXPIRY_MS),
            Ticks(1),
            STPMode::CancelMaker
        ),
        Err(ListingError::DuplicateLeaf(InstrumentId(1)))
    );
    // Another instant on the same date: the leaves would share symbols.
    assert_eq!(
        router.list(
            option_spec(1, 200, OptionRight::Call, EXPIRY_MS + 3_600_000),
            Ticks(1),
            STPMode::CancelMaker
        ),
        Err(ListingError::SameDayExpiry(InstrumentId(1)))
    );
    // Another STP mode for the same underlying.
    assert_eq!(
        router.list(
            option_spec(1, 200, OptionRight::Call, EXPIRY_MS),
            Ticks(1),
            STPMode::CancelTaker
        ),
        Err(ListingError::StpMismatch(InstrumentId(1)))
    );
    // Nothing was listed by the refusals; other strikes and the put list.
    assert_eq!(router.len(), 1);
    router
        .list(
            option_spec(1, 100, OptionRight::Put, EXPIRY_MS),
            Ticks(1),
            STPMode::CancelMaker,
        )
        .unwrap();
    router
        .list(
            option_spec(2, 200, OptionRight::Call, EXPIRY_MS),
            Ticks(1),
            STPMode::CancelMaker,
        )
        .unwrap();
    assert_eq!(router.len(), 3);
}

#[test]
fn two_runs_of_the_same_inputs_give_the_same_outputs_on_a_leaf() {
    let run = || {
        let mut v = venue(Backend::Leaf, STPMode::CancelTaker);
        let mut all = Vec::new();
        all.extend(v.send(1, gtc(1, 1, Side::Sell, 100, 3)));
        all.extend(v.send(2, gtc(2, 1, Side::Buy, 101, 5)));
        all.extend(v.send(3, replace(2, 2, 99, 1)));
        all
    };
    assert_eq!(run(), run());
}

// ---- Replace (CORE 9 item 11) ----

#[test]
fn a_size_down_keeps_queue_priority() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, gtc(1, 1, Side::Sell, 100, 5));
        v.send(1, gtc(2, 1, Side::Sell, 100, 5));
        assert_eq!(
            v.send(2, replace(1, 1, 100, 3)),
            [
                CoreOutput::Replaced {
                    order: OrderId(1),
                    owner: agent(1),
                    price: Ticks(100),
                    qty: Lots(3)
                },
                level(Side::Sell, 100, 8),
            ],
            "{backend:?}"
        );
        let out = v.send(3, gtc(3, 1, Side::Buy, 100, 3));
        assert_eq!(
            filled_makers(&out),
            [OrderId(1)],
            "{backend:?}: order 1 is still first"
        );
        v.check();
    }
}

#[test]
fn a_size_up_and_a_price_change_go_to_the_back_of_the_queue() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, gtc(1, 1, Side::Sell, 100, 5));
        v.send(1, gtc(2, 1, Side::Sell, 100, 5));
        let out = v.send(2, replace(1, 1, 100, 7));
        assert_eq!(
            out.first(),
            Some(&CoreOutput::Replaced {
                order: OrderId(1),
                owner: agent(1),
                price: Ticks(100),
                qty: Lots(7)
            })
        );
        let out = v.send(3, gtc(3, 1, Side::Buy, 100, 3));
        assert_eq!(
            filled_makers(&out),
            [OrderId(2)],
            "{backend:?}: size up loses priority"
        );

        // A price change and back: order 2 leaves the level, then rejoins it last.
        v.send(4, replace(2, 2, 101, 2));
        v.send(4, replace(2, 2, 100, 2));
        let out = v.send(5, gtc(3, 2, Side::Buy, 100, 9));
        assert_eq!(filled_makers(&out), [OrderId(1), OrderId(2)], "{backend:?}");
        v.check();
    }
}

#[test]
fn a_crossing_replace_fills_on_the_committed_path_with_the_same_id() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, gtc(1, 1, Side::Buy, 100, 4));
        v.send(1, gtc(2, 1, Side::Sell, 102, 3));
        let out = v.send(2, replace(2, 2, 100, 3));
        assert_eq!(
            out[0],
            CoreOutput::Replaced {
                order: OrderId(2),
                owner: agent(2),
                price: Ticks(100),
                qty: Lots(3)
            },
            "{backend:?}"
        );
        assert_eq!(filled_makers(&out), [OrderId(1)]);
        assert!(
            out.contains(&done(2, Terminal::Filled)),
            "{backend:?}: {out:?}"
        );
        assert!(out.contains(&level(Side::Sell, 102, 0)));
        assert!(out.contains(&level(Side::Buy, 100, 1)));
        assert_eq!(v.ex.table().get(OrderId(1)).unwrap().leaves, Lots(1));
        v.check();
    }
}

#[test]
fn a_replace_of_a_partly_filled_order_is_measured_against_its_leaves() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, gtc(1, 1, Side::Sell, 100, 5));
        v.send(2, gtc(2, 1, Side::Buy, 100, 2));
        // 3 open of 5: replacing with 3 at the same price changes nothing.
        assert_eq!(
            v.send(3, replace(1, 1, 100, 3)),
            [CoreOutput::Replaced {
                order: OrderId(1),
                owner: agent(1),
                price: Ticks(100),
                qty: Lots(3)
            }]
        );
        v.send(4, replace(1, 1, 100, 1));
        let entry = *v.ex.table().get(OrderId(1)).unwrap();
        assert_eq!(
            (entry.qty, entry.leaves),
            (Lots(3), Lots(1)),
            "{backend:?}: 2 filled + 1 open"
        );
        assert_eq!(
            v.send(5, replace(1, 1, 100, 0)),
            [CoreOutput::ReplaceRejected {
                owner: agent(1),
                order: OrderId(1),
                reason: ReplaceReject::ZeroQuantity
            }]
        );
        assert_eq!(
            v.send(5, replace(2, 1, 100, 1)),
            [CoreOutput::ReplaceRejected {
                owner: agent(2),
                order: OrderId(1),
                reason: ReplaceReject::NotOwner
            }]
        );
        v.check();
    }
}

#[test]
fn a_refused_resize_changes_nothing_and_a_refused_re_add_cancels_the_order() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::CancelTaker);
        v.send(1, gtc(1, 1, Side::Sell, 101, 2));
        v.send(1, gtc(1, 2, Side::Buy, 99, 2));
        // Moved into its own sell with nothing else to match: CancelTaker
        // refuses the re-added order before any fill.
        let out = v.send(2, replace(1, 2, 101, 2));
        assert_eq!(
            out,
            [
                CoreOutput::ReplaceRejected {
                    owner: agent(1),
                    order: OrderId(2),
                    reason: ReplaceReject::Book(RejectReason::Book(
                        orderbook_rs::RejectReason::SelfTradePrevention
                    ))
                },
                done(2, Terminal::Cancelled(CancelReason::ReplaceRejected)),
                level(Side::Buy, 99, 0),
            ],
            "{backend:?}"
        );
        assert_eq!(v.ex.admission().released, [OrderId(2)]);
        assert_eq!(v.ex.admission().rolled_back, 1);
        v.check();
    }
}

// ---- Self-trade prevention (CORE 9 item 10) ----

#[test]
fn cancel_maker_with_only_own_makers_cancels_them_without_trades() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::CancelMaker);
        v.send(1, gtc(1, 1, Side::Sell, 100, 2));
        v.send(1, gtc(1, 2, Side::Sell, 101, 2));
        let out = v.send(2, limit(1, 3, Side::Buy, 101, 3, Tif::Ioc));
        let stp: Vec<_> = out
            .iter()
            .filter(|o| {
                matches!(
                    o,
                    CoreOutput::Done {
                        terminal: Terminal::Cancelled(CancelReason::SelfTradePrevention),
                        ..
                    }
                )
            })
            .cloned()
            .collect();
        assert_eq!(stp, [stp_done(1), stp_done(2)], "{backend:?}: {out:?}");
        assert!(!out.iter().any(|o| matches!(o, CoreOutput::Fill(_))));
        assert_eq!((v.level(Side::Sell, 100), v.level(Side::Sell, 101)), (0, 0));
        assert!(
            out.contains(&level(Side::Sell, 100, 0)) && out.contains(&level(Side::Sell, 101, 0))
        );
        assert_eq!(v.ex.admission().released, [OrderId(1), OrderId(2)]);
        v.check();
    }
}

#[test]
fn cancel_both_rejects_the_taker_and_cancels_the_own_maker() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::CancelBoth);
        v.send(1, gtc(1, 1, Side::Sell, 100, 2));
        let out = v.send(2, gtc(1, 2, Side::Buy, 100, 2));
        assert_eq!(out.len(), 3, "{backend:?}: {out:?}");
        assert!(
            matches!(out[0], CoreOutput::Rejected { .. }),
            "{backend:?}: {out:?}"
        );
        assert_eq!(out[1..], [stp_done(1), level(Side::Sell, 100, 0)]);
        assert!(v.ex.table().is_empty());
        v.check();
    }
}

#[test]
fn own_makers_before_and_after_foreign_ones_are_cancelled_and_foreign_ones_fill() {
    for backend in BACKENDS {
        for mode in [STPMode::CancelMaker, STPMode::CancelBoth] {
            let mut v = venue(backend, mode);
            v.send(1, gtc(1, 1, Side::Sell, 100, 1)); // own, ahead
            v.send(1, gtc(2, 1, Side::Sell, 100, 1)); // foreign
            v.send(1, gtc(1, 2, Side::Sell, 100, 1)); // own, behind
            v.send(1, gtc(2, 2, Side::Sell, 101, 1)); // foreign, next level
            v.send(1, gtc(1, 3, Side::Sell, 101, 1)); // own, next level
            let out = v.send(2, limit(1, 4, Side::Buy, 101, 2, Tif::Ioc));
            let fills = filled_makers(&out);
            let cancelled: Vec<_> = out
                .iter()
                .filter_map(|o| match o {
                    CoreOutput::Done {
                        order,
                        terminal: Terminal::Cancelled(CancelReason::SelfTradePrevention),
                    } => Some(*order),
                    _ => None,
                })
                .collect();
            // Every own maker the sweep met is cancelled once, in OrderId
            // order; foreign makers fill. CancelBoth also stops the taker.
            assert!(
                fills.iter().all(|id| [OrderId(2), OrderId(4)].contains(id)),
                "{backend:?} {mode:?}: {out:?}"
            );
            assert!(cancelled.windows(2).all(|w| w[0] < w[1]), "{out:?}");
            assert!(
                cancelled.contains(&OrderId(1)),
                "{backend:?} {mode:?}: {out:?}"
            );
            assert_eq!(
                cancelled.iter().collect::<BTreeSet<_>>().len(),
                cancelled.len()
            );
            for id in &cancelled {
                assert!(v.ex.table().get(*id).is_none());
            }
            v.check();
        }
    }
}

// ---- The committed path under random flows (CORE 9 item 9) ----

#[derive(Debug, Clone)]
enum Cmd {
    Limit {
        owner: u32,
        buy: bool,
        price: u128,
        qty: u64,
        tif: u8,
    },
    Market {
        owner: u32,
        buy: bool,
        qty: u64,
    },
    Cancel {
        pick: usize,
    },
    Replace {
        pick: usize,
        price: u128,
        qty: u64,
    },
}

fn cmd() -> impl Strategy<Value = Cmd> {
    prop_oneof![
        6 => (0..3_u32, any::<bool>(), 96..105_u128, 1..6_u64, 0..3_u8)
            .prop_map(|(owner, buy, price, qty, tif)| Cmd::Limit { owner, buy, price, qty, tif }),
        2 => (0..3_u32, any::<bool>(), 1..8_u64)
            .prop_map(|(owner, buy, qty)| Cmd::Market { owner, buy, qty }),
        1 => any::<usize>().prop_map(|pick| Cmd::Cancel { pick }),
        3 => (any::<usize>(), 96..105_u128, 1..6_u64)
            .prop_map(|(pick, price, qty)| Cmd::Replace { pick, price, qty }),
    ]
}

fn backend() -> impl Strategy<Value = Backend> {
    prop_oneof![Just(Backend::Linear), Just(Backend::Leaf)]
}

fn stp_mode() -> impl Strategy<Value = STPMode> {
    prop_oneof![
        Just(STPMode::None),
        Just(STPMode::CancelTaker),
        Just(STPMode::CancelMaker),
        Just(STPMode::CancelBoth)
    ]
}

/// `command`, showing a part of itself when it can and its client id is
/// even (ADR 0031).
fn half_icebergs(mut command: OrderCommand) -> OrderCommand {
    if let OrderCommand::New(order) = &mut command
        && let OrderKind::Limit { tif: Tif::Gtc, .. } = order.kind
        && order.cl_ord_id.0.is_multiple_of(2)
    {
        order.flags.display = Some(Lots(1 + order.qty.0 / 3));
    }
    command
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]
    #[test]
    fn every_committed_trade_shows_once_and_the_books_match_the_table(
        backend in backend(),
        stp in stp_mode(),
        cmds in prop::collection::vec(cmd(), 1..50),
    ) {
        let mut v = venue(backend, stp);
        let mut cl = 0_u64;
        let mut trades = BTreeSet::new();
        // Filled quantity per order, from the fill legs.
        let mut filled = BTreeMap::<OrderId, u64>::new();
        for (n, c) in cmds.into_iter().enumerate() {
            cl += 1;
            let t = u64::try_from(n).unwrap();
            let live: Vec<OrderEntry> = v.ex.table().iter().copied().collect();
            let command = match c {
                Cmd::Limit { owner, buy, price, qty, tif } => {
                    let side = if buy { Side::Buy } else { Side::Sell };
                    let tif = [Tif::Gtc, Tif::Ioc, Tif::Fok][usize::from(tif)];
                    half_icebergs(limit(owner, cl, side, price, qty, tif))
                }
                Cmd::Market { owner, buy, qty } => OrderCommand::New(NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: agent(owner),
                    account: AccountId(owner),
                    cl_ord_id: ClOrdId(cl),
                    instrument: BOOK,
                    side: if buy { Side::Buy } else { Side::Sell },
                    qty: Lots(qty),
                    kind: OrderKind::Market,
                }),
                Cmd::Cancel { pick } => {
                    if live.is_empty() { continue; }
                    let entry = live[pick % live.len()];
                    OrderCommand::Cancel(CancelOrder { owner: entry.owner, order: entry.id })
                }
                Cmd::Replace { pick, price, qty } => {
                    if live.is_empty() { continue; }
                    let entry = live[pick % live.len()];
                    OrderCommand::Replace(ReplaceOrder {
                        owner: entry.owner,
                        order: entry.id,
                        price: Ticks(price),
                        qty: Lots(qty),
                    })
                }
            };
            let out = v.send(t, command);
            prop_assert!(!out.iter().any(CoreOutput::is_fatal), "{:?}", out);
            let mut legs = 0_usize;
            for o in &out {
                match o {
                    CoreOutput::Trade(trade) => {
                        prop_assert!(trades.insert(trade.id), "trade {} twice", trade.id);
                    }
                    CoreOutput::Fill(fill) => {
                        legs += 1;
                        *filled.entry(fill.order).or_default() += fill.qty.0;
                    }
                    // Every L2 delta is the book after the input.
                    CoreOutput::Level(delta) => {
                        prop_assert_eq!(v.level(delta.side, delta.price.0), delta.qty.0);
                    }
                    _ => {}
                }
            }
            let trade_count = out.iter().filter(|o| matches!(o, CoreOutput::Trade(_))).count();
            prop_assert_eq!(legs, 2 * trade_count);
            v.check();
            for entry in v.ex.table().iter() {
                let got = filled.get(&entry.id).copied().unwrap_or(0);
                prop_assert_eq!(entry.qty.0 - entry.leaves.0, got, "filled of {}", entry.id);
            }
        }
    }
}

/// The ledger of the single-book venue, for accounts 0 to 2.
fn ledger_for(backend: Backend) -> Ledger {
    let (spec, fees) = match backend {
        Backend::Linear => (
            backend_spec(backend),
            FeeSchedule {
                maker_bps: Decimal::new(-1, 0),
                taker_bps: Decimal::new(5, 0),
                basis: FeeBasis::Notional,
            },
        ),
        Backend::Leaf => (
            backend_spec(backend),
            FeeSchedule {
                maker_bps: Decimal::new(3, 0),
                taker_bps: Decimal::new(3, 0),
                basis: FeeBasis::UnderlyingCapped {
                    cap: Decimal::new(125, 3),
                },
            },
        ),
    };
    let accounts = [AccountId(0), AccountId(1), AccountId(2)];
    Ledger::new(CashQuantum::MICRO, &accounts, vec![(spec, fees)]).unwrap()
}

const PRICES: FillPrices = FillPrices {
    index: Decimal::ONE_HUNDRED,
    mark: None,
};

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// CORE 9 item 9, XM2-07c: on both backends the ledger reconciles to
    /// zero after every input, each trade posts once, and postings sit
    /// between the trades and the L2 deltas. STP is on, as a self-trade is
    /// refused by the ledger (see the test below).
    #[test]
    fn the_ledger_reconciles_after_every_input_on_both_backends(
        backend in backend(),
        stp in prop_oneof![
            Just(STPMode::CancelTaker),
            Just(STPMode::CancelMaker),
            Just(STPMode::CancelBoth)
        ],
        cmds in prop::collection::vec(cmd(), 1..50),
    ) {
        let Venue { ex, mut setter, .. } = venue(backend, stp);
        let mut v = LedgeredExchange::new(ex, ledger_for(backend)).unwrap();
        let mut posted = BTreeSet::new();
        for (n, c) in cmds.into_iter().enumerate() {
            let t = u64::try_from(n).unwrap();
            let cl = t + 1;
            let live: Vec<OrderEntry> = v.exchange().table().iter().copied().collect();
            let command = match c {
                Cmd::Limit { owner, buy, price, qty, tif } => {
                    let side = if buy { Side::Buy } else { Side::Sell };
                    half_icebergs(limit(owner, cl, side, price, qty, [Tif::Gtc, Tif::Ioc, Tif::Fok][usize::from(tif)]))
                }
                Cmd::Market { owner, buy, qty } => OrderCommand::New(NewOrder {
                    flags: xynthex_core::orders::OrderFlags::NONE,
                    owner: agent(owner),
                    account: AccountId(owner),
                    cl_ord_id: ClOrdId(cl),
                    instrument: BOOK,
                    side: if buy { Side::Buy } else { Side::Sell },
                    qty: Lots(qty),
                    kind: OrderKind::Market,
                }),
                Cmd::Cancel { pick } => {
                    if live.is_empty() { continue; }
                    let entry = live[pick % live.len()];
                    OrderCommand::Cancel(CancelOrder { owner: entry.owner, order: entry.id })
                }
                Cmd::Replace { pick, price, qty } => {
                    if live.is_empty() { continue; }
                    let entry = live[pick % live.len()];
                    OrderCommand::Replace(ReplaceOrder {
                        owner: entry.owner,
                        order: entry.id,
                        price: Ticks(price),
                        qty: Lots(qty),
                    })
                }
            };
            let at = SimTime::from_millis(t).unwrap();
            setter.set(at).unwrap();
            let out = v.apply(Seq(t + 1), at, &CoreInput::Order(command), |_| PRICES);
            prop_assert!(!out.iter().any(CoreOutput::is_fatal), "{:?}", out);
            v.ledger().check_zero_sum().unwrap();
            let kind = |o: &CoreOutput| match o {
                CoreOutput::Trade(_) => 1,
                CoreOutput::Posting(_) => 2,
                CoreOutput::Level(_) => 3,
                _ => 0,
            };
            let last_trade = out.iter().rposition(|o| kind(o) == 1);
            let first_posting = out.iter().position(|o| kind(o) == 2);
            let last_posting = out.iter().rposition(|o| kind(o) == 2);
            let first_level = out.iter().position(|o| kind(o) == 3);
            if let Some(trade) = last_trade {
                prop_assert!(first_posting.unwrap() > trade);
                if let Some(level) = first_level {
                    prop_assert!(last_posting.unwrap() < level);
                }
            }
            for o in &out {
                if let CoreOutput::Trade(trade) = o {
                    prop_assert!(posted.insert(trade.id));
                }
            }
        }
    }
}

#[test]
fn stp_off_is_refused_before_any_matching() {
    for backend in BACKENDS {
        let Venue { ex, .. } = venue(backend, STPMode::None);
        assert!(matches!(
            LedgeredExchange::new(ex, ledger_for(backend)),
            Err(VenueError::StpOff(BOOK))
        ));

        let (clock, _setter) = SimBookClock::pair();
        let router = Router::new(clock, Uuid::from_u128(7), true);
        let empty = Exchange::new(router, Counting::default());
        let mut v = LedgeredExchange::new(empty, ledger_for(backend)).unwrap();
        assert!(matches!(
            v.list(backend_spec(backend), Ticks(5), STPMode::None),
            Err(VenueError::StpOff(BOOK))
        ));
        assert_eq!(v.exchange().router().len(), 0);
        v.list(backend_spec(backend), Ticks(5), STPMode::CancelTaker)
            .unwrap();
    }
}

/// An order of agent `owner` that shows `display` lots at a time.
fn iceberg(owner: u32, cl: u64, price: u128, qty: u64, display: u64, tif: Tif) -> OrderCommand {
    let OrderCommand::New(mut order) = limit(owner, cl, Side::Sell, price, qty, tif) else {
        unreachable!("a new order")
    };
    order.flags.display = Some(Lots(display));
    OrderCommand::New(order)
}

/// The fills of `out` on the maker's side: order, lots, lots left.
fn makers(out: &[CoreOutput]) -> Vec<(u64, u64, u64)> {
    out.iter()
        .filter_map(|o| match o {
            CoreOutput::Fill(f) if f.liquidity == xynthex_core::outputs::Liquidity::Maker => {
                Some((f.order.0, f.qty.0, f.leaves.0))
            }
            _ => None,
        })
        .collect()
}

fn shown(out: &[CoreOutput]) -> Vec<(u128, u64)> {
    out.iter()
        .filter_map(|o| match o {
            CoreOutput::Level(l) => Some((l.price.0, l.qty.0)),
            _ => None,
        })
        .collect()
}

/// ADR 0031: an iceberg order shows its display quantity at a time, each
/// refill is of that quantity whatever the last fill left of it, and it goes
/// to the back of its level.
#[test]
fn an_iceberg_shows_its_display_and_refills_at_the_back() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        let out = v.send(1, iceberg(1, 1, 100, 30, 10, Tif::Gtc));
        assert_eq!(shown(&out), [(100, 10)], "{backend:?}: 20 are hidden");
        let out = v.send(2, gtc(2, 1, Side::Sell, 100, 10));
        assert_eq!(shown(&out), [(100, 20)]);

        // Part of what shows: no refill yet.
        let out = v.send(3, limit(3, 1, Side::Buy, 100, 4, Tif::Ioc));
        assert_eq!(makers(&out), [(1, 4, 26)]);
        assert_eq!(shown(&out), [(100, 16)]);

        // The rest of the tranche, then the order behind it; the refill is
        // of 10, not of the 6 that were left.
        let out = v.send(4, limit(3, 2, Side::Buy, 100, 6, Tif::Ioc));
        assert_eq!(makers(&out), [(1, 6, 20)]);
        assert_eq!(shown(&out), [(100, 20)], "{backend:?}: a full refill");
        let out = v.send(5, limit(3, 3, Side::Buy, 100, 5, Tif::Ioc));
        assert_eq!(makers(&out), [(2, 5, 5)], "{backend:?}: behind order 2");

        // One order takes the hidden tranches too.
        let out = v.send(6, limit(3, 4, Side::Buy, 100, 25, Tif::Ioc));
        assert_eq!(makers(&out), [(2, 5, 0), (1, 10, 10), (1, 10, 0)]);
        assert_eq!(shown(&out), [(100, 0)]);
        assert!(v.ex.table().is_empty(), "{backend:?}");
    }
}

/// ADR 0031: what an iceberg order may show.
#[test]
fn an_iceberg_that_may_not_be_is_refused() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        for (cl, qty, display, tif, taken) in [
            (1, 10, 0, Tif::Gtc, false),
            (2, 10, 11, Tif::Gtc, false),
            (3, 1_001, 10, Tif::Gtc, false),
            (4, 10, 5, Tif::Ioc, false),
            (5, 10, 5, Tif::Fok, false),
            (6, 1_000, 10, Tif::Gtc, true),
            (7, 10, 10, Tif::Gtc, true),
        ] {
            let out = v.send(cl, iceberg(1, cl, 100, qty, display, tif));
            let refused = matches!(
                out[..],
                [CoreOutput::Rejected {
                    reason: RejectReason::DisplayQuantity,
                    ..
                }]
            );
            assert_eq!(
                !refused, taken,
                "{backend:?} {qty} showing {display} {tif:?}"
            );
        }
        let OrderCommand::New(mut market) = iceberg(1, 8, 100, 10, 5, Tif::Gtc) else {
            unreachable!("a new order")
        };
        market.kind = OrderKind::Market;
        v.send(8, gtc(2, 1, Side::Buy, 90, 10));
        let out = v.send(8, OrderCommand::New(market));
        assert!(matches!(
            out[..],
            [CoreOutput::Rejected {
                reason: RejectReason::DisplayQuantity,
                ..
            }]
        ));
    }
}

/// ADR 0031: a replace of an iceberg order keeps what it shows and loses
/// its place, a smaller quantity too; one that changes nothing keeps it.
#[test]
fn a_replaced_iceberg_keeps_its_display() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, iceberg(1, 1, 100, 30, 10, Tif::Gtc));
        v.send(2, gtc(2, 1, Side::Sell, 100, 10));
        v.send(3, replace(1, 1, 100, 30));
        let out = v.send(4, limit(3, 1, Side::Buy, 100, 1, Tif::Ioc));
        assert_eq!(makers(&out), [(1, 1, 29)], "{backend:?}: still first");
        let out = v.send(5, replace(1, 1, 100, 25));
        assert_eq!(shown(&out), [(100, 20)], "{backend:?}: shows 10 again");
        let out = v.send(6, limit(3, 2, Side::Buy, 100, 11, Tif::Ioc));
        assert_eq!(makers(&out), [(2, 10, 0), (1, 1, 24)]);
        let out = v.send(7, replace(1, 1, 101, 1_001));
        assert!(matches!(
            out[..],
            [CoreOutput::ReplaceRejected {
                reason: ReplaceReject::DisplayQuantity,
                ..
            }]
        ));
        let out = v.send(8, replace(1, 1, 101, 1_000));
        assert_eq!(shown(&out), [(100, 0), (101, 10)]);
    }
}

/// ADR 0031: an iceberg order that trades on entry rests with the rest of
/// its quantity, and shows no more than its display quantity of it.
#[test]
fn an_iceberg_that_trades_on_entry_rests_with_the_rest() {
    for backend in BACKENDS {
        for (against, rests) in [(4_u64, 26_u64), (10, 20), (15, 15), (25, 5)] {
            let mut v = venue(backend, STPMode::None);
            v.send(1, gtc(2, 1, Side::Buy, 100, against));
            let out = v.send(2, iceberg(1, 1, 100, 30, 10, Tif::Gtc));
            let left = v.ex.table().get(OrderId(2)).map(|e| e.leaves.0);
            assert_eq!(left, Some(rests), "{backend:?} against {against}");
            let level = shown(&out);
            let Some((100, qty)) = level.last().copied() else {
                panic!("{backend:?}: {level:?}")
            };
            assert!(
                (1..=10).contains(&qty),
                "{backend:?} against {against}: {qty}"
            );
        }
    }
}

/// ADR 0031: the average price of a market order, which the marks use, is
/// that of the levels as they show.
#[test]
fn the_impact_price_does_not_count_what_is_hidden() {
    for backend in BACKENDS {
        let mut v = venue(backend, STPMode::None);
        v.send(1, iceberg(1, 1, 100, 30, 10, Tif::Gtc));
        v.send(2, gtc(2, 1, Side::Sell, 110, 10));
        let book = &v.ex.router().slot(BOOK).unwrap().book;
        let at = |qty| book.impact_ticks(Side::Buy, Lots(qty)).unwrap();
        assert_eq!(at(10), Some(Decimal::from(100)), "{backend:?}");
        assert_eq!(at(20), Some(Decimal::from(105)), "{backend:?}");
        assert_eq!(at(21), None, "{backend:?}: 20 show");
    }
}
