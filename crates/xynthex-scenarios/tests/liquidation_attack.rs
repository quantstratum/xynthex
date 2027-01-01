//! QA P70 in small: one user with two accounts pushes a book for a few
//! seconds and buys, with the second account, what the venue is forced to
//! sell for others (ADR 0014 section 4.2, amendment of 2027-01-01).
//!
//! The attack: a far bid rests 4.6 % below the market, the first account
//! sells every other bid away, the index follows the flow (ADR 0017), and
//! the accounts at the edge of their maintenance margin are liquidated into
//! the only bid left. The index then returns. Under a slippage cap of 5 %
//! the far bid takes the victims' positions; under the live cap of 1 % it
//! takes nothing and the attacker is left with the cost of the push.
//!
//! The inputs are written by hand, as in `sessions.rs`, so the index path is
//! given and not simulated: the test holds the rule of the core with the
//! live parameters, not the economics of the whole market, which ADR 0014
//! reports from runs of the live preset.

use xynthex_core::exchange::CoreInput;
use xynthex_core::liquidation::LiquidationParams;
use xynthex_core::orders::{NewOrder, OrderCommand, OrderFlags, OrderKind, Owner, Side, Tif};
use xynthex_core::scenario_margin::MarginRule;
use xynthex_core::sessions::{ExternalAccount, SessionOpen};
use xynthex_core::venue::{AccountAdjust, Venue, VenueInput, VenueStep};
use xynthex_driver::scheduler::OrderKey;
use xynthex_scenarios::rfull::{LIVE_FUND, LIVE_LIQUIDATION};
use xynthex_scenarios::rm2::{Recorded, Rm2Config, listings, replay_venue};
use xynthex_types::{
    AccountId, BaseQ, CashQ, ClOrdId, Decimal, FeedId, InstrumentId, Lots, SessionId, SimDuration,
    SimTime, Ticks,
};

const PERP: InstrumentId = InstrumentId(1);
/// The call of the only strike.
const CALL: InstrumentId = InstrumentId(3);
/// Sells the book away.
const PUSHER: u32 = 100;
/// Rests the far bid.
const COLLECTOR: u32 = 101;
/// The honest quotes.
const MAKER: u32 = 102;
/// The accounts at the edge of their maintenance margin.
const VICTIMS: [u32; 2] = [103, 104];
/// The lots of each victim.
const HELD: u64 = 10_000;
/// 10,000,000 USDC, far from any limit here.
const CASH: i128 = 10_000_000_000_000;

fn config(max_slippage: Decimal) -> Rm2Config {
    let m = |n: u64| SimDuration::from_millis(n * 60_000).expect("minutes");
    let mut cfg = Rm2Config::short(7);
    cfg.duration = m(3);
    cfg.expiry = m(2);
    cfg.funding = m(1);
    cfg.strikes = vec![100];
    cfg.margin_rule = MarginRule::M2V4;
    cfg.liquidation = Some(LiquidationParams {
        max_slippage,
        ..LIVE_LIQUIDATION
    });
    cfg.fund = Some(LIVE_FUND);
    cfg.external = (PUSHER..=VICTIMS[1])
        .map(|a| ExternalAccount {
            account: AccountId(a),
            cash: CashQ(CASH),
            base: BaseQ(0),
            inbound_latency_ns: 0,
            max_sessions: 1,
            cancel_on_disconnect: true,
            feed: FeedId(1),
        })
        .collect();
    cfg
}

/// A tape written by hand.
#[derive(Default)]
struct Tape(Vec<Recorded>);

impl Tape {
    fn push(&mut self, sec: u64, class: u8, sub: u8, input: VenueInput) {
        let seq = self.0.len() as u64 + 1;
        self.0.push(Recorded {
            seq,
            key: OrderKey {
                t: SimTime(sec * 1_000_000_000),
                class,
                sub,
                ins: seq,
            },
            input,
        });
    }

    /// A limit order of `account`, whose session is the one it opened.
    fn order(&mut self, sec: u64, account: u32, side: Side, qty: u64, price: u128, tif: Tif) {
        self.order_on(PERP, sec, account, side, qty, price, tif);
    }

    #[expect(clippy::too_many_arguments, reason = "the terms of an order")]
    fn order_on(
        &mut self,
        instrument: InstrumentId,
        sec: u64,
        account: u32,
        side: Side,
        qty: u64,
        price: u128,
        tif: Tif,
    ) {
        let cl_ord_id = ClOrdId(self.0.len() as u64 + 1);
        self.push(
            sec,
            3,
            0,
            VenueInput::Order(CoreInput::Order(OrderCommand::New(NewOrder {
                flags: OrderFlags::NONE,
                owner: Owner::Session(SessionId(account - PUSHER + 1)),
                account: AccountId(account),
                cl_ord_id,
                instrument,
                side,
                qty: Lots(qty),
                kind: OrderKind::Limit {
                    price: Ticks(price),
                    tif,
                },
            }))),
        );
    }

