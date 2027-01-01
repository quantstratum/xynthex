//! The roster of linear makers of the `serve` presets
//! ([`MarketProfile::LAYERED`]): its rules, its makers' ids, books and
//! endowments, the depth it rests on the perpetual, what a large market
//! order leaves there and how fast the makers rest again, the makers of
//! a future following the roll at an expiry, and a run with it
//! (fundamental block version 15) replaying and re-simulating to its
//! hashes.

use std::collections::BTreeMap;
use xynthex_agents::linear_mm::LinearBook;
use xynthex_core::orders::{Owner, Side};
use xynthex_core::outputs::CoreOutput;
use xynthex_core::venue::VenueOutput;
use xynthex_driver::scheduler::{Afap, HubGone, HubSink, RunResults, Trace};
use xynthex_scenarios::rfull::{
    AGENT_CASH, HostOptions, LEVERED, LMM_EXTRA_FIRST, LMM_FIRST, Levered, LinearMakers,
    MAX_BOOK_MAKERS, MakerLayout, MakerSet, MarketProfile, NOISE_FIRST, PERP, RFullConfig,
    extra_makers, maker_endowment, run_with_hub, run_with_mode,
};
use xynthex_scenarios::rm2::Out;
use xynthex_scenarios::run_files::{
    RFULL_CONFIG_SCHEMA_MARKET_POPULATION, fingerprint_input, replay_any, resim, rfull_config_of,
    write_rfull_run,
};
use xynthex_types::instrument::InstrumentKind;
use xynthex_types::{Decimal, InstrumentId, Lots, SimDuration, SimTime};

#[path = "support/mod.rs"]
mod support;

const MS: u64 = 1_000_000;
const SEC: u64 = 1_000 * MS;

/// A run of the `seconds` preset as `serve` builds it, with `profile` and
/// two strikes a chain (fewer option books, the linear books unchanged).
fn live(seed: u64, seconds: u64, profile: MarketProfile) -> RFullConfig {
    let mut cfg = RFullConfig::seconds(seed, seconds)
        .with_market(profile)
        .with_funding_on_grid()
        .with_roll();
    cfg.strikes.count = 2;
    cfg
}

/// One market buy of `lots` lots of the perpetual, `at` into the run, by
/// the leveraged account of the liquidation variants: the large order of
/// an outside trader.
fn sweep(cfg: RFullConfig, lots: u64, at: u64) -> RFullConfig {
    RFullConfig {
        levered: Some(Levered {
            endowment: 1_000_000_000_000,
            lots,
            orders: 1,
            at: SimDuration(at),
            every: SimDuration(0),
        }),
        ..cfg
    }
}

/// The perpetual's book over a run: its lots a side after each input that
/// moved it, the leveraged account's fills and every order of a linear
/// maker the venue rejected.
#[derive(Default)]
struct Book {
    start: Option<SimTime>,
    levels: BTreeMap<(bool, u128), u64>,
    /// Bids, asks.
    lots: [u64; 2],
    /// The offset from the start and the lots a side, after each input
    /// that moved the book.
    depth: Vec<(u64, [u64; 2])>,
    /// The leveraged account's fills: the offset and the lots.
    taken: Vec<(u64, u64)>,
    /// Rejected new orders of the linear makers.
    maker_rejects: Vec<String>,
    /// Fill legs of the linear makers as takers.
    maker_takes: u64,
    /// Fill legs of the perpetual.
    fills: u64,
}

fn is_linear_maker(id: u32) -> bool {
    (LMM_FIRST..LMM_FIRST + 7).contains(&id)
        || (LMM_EXTRA_FIRST..LMM_EXTRA_FIRST + 56).contains(&id)
}

impl HubSink<Out> for Book {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, t: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        let start = *self.start.get_or_insert(t);
        let at = t.0 - start.0;
        let mut moved = false;
        for Out(o) in outputs {
            match o {
                VenueOutput::Core(CoreOutput::Level(l)) if l.instrument == PERP => {
                    let ask = l.side != Side::Buy;
                    let old = self.levels.insert((ask, l.price.0), l.qty.0).unwrap_or(0);
                    let lots = &mut self.lots[usize::from(ask)];
                    *lots = *lots - old + l.qty.0;
                    moved = true;
                }
                VenueOutput::Core(CoreOutput::Fill(f)) if f.instrument == PERP => {
                    self.fills += 1;
                    if f.account.0 == LEVERED {
                        self.taken.push((at, f.qty.0));
                    }
                    if is_linear_maker(f.account.0)
                        && f.liquidity == xynthex_core::outputs::Liquidity::Taker
                    {
                        self.maker_takes += 1;
                    }
                }
                VenueOutput::Core(CoreOutput::Rejected {
                    owner: Owner::Agent(a),
                    reason,
                    ..
                }) if is_linear_maker(a.0) => {
                    self.maker_rejects.push(format!("{} {reason:?}", a.0));
                }
                _ => {}
            }
        }
        if moved {
            self.depth.push((at, self.lots));
        }
        Ok(())
    }
}

impl Book {
    fn of(cfg: &RFullConfig) -> Self {
        cfg.validate().unwrap();
        let mut book = Self::default();
        let _ = run_with_hub(cfg, &mut Afap, false, HostOptions::CHECKED, &mut book);
        book
    }

    /// The lowest lots a side over the inputs in `[from, to)`.
    fn lowest(&self, from: u64, to: u64) -> [u64; 2] {
        let mut low = [u64::MAX; 2];
        for (_, lots) in self.depth.iter().filter(|(at, _)| (from..to).contains(at)) {
            low = [low[0].min(lots[0]), low[1].min(lots[1])];
        }
        low
    }

    /// The lots a side after the last input at or before `at`.
    fn at(&self, at: u64) -> [u64; 2] {
        self.depth
            .iter()
            .take_while(|(t, _)| *t <= at)
            .last()
            .map_or([0; 2], |(_, lots)| *lots)
    }
}

fn bp(n: i64, scale: u32) -> Decimal {
    Decimal::new(n, 4 + scale)
}