    /// The index at `sec`, then its marks and the views of every account.
    fn index(&mut self, sec: u64, value: Decimal) {
        self.push(sec, 1, 0, VenueInput::Fundamental(value));
        for (sub, step) in [
            (1, VenueStep::Index),
            (2, VenueStep::Fixings),
            (3, VenueStep::Marks),
            (8, VenueStep::Collateral),
        ] {
            self.push(sec, 2, sub, VenueInput::Step(step));
        }
    }
}

fn venue_of(cfg: &Rm2Config, tape: &Tape) -> Venue {
    replay_venue(cfg, &tape.0).expect("the tape replays").2
}

fn held(venue: &Venue, account: u32) -> i64 {
    venue
        .exchange()
        .ledger()
        .position(AccountId(account), PERP)
        .q
}

fn equity(venue: &Venue, accounts: &[u32]) -> i128 {
    accounts
        .iter()
        .map(|a| {
            venue
                .margin_view(AccountId(*a))
                .expect("a view")
                .view
                .equity
        })
        .sum()
}

/// The listing, a session of each account and the index at 100.
fn opened(cfg: &Rm2Config) -> Tape {
    let mut tape = Tape::default();
    tape.push(0, 2, 7, VenueInput::Step(VenueStep::Listing(listings(cfg))));
    for account in PUSHER..=VICTIMS[1] {
        tape.push(
            1,
            0,
            0,
            VenueInput::SessionOpen(SessionOpen {
                account: AccountId(account),
                cancel_on_disconnect: true,
            }),
        );
    }
    tape.index(1, Decimal::from(100));
    tape
}

/// The book and the victims before the attack: each long `HELD` lots from
/// the maker at 100.00, then left 5 % above its maintenance margin; the
/// maker bids for 2,000 lots just below.
fn before(cfg: &Rm2Config) -> Tape {
    let mut tape = opened(cfg);
    tape.order(1, MAKER, Side::Sell, 2 * HELD, 10_000, Tif::Gtc);
    for v in VICTIMS {
        tape.order(1, v, Side::Buy, HELD, 10_000, Tif::Ioc);
    }
    let venue = venue_of(cfg, &tape);
    for v in VICTIMS {
        assert_eq!(held(&venue, v), 10_000);
        let view = venue.margin_view(AccountId(v)).expect("a view").view;
        tape.push(
            2,
            0,
            0,
            VenueInput::AccountAdjust(AccountAdjust {
                account: AccountId(v),
                cash: view.mm * 105 / 100 - view.collateral,
                base: 0,
            }),
        );
    }
    tape.order(2, MAKER, Side::Buy, 1_000, 9_995, Tif::Gtc);
    tape.order(2, MAKER, Side::Buy, 1_000, 9_980, Tif::Gtc);
    tape.index(3, Decimal::from(100));
    tape
}

/// The attack: what the two accounts of the attacker win, with their
/// positions at the index it returns to, and the lots the victims are left.
fn attack(max_slippage: Decimal) -> (i128, i64) {
    let cfg = config(max_slippage);
    let mut tape = before(&cfg);
    let venue = venue_of(&cfg, &tape);
    let attackers = [PUSHER, COLLECTOR];
    let start = equity(&venue, &attackers);
    for v in VICTIMS {
        let view = venue.margin_view(AccountId(v)).expect("a view").view;
        assert!(view.collateral > view.mm, "safe before it: {view:?}");
    }
    // The far bid, 4.6 % below; then every other bid is sold away.
    tape.order(4, COLLECTOR, Side::Buy, 2 * HELD, 9_540, Tif::Gtc);
    tape.order(4, PUSHER, Side::Sell, 2_000, 9_570, Tif::Ioc);
    // The flow carries the index 2 % down, within the live bound of 3 %.
    tape.index(5, Decimal::from(98));
    tape.push(5, 2, 9, VenueInput::Step(VenueStep::Liquidation));
    // And it comes back.
    tape.index(6, Decimal::from(100));
    let venue = venue_of(&cfg, &tape);
    venue
        .exchange()
        .ledger()
        .check_zero_sum()
        .expect("zero sum");
    let left = VICTIMS.iter().map(|v| held(&venue, *v)).sum();
    (equity(&venue, &attackers) - start, left)
}