/// The profile is valid, and no two makers of a book are alike: with the
/// base maker, every half spread, ladder (levels and step), first size,
/// limit, skew and refill delay of a book is its own. The perpetual has
/// six extra makers from 10 to 100 levels, steps from 1 to 20 ticks,
/// sizes from 1 to 25 lots and limits from 1,000 to 1,000,000 lots.
#[test]
fn the_layered_profile_is_valid_and_no_two_makers_of_a_book_are_alike() {
    let m = MarketProfile::LAYERED;
    m.validate().unwrap();
    assert!(m.has_roster());
    assert!(!MarketProfile::LIQUID.has_roster());
    MarketProfile::LIQUID.validate().unwrap();
    for (book, base_size) in [
        (LinearBook::Spot, m.linear_size.spot),
        (LinearBook::Future { rank: 0 }, m.linear_size.future),
        (LinearBook::Perpetual, m.linear_size.perpetual),
    ] {
        let base = MakerLayout {
            levels: m.linear_ladder.levels,
            step: m.linear_ladder.step,
            size: base_size,
            size_step: 0,
            half_spread: m.linear_half_spread,
            // The pinned skew and limit of the base makers.
            skew: Decimal::new(1, 3),
            limit: 10_000,
            requote_move: Decimal::ZERO,
            refill: m.linear_refill,
            fair_weight: Decimal::ZERO,
            past_limit: 0,
        };
        let mut makers = vec![base];
        makers.extend_from_slice(m.linear_makers.of(book));
        assert!(makers.len() >= 4, "{book:?}");
        for (k, a) in makers.iter().enumerate() {
            for b in &makers[k + 1..] {
                assert_ne!(a.half_spread, b.half_spread, "{book:?}");
                assert_ne!((a.levels, a.step), (b.levels, b.step), "{book:?}");
                assert_ne!(a.step, b.step, "{book:?}");
                assert_ne!(a.size, b.size, "{book:?}");
                assert_ne!(a.limit, b.limit, "{book:?}");
                assert_ne!(a.skew, b.skew, "{book:?}");
                assert_ne!(a.refill, b.refill, "{book:?}");
            }
            // Each rests again after a fill, and holds its whole side.
            assert!(a.refill.0 > 0, "{book:?}");
            assert!(a.side_lots().unwrap() <= a.limit, "{book:?}");
        }
        // The deepest maker of each book holds the most.
        assert!(makers.iter().any(|x| x.limit >= 500_000), "{book:?}");
    }
    let perp = m.linear_makers.of(LinearBook::Perpetual);
    assert_eq!(perp.len(), 6);
    let levels: Vec<u32> = perp.iter().map(|x| x.levels).collect();
    assert_eq!(levels, [10, 20, 30, 50, 100, 100]);
    assert_eq!(perp.iter().map(|x| x.step).min(), Some(1));
    assert_eq!(perp.iter().map(|x| x.step).max(), Some(20));
    assert_eq!(perp.iter().map(|x| x.size).min(), Some(Lots(1)));
    assert_eq!(perp.iter().map(|x| x.size).max(), Some(Lots(25)));
    assert_eq!(perp.iter().map(|x| x.limit).min(), Some(1_000));
    assert_eq!(perp.iter().map(|x| x.limit).max(), Some(1_000_000));
    assert_eq!(perp.iter().map(|x| x.half_spread).min(), Some(bp(5, 1)));
    assert_eq!(perp.iter().map(|x| x.half_spread).max(), Some(bp(20, 0)));
    assert!(perp.iter().any(|x| x.size_step > 0), "a growing ladder");
    // The lots one side of the perpetual rests, the base maker's 100
    // included, and its farthest level: 20 bp + 99 * 20 ticks at 1,000,
    // inside the 5 % band.
    let side: u64 = 100 + perp.iter().map(|x| x.side_lots().unwrap()).sum::<u64>();
    assert_eq!(side, 4_055);
    let far = perp.iter().map(MakerLayout::span_ticks).max().unwrap();
    assert_eq!(far, 1_980);
}

/// ADR 0035: the makers of the hosted market differ in everything but the
/// price: no half spread is wider than a little more than the base maker's,
/// so each is at the top of the book some of the time. Its first level
/// filled moves a maker by no more than its half spread (the rule of the
/// desks, ADR 0034).
#[test]
fn the_makers_of_the_hosted_market_are_near_one_another() {
    let m = RFullConfig::hosted_market(7, 60).market.unwrap();
    assert_eq!(m, MarketProfile::ACTIVE);
    m.validate().unwrap();
    // The books and the base makers are those of every stored roster.
    assert_eq!(
        MarketProfile {
            linear_makers: MarketProfile::LAYERED.linear_makers,
            ..m
        },
        MarketProfile::LAYERED
    );
    for (book, makers) in [
        (LinearBook::Spot, 3),
        (LinearBook::Future { rank: 0 }, 3),
        (LinearBook::Perpetual, 6),
    ] {
        let set = m.linear_makers.of(book);
        assert_eq!(set.len(), makers);
        for (k, a) in set.iter().enumerate() {
            assert!(a.half_spread <= bp(11, 1), "{book:?} {a:?}");
            let lean = a.skew * Decimal::from(a.size.0);
            assert!(lean <= a.half_spread * Decimal::from(a.limit), "{a:?}");
            let weight = if book == LinearBook::Spot {
                Decimal::ZERO
            } else {
                Decimal::ONE
            };
            assert_eq!(a.fair_weight, weight);
            for b in &set[k + 1..] {
                assert_ne!(a.half_spread, b.half_spread);
                assert!(a.size < b.size && a.limit < b.limit, "{a:?} {b:?}");
                let deep = |l: &MakerLayout| u64::from(l.levels) * l.step;
                assert!(deep(a) < deep(b) && a.refill < b.refill, "{a:?} {b:?}");
            }
        }
    }
    // What a flow that does not stop finds in a future before its makers do:
    // the far one alone held 500,000 lots before ADR 0035.
    let most = m.linear_makers.future.as_slice().iter();
    assert!(most.map(MakerLayout::most_lots).sum::<u64>() >= 500_000);
    // The execution environment keeps its own (ADR 0030).
    let live = RFullConfig::live_market(7, 60);
    assert_eq!(live.market, Some(MarketProfile::LAYERED));
    assert!(live.arbitrageur);
}

/// The fair price of a future needs the expiries of the grid.
#[test]
fn a_weight_of_the_fair_price_needs_a_run_that_rolls() {
    let mut cfg = live(7, 2, MarketProfile::ACTIVE);
    cfg.validate().unwrap();
    cfg.takers = None;
    cfg.allow_roll = false;
    cfg.arbitrageur = false;
    assert_eq!(cfg.validate(), Err("market.linear_makers"));
    cfg.market = Some(MarketProfile::LAYERED);
    cfg.validate().unwrap();
}

/// Each rule of a roster, and of a run with one.
#[test]
fn a_roster_that_breaks_a_rule_is_refused() {
    let ok = MakerLayout {
        levels: 10,
        step: 5,
        size: Lots(4),
        size_step: 1,
        half_spread: bp(3, 0),
        skew: bp(10, 0),
        limit: 1_000,
        requote_move: bp(1, 0),
        refill: SimDuration(20 * MS),
        fair_weight: Decimal::ZERO,
        past_limit: 0,
    };
    let with = |makers: &[MakerLayout]| MarketProfile {
        linear_makers: LinearMakers {
            perpetual: MakerSet::of(makers),
            ..LinearMakers::NONE
        },
        ..MarketProfile::LIQUID
    };
    assert_eq!(ok.side_lots(), Some(85));
    with(&[ok]).validate().unwrap();
    // A side fits with the lots past the limit too, up to the bound of both.
    for (limit, past_limit) in [(15, 70), (1_000, 999_000)] {
        let past = MakerLayout {
            limit,
            past_limit,
            ..ok
        };
        assert_eq!(past.most_lots(), limit + past_limit);
        with(&[past]).validate().unwrap();
    }
    let bad = [
        ("no level", MakerLayout { levels: 0, ..ok }),
        ("too many levels", MakerLayout { levels: 129, ..ok }),
        ("no step", MakerLayout { step: 0, ..ok }),
        ("a step past the bound", MakerLayout { step: 10_001, ..ok }),
        (
            "no size",
            MakerLayout {
                size: Lots(0),
                ..ok
            },
        ),
        (
            "a size step past the bound",
            MakerLayout {
                size_step: 1_001,
                ..ok
            },
        ),
        ("a limit below one side", MakerLayout { limit: 84, ..ok }),
        (
            "a limit past the bound",
            MakerLayout {
                limit: 1_000_001,
                ..ok
            },
        ),
        (
            "lots past the limit beyond the bound",
            MakerLayout {
                past_limit: 999_001,
                ..ok
            },
        ),
        (
            "no half spread",
            MakerLayout {
                half_spread: Decimal::ZERO,
                ..ok
            },
        ),
        (
            "a negative skew",
            MakerLayout {
                skew: bp(-1, 0),
                ..ok
            },
        ),
        (
            "a threshold at the half spread",
            MakerLayout {
                requote_move: bp(3, 0),
                ..ok
            },
        ),
        (
            "a refill off the millisecond",
            MakerLayout {
                refill: SimDuration(MS + 1),
                ..ok
            },
        ),
        (
            "a refill past a second",
            MakerLayout {
                refill: SimDuration(SEC + MS),
                ..ok
            },
        ),
        (
            "a weight of the fair price below zero",
            MakerLayout {
                fair_weight: Decimal::NEGATIVE_ONE,
                ..ok
            },
        ),
        (
            "a weight of the fair price above one",
            MakerLayout {
                fair_weight: Decimal::new(101, 2),
                ..ok
            },
        ),
        // 3 bp + 10 bp + 9 * 542 ticks (4.878 %) is beyond the 5 % band.
        ("a ladder beyond the band", MakerLayout { step: 542, ..ok }),
        // The base maker's half spread, 1 bp.
        (
            "the base maker's half spread",
            MakerLayout {
                half_spread: bp(1, 0),
                ..ok
            },
        ),
    ];
    for (what, layout) in bad {
        assert_eq!(
            with(&[layout]).validate(),
            Err("market.linear_makers"),
            "{what}"
        );
    }
    // Two makers of a book with one half spread.
    let twin = MakerLayout { levels: 20, ..ok };
    assert_eq!(with(&[ok, twin]).validate(), Err("market.linear_makers"));
    // A limit that holds exactly one side, and the last level on the band's
    // edge at the nominal price, pass.
    with(&[MakerLayout { limit: 85, ..ok }]).validate().unwrap();
    // 3 bp + 10 bp + 9 * 541 ticks (4.869 %) = 4.999 %.
    with(&[MakerLayout { step: 541, ..ok }]).validate().unwrap();
    // No more than eight makers a book.
    assert!(MakerSet::try_of(&[ok; MAX_BOOK_MAKERS]).is_some());
    assert!(MakerSet::try_of(&[ok; MAX_BOOK_MAKERS + 1]).is_none());
    // The base makers' refill delay.
    for refill in [SimDuration(MS / 2), SimDuration(SEC + MS)] {
        let m = MarketProfile {
            linear_refill: refill,
            ..MarketProfile::LIQUID
        };
        assert_eq!(m.validate(), Err("market.linear_refill"));
    }
    // A run records a roster only on the funding grid (version 15), and
    // not in a continuous run.
    let grid = RFullConfig::seconds(7, 2)
        .with_market(MarketProfile::LAYERED)
        .with_funding_on_grid();
    grid.validate().unwrap();
    let off = RFullConfig {
        funding_on_grid: false,
        ..grid.clone()
    };
    assert_eq!(off.validate(), Err("market.linear_makers"));
    let continuous = RFullConfig {
        market: Some(MarketProfile::LAYERED),
        ..RFullConfig::continuous(7, Some(1))
    };
    assert_eq!(continuous.validate(), Err("market.linear_makers"));
    RFullConfig::continuous(7, Some(1)).validate().unwrap();
}