#[test]
fn pushing_a_book_does_not_pay_with_the_live_slippage_cap() {
    let (won, left) = attack(LIVE_LIQUIDATION.max_slippage);
    eprintln!("live cap: {won} quanta, the victims keep {left} lots");
    assert!(won < 0, "the attack wins {won} quanta");
    assert_eq!(left, 20_000, "nothing is sold into the far bid");
    // The same inputs under the core's default of 5 %, the live value until
    // 1.2.119: the far bid takes the victims' lots and the attack pays. It
    // keeps this test honest: without it, a tape that attacks nothing passes.
    let (won, left) = attack(Decimal::new(5, 2));
    eprintln!("cap of 5 %: {won} quanta, the victims keep {left} lots");
    assert!(won > 0, "the attack loses {won} quanta");
    assert!(left < 20_000, "{left}");
}

/// The cap does not stop an honest book from closing the account: with bids
/// around the new mark the same fall liquidates the victims back to health.
#[test]
fn an_honest_book_still_closes_under_the_live_slippage_cap() {
    let cfg = config(LIVE_LIQUIDATION.max_slippage);
    let mut tape = before(&cfg);
    tape.order(4, PUSHER, Side::Sell, 2_000, 9_570, Tif::Ioc);
    tape.order(4, MAKER, Side::Buy, 2 * HELD, 9_790, Tif::Gtc);
    tape.index(5, Decimal::from(98));
    tape.push(5, 2, 9, VenueInput::Step(VenueStep::Liquidation));
    let venue = venue_of(&cfg, &tape);
    for v in VICTIMS {
        let view = venue.margin_view(AccountId(v)).expect("a view").view;
        assert!(view.collateral >= view.mm, "{view:?}");
        assert!(held(&venue, v) < 10_000, "{}", held(&venue, v));
    }
}

/// An account short `instrument` from `price`, at the edge of its
/// maintenance margin, when the index rises from 100 to 101 and the only
/// offer rests at `ask`: the mark it is liquidated at and the lots it is
/// left short, of `HELD`.
fn short_into(
    liquidation: LiquidationParams,
    instrument: InstrumentId,
    price: u128,
    ask: u128,
) -> (Decimal, i64) {
    let mut cfg = config(liquidation.max_slippage);
    cfg.liquidation = Some(liquidation);
    // A call deep in the money: its mark is about half the index, so a share
    // of it is far above the floor of 0.1 % of the index.
    cfg.strikes = vec![50];
    let short = VICTIMS[0];
    let mut tape = opened(&cfg);
    tape.order_on(instrument, 1, MAKER, Side::Buy, HELD, price, Tif::Gtc);
    tape.order_on(instrument, 1, short, Side::Sell, HELD, price, Tif::Ioc);
    let venue = venue_of(&cfg, &tape);
    let lots = |v: &Venue| {
        v.exchange()
            .ledger()
            .position(AccountId(short), instrument)
            .q
    };
    assert_eq!(lots(&venue), -10_000);
    let view = venue.margin_view(AccountId(short)).expect("a view").view;
    tape.push(
        2,
        0,
        0,
        VenueInput::AccountAdjust(AccountAdjust {
            account: AccountId(short),
            cash: view.mm * 105 / 100 - view.collateral,
            base: 0,
        }),
    );
    tape.order_on(instrument, 2, MAKER, Side::Sell, 2 * HELD, ask, Tif::Gtc);
    tape.index(3, Decimal::from(101));
    tape.push(3, 2, 9, VenueInput::Step(VenueStep::Liquidation));
    let venue = venue_of(&cfg, &tape);
    let mark = venue
        .margin_view(AccountId(short))
        .expect("a view")
        .positions
        .iter()
        .find(|p| p.instrument == instrument)
        .and_then(|p| p.mark)
        .expect("a mark");
    (mark, lots(&venue))
}

/// An offer about 3 % above the mark closes an option, whose live cap is 5 %,
/// and not the perpetual, whose cap is 1 %. With one cap for both, as every
/// run recorded before has it, neither closes at 1 %.
#[test]
fn an_option_closes_within_five_per_cent_and_the_perpetual_within_one() {
    let live = LIVE_LIQUIDATION;
    let one = LiquidationParams {
        option_max_slippage: None,
        ..live
    };
    let three = |mark: Decimal, ask: i64| {
        let over = Decimal::new(ask, 2) / mark - Decimal::ONE;
        assert!(
            over > Decimal::new(2, 2) && over < Decimal::new(4, 2),
            "the offer is {over} over {mark}"
        );
    };
    let (mark, left) = short_into(live, CALL, 5_000, 5_253);
    three(mark, 5_253);
    assert!(left > -10_000, "the option closes: {left}");
    let (_, left) = short_into(one, CALL, 5_000, 5_253);
    assert_eq!(left, -10_000, "one cap of 1 % reaches no offer");
    let (mark, left) = short_into(live, PERP, 10_000, 10_400);
    three(mark, 10_400);
    assert_eq!(left, -10_000, "the perpetual waits for a better offer");
}