/// The extra makers of a run: 3 on the spot book, 6 on the perpetual and
/// 3 on each of the five futures, each with its own id in its book's
/// range, far from every other agent and from the accounts of outside
/// participants; and an account endowed for its limit.
#[test]
fn the_extra_makers_have_their_own_ids_books_and_endowments() {
    let cfg = live(7, 2, MarketProfile::LAYERED);
    cfg.validate().unwrap();
    let makers = extra_makers(&cfg);
    assert_eq!(makers.len(), 3 + 6 + 5 * 3);
    let count = |book: LinearBook| makers.iter().filter(|(_, b, _)| *b == book).count();
    assert_eq!(count(LinearBook::Spot), 3);
    assert_eq!(count(LinearBook::Perpetual), 6);
    for rank in 0..5 {
        assert_eq!(count(LinearBook::Future { rank }), 3, "future {rank}");
    }
    let per_book = u32::try_from(MAX_BOOK_MAKERS).unwrap();
    for (id, book, _) in &makers {
        let b = match book {
            LinearBook::Spot => 0,
            LinearBook::Perpetual => 1,
            LinearBook::Future { rank } => 2 + u32::try_from(*rank).unwrap(),
        };
        let first = LMM_EXTRA_FIRST + b * per_book;
        assert!((first..first + per_book).contains(id), "{id} {book:?}");
        // Above every noise trader a run may have, below the accounts
        // opened during runs (100,000 onwards) and apart from a
        // deployment's declared accounts (100 to 999).
        assert!(*id > NOISE_FIRST + 2_000 && *id < 100_000);
    }
    let ids: Vec<u32> = makers.iter().map(|(id, _, _)| *id).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "ascending, distinct");
    assert_eq!(ids.first(), Some(&10_001));
    assert_eq!(ids.last(), Some(&10_051));
    // The first two extra makers of the perpetual: its thin tight one and
    // the next.
    let perp: Vec<_> = makers
        .iter()
        .filter(|(_, b, _)| *b == LinearBook::Perpetual)
        .collect();
    assert_eq!(
        (perp[0].0, perp[0].2.levels, perp[0].2.size),
        (10_009, 10, Lots(1))
    );
    assert_eq!(
        (perp[5].0, perp[5].2.levels, perp[5].2.limit),
        (10_014, 100, 1_000_000)
    );
    // One maker a book without a roster.
    assert!(extra_makers(&live(7, 2, MarketProfile::LIQUID)).is_empty());
    assert!(extra_makers(&RFullConfig::b4(7)).is_empty());
    // The endowment: every agent's 10,000,000 USDC and the notional of the
    // limit at the initial index of 1,000.
    let usdc = |lots: u64, book| (maker_endowment(&cfg, book, lots) - AGENT_CASH) / 1_000_000;
    assert_eq!(usdc(1_000_000, LinearBook::Perpetual), 1_000_000_000);
    assert_eq!(usdc(1_000, LinearBook::Perpetual), 1_000_000);
    assert_eq!(usdc(500_000, LinearBook::Future { rank: 3 }), 5_000_000);
    assert_eq!(usdc(1_000_000, LinearBook::Spot), 1_000_000);
    // A carried index moves it with the notional.
    let mut carried = cfg.clone();
    carried.fundamental.s0 = Decimal::new(15_005, 1);
    assert_eq!(
        (maker_endowment(&carried, LinearBook::Perpetual, 1_000) - AGENT_CASH) / 1_000_000,
        1_500_500
    );
    // A user account id in the makers' range is refused, as any agent's.
    let mut clash = cfg.clone();
    clash.external = vec![xynthex_core::sessions::ExternalAccount {
        account: xynthex_types::AccountId(10_009),
        cash: xynthex_types::CashQ(1),
        base: xynthex_types::BaseQ(0),
        inbound_latency_ns: 0,
        max_sessions: 1,
        cancel_on_disconnect: true,
        feed: xynthex_types::FeedId(0),
    }];
    assert_eq!(clash.validate(), Err("external.account"));
}

/// After the warm up the perpetual rests thousands of lots a side at
/// every instant of the run, where one maker a book rests at most 100 and
/// is swept empty; no order of a linear maker is rejected (none for
/// margin: each account covers its limit), and the makers trade with each
/// other only when their inventories say so.
#[test]
fn the_perpetual_rests_thousands_of_lots_a_side_after_the_warm_up() {
    let book = Book::of(&live(7, 12, MarketProfile::LAYERED));
    let low = book.lowest(3 * SEC, 12 * SEC);
    assert!(low[0] >= 3_500 && low[1] >= 3_500, "{low:?}");
    let end = book.at(12 * SEC);
    assert!(end[0] >= 3_900 && end[1] >= 3_900, "{end:?}");
    assert!(book.maker_rejects.is_empty(), "{:?}", book.maker_rejects);
    // A maker takes only to shed inventory: a small share of the fills.
    assert!(book.fills > 500, "{}", book.fills);
    assert!(
        book.maker_takes * 20 < book.fills,
        "{} of {}",
        book.maker_takes,
        book.fills
    );
    // One maker a book, the same run: at most its ten levels of 10 lots.
    let one = Book::of(&live(7, 12, MarketProfile::LIQUID));
    let low = one.lowest(3 * SEC, 12 * SEC);
    assert!(low[0] < 100 && low[1] < 100, "{low:?}");
}

/// A market buy of 150 lots, half a second after a mark. With the roster
/// it fills whole and leaves thousands of lots on the side it took, and
/// the makers rest again within 300 ms (the slowest refill delay is 250
/// ms), with no mark in between. With one maker a book it takes what the
/// ladder has, less than the order, and the side stays that thin until
/// the next mark.
#[test]
fn a_150_lot_market_order_fills_whole_and_the_side_is_refilled_before_the_mark() {
    const AT: u64 = 4 * SEC + 500 * MS;
    // The order reaches the book an inbound latency after it is sent.
    let taken = |b: &Book| b.taken.iter().map(|(_, q)| q).sum::<u64>();
    let landed = |b: &Book| b.taken.first().map(|(at, _)| *at).unwrap();

    let book = Book::of(&sweep(live(7, 7, MarketProfile::LAYERED), 150, AT));
    assert_eq!(taken(&book), 150, "the whole order");
    let t = landed(&book);
    assert!((AT..AT + 10 * MS).contains(&t), "{t}");
    let before = book.at(t - 1);
    let after = book.at(t);
    assert!(before[1] >= 3_900, "{before:?}");
    assert_eq!(after[1], before[1] - 150, "what it took, no more");
    assert!(after[1] >= 3_700, "{after:?}");
    // Before the next mark (5 s) the asks are back: every maker it filled
    // rests again its refill delay after the fill.
    let refilled = book.at(t + 300 * MS);
    assert!(
        refilled[1] >= before[1] - 30,
        "{refilled:?} after {before:?}"
    );
    let low = book.lowest(t, 5 * SEC);
    assert!(low[1] >= 3_700, "{low:?}");
    assert!(book.maker_rejects.is_empty(), "{:?}", book.maker_rejects);

    let one = Book::of(&sweep(live(7, 7, MarketProfile::LIQUID), 150, AT));
    let got = taken(&one);
    assert!(got < 150, "{got}: the ladder holds at most 100 lots");
    let t = landed(&one);
    let after = one.at(t);
    assert_eq!(after[1], 0, "swept");
    // Still empty 300 ms later: it waits for the mark.
    assert!(one.at(t + 300 * MS)[1] <= 10, "{:?}", one.at(t + 300 * MS));
}

/// The lots a side of every book at the end of a run.
#[derive(Default)]
struct Sides {
    levels: BTreeMap<(InstrumentId, bool, u128), u64>,
}

impl HubSink<Out> for Sides {
    fn dispatched(&mut self, _: Trace, _: u64) -> Result<(), HubGone> {
        Ok(())
    }
    fn sealed(&mut self, _: &RunResults) -> Result<(), HubGone> {
        Ok(())
    }
    fn committed(&mut self, _: u64, _: SimTime, outputs: &[Out]) -> Result<(), HubGone> {
        for Out(o) in outputs {
            if let VenueOutput::Core(CoreOutput::Level(l)) = o {
                let key = (l.instrument, l.side != Side::Buy, l.price.0);
                self.levels.insert(key, l.qty.0);
            }
        }
        Ok(())
    }
}

impl Sides {
    /// The bids and the asks of `instrument`, in lots.
    fn of(&self, instrument: InstrumentId) -> [u64; 2] {
        let mut lots = [0; 2];
        for ((id, ask, _), qty) in &self.levels {
            if *id == instrument {
                lots[usize::from(*ask)] += qty;
            }
        }
        lots
    }
}

/// A run across an expiry (ADR 0025): the future that settles leaves its
/// four makers without a book, and all four take the future listed at the
/// roll, so every live future rests the roster's depth after it (28,850
/// lots a side: 2,500 of the base maker, 400, 7,950 and 18,000 of the
/// extra ones), as before it; the ledger stays zero sum.
#[test]
fn the_makers_of_a_future_follow_the_roll() {
    let mut cfg = live(7, 80, MarketProfile::LAYERED);
    cfg.options_mms = 1;
    cfg.extra_feeds = 0;
    cfg.latency_agents = 0;
    cfg.noise_traders = 4;
    let cal = cfg.calendar;
    let expiry = cal.expiry(cal.day_of(cfg.start).unwrap() + 4).unwrap();
    cfg.start = SimTime(expiry.0 - 40 * SEC);
    cfg.validate().unwrap();
    assert!(cfg.rolls_in_run());
    let mut sides = Sides::default();
    let run = run_with_hub(&cfg, &mut Afap, false, HostOptions::CHECKED, &mut sides);
    assert_eq!(run.cycles.fatal, None);
    let ledger = run.venue.exchange().ledger();
    ledger.check_zero_sum().unwrap();
    let (mut settled, mut live_futures) = (0, 0);
    let ids: std::collections::BTreeSet<_> = sides.levels.keys().map(|(id, ..)| *id).collect();
    for id in ids {
        let spec = ledger.instrument_spec(id).unwrap();
        if spec.spec().kind != InstrumentKind::Future {
            continue;
        }
        let lots = sides.of(id);
        if spec.spec().dated.unwrap().expiry <= expiry {
            settled += 1;
            continue;
        }
        live_futures += 1;
        let full = 28_850;
        for side in lots {
            assert!((full - 600..=full).contains(&side), "{id:?}: {lots:?}");
        }
    }
    assert_eq!((settled, live_futures), (1, 5));
}

/// A run with the roster, and one with the roster and the taker
/// population of the `serve` presets, replays through a checkpoint to its
/// output hash: the venue restored at a cut lists the accounts by id, as
/// the run registered them (the extra makers after every other agent).
#[test]
fn a_run_with_the_roster_replays_through_a_checkpoint() {
    use xynthex_scenarios::rfull::{Counting, replay_split};
    use xynthex_scenarios::takers::TakerProfile;
    let mut roster = live(7, 6, MarketProfile::LAYERED);
    roster.options_mms = 1;
    let both = roster.clone().with_takers(TakerProfile::live());
    for (name, cfg) in [("roster", &roster), ("roster and takers", &both)] {
        cfg.validate().unwrap();
        let run = run_with_mode(cfg, &mut Afap, true);
        assert_eq!(run.cycles.fatal, None, "{name}");
        let recorded = run.recorded.as_deref().unwrap();
        let t0 = recorded[0].1.t.0;
        // Between two marks, and just after one: the collateral step
        // follows each.
        let cuts = [SimTime(t0 + 2 * SEC + 400 * MS), SimTime(t0 + 4 * SEC)];
        let mut writer = xynthex_tape::writer::TapeWriter::new(
            Counting::default(),
            None,
            Counting::default(),
            false,
        );
        let (_, done) = replay_split(cfg, recorded, &cuts, &mut writer).unwrap();
        assert_eq!(done.len(), 2, "{name}");
        for cut in &done {
            assert_eq!(cut.before, cut.after, "{name}: digest at {:?}", cut.t_end);
        }
        let sealed = writer.seal().unwrap();
        assert_eq!(sealed.input_hash, run.tape.input_hash, "{name}: inputs");
        assert_eq!(sealed.output_hash, run.tape.output_hash, "{name}: outputs");
    }
}

/// A run with the roster writes fundamental block version 15, reads back
/// to its configuration, replays, and re-simulates to its input and
/// output hashes: the record rebuilds every maker.
#[test]
fn a_run_with_the_roster_replays_and_resimulates() {
    let mut cfg = live(11, 3, MarketProfile::LAYERED);
    cfg.options_mms = 1;
    cfg.noise_traders = 10;
    let live = run_with_mode(&cfg, &mut Afap, true);
    let dir = support::RunDir::new("maker-roster-resim");
    let m = write_rfull_run(&dir, &cfg, &live, fingerprint_input()).unwrap();
    assert_eq!(m.fundamental.version, RFULL_CONFIG_SCHEMA_MARKET_POPULATION);
    assert_eq!(rfull_config_of(&m).unwrap(), cfg);
    assert!(replay_any(&dir, &fingerprint_input(), false).is_ok());
    let r = resim(&m, &fingerprint_input()).unwrap();
    let results = m.results.unwrap();
    assert_eq!(r.input_hash, results.input_hash);
    assert_eq!(r.output_hash, results.output_hash);
}
